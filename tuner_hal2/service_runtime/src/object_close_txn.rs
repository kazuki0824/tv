use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use std::time::Instant;

use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, FirstErrorCollector, HalError, HalInvalidStateKind,
};
use maleicacid_tuner_hal2_domain_request::{
    AidlApi, AidlMethodAdapter, AidlMethodCall, AidlObjectGeneration, AidlObjectId, AidlObjectKind,
    CommandPlan, RuntimeExecutableRequest,
};
use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

use crate::boot::OwnerCallbackCleanupArtifactCommand;
use crate::cleanup_execution::{
    CleanupExecutionDiagnosticSnapshot, CleanupExecutionReport, CleanupExecutionStepOutcome,
    SharedCleanupDiagnostics,
};
use crate::error_mapping::object_table_error_to_hal;
use crate::method_dispatch::plan_object_method_dispatch;
use crate::object_domain_cleanup::{
    ObjectDomainCleanupExecutor, ObjectDomainCleanupIdentity, ObjectDomainCleanupKind,
};
use crate::object_lifecycle::aidl_object_closeable;
use crate::{RuntimeObjectEntry, TunerServiceRuntime};

/// 既存の実行中試行または隔離報告待ちを副作用の直前に照合するための識別情報。
/// 新たな回収義務・権限を発行するものではない。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ObjectCleanupExecutionFence {
    owner: ObjectDomainCleanupIdentity,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    close_attempt: Option<CloseCleanupAttemptKey>,
}

impl ObjectCleanupExecutionFence {
    fn new(
        table: &crate::object_table::RuntimeObjectTable,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        close_attempt: Option<CloseCleanupAttemptKey>,
    ) -> Self {
        Self {
            owner: table.domain_cleanup_identity().clone(),
            object_id,
            generation,
            close_attempt,
        }
    }

    pub(crate) fn is_close_attempt(&self) -> bool {
        self.close_attempt.is_some()
    }

    pub(crate) fn is_current(&self, table: &crate::object_table::RuntimeObjectTable) -> bool {
        &self.owner == table.domain_cleanup_identity()
            && match self.close_attempt {
                Some(attempt) => {
                    table.close_cleanup_attempt_is_current(self.object_id, self.generation, attempt)
                }
                None => table
                    .quarantine_cleanup_root_is_awaiting_report(self.object_id, self.generation),
            }
    }

    fn validate(
        &self,
        runtime: &TunerServiceRuntime,
        step: CleanupStep,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        let current = self.is_current(runtime.object_table());
        if !current {
            return Err(ObjectCloseCleanupFailure::new(
                step,
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "object cleanup command belongs to another table or inactive attempt",
                ),
            ));
        }
        Ok(())
    }
}

/// 物理domain cleanupは既存のclose試行または隔離義務のrootだけが所有する。
/// Frontendの所有LNBはFrontend cleanup内で処理するため、別の対象ID・世代を保持しない。
#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectDomainCleanupCommand {
    fence: ObjectCleanupExecutionFence,
    cleanup_kind: ObjectDomainCleanupKind,
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectDomainCleanupCommand: Clone, Copy);

impl ObjectDomainCleanupCommand {
    fn for_root(fence: ObjectCleanupExecutionFence, object_kind: AidlObjectKind) -> Option<Self> {
        let cleanup_kind =
            ObjectDomainCleanupKind::for_object_kind(object_kind, fence.is_close_attempt())?;
        Some(Self {
            fence,
            cleanup_kind,
        })
    }

    #[cfg(test)]
    fn new(
        table: &crate::object_table::RuntimeObjectTable,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        cleanup_kind: ObjectDomainCleanupKind,
    ) -> Self {
        Self {
            fence: ObjectCleanupExecutionFence::new(table, object_id, generation, None),
            cleanup_kind,
        }
    }

    // 同じtableの読取りborrowの中で権限と対象を照合し、照合済みentryを返す。
    pub(crate) fn current_entry<'a>(
        &self,
        table: &'a crate::object_table::RuntimeObjectTable,
    ) -> Option<&'a RuntimeObjectEntry> {
        let close_kind = matches!(
            self.cleanup_kind,
            ObjectDomainCleanupKind::Frontend | ObjectDomainCleanupKind::Lnb
        );
        if self.fence.is_close_attempt() != close_kind || !self.fence.is_current(table) {
            return None;
        }
        table.entry(self.object_id()).filter(|entry| {
            entry.generation == self.generation()
                && entry.object_kind == self.object_kind()
                && if close_kind {
                    matches!(
                        entry.lifecycle,
                        crate::RuntimeObjectLifecycle::Closing { .. }
                            | crate::RuntimeObjectLifecycle::CleanupPending { .. }
                    )
                } else {
                    entry.lifecycle == crate::RuntimeObjectLifecycle::Quarantined
                }
        })
    }

    #[cfg(test)]
    fn is_current(&self, table: &crate::object_table::RuntimeObjectTable) -> bool {
        self.current_entry(table).is_some()
    }

    pub fn object_kind(&self) -> AidlObjectKind {
        self.cleanup_kind.object_kind()
    }

    pub fn object_id(&self) -> AidlObjectId {
        self.fence.object_id
    }

    pub fn generation(&self) -> AidlObjectGeneration {
        self.fence.generation
    }

    pub fn cleanup_kind(&self) -> ObjectDomainCleanupKind {
        self.cleanup_kind
    }

    // 公開ILnbの物理closeと割当解除を確定した同じruntime lock内でのみ消費する。
    pub(crate) fn complete_lnb_domain_close(
        self,
        runtime: &mut TunerServiceRuntime,
    ) -> Result<(), HalError> {
        if self.cleanup_kind != ObjectDomainCleanupKind::Lnb {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB close completion requires the active LNB domain command",
            ));
        }
        self.fence
            .validate(runtime, CleanupStep::ReleaseBackend)
            .map_err(ObjectCloseCleanupFailure::into_error)?;
        let attempt = self.fence.close_attempt.ok_or_else(|| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB close completion requires a cleanup attempt",
            )
        })?;
        runtime
            .object_table_mut()
            .record_lnb_domain_close_completed(self.fence.object_id, self.fence.generation, attempt)
            .map_err(object_table_error_to_hal)
    }

    fn execute_with<E>(self, executor: &mut E) -> ObjectCleanupStepOutcome
    where
        E: ObjectDomainCleanupExecutor,
    {
        let target =
            ObjectCleanupObjectTarget::new(self.object_kind(), self.object_id(), self.generation());
        let cleanup_kind = self.cleanup_kind;
        let result = match cleanup_kind {
            ObjectDomainCleanupKind::Frontend | ObjectDomainCleanupKind::FrontendQuarantine => {
                executor.execute_frontend_cleanup(self)
            }
            ObjectDomainCleanupKind::Lnb => executor.execute_lnb_cleanup(self),
            ObjectDomainCleanupKind::LnbDropLeakRecord => {
                executor.execute_lnb_drop_leak_record(self)
            }
        };
        ObjectCleanupStepOutcome::Domain {
            kind: cleanup_kind,
            target,
            result: result.map_err(|error| {
                ObjectCloseCleanupFailure::new(CleanupStep::ReleaseBackend, error)
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectArtifactCleanupKind {
    OwnerCallbackRegistration,
    DescendantCallbackRegistration,
    LnbOwnerLossCallbackRegistration,
    DvrStatusNotifier,
}

impl ObjectArtifactCleanupKind {
    fn step(self) -> CleanupStep {
        match self {
            Self::DvrStatusNotifier => CleanupStep::StopWorker,
            Self::OwnerCallbackRegistration
            | Self::DescendantCallbackRegistration
            | Self::LnbOwnerLossCallbackRegistration => CleanupStep::UnregisterRuntime,
        }
    }
}

/// plan上の対象情報だけを保持し、実行権限はObjectCleanupExecutionFenceに従う。
#[derive(Debug, Eq, PartialEq)]
struct ObjectArtifactCleanupTarget {
    kind: ObjectArtifactCleanupKind,
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
}

impl ObjectArtifactCleanupTarget {
    fn new(kind: ObjectArtifactCleanupKind, entry: &RuntimeObjectEntry) -> Self {
        Self {
            kind,
            object_kind: entry.object_kind,
            object_id: entry.object_id,
            generation: entry.generation,
        }
    }
}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectArtifactCleanupCommand {
    fence: ObjectCleanupExecutionFence,
    target: ObjectArtifactCleanupTarget,
}

impl ObjectArtifactCleanupCommand {
    fn new(target: ObjectArtifactCleanupTarget, fence: ObjectCleanupExecutionFence) -> Self {
        Self { fence, target }
    }

    /// 外部artifactを変更する前に、実行先のruntimeで照合する。
    pub fn validate_execution(
        &self,
        runtime: &TunerServiceRuntime,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        self.fence.validate(runtime, self.step())
    }

    pub fn object_kind(&self) -> AidlObjectKind {
        self.target.object_kind
    }

    pub fn object_id(&self) -> AidlObjectId {
        self.target.object_id
    }

    pub fn generation(&self) -> AidlObjectGeneration {
        self.target.generation
    }

    pub fn step(&self) -> CleanupStep {
        self.kind().step()
    }

    pub fn kind(&self) -> ObjectArtifactCleanupKind {
        self.target.kind
    }

    pub fn dvr_notifier_cleanup_release(
        &self,
        runtime: &TunerServiceRuntime,
    ) -> Result<crate::WorkerReaperRelease, ObjectCloseCleanupFailure> {
        self.validate_execution(runtime)?;
        if self.kind() != ObjectArtifactCleanupKind::DvrStatusNotifier {
            return Err(ObjectCloseCleanupFailure::new(
                self.step(),
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "通知worker回収指示ではありません",
                ),
            ));
        }
        runtime
            .object_table()
            .dvr_notifier_cleanup_release(self.object_id(), self.generation())
            .map_err(|error| ObjectCloseCleanupFailure::new(self.step(), error))
    }

    pub fn owner_callback_cleanup_command(
        &self,
        runtime: &TunerServiceRuntime,
    ) -> Result<OwnerCallbackCleanupArtifactCommand, ObjectCloseCleanupFailure> {
        self.validate_execution(runtime)?;
        owner_callback_cleanup_command_for_parts(
            self.kind(),
            self.object_kind(),
            self.object_id(),
            self.generation(),
        )
        .ok_or_else(|| {
            ObjectCloseCleanupFailure::new(
                self.step(),
                HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "callback artifact cleanup command missing owner callback command",
                ),
            )
        })
    }

    pub fn execute_outcome_with<E: ObjectArtifactCleanupExecutor>(
        self,
        executor: &mut E,
    ) -> ObjectCleanupStepOutcome {
        let kind = self.target.kind;
        let object_kind = self.target.object_kind;
        let object_id = self.target.object_id;
        let generation = self.target.generation;
        let result = match kind {
            ObjectArtifactCleanupKind::OwnerCallbackRegistration
            | ObjectArtifactCleanupKind::DescendantCallbackRegistration
            | ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration => {
                executor.execute_callback_cleanup(self)
            }
            ObjectArtifactCleanupKind::DvrStatusNotifier => {
                executor.execute_dvr_status_notifier_cleanup(self)
            }
        };
        ObjectCleanupStepOutcome::artifact(kind, object_kind, object_id, generation, result)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectRuntimeCleanupKind {
    ClosePublicRuntimeUnregister,
    DropLeakPublicRuntimeUnregister,
}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectRuntimeCleanupCommand {
    fence: ObjectCleanupExecutionFence,
    entries: Vec<RuntimeObjectEntry>,
}

impl ObjectRuntimeCleanupCommand {
    fn new(entries: Vec<RuntimeObjectEntry>, fence: ObjectCleanupExecutionFence) -> Self {
        Self { entries, fence }
    }

    pub fn kind(&self) -> ObjectRuntimeCleanupKind {
        if self.fence.is_close_attempt() {
            ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister
        } else {
            ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister
        }
    }

    pub fn entries(&self) -> &[RuntimeObjectEntry] {
        &self.entries
    }

    pub fn execute(
        self,
        runtime: &mut TunerServiceRuntime,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        self.fence
            .validate(runtime, CleanupStep::UnregisterRuntime)?;
        let kind = self.kind();
        let mut public_runtime_entries = self.entries;
        public_runtime_entries.retain(|entry| {
            entry_requires_public_runtime_unregister(entry)
                && !runtime.object_table().runtime_unregister_completed(entry)
        });

        // 通常close/Drop漏れで適用する検証は異なるが、未完の全件検証を先に行う契約は共通。
        let mut preflight_collector = FirstErrorCollector::new();
        for entry in &public_runtime_entries {
            preflight_collector.push_result(match kind {
                ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister => {
                    runtime.validate_public_runtime_for_closed_aidl_entry(entry)
                }
                ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister => {
                    runtime.validate_public_runtime_for_drop_leak_aidl_entry(entry)
                }
            });
        }
        preflight_collector.into_result().map_err(|error| {
            ObjectCloseCleanupFailure::new(CleanupStep::UnregisterRuntime, error)
        })?;

        let mut cleanup_collector = FirstErrorCollector::new();
        for entry in &public_runtime_entries {
            let result = match kind {
                ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister => {
                    runtime.unregister_public_runtime_for_closed_aidl_entry(entry)
                }
                ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister => {
                    runtime.unregister_public_runtime_for_drop_leak_aidl_entry(entry)
                }
            };
            // 登録解除の成功を、同じruntime lock内で既存の回収義務へ確定する。
            cleanup_collector.push_result(result.and_then(|()| {
                runtime
                    .object_table_mut()
                    .record_runtime_unregister_completed(&self.fence, entry)
            }));
        }
        cleanup_collector
            .into_result()
            .map_err(|error| ObjectCloseCleanupFailure::new(CleanupStep::UnregisterRuntime, error))
    }

    pub fn execute_outcome_with<E: ObjectCloseRuntimeExecutor>(
        self,
        executor: &mut E,
    ) -> ObjectCleanupStepOutcome {
        let kind = self.kind();
        let entries = self.entries.clone();
        let result = executor.execute_runtime_cleanup(self);
        ObjectCleanupStepOutcome::runtime(kind, entries, result)
    }
}

pub trait ObjectCloseRuntimeExecutor {
    fn execute_runtime_cleanup(
        &mut self,
        command: ObjectRuntimeCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure>;
}

pub trait ObjectArtifactCleanupExecutor {
    fn execute_callback_cleanup(
        &mut self,
        command: ObjectArtifactCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure>;

    fn execute_dvr_status_notifier_cleanup(
        &mut self,
        command: ObjectArtifactCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectCleanupExecutionKind {
    Artifact(ObjectArtifactCleanupKind),
    Domain(ObjectDomainCleanupKind),
    Runtime(ObjectRuntimeCleanupKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectCleanupObjectTarget {
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
}

impl ObjectCleanupObjectTarget {
    const fn new(
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Self {
        Self {
            object_kind,
            object_id,
            generation,
        }
    }

    pub const fn object_kind(&self) -> AidlObjectKind {
        self.object_kind
    }

    pub const fn object_id(&self) -> AidlObjectId {
        self.object_id
    }

    pub const fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }
}

#[derive(Clone, Debug)]
pub enum ObjectCleanupStepOutcome {
    Artifact {
        kind: ObjectArtifactCleanupKind,
        target: ObjectCleanupObjectTarget,
        result: Result<(), ObjectCloseCleanupFailure>,
    },
    Domain {
        kind: ObjectDomainCleanupKind,
        target: ObjectCleanupObjectTarget,
        result: Result<(), ObjectCloseCleanupFailure>,
    },
    Runtime {
        kind: ObjectRuntimeCleanupKind,
        cascade_entries: Vec<RuntimeObjectEntry>,
        result: Result<(), ObjectCloseCleanupFailure>,
    },
}

impl ObjectCleanupStepOutcome {
    fn artifact(
        kind: ObjectArtifactCleanupKind,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        result: Result<(), ObjectCloseCleanupFailure>,
    ) -> Self {
        Self::Artifact {
            kind,
            target: ObjectCleanupObjectTarget::new(object_kind, object_id, generation),
            result,
        }
    }

    fn runtime(
        kind: ObjectRuntimeCleanupKind,
        cascade_entries: Vec<RuntimeObjectEntry>,
        result: Result<(), ObjectCloseCleanupFailure>,
    ) -> Self {
        Self::Runtime {
            kind,
            cascade_entries,
            result,
        }
    }

    pub const fn execution_kind(&self) -> ObjectCleanupExecutionKind {
        match self {
            Self::Artifact { kind, .. } => ObjectCleanupExecutionKind::Artifact(*kind),
            Self::Domain { kind, .. } => ObjectCleanupExecutionKind::Domain(*kind),
            Self::Runtime { kind, .. } => ObjectCleanupExecutionKind::Runtime(*kind),
        }
    }

    pub fn object_target(&self) -> Option<ObjectCleanupObjectTarget> {
        match self {
            Self::Artifact { target, .. } | Self::Domain { target, .. } => Some(*target),
            Self::Runtime { .. } => None,
        }
    }

    pub fn object_kind(&self) -> Option<AidlObjectKind> {
        self.object_target().map(|target| target.object_kind())
    }

    pub fn object_id(&self) -> Option<AidlObjectId> {
        self.object_target().map(|target| target.object_id())
    }

    pub fn generation(&self) -> Option<AidlObjectGeneration> {
        self.object_target().map(|target| target.generation())
    }

    pub fn cascade_entries(&self) -> &[RuntimeObjectEntry] {
        match self {
            Self::Runtime {
                cascade_entries, ..
            } => cascade_entries,
            Self::Artifact { .. } | Self::Domain { .. } => &[],
        }
    }

    pub fn step(&self) -> CleanupStep {
        match self {
            Self::Artifact { kind, .. } => kind.step(),
            Self::Domain { .. } => CleanupStep::ReleaseBackend,
            Self::Runtime { .. } => CleanupStep::UnregisterRuntime,
        }
    }

    pub fn result(&self) -> Result<(), ObjectCloseCleanupFailure> {
        match self {
            Self::Artifact { result, .. }
            | Self::Domain { result, .. }
            | Self::Runtime { result, .. } => result.clone(),
        }
    }

    pub fn into_result(self) -> Result<(), ObjectCloseCleanupFailure> {
        match self {
            Self::Artifact { result, .. }
            | Self::Domain { result, .. }
            | Self::Runtime { result, .. } => result,
        }
    }
}

impl CleanupExecutionStepOutcome for ObjectCleanupStepOutcome {
    type Failure = ObjectCloseCleanupFailure;

    fn result(&self) -> Result<(), Self::Failure> {
        ObjectCleanupStepOutcome::result(self)
    }

    fn into_result(self) -> Result<(), Self::Failure> {
        ObjectCleanupStepOutcome::into_result(self)
    }
}

pub type ObjectCleanupExecutionReport =
    CleanupExecutionReport<ObjectCleanupStepOutcome, ObjectCloseCleanupFailure>;

/// DVR通知workerの回収権限がSupervisorへ移管済みで、他のcleanup工程と
/// 対象runtime登録解除が成功した場合だけ、局所的な回収待ちを許す。
/// 完全な物理cleanup成功ではなく、未完義務を保持した隔離の証拠である。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum DvrNotifierStopConfirmation {
    Unconfirmed,
    Confirmed,
}

#[cfg(any(test, feature = "aidl-service-test-support"))]
pub fn drop_leak_cleanup_supervised_targets(
    report: &ObjectCleanupExecutionReport,
) -> Option<Vec<(AidlObjectId, AidlObjectGeneration)>> {
    let targets = drop_leak_cleanup_waiting_targets(report)?;
    targets
        .iter()
        .all(|(_, confirmed)| *confirmed == DvrNotifierStopConfirmation::Confirmed)
        .then(|| targets.into_iter().map(|(key, _)| key).collect())
}

fn drop_leak_cleanup_waiting_targets(
    report: &ObjectCleanupExecutionReport,
) -> Option<
    Vec<(
        (AidlObjectId, AidlObjectGeneration),
        DvrNotifierStopConfirmation,
    )>,
> {
    let mut pending_owners = Vec::new();
    let mut unregistered = None;
    for outcome in report.outcomes() {
        match outcome {
            ObjectCleanupStepOutcome::Artifact {
                kind: ObjectArtifactCleanupKind::DvrStatusNotifier,
                target,
                result: Err(failure),
                ..
            } if matches!(
                failure.error(),
                HalError::Busy { .. }
                    | HalError::WorkerCleanupFailed {
                        kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing
                    }
            ) =>
            {
                pending_owners.push((
                    *target,
                    if matches!(failure.error(), HalError::Busy { .. }) {
                        DvrNotifierStopConfirmation::Unconfirmed
                    } else {
                        DvrNotifierStopConfirmation::Confirmed
                    },
                ));
            }
            ObjectCleanupStepOutcome::Runtime {
                kind: ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister,
                cascade_entries,
                result: Ok(()),
            } => {
                unregistered = Some(cascade_entries.as_slice());
            }
            other if other.result().is_err() => return None,
            _ => {}
        }
    }
    if pending_owners.is_empty()
        || !unregistered.is_some_and(|entries| {
            pending_owners.iter().all(|(target, _)| {
                entries.iter().any(|entry| {
                    entry.object_kind == target.object_kind()
                        && entry.object_id == target.object_id()
                        && entry.generation == target.generation()
                })
            })
        })
    {
        return None;
    }
    let mut targets = pending_owners
        .into_iter()
        .map(|(target, confirmed)| ((target.object_id(), target.generation()), confirmed))
        .collect::<Vec<_>>();
    targets.sort_unstable();
    targets.dedup_by_key(|(key, _)| *key);
    Some(targets)
}

/// 元の真偽判定を確認する単体テスト専用の入口。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectCleanupDiagnosticKind {
    Close,
    DropLeakTerminalization,
}

#[derive(Clone, Debug)]
pub struct ObjectCleanupDiagnosticRecord {
    kind: ObjectCleanupDiagnosticKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    report: ObjectCleanupExecutionReport,
    public_error: Option<HalError>,
}

pub type ObjectCleanupDiagnosticSnapshot =
    CleanupExecutionDiagnosticSnapshot<ObjectCleanupDiagnosticRecord>;
pub type SharedObjectCleanupDiagnostics = SharedCleanupDiagnostics<ObjectCleanupDiagnosticRecord>;

impl ObjectCleanupDiagnosticRecord {
    pub fn close(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        report: ObjectCleanupExecutionReport,
        public_error: Option<HalError>,
    ) -> Self {
        Self {
            kind: ObjectCleanupDiagnosticKind::Close,
            object_id,
            generation,
            report,
            public_error,
        }
    }

    pub fn drop_leak_terminalization(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        report: ObjectCleanupExecutionReport,
        public_error: Option<HalError>,
    ) -> Self {
        Self {
            kind: ObjectCleanupDiagnosticKind::DropLeakTerminalization,
            object_id,
            generation,
            report,
            public_error,
        }
    }

    pub fn kind(&self) -> ObjectCleanupDiagnosticKind {
        self.kind
    }

    pub fn object_id(&self) -> AidlObjectId {
        self.object_id
    }

    pub fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }

    pub fn report(&self) -> &ObjectCleanupExecutionReport {
        &self.report
    }

    pub fn public_error(&self) -> Option<&HalError> {
        self.public_error.as_ref()
    }
}

#[must_use = "dropping this value leaves the cleanup obligation pending and reissuable"]
#[derive(Debug, Eq, PartialEq)]
pub struct CloseCleanupAuthority {
    owner: ObjectDomainCleanupIdentity,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    key: CloseCleanupAuthorityKey,
}

/// 通知workerをSupervisorへ移管した後も、完了義務は既存ObjectCloseTxnが保持する。
/// 別の所有台帳は設けない。
#[derive(Debug, Eq, PartialEq)]
enum CleanupObligationProgress {
    Pending,
    Executing(u64),
    AwaitingReport(BTreeMap<(AidlObjectId, AidlObjectGeneration), bool>),
    // 隔離報告受理後の停止確認と実join待ちを同じ対象集合に保持する。
    AwaitingJoins(BTreeMap<(AidlObjectId, AidlObjectGeneration), DvrNotifierStopConfirmation>),
}

// 隔離義務の既存進行から導出する読取り専用分類。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QuarantineCleanupStatus {
    AwaitingReport,
    AwaitingStopConfirmation,
    Supervised,
}

#[derive(Debug, Eq, PartialEq)]
struct CloseCleanupObligation {
    generation: AidlObjectGeneration,
    obligation_id: u64,
    recovery_requested_at: Option<Instant>,
    lnb_domain_close_completed: bool,
    completed_runtime_unregistrations: BTreeSet<(AidlObjectId, AidlObjectGeneration)>,
    progress: CleanupObligationProgress,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CloseCleanupAuthorityKey {
    pub(crate) obligation_id: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CloseCleanupAttemptKey {
    pub(crate) obligation_id: u64,
    pub(crate) attempt_id: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseCleanupAttemptOutcome {
    Complete,
    Pending { step: CleanupStep },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ObjectCloseTxnStateError {
    InvalidAuthority,
    IdentifierExhausted,
}

#[derive(Debug, Eq, PartialEq)]
struct CloseCleanupAttemptIdentity {
    owner: ObjectDomainCleanupIdentity,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    key: CloseCleanupAttemptKey,
}

#[must_use = "a started cleanup attempt must be finished against its generation fence"]
#[derive(Debug)]
pub struct CloseCleanupAttemptCompletion {
    identity: CloseCleanupAttemptIdentity,
    cleanup_result: Result<(), ObjectCloseCleanupFailure>,
}

/// 所有先の取り違えでは、物理操作結果と一回限りの完了票を返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{finish_object_close_use_case, CloseCleanupAttemptCompletion, TunerServiceRuntime};
/// fn discard(runtime: &mut TunerServiceRuntime, completion: CloseCleanupAttemptCompletion) {
///     finish_object_close_use_case(runtime, completion).unwrap_err();
/// }
/// ```
#[must_use = "wrong-owner completion returns its original receipt"]
#[derive(Debug)]
pub enum ObjectCleanupFinishError<T> {
    WrongOwner { error: HalError, completion: T },
    Failed(HalError),
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(CloseCleanupAttemptCompletion: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(CloseCleanupAuthority: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectArtifactCleanupCommand: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectRuntimeCleanupCommand: Clone, Copy);
#[cfg(test)]
const _: fn(
    ObjectRuntimeCleanupCommand,
    &mut TunerServiceRuntime,
) -> Result<(), ObjectCloseCleanupFailure> = ObjectRuntimeCleanupCommand::execute;

#[must_use = "the cleanup attempt owns the only authority to perform these side effects"]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectCloseCleanupAttempt {
    completion: CloseCleanupAttemptIdentity,
    cascade_entries: Vec<RuntimeObjectEntry>,
    artifact_cleanup_commands: Vec<ObjectArtifactCleanupTarget>,
    domain_cleanup_command: Option<ObjectDomainCleanupCommand>,
}

#[must_use = "begin_cleanup_attempt must be called immediately before external cleanup"]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectCloseUseCasePlan {
    authority: CloseCleanupAuthority,
    cascade_entries: Vec<RuntimeObjectEntry>,
}

impl ObjectCloseUseCasePlan {
    pub fn begin_cleanup_attempt(
        self,
        runtime: &mut TunerServiceRuntime,
    ) -> Result<ObjectCloseCleanupAttempt, HalError> {
        let Self {
            authority,
            cascade_entries,
        } = self;
        if &authority.owner != runtime.object_table().domain_cleanup_identity() {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "object close authority belongs to another object table",
            ));
        }
        // 発行後に独立した子のcleanupが完了した場合、古いcascadeで副作用を
        // 再実行しない。既存のretry入口で現在の対象から計画を再作成する。
        let current =
            object_close_cascade_entries(runtime, authority.object_id, authority.generation)?;
        if !current
            .iter()
            .map(|entry| (entry.object_id, entry.generation))
            .eq(cascade_entries
                .iter()
                .map(|entry| (entry.object_id, entry.generation)))
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "object close cascade changed before cleanup attempt",
            ));
        }
        let target = current
            .iter()
            .find(|entry| {
                entry.object_id == authority.object_id && entry.generation == authority.generation
            })
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "object close target missing",
                )
            })?;
        let root_kind = target.object_kind;
        let artifact_cleanup_commands =
            artifact_cleanup_commands_for_close_plan(runtime, target, &current);
        let key = runtime
            .object_table_mut()
            .begin_close_cleanup_attempt(authority.object_id, authority.generation, authority.key)
            .map_err(object_table_error_to_hal)?;
        let domain_cleanup_command = if root_kind == AidlObjectKind::Lnb
            && runtime
                .object_table()
                .lnb_domain_close_completed(authority.object_id, authority.generation)
        {
            None
        } else {
            ObjectDomainCleanupCommand::for_root(
                ObjectCleanupExecutionFence::new(
                    runtime.object_table(),
                    authority.object_id,
                    authority.generation,
                    Some(key),
                ),
                root_kind,
            )
        };
        Ok(ObjectCloseCleanupAttempt {
            completion: CloseCleanupAttemptIdentity {
                owner: authority.owner,
                object_id: authority.object_id,
                generation: authority.generation,
                key,
            },
            cascade_entries,
            artifact_cleanup_commands,
            domain_cleanup_command,
        })
    }
}

impl ObjectCloseCleanupAttempt {
    pub fn execute_cleanup_report_with_executor<R, D, A>(
        self,
        runtime_executor: &mut R,
        domain_executor: &mut D,
        artifact_executor: &mut A,
    ) -> (CloseCleanupAttemptCompletion, ObjectCleanupExecutionReport)
    where
        R: ObjectCloseRuntimeExecutor,
        D: ObjectDomainCleanupExecutor,
        A: ObjectArtifactCleanupExecutor,
    {
        let Self {
            completion,
            cascade_entries,
            artifact_cleanup_commands,
            domain_cleanup_command,
        } = self;
        let fence = ObjectCleanupExecutionFence {
            owner: completion.owner.clone(),
            object_id: completion.object_id,
            generation: completion.generation,
            close_attempt: Some(completion.key),
        };
        let mut report = ObjectCleanupExecutionReport::new();
        // 通常close計画ではowner callbackは高々1件で先頭に生成する。
        let mut artifact_cleanup_commands = artifact_cleanup_commands.into_iter().peekable();
        if let Some(command) = artifact_cleanup_commands
            .next_if(|target| target.kind == ObjectArtifactCleanupKind::OwnerCallbackRegistration)
        {
            report.push(
                ObjectArtifactCleanupCommand::new(command, fence.clone())
                    .execute_outcome_with(artifact_executor),
            );
        }
        if let Some(command) = domain_cleanup_command {
            report.push(command.execute_with(domain_executor));
        }
        for command in artifact_cleanup_commands {
            report.push(
                ObjectArtifactCleanupCommand::new(command, fence.clone())
                    .execute_outcome_with(artifact_executor),
            );
        }
        report.push(
            ObjectRuntimeCleanupCommand::new(cascade_entries, fence)
                .execute_outcome_with(runtime_executor),
        );
        (
            CloseCleanupAttemptCompletion {
                identity: completion,
                cleanup_result: report.first_error().map_or(Ok(()), Err),
            },
            report,
        )
    }
}

/// 既存回収の所有下なら追加実行は不要。新規planは実行・報告で完了させる。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{quarantine_object_drop_leak_use_case, TunerServiceRuntime};
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &mut TunerServiceRuntime, id: AidlObjectId, generation: AidlObjectGeneration) {
///     quarantine_object_drop_leak_use_case(runtime, id, generation).unwrap();
/// }
/// ```
#[must_use = "a prepared quarantine must be executed and reported"]
#[derive(Debug, Eq, PartialEq)]
pub enum ObjectDropLeakQuarantineStart {
    ExistingCleanup,
    Prepared(ObjectDropLeakQuarantinePlan),
}

#[cfg(test)]
impl ObjectDropLeakQuarantineStart {
    #[track_caller]
    pub(crate) fn expect_prepared(self) -> ObjectDropLeakQuarantinePlan {
        match self {
            Self::Prepared(plan) => plan,
            Self::ExistingCleanup => panic!("quarantine plan was not prepared"),
        }
    }
}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectDropLeakQuarantinePlan {
    owner: ObjectDomainCleanupIdentity,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    cascade_entries: Vec<RuntimeObjectEntry>,
    artifact_cleanup_commands: Vec<ObjectArtifactCleanupCommand>,
    domain_cleanup_command: Option<ObjectDomainCleanupCommand>,
}

#[must_use]
#[derive(Debug)]
pub struct QuarantineCleanupReport {
    owner: ObjectDomainCleanupIdentity,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    report: ObjectCleanupExecutionReport,
}

impl QuarantineCleanupReport {
    pub fn report(&self) -> &ObjectCleanupExecutionReport {
        &self.report
    }

    /// 報告確定時の回収完了票も反映した同じ実行報告を診断に渡す。
    /// report受領後も停止確認またはSupervisorのjoin待ちが残る場合だけtrueを返す。
    pub fn finish(
        mut self,
        runtime: &mut TunerServiceRuntime,
    ) -> (
        Result<bool, ObjectCleanupFinishError<Self>>,
        ObjectCleanupExecutionReport,
    ) {
        if &self.owner != runtime.object_table().domain_cleanup_identity() {
            let report = self.report.clone();
            return (
                Err(ObjectCleanupFinishError::WrongOwner {
                    error: HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "drop-leak report belongs to another object table",
                    ),
                    completion: self,
                }),
                report,
            );
        }
        // 停止前のPendingから報告確定までの間に受理された実join票を、
        // 既存の報告確定lockで確認する。未確認の競合を移管済みとは扱わない。
        for outcome in self.report.outcomes_mut() {
            let ObjectCleanupStepOutcome::Artifact {
                kind: ObjectArtifactCleanupKind::DvrStatusNotifier,
                target,
                result: result @ Err(_),
            } = outcome
            else {
                continue;
            };
            if !matches!(result.as_ref(), Err(failure) if matches!(failure.error(), HalError::Busy { .. } | HalError::WorkerCleanupFailed { kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing }))
            {
                continue;
            }
            match runtime
                .object_table()
                .dvr_notifier_cleanup_release(target.object_id(), target.generation())
            {
                Ok(crate::WorkerReaperRelease::Released(Some(_))) => *result = Ok(()),
                Ok(crate::WorkerReaperRelease::Released(None)) => {
                    *result = Err(ObjectCloseCleanupFailure::new(
                        ObjectArtifactCleanupKind::DvrStatusNotifier.step(),
                        HalError::internal(
                            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                            "未完DVR通知workerの登録が回収完了票なしで消失しました",
                        ),
                    ));
                }
                Err(error) => {
                    *result = Err(ObjectCloseCleanupFailure::new(
                        ObjectArtifactCleanupKind::DvrStatusNotifier.step(),
                        error,
                    ))
                }
                // 完了票のない状態は正常完了に読み替えない。
                _ => {}
            }
        }
        let pending = drop_leak_cleanup_waiting_targets(&self.report);
        let result = if pending.is_none() {
            self.report
                .first_error()
                .map_or(Ok(()), |failure| Err(failure.into_error()))
        } else {
            Ok(())
        }
        .and_then(|()| {
            runtime
                .object_table_mut()
                .finish_quarantined_cleanup_report(
                    self.object_id,
                    self.generation,
                    pending.as_deref().unwrap_or(&[]),
                )
                .map(|completed| !completed)
                .map_err(object_table_error_to_hal)
        });
        // 物理操作の部分成功を安全に巻き戻せない。現世代の一回実行権限を
        // 消費した報告が失敗した場合は、未完義務を残したまま既存の再起動へ渡す。
        if result.is_err()
            && runtime
                .object_table()
                .quarantine_cleanup_status(self.object_id, self.generation)
                == Some(QuarantineCleanupStatus::AwaitingReport)
        {
            runtime.mark_service_critical();
        }
        (
            result.map_err(ObjectCleanupFinishError::Failed),
            self.report,
        )
    }
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectCloseUseCasePlan: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectCloseCleanupAttempt: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectDropLeakQuarantinePlan: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectDropLeakQuarantineStart: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(QuarantineCleanupReport: Clone, Copy);
#[cfg(test)]
const _: fn(
    QuarantineCleanupReport,
    &mut TunerServiceRuntime,
) -> (
    Result<bool, ObjectCleanupFinishError<QuarantineCleanupReport>>,
    ObjectCleanupExecutionReport,
) = QuarantineCleanupReport::finish;

impl ObjectDropLeakQuarantinePlan {
    #[cfg(test)]
    pub(crate) fn execute_frontend_domain_for_test(
        self,
        runtime: crate::SharedFrontendRuntime,
    ) -> Result<(), HalError> {
        let command = self
            .domain_cleanup_command
            .expect("frontend cleanup command");
        crate::FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
            runtime,
            command,
            maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
        )?
        .cleanup_result
    }

    pub fn execute_terminalization_report_with_executor<R, D, A>(
        self,
        runtime_executor: &mut R,
        domain_executor: &mut D,
        artifact_executor: &mut A,
    ) -> QuarantineCleanupReport
    where
        R: ObjectCloseRuntimeExecutor,
        D: ObjectDomainCleanupExecutor,
        A: ObjectArtifactCleanupExecutor,
    {
        let Self {
            owner,
            object_id,
            generation,
            cascade_entries,
            artifact_cleanup_commands,
            domain_cleanup_command,
        } = self;
        let mut report = ObjectCleanupExecutionReport::new();
        if let Some(command) = domain_cleanup_command {
            report.push(command.execute_with(domain_executor));
        }
        for command in artifact_cleanup_commands {
            report.push(command.execute_outcome_with(artifact_executor));
        }
        report.push(
            ObjectRuntimeCleanupCommand::new(
                cascade_entries,
                ObjectCleanupExecutionFence {
                    owner: owner.clone(),
                    object_id,
                    generation,
                    close_attempt: None,
                },
            )
            .execute_outcome_with(runtime_executor),
        );
        QuarantineCleanupReport {
            owner,
            object_id,
            generation,
            report,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ObjectCloseCleanupFailure {
    step: CleanupStep,
    error: HalError,
}

impl ObjectCloseCleanupFailure {
    pub fn new(step: CleanupStep, error: HalError) -> Self {
        Self { step, error }
    }

    pub fn step(&self) -> CleanupStep {
        self.step
    }

    pub fn error(&self) -> &HalError {
        &self.error
    }

    pub fn into_error(self) -> HalError {
        self.error
    }
}

fn entry_requires_public_runtime_unregister(entry: &RuntimeObjectEntry) -> bool {
    matches!(
        entry.object_kind,
        AidlObjectKind::Demux
            | AidlObjectKind::Filter
            | AidlObjectKind::Dvr
            | AidlObjectKind::Descrambler
    )
}

fn callback_registration_api_for_close_parts(object_kind: AidlObjectKind) -> Option<AidlApi> {
    match object_kind {
        AidlObjectKind::Frontend => Some(AidlApi::FrontendSetCallback),
        AidlObjectKind::Filter => Some(AidlApi::DemuxOpenFilter),
        AidlObjectKind::Dvr => Some(AidlApi::DemuxOpenDvr),
        AidlObjectKind::Lnb => Some(AidlApi::LnbSetCallback),
        _ => None,
    }
}

fn callback_registration_api_for_close_entry(entry: &RuntimeObjectEntry) -> Option<AidlApi> {
    callback_registration_api_for_close_parts(entry.object_kind)
}

fn entry_has_callback_registration(
    runtime: &TunerServiceRuntime,
    entry: &RuntimeObjectEntry,
) -> bool {
    callback_registration_api_for_close_entry(entry).is_some_and(|api| {
        runtime.has_callback_registration(entry.object_kind, entry.object_id, entry.generation, api)
    })
}

fn callback_cleanup_failure_message_for_kind(kind: ObjectArtifactCleanupKind) -> &'static str {
    match kind {
        ObjectArtifactCleanupKind::OwnerCallbackRegistration => {
            "callback store cleanup failed during owner callback cleanup"
        }
        ObjectArtifactCleanupKind::DescendantCallbackRegistration => {
            "callback store cleanup failed during descendant callback cleanup"
        }
        ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration => {
            "callback store cleanup failed during LNB owner-loss cleanup"
        }
        ObjectArtifactCleanupKind::DvrStatusNotifier => {
            "DVR status notifier cleanup failed during object cleanup"
        }
    }
}

fn owner_callback_cleanup_command_for_parts(
    kind: ObjectArtifactCleanupKind,
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Option<OwnerCallbackCleanupArtifactCommand> {
    match kind {
        ObjectArtifactCleanupKind::OwnerCallbackRegistration
        | ObjectArtifactCleanupKind::DescendantCallbackRegistration
        | ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration => {
            Some(OwnerCallbackCleanupArtifactCommand::new(
                object_kind,
                object_id,
                generation,
                callback_registration_api_for_close_parts(object_kind),
                callback_cleanup_failure_message_for_kind(kind),
            ))
        }
        ObjectArtifactCleanupKind::DvrStatusNotifier => None,
    }
}

fn artifact_cleanup_commands_for_close_plan(
    runtime: &TunerServiceRuntime,
    target: &RuntimeObjectEntry,
    entries: &[RuntimeObjectEntry],
) -> Vec<ObjectArtifactCleanupTarget> {
    // 通常closeのowner callbackは登録済みなら先頭の1件とし、後続に子孫とDVRの回収を並べる。
    let mut commands = Vec::new();
    if entry_has_callback_registration(runtime, target) {
        commands.push(ObjectArtifactCleanupTarget::new(
            ObjectArtifactCleanupKind::OwnerCallbackRegistration,
            target,
        ));
    }

    for entry in entries {
        let is_root = entry.object_id == target.object_id && entry.generation == target.generation;
        if !is_root && entry_has_callback_registration(runtime, entry) {
            let cleanup_kind = if target.object_kind == AidlObjectKind::Frontend
                && entry.object_kind == AidlObjectKind::Lnb
            {
                ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration
            } else {
                ObjectArtifactCleanupKind::DescendantCallbackRegistration
            };
            commands.push(ObjectArtifactCleanupTarget::new(cleanup_kind, entry));
        }
        if entry.object_kind == AidlObjectKind::Dvr {
            commands.push(ObjectArtifactCleanupTarget::new(
                ObjectArtifactCleanupKind::DvrStatusNotifier,
                entry,
            ));
        }
    }
    commands
}

#[derive(Debug)]
enum DvrNotifierRegistration {
    Pending(Weak<()>),
    // 現行objectの受理済み完了票だけを保持し、次の起動または回収確定で置換する。
    JoinedAt(Instant),
    JoinFailed(HalError),
}

/// close時のcleanup責務と試行境界を永続的に保持する正本owner。
/// `RuntimeObjectTable`がprivate sub-ownerとして保持し、責務の変更はすべてこの入口へ委譲する。
#[derive(Debug)]
pub struct ObjectCloseTxn {
    obligations: BTreeMap<AidlObjectId, CloseCleanupObligation>,
    // workerの生存状態はSupervisorが保持する。ここでは同一性とjoin失敗結果を保持する。
    dvr_notifier_registrations: BTreeMap<AidlObjectId, DvrNotifierRegistration>,
    next_obligation_id: u64,
    next_attempt_id: u64,
}

impl ObjectCloseTxn {
    pub(crate) fn new() -> Self {
        Self {
            obligations: BTreeMap::new(),
            dvr_notifier_registrations: BTreeMap::new(),
            next_obligation_id: 0,
            next_attempt_id: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.obligations.clear();
        self.dvr_notifier_registrations.clear();
        self.next_obligation_id = 0;
        self.next_attempt_id = 0;
    }

    pub(crate) fn clear_obligation(&mut self, object_id: AidlObjectId) {
        self.obligations.remove(&object_id);
        self.clear_dvr_notifier_registration(object_id);
    }

    /// 親の実行権限が確定し、子の未実行義務が同じcascadeへ移管された場合だけ呼ぶ。
    pub(crate) fn adopt_cleanup_obligation(
        &mut self,
        parent_id: AidlObjectId,
        child_id: AidlObjectId,
    ) {
        if let Some(child) = self.obligations.remove(&child_id) {
            if let Some(requested_at) = child.recovery_requested_at {
                if let Some(parent) = self.obligations.get_mut(&parent_id) {
                    let oldest = parent
                        .recovery_requested_at
                        .map_or(requested_at, |current| current.min(requested_at));
                    parent.recovery_requested_at = Some(oldest);
                }
            }
        }
    }

    pub(crate) fn clear_dvr_notifier_registration(&mut self, object_id: AidlObjectId) {
        self.dvr_notifier_registrations.remove(&object_id);
    }

    #[cfg(test)]
    pub(crate) fn dvr_notifier_registration_count(&self) -> usize {
        self.dvr_notifier_registrations.len()
    }

    pub(crate) fn register_dvr_notifier(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<DvrNotifierStart, HalError> {
        if self
            .dvr_notifier_registrations
            .get(&object_id)
            .is_some_and(|entry| !matches!(entry, DvrNotifierRegistration::JoinedAt(_)))
        {
            return Err(HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "同一DVR ownerの通知workerが既に登録されています",
            ));
        }
        let identity = Arc::new(());
        self.dvr_notifier_registrations.insert(
            object_id,
            DvrNotifierRegistration::Pending(Arc::downgrade(&identity)),
        );
        Ok(DvrNotifierStart {
            object_id,
            generation,
            identity,
        })
    }

    pub(crate) fn matches_dvr_notifier(&self, registration: &DvrNotifierStart) -> bool {
        self.matches_dvr_notifier_identity(
            registration.object_id,
            &Arc::downgrade(&registration.identity),
        )
    }

    fn matches_dvr_notifier_identity(
        &self,
        object_id: AidlObjectId,
        expected: &std::sync::Weak<()>,
    ) -> bool {
        self.dvr_notifier_registrations
            .get(&object_id)
            .is_some_and(|entry| {
                matches!(entry, DvrNotifierRegistration::Pending(identity)
                if identity.ptr_eq(expected))
            })
    }

    pub(crate) fn matches_dvr_notifier_stop_identity(
        &self,
        evidence: &DvrNotifierStopIdentity,
    ) -> bool {
        self.matches_dvr_notifier_identity(evidence.key.0, &evidence.identity)
    }

    pub(crate) fn dvr_notifier_cleanup_release(
        &self,
        object_id: AidlObjectId,
    ) -> Result<crate::WorkerReaperRelease, HalError> {
        use crate::WorkerReaperRelease;
        match self.dvr_notifier_registrations.get(&object_id) {
            None => Ok(WorkerReaperRelease::Released(None)),
            Some(DvrNotifierRegistration::JoinedAt(at)) => {
                Ok(WorkerReaperRelease::Released(Some(*at)))
            }
            Some(DvrNotifierRegistration::Pending(identity)) if identity.upgrade().is_some() => {
                Ok(WorkerReaperRelease::Pending)
            }
            Some(DvrNotifierRegistration::Pending(_)) => Err(HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::WorkerPanicOrJoinFailure,
                "DVR通知workerの回収完了票を受理できませんでした",
            )),
            Some(DvrNotifierRegistration::JoinFailed(error)) => Err(error.clone()),
        }
    }

    pub(crate) fn record_dvr_notifier_released(&mut self, registration: &DvrNotifierStart) {
        if self.matches_dvr_notifier(registration) {
            self.dvr_notifier_registrations.insert(
                registration.object_id,
                DvrNotifierRegistration::JoinedAt(Instant::now()),
            );
        }
    }

    pub(crate) fn record_dvr_notifier_join_failure(
        &mut self,
        registration: &DvrNotifierStart,
        error: HalError,
    ) {
        if !self.matches_dvr_notifier(registration) {
            return;
        }
        self.dvr_notifier_registrations.insert(
            registration.object_id,
            DvrNotifierRegistration::JoinFailed(error),
        );
        // 実joinの失敗票も回収ownerが試行した証拠であるが、回収完了ではない。
        // 報告受理済みなら従来の局所隔離を維持し、未確認の停止だけを確定する。
        let key = registration.key();
        for obligation in self.obligations.values_mut() {
            if let CleanupObligationProgress::AwaitingJoins(targets) = &mut obligation.progress {
                if let Some(confirmed) = targets.get_mut(&key) {
                    *confirmed = DvrNotifierStopConfirmation::Confirmed;
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn exhaust_cleanup_ids_for_test(&mut self) {
        self.next_obligation_id = u64::MAX;
    }

    pub(crate) fn request_recovery(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        requested_at: Instant,
    ) -> bool {
        let Some(obligation) = self.obligations.get_mut(&object_id) else {
            return false;
        };
        if obligation.generation != generation {
            return false;
        }
        obligation.recovery_requested_at.get_or_insert(requested_at);
        true
    }

    pub(crate) fn finish_recovery_admission(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) {
        if let Some(obligation) = self.obligations.get_mut(&object_id) {
            if obligation.generation == generation {
                obligation.recovery_requested_at = None;
            }
        }
    }

    pub(crate) fn recovery_requests(
        &self,
    ) -> impl Iterator<Item = (AidlObjectId, AidlObjectGeneration, Instant)> + '_ {
        self.obligations.iter().filter_map(|(id, obligation)| {
            Some((
                *id,
                obligation.generation,
                obligation.recovery_requested_at?,
            ))
        })
    }

    /// 回収義務の正本だけを列挙する。閉じた子オブジェクト全体の再探索は不要。
    pub(crate) fn outstanding_obligation_keys(
        &self,
    ) -> impl Iterator<Item = (AidlObjectId, AidlObjectGeneration)> + '_ {
        self.obligations
            .iter()
            .map(|(id, obligation)| (*id, obligation.generation))
    }

    pub(crate) fn has_outstanding_obligation(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> bool {
        self.obligations
            .get(&object_id)
            .is_some_and(|obligation| obligation.generation == generation)
    }

    /// Noneは隔離義務なし。既存義務の状態から隔離の進行を導出する。
    pub(crate) fn quarantine_cleanup_status(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Option<QuarantineCleanupStatus> {
        let obligation = self.obligations.get(&object_id)?;
        if obligation.generation != generation {
            return None;
        }
        match &obligation.progress {
            CleanupObligationProgress::AwaitingReport(_) => {
                Some(QuarantineCleanupStatus::AwaitingReport)
            }
            CleanupObligationProgress::AwaitingJoins(targets) => Some(
                if targets
                    .values()
                    .all(|confirmed| *confirmed == DvrNotifierStopConfirmation::Confirmed)
                {
                    QuarantineCleanupStatus::Supervised
                } else {
                    QuarantineCleanupStatus::AwaitingStopConfirmation
                },
            ),
            CleanupObligationProgress::Pending | CleanupObligationProgress::Executing(_) => None,
        }
    }

    pub(crate) fn quarantine_unconfirmed_notifiers(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Vec<(AidlObjectId, AidlObjectGeneration)> {
        let Some(obligation) = self
            .obligations
            .get(&object_id)
            .filter(|obligation| obligation.generation == generation)
        else {
            return Vec::new();
        };
        match &obligation.progress {
            CleanupObligationProgress::AwaitingJoins(targets) => targets
                .iter()
                .filter_map(|(key, confirmed)| {
                    (*confirmed == DvrNotifierStopConfirmation::Unconfirmed).then_some(*key)
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn quarantine_notifier_needs_confirmation(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        notifier: (AidlObjectId, AidlObjectGeneration),
    ) -> bool {
        self.obligations.get(&object_id).is_some_and(|obligation| {
            obligation.generation == generation && matches!(&obligation.progress,
                CleanupObligationProgress::AwaitingJoins(targets) if targets.get(&notifier) == Some(&DvrNotifierStopConfirmation::Unconfirmed))
        })
    }

    pub(crate) fn confirm_quarantine_notifier_stop(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        notifier: (AidlObjectId, AidlObjectGeneration),
    ) {
        let Some(obligation) = self
            .obligations
            .get_mut(&object_id)
            .filter(|obligation| obligation.generation == generation)
        else {
            return;
        };
        if let CleanupObligationProgress::AwaitingJoins(targets) = &mut obligation.progress {
            if let Some(confirmed) = targets.get_mut(&notifier) {
                *confirmed = DvrNotifierStopConfirmation::Confirmed;
            }
        }
    }

    pub(crate) fn begin_quarantined_cleanup(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        notifier_candidates: impl IntoIterator<Item = (AidlObjectId, AidlObjectGeneration)>,
    ) -> Result<(), ObjectCloseTxnStateError> {
        // 物理cleanupより前に正本へ義務を登録する。
        // 通知workerの回収がreportより先に終了しても完了通知を失わない。
        let obligation = self.pending_obligation(object_id, generation)?;
        obligation.progress = CleanupObligationProgress::AwaitingReport(
            notifier_candidates
                .into_iter()
                .map(|key| (key, false))
                .collect(),
        );
        Ok(())
    }

    /// 停止受付未確認・Supervisor移管済み通知worker以外の物理cleanupが成功した場合だけ呼ぶ。
    /// 全通知workerの回収終了後に限り完了を返す。
    pub(crate) fn accept_quarantine_cleanup_report(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        pending: &[(
            (AidlObjectId, AidlObjectGeneration),
            DvrNotifierStopConfirmation,
        )],
    ) -> Result<bool, ObjectCloseTxnStateError> {
        let obligation = self
            .obligations
            .get_mut(&object_id)
            .ok_or(ObjectCloseTxnStateError::InvalidAuthority)?;
        if obligation.generation != generation {
            return Err(ObjectCloseTxnStateError::InvalidAuthority);
        }
        let CleanupObligationProgress::AwaitingReport(candidates) = &obligation.progress else {
            return Err(ObjectCloseTxnStateError::InvalidAuthority);
        };
        let mut outstanding = BTreeMap::new();
        for (key, confirmed) in pending {
            let joined = candidates
                .get(key)
                .ok_or(ObjectCloseTxnStateError::InvalidAuthority)?;
            if !*joined {
                outstanding.insert(*key, *confirmed);
            }
        }
        let finished = outstanding.is_empty();
        if finished {
            self.obligations.remove(&object_id);
        } else {
            if outstanding
                .values()
                .any(|confirmed| *confirmed == DvrNotifierStopConfirmation::Unconfirmed)
            {
                obligation
                    .recovery_requested_at
                    .get_or_insert(Instant::now());
            }
            obligation.progress = CleanupObligationProgress::AwaitingJoins(outstanding);
        }
        Ok(finished)
    }

    /// join通知で未完義務が消えるownerを、破壊的変更の前に列挙する。
    /// ObjectTableはこの集合の全lifecycleを検証してから通知をcommitする。
    pub(crate) fn quarantine_roots_completing_on_join(
        &self,
        notifier: (AidlObjectId, AidlObjectGeneration),
    ) -> Vec<(AidlObjectId, AidlObjectGeneration)> {
        self.obligations
            .iter()
            .filter_map(|(object_id, obligation)| {
                let CleanupObligationProgress::AwaitingJoins(pending) = &obligation.progress else {
                    return None;
                };
                (pending.len() == 1 && pending.contains_key(&notifier))
                    .then_some((*object_id, obligation.generation))
            })
            .collect()
    }

    /// WorkerRuntimeSupervisorが対象workerをjoinした後だけ通知する。
    /// 同じ世代への重複通知から新たなcleanup義務を生成しない。
    pub(crate) fn notifier_joined(
        &mut self,
        notifier: (AidlObjectId, AidlObjectGeneration),
    ) -> Vec<(AidlObjectId, AidlObjectGeneration)> {
        let mut finished = Vec::new();
        for (object_id, obligation) in &mut self.obligations {
            match &mut obligation.progress {
                CleanupObligationProgress::AwaitingReport(candidates) => {
                    if let Some(joined) = candidates.get_mut(&notifier) {
                        *joined = true;
                    }
                }
                CleanupObligationProgress::AwaitingJoins(pending) => {
                    if pending.remove(&notifier).is_some() && pending.is_empty() {
                        finished.push((*object_id, obligation.generation));
                    }
                }
                CleanupObligationProgress::Pending | CleanupObligationProgress::Executing(_) => {}
            }
        }
        for (object_id, _) in &finished {
            self.obligations.remove(object_id);
        }
        finished
    }

    pub(crate) fn issue_cleanup_authority(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<CloseCleanupAuthorityKey, ObjectCloseTxnStateError> {
        self.pending_obligation(object_id, generation)
            .map(|obligation| CloseCleanupAuthorityKey {
                obligation_id: obligation.obligation_id,
            })
    }

    // 通常close/隔離とも実行中ではない同じ義務だけに権限を発行する。
    fn pending_obligation(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<&mut CloseCleanupObligation, ObjectCloseTxnStateError> {
        match self.obligations.entry(object_id) {
            Entry::Occupied(entry) => {
                let obligation = entry.into_mut();
                if obligation.generation != generation
                    || obligation.progress != CleanupObligationProgress::Pending
                {
                    return Err(ObjectCloseTxnStateError::InvalidAuthority);
                }
                Ok(obligation)
            }
            Entry::Vacant(entry) => {
                let obligation_id = self
                    .next_obligation_id
                    .checked_add(1)
                    .filter(|id| *id != 0)
                    .ok_or(ObjectCloseTxnStateError::IdentifierExhausted)?;
                self.next_obligation_id = obligation_id;
                Ok(entry.insert(CloseCleanupObligation {
                    generation,
                    obligation_id,
                    recovery_requested_at: None,
                    lnb_domain_close_completed: false,
                    completed_runtime_unregistrations: BTreeSet::new(),
                    progress: CleanupObligationProgress::Pending,
                }))
            }
        }
    }

    pub(crate) fn begin_cleanup_attempt(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        authority: CloseCleanupAuthorityKey,
    ) -> Result<CloseCleanupAttemptKey, ObjectCloseTxnStateError> {
        let obligation = self
            .obligations
            .get_mut(&object_id)
            .ok_or(ObjectCloseTxnStateError::InvalidAuthority)?;
        if obligation.generation != generation
            || obligation.obligation_id != authority.obligation_id
            || obligation.progress != CleanupObligationProgress::Pending
        {
            return Err(ObjectCloseTxnStateError::InvalidAuthority);
        }
        let attempt_id = self
            .next_attempt_id
            .checked_add(1)
            .filter(|id| *id != 0)
            .ok_or(ObjectCloseTxnStateError::IdentifierExhausted)?;
        self.next_attempt_id = attempt_id;
        obligation.progress = CleanupObligationProgress::Executing(attempt_id);
        Ok(CloseCleanupAttemptKey {
            obligation_id: authority.obligation_id,
            attempt_id,
        })
    }

    /// 現在進行中の物理cleanup実行権限を読み取る。世代を跨いだ一致は許可しない。
    pub(crate) fn has_active_cleanup_attempt(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> bool {
        self.obligations.get(&object_id).is_some_and(|obligation| {
            obligation.generation == generation
                && matches!(obligation.progress, CleanupObligationProgress::Executing(_))
        })
    }

    pub(crate) fn attempt_is_current(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        attempt: CloseCleanupAttemptKey,
    ) -> bool {
        self.obligations.get(&object_id).is_some_and(|obligation| {
            obligation.generation == generation
                && obligation.obligation_id == attempt.obligation_id
                && obligation.progress == CleanupObligationProgress::Executing(attempt.attempt_id)
        })
    }

    pub(crate) fn runtime_unregister_completed(&self, entry: &RuntimeObjectEntry) -> bool {
        // 独立した子のcloseでも同一object・世代の成功記録は引き続き有効。
        self.obligations.values().any(|obligation| {
            obligation
                .completed_runtime_unregistrations
                .contains(&(entry.object_id, entry.generation))
        })
    }

    pub(crate) fn record_runtime_unregister_completed(
        &mut self,
        fence: &ObjectCleanupExecutionFence,
        entry: &RuntimeObjectEntry,
    ) -> Result<(), HalError> {
        let obligation = self
            .obligations
            .get_mut(&fence.object_id)
            .filter(|obligation| obligation.generation == fence.generation)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "runtime unregister completion requires the current cleanup obligation",
                )
            })?;
        obligation
            .completed_runtime_unregistrations
            .insert((entry.object_id, entry.generation));
        Ok(())
    }

    pub(crate) fn lnb_domain_close_completed(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> bool {
        self.obligations.get(&object_id).is_some_and(|obligation| {
            obligation.generation == generation && obligation.lnb_domain_close_completed
        })
    }

    pub(crate) fn record_lnb_domain_close_completed(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        attempt: CloseCleanupAttemptKey,
    ) -> Result<(), ObjectCloseTxnStateError> {
        if !self.attempt_is_current(object_id, generation, attempt) {
            return Err(ObjectCloseTxnStateError::InvalidAuthority);
        }
        let obligation = self
            .obligations
            .get_mut(&object_id)
            .ok_or(ObjectCloseTxnStateError::InvalidAuthority)?;
        obligation.lnb_domain_close_completed = true;
        Ok(())
    }

    pub(crate) fn finish_cleanup_attempt(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        attempt: CloseCleanupAttemptKey,
        complete: bool,
    ) -> Result<(), ObjectCloseTxnStateError> {
        if !self.attempt_is_current(object_id, generation, attempt) {
            return Err(ObjectCloseTxnStateError::InvalidAuthority);
        }
        if complete {
            self.obligations.remove(&object_id);
        } else {
            let obligation = self
                .obligations
                .get_mut(&object_id)
                .ok_or(ObjectCloseTxnStateError::InvalidAuthority)?;
            obligation.progress = CleanupObligationProgress::Pending;
        }
        Ok(())
    }

    pub fn is_idempotent_complete(
        runtime: &TunerServiceRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
    ) -> Result<bool, HalError> {
        let entry = runtime.object_table().entry(object_id).ok_or_else(|| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object is missing during close preflight",
            )
        })?;
        if entry.generation != generation || entry.object_kind != object_kind {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object identity changed during close preflight",
            ));
        }
        Ok(entry.lifecycle == crate::RuntimeObjectLifecycle::Closed
            && matches!(object_kind, AidlObjectKind::Frontend | AidlObjectKind::Lnb))
    }

    pub fn begin(
        runtime: &mut TunerServiceRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        method: AidlMethodCall,
    ) -> Result<ObjectCloseUseCasePlan, HalError> {
        begin_object_close_txn(runtime, object_id, generation, object_kind, method)
    }
}

pub fn close_object_use_case(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    object_kind: AidlObjectKind,
    method: AidlMethodCall,
) -> Result<ObjectCloseUseCasePlan, HalError> {
    ObjectCloseTxn::begin(runtime, object_id, generation, object_kind, method)
}

fn begin_object_close_txn(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    object_kind: AidlObjectKind,
    method: AidlMethodCall,
) -> Result<ObjectCloseUseCasePlan, HalError> {
    let authority = plan_and_begin_object_close_method_call_dispatch(
        runtime,
        object_id,
        generation,
        object_kind,
        method,
        CleanupStep::ReleaseBackend,
    )?;

    let cascade_entries = match object_close_cascade_entries(runtime, object_id, generation) {
        Ok(entries) => entries,
        Err(cleanup_error) => {
            return match mark_object_close_cleanup_failed_cascade(
                runtime,
                object_id,
                generation,
                CleanupStep::ReleaseLedger,
                "object close cascade entries could not be collected",
            ) {
                Ok(()) => Err(cleanup_error),
                Err(mark_error) => Err(compose_primary_cleanup_failure(
                    "object close cascade entry collection failed and cleanup-failed marking failed",
                    cleanup_error,
                    mark_error,
                )),
            };
        }
    };
    Ok(ObjectCloseUseCasePlan {
        authority,
        cascade_entries,
    })
}

pub fn finish_object_close_use_case(
    runtime: &mut TunerServiceRuntime,
    completion: CloseCleanupAttemptCompletion,
) -> Result<(), ObjectCleanupFinishError<CloseCleanupAttemptCompletion>> {
    if &completion.identity.owner != runtime.object_table().domain_cleanup_identity() {
        return Err(ObjectCleanupFinishError::WrongOwner {
            error: HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "object close completion belongs to another object table",
            ),
            completion,
        });
    }
    finish_object_close_txn(runtime, completion).map_err(ObjectCleanupFinishError::Failed)
}

fn finish_object_close_txn(
    runtime: &mut TunerServiceRuntime,
    completion: CloseCleanupAttemptCompletion,
) -> Result<(), HalError> {
    let CloseCleanupAttemptCompletion {
        identity: completion,
        cleanup_result,
    } = completion;
    let object_id = completion.object_id;
    let generation = completion.generation;
    if let Err(cleanup_failure) = cleanup_result {
        match runtime
            .object_table_mut()
            .finish_close_cleanup_attempt(
                object_id,
                generation,
                completion.key,
                CloseCleanupAttemptOutcome::Pending {
                    step: cleanup_failure.step(),
                },
            )
            .map_err(object_table_error_to_hal)
        {
            Ok(_) => return Err(cleanup_failure.into_error()),
            Err(mark_error) => {
                return Err(compose_primary_cleanup_failure(
                    "object close cleanup failed and cleanup-failed marking failed",
                    cleanup_failure.into_error(),
                    mark_error,
                ));
            }
        }
    }

    runtime
        .object_table_mut()
        .finish_close_cleanup_attempt(
            object_id,
            generation,
            completion.key,
            CloseCleanupAttemptOutcome::Complete,
        )
        .map(|_| ())
        .map_err(object_table_error_to_hal)
}

pub(crate) fn plan_and_begin_object_close_method_call_dispatch(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    object_kind: AidlObjectKind,
    method: AidlMethodCall,
    step: CleanupStep,
) -> Result<CloseCleanupAuthority, HalError> {
    let method_plan = AidlMethodAdapter::plan(method)?;
    plan_and_begin_object_close_command_dispatch(
        runtime,
        object_id,
        generation,
        object_kind,
        method_plan.command_plan,
        method_plan.executable_request,
        step,
    )
}

pub(crate) fn plan_and_begin_object_close_command_dispatch(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    object_kind: AidlObjectKind,
    command_plan: CommandPlan,
    executable_request: Option<RuntimeExecutableRequest>,
    step: CleanupStep,
) -> Result<CloseCleanupAuthority, HalError> {
    aidl_object_closeable(runtime, object_id, generation, object_kind)?;
    plan_object_method_dispatch(runtime, command_plan, executable_request)?;
    let (_, key) = runtime.begin_close_cascade_with_owned_lnbs(object_id, generation, step)?;
    Ok(CloseCleanupAuthority {
        owner: runtime.object_table().domain_cleanup_identity().clone(),
        object_id,
        generation,
        key,
    })
}

#[cfg(test)]
pub(crate) fn begin_object_close_cascade(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    step: CleanupStep,
) -> Result<(), HalError> {
    runtime
        .object_table_mut()
        .begin_close_cascade(object_id, generation, step)
        .map(|_| ())
        .map_err(object_table_error_to_hal)
}

pub(crate) fn mark_object_close_cleanup_failed_cascade(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    step: CleanupStep,
    detail: &'static str,
) -> Result<(), HalError> {
    runtime
        .object_table_mut()
        .mark_cleanup_failed_cascade(object_id, generation, step)
        .map(|_| ())
        .map_err(|error| {
            let mapped = object_table_error_to_hal(error);
            compose_primary_cleanup_failure(
                detail,
                HalError::cleanup_failed("object close cleanup failed marking", detail),
                mapped,
            )
        })
}

pub(crate) fn object_close_cascade_entries(
    runtime: &TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Result<Vec<RuntimeObjectEntry>, HalError> {
    runtime
        .object_table()
        .close_cascade_entries(object_id, generation)
        .map_err(object_table_error_to_hal)
}

fn artifact_cleanup_commands_for_drop_leak_plan(
    runtime: &TunerServiceRuntime,
    entries: &[RuntimeObjectEntry],
    fence: &ObjectCleanupExecutionFence,
) -> Vec<ObjectArtifactCleanupCommand> {
    let mut commands = Vec::new();
    for entry in entries {
        if entry_has_callback_registration(runtime, entry) {
            commands.push(ObjectArtifactCleanupCommand::new(
                ObjectArtifactCleanupTarget::new(
                    ObjectArtifactCleanupKind::OwnerCallbackRegistration,
                    entry,
                ),
                fence.clone(),
            ));
        }
        if entry.object_kind == AidlObjectKind::Dvr {
            commands.push(ObjectArtifactCleanupCommand::new(
                ObjectArtifactCleanupTarget::new(
                    ObjectArtifactCleanupKind::DvrStatusNotifier,
                    entry,
                ),
                fence.clone(),
            ));
        }
    }
    commands
}

/// 新たなcleanup権限を作らず、既存の回収責務を所有する対象を取得する。
pub fn related_cleanup_recovery_owners_use_case(
    runtime: &TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Result<Vec<(AidlObjectKind, AidlObjectId, AidlObjectGeneration, bool)>, HalError> {
    runtime
        .object_table()
        .related_cleanup_owners(object_id, generation)
        .map(|owners| {
            owners
                .into_iter()
                .map(|(entry, active)| {
                    (entry.object_kind, entry.object_id, entry.generation, active)
                })
                .collect()
        })
        .map_err(object_table_error_to_hal)
}

pub fn quarantine_object_drop_leak_use_case(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Result<ObjectDropLeakQuarantineStart, HalError> {
    let Some(cascade_entries) =
        runtime.begin_quarantine_cleanup_with_owned_lnbs(object_id, generation)?
    else {
        return Ok(ObjectDropLeakQuarantineStart::ExistingCleanup);
    };
    let fence =
        ObjectCleanupExecutionFence::new(runtime.object_table(), object_id, generation, None);
    let artifact_cleanup_commands =
        artifact_cleanup_commands_for_drop_leak_plan(runtime, &cascade_entries, &fence);
    let domain_cleanup_command = cascade_entries
        .iter()
        .find(|entry| entry.object_id == object_id && entry.generation == generation)
        .filter(|root| {
            root.object_kind != AidlObjectKind::Lnb
                || !runtime
                    .object_table()
                    .lnb_domain_close_completed(object_id, generation)
        })
        .and_then(|root| ObjectDomainCleanupCommand::for_root(fence, root.object_kind));
    Ok(ObjectDropLeakQuarantineStart::Prepared(
        ObjectDropLeakQuarantinePlan {
            owner: runtime.object_table().domain_cleanup_identity().clone(),
            object_id,
            generation,
            cascade_entries,
            artifact_cleanup_commands,
            domain_cleanup_command,
        },
    ))
}

/// 物理隔離報告の受理後、停止受付だけを既存の回収監督から再照会する。
pub fn quarantined_dvr_notifier_stop_targets(
    runtime: &TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Vec<(AidlObjectId, AidlObjectGeneration)> {
    runtime
        .object_table()
        .quarantine_unconfirmed_notifiers(object_id, generation)
}

pub fn confirm_quarantined_dvr_notifier_stop(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    notifier: (AidlObjectId, AidlObjectGeneration),
    receipt: Option<crate::WorkerRuntimeSupervisorStopReceipt<DvrNotifierStopIdentity>>,
) -> Result<(), HalError> {
    if !runtime
        .object_table()
        .quarantine_notifier_needs_confirmation(object_id, generation, notifier)
    {
        // 並行する実join／取消し票受理が既に未完義務を消費している。
        return Ok(());
    }
    match runtime
        .object_table()
        .dvr_notifier_cleanup_release(notifier.0, notifier.1)?
    {
        crate::WorkerReaperRelease::Pending => {
            if let Some(receipt) = receipt {
                let evidence = receipt.into_evidence();
                // 別DVR・別runtimeの同一数値ID・古い登録の移管票は適用しない。
                if evidence.key == notifier
                    && runtime
                        .object_table()
                        .matches_dvr_notifier_stop_identity(&evidence)
                {
                    runtime
                        .object_table_mut()
                        .confirm_quarantine_notifier_stop(object_id, generation, notifier);
                }
            }
            Ok(())
        }
        _ => Err(HalError::internal(
            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
            "停止受付未確認のDVR登録が回収義務を残したまま消失しました",
        )),
    }
}

/// 生存DVRに対してruntimeが一度だけ発行する通知workerの起動権限。
#[must_use]
#[derive(Debug)]
pub struct DvrNotifierStart {
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    identity: Arc<()>,
}

impl DvrNotifierStart {
    pub fn register(
        runtime: &mut TunerServiceRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<Self, HalError> {
        runtime
            .object_table_mut()
            .register_dvr_notifier(object_id, generation)
    }

    pub(crate) fn key(&self) -> (AidlObjectId, AidlObjectGeneration) {
        (self.object_id, self.generation)
    }

    pub fn spawn(
        self,
        name: String,
        run: impl FnOnce(crate::WorkerContext) -> Result<(), HalError> + Send + 'static,
        wake_supervisor: impl FnOnce() + Send + 'static,
    ) -> Result<DvrNotifierWorker, (std::io::Error, Self)> {
        let worker = match crate::WorkerRuntime::spawn(
            name,
            self.object_id.0,
            self.generation.0,
            run,
            wake_supervisor,
        ) {
            Ok(worker) => worker,
            Err(error) => return Err((error, self)),
        };
        Ok(DvrNotifierWorker {
            worker,
            registration: self,
        })
    }
    /// thread生成に失敗した起動権限だけを消費し、発行済み登録を取り消す。
    pub fn cancel_unstarted(self, runtime: &mut TunerServiceRuntime) -> Result<(), HalError> {
        runtime
            .object_table_mut()
            .finish_dvr_notifier_join(&self)
            .map_err(object_table_error_to_hal)
    }
}

/// 実通知workerに従属する読取り証跡。登録ownerを生存させる権限は持たない。
pub struct DvrNotifierStopIdentity {
    key: (AidlObjectId, AidlObjectGeneration),
    identity: std::sync::Weak<()>,
}

/// 起動権限を消費して起動した実workerだけをSupervisorへ渡す。
#[must_use]
pub struct DvrNotifierWorker {
    worker: crate::WorkerRuntime<()>,
    registration: DvrNotifierStart,
}

impl DvrNotifierWorker {
    pub fn observe_body_completion(&self) -> crate::WorkerBodyCompletionObservation {
        self.worker.observe_body_completion()
    }

    pub fn is_finished_by(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, crate::WorkerRuntimeOwnerFailure> {
        self.worker.is_finished_by(deadline)
    }

    pub fn request_stop(&self) {
        self.worker.request_stop();
    }

    pub fn stop_identity(&self) -> DvrNotifierStopIdentity {
        DvrNotifierStopIdentity {
            key: self.registration.key(),
            identity: Arc::downgrade(&self.registration.identity),
        }
    }

    pub fn join(
        self,
        notice: impl FnOnce(HalError),
    ) -> (
        crate::ClassifiedWorkerTerminalResult<()>,
        DvrNotifierJoinCompletion,
    ) {
        let (terminal, joined) = match self
            .worker
            .join_with_result(|error| notice(error.into_hal("DVR notifier")))
        {
            Ok(terminal) => (terminal, true),
            Err(error) => (error.into_terminal_result("DVR notifier"), false),
        };
        let terminal = crate::WorkerFailureClassifier::classify_terminal(
            terminal,
            "DVR通知workerをjoinできませんでした",
        );
        let result = if joined {
            Ok(())
        } else {
            Err(match &terminal {
                crate::ClassifiedWorkerTerminalResult::Failure { error, .. } => error.clone(),
                _ => HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::WorkerPanicOrJoinFailure,
                    "DVR通知workerをjoinできませんでした",
                ),
            })
        };
        (
            terminal,
            DvrNotifierJoinCompletion(self.registration, result),
        )
    }
}

/// 実join試行だけが発行する消費型の結果。成功時だけ回収義務を完了する。
#[must_use]
pub struct DvrNotifierJoinCompletion(DvrNotifierStart, Result<(), HalError>);

impl DvrNotifierJoinCompletion {
    pub fn finish(self, runtime: &mut TunerServiceRuntime) -> Result<(), HalError> {
        match self.1 {
            Ok(()) => runtime
                .object_table_mut()
                .finish_dvr_notifier_join(&self.0)
                .map_err(object_table_error_to_hal),
            Err(error) => {
                runtime
                    .object_table_mut()
                    .record_dvr_notifier_join_failure(&self.0, error);
                Ok(())
            }
        }
    }
}

pub(crate) fn quarantine_object_cascade(
    runtime: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Result<Vec<RuntimeObjectEntry>, HalError> {
    runtime
        .object_table_mut()
        .quarantine_cascade(object_id, generation)
        .map_err(object_table_error_to_hal)
}

#[cfg(test)]
fn finish_simulated_close(
    runtime: &mut TunerServiceRuntime,
    identity: CloseCleanupAttemptIdentity,
    cleanup_result: Result<(), ObjectCloseCleanupFailure>,
) -> Result<(), HalError> {
    finish_object_close_use_case(
        runtime,
        CloseCleanupAttemptCompletion {
            identity,
            cleanup_result,
        },
    )
    .map_err(|error| match error {
        ObjectCleanupFinishError::WrongOwner { error, .. }
        | ObjectCleanupFinishError::Failed(error) => error,
    })
}

#[cfg(test)]
pub(crate) fn finish_simulated_public_close(
    runtime: &mut TunerServiceRuntime,
    plan: ObjectCloseUseCasePlan,
) -> Result<(), HalError> {
    let attempt = plan.begin_cleanup_attempt(runtime)?;
    let fence = ObjectCleanupExecutionFence {
        owner: attempt.completion.owner.clone(),
        object_id: attempt.completion.object_id,
        generation: attempt.completion.generation,
        close_attempt: Some(attempt.completion.key),
    };
    // Binder実体・通知workerのないpublic runtime試験でも、callback登録簿は実所有者で解除する。
    for command in attempt.artifact_cleanup_commands {
        if command.kind != ObjectArtifactCleanupKind::DvrStatusNotifier {
            runtime.finish_object_close_callback_cleanup_outcome(
                ObjectArtifactCleanupCommand::new(command, fence.clone()),
                Ok(crate::CallbackArtifactCleanupResult::Cleared),
            )?;
        }
    }
    ObjectRuntimeCleanupCommand::new(attempt.cascade_entries.clone(), fence)
        .execute(runtime)
        .map_err(ObjectCloseCleanupFailure::into_error)?;
    finish_simulated_close(runtime, attempt.completion, Ok(()))?;
    assert!(attempt
        .cascade_entries
        .iter()
        .all(|entry| !entry_has_callback_registration(runtime, entry)));
    Ok(())
}

#[cfg(test)]
pub(crate) fn close_empty_demux_for_frontend_test(
    runtime: &mut TunerServiceRuntime,
    entry: &RuntimeObjectEntry,
) {
    let attempt = close_object_use_case(
        runtime,
        entry.object_id(),
        entry.generation(),
        AidlObjectKind::Demux,
        AidlMethodCall::DemuxClose,
    )
    .unwrap()
    .begin_cleanup_attempt(runtime)
    .unwrap();
    assert!(attempt.artifact_cleanup_commands.is_empty());
    assert!(attempt.domain_cleanup_command.is_none());
    ObjectRuntimeCleanupCommand::new(
        attempt.cascade_entries.clone(),
        ObjectCleanupExecutionFence::new(
            runtime.object_table(),
            attempt.completion.object_id,
            attempt.completion.generation,
            Some(attempt.completion.key),
        ),
    )
    .execute(runtime)
    .unwrap();
    finish_simulated_close(runtime, attempt.completion, Ok(())).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{RuntimeObjectEntry, RuntimeOwnerRelation};
    use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlObjectKind, CommandPlan};
    use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

    #[test]
    fn failed_dvr_worker_can_prove_successful_join() {
        let mut txn = ObjectCloseTxn::new();
        let object_id = AidlObjectId(17);
        let generation = AidlObjectGeneration(2);
        let mut other_txn = ObjectCloseTxn::new();
        let foreign = other_txn
            .register_dvr_notifier(object_id, generation)
            .unwrap();
        let registration = txn.register_dvr_notifier(object_id, generation).unwrap();
        assert!(txn.register_dvr_notifier(object_id, generation).is_err());
        let worker = registration
            .spawn(
                "dvr-join-regression".to_string(),
                |_| Err(HalError::cleanup_failed("DVR通知", "異常終了を注入")),
                || {},
            )
            .unwrap();
        let (terminal, completion) = worker.join(|error| panic!("unexpected notice: {error:?}"));
        assert!(matches!(
            terminal,
            crate::ClassifiedWorkerTerminalResult::Failure { .. }
        ));
        assert!(completion.1.is_ok(), "業務結果が失敗でもjoinは完了する");
        assert!(txn.matches_dvr_notifier(&completion.0));
        assert!(!other_txn.matches_dvr_notifier(&completion.0));
        assert!(!txn.matches_dvr_notifier(&foreign));
    }

    #[test]
    fn live_dvr_notifier_reregistration_requires_successful_join_receipt() {
        use crate::WorkerReaperRelease;
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::sync::Mutex;

        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for fail_join in [false, true] {
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                let (demux, _) = runtime
                    .lock()
                    .unwrap()
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::Demux)
                    .unwrap();
                let dvr = crate::tests::open_committed_test_dvr(&runtime, &demux, kind);
                let worker = DvrNotifierStart::register(
                    &mut runtime.lock().unwrap(),
                    dvr.object_id(),
                    dvr.generation(),
                )
                .unwrap()
                .spawn(
                    "live-dvr-notifier-receipt".into(),
                    |_| Ok(()),
                    move || {
                        if fail_join {
                            panic!("実join失敗の注入");
                        }
                    },
                )
                .unwrap();
                let (terminal, receipt) = worker.join(|error| panic!("回収監視失敗: {error:?}"));
                let mut service = runtime.lock().unwrap();
                // closeを開始せず、Live判定で先に拒否されない状態で登録結果を検査する。
                receipt.finish(&mut service).unwrap();
                let release = |service: &TunerServiceRuntime| {
                    service
                        .object_table()
                        .dvr_notifier_cleanup_release(dvr.object_id(), dvr.generation())
                };
                if fail_join {
                    let crate::ClassifiedWorkerTerminalResult::Failure { error, .. } = terminal
                    else {
                        panic!("実join失敗を観測する")
                    };
                    assert_eq!(release(&service), Err(error.clone()));
                    assert!(DvrNotifierStart::register(
                        &mut service,
                        dvr.object_id(),
                        dvr.generation()
                    )
                    .is_err());
                    assert_eq!(release(&service), Err(error));
                } else {
                    assert!(matches!(
                        release(&service),
                        Ok(WorkerReaperRelease::Released(Some(_)))
                    ));
                    let next =
                        DvrNotifierStart::register(&mut service, dvr.object_id(), dvr.generation())
                            .unwrap();
                    assert_eq!(release(&service), Ok(WorkerReaperRelease::Pending));
                    next.cancel_unstarted(&mut service).unwrap();
                    assert!(matches!(
                        release(&service),
                        Ok(WorkerReaperRelease::Released(Some(_)))
                    ));
                }
            }
        }
    }

    #[test]
    fn completed_dvr_close_releases_join_receipts_without_accumulation() {
        use crate::{RuntimeObjectLifecycle, WorkerReaperRelease};
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::sync::Mutex;

        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for parent_close in [false, true] {
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                for _ in 0..8 {
                    let (demux, _) = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::Demux)
                        .unwrap();
                    let dvr = crate::tests::open_committed_test_dvr(&runtime, &demux, kind);
                    let worker = DvrNotifierStart::register(
                        &mut runtime.lock().unwrap(),
                        dvr.object_id(),
                        dvr.generation(),
                    )
                    .unwrap()
                    .spawn("dvr-close-receipt-lifetime".into(), |_| Ok(()), || {})
                    .unwrap();
                    let (_, receipt) = worker.join(|error| panic!("回収監視失敗: {error:?}"));
                    let mut service = runtime.lock().unwrap();
                    receipt.finish(&mut service).unwrap();
                    let release = |service: &TunerServiceRuntime| {
                        service
                            .object_table()
                            .dvr_notifier_cleanup_release(dvr.object_id(), dvr.generation())
                            .unwrap()
                    };
                    let joined_at = release(&service);
                    assert!(matches!(joined_at, WorkerReaperRelease::Released(Some(_))));
                    assert_eq!(service.object_table().dvr_notifier_registration_count(), 1);
                    let (root, call) = if parent_close {
                        (&demux, AidlMethodCall::DemuxClose)
                    } else {
                        (&dvr, AidlMethodCall::DvrClose)
                    };
                    let begin = |service: &mut TunerServiceRuntime| {
                        close_object_use_case(
                            service,
                            root.object_id(),
                            root.generation(),
                            root.object_kind,
                            call.clone(),
                        )
                        .unwrap()
                        .begin_cleanup_attempt(service)
                        .unwrap()
                    };
                    let attempt = begin(&mut service);
                    // 後続の回収失敗があっても、受理済みの物理join時刻を失わない。
                    assert!(finish_simulated_close(
                        &mut service,
                        attempt.completion,
                        Err(ObjectCloseCleanupFailure::new(
                            CleanupStep::UnregisterRuntime,
                            HalError::cleanup_failed("DVR", "後続回収失敗を注入"),
                        )),
                    )
                    .is_err());
                    assert_eq!(release(&service), joined_at);
                    assert_eq!(service.object_table().dvr_notifier_registration_count(), 1);
                    let attempt = begin(&mut service);
                    assert_eq!(release(&service), joined_at);
                    ObjectRuntimeCleanupCommand::new(
                        attempt.cascade_entries.clone(),
                        ObjectCleanupExecutionFence::new(
                            service.object_table(),
                            attempt.completion.object_id,
                            attempt.completion.generation,
                            Some(attempt.completion.key),
                        ),
                    )
                    .execute(&mut service)
                    .unwrap();
                    finish_simulated_close(&mut service, attempt.completion, Ok(())).unwrap();
                    assert_eq!(
                        service
                            .object_table()
                            .entry(dvr.object_id())
                            .unwrap()
                            .lifecycle,
                        RuntimeObjectLifecycle::Closed
                    );
                    assert!(!service
                        .object_table()
                        .has_related_outstanding_cleanup(root.object_id(), root.generation(), &[])
                        .unwrap());
                    assert_eq!(
                        service.object_table().dvr_notifier_registration_count(),
                        0,
                        "kind={kind:?} parent_close={parent_close}"
                    );
                    if !parent_close {
                        close_empty_demux_for_frontend_test(&mut service, &demux);
                    }
                }
            }
        }
    }

    #[test]
    fn current_dvr_close_can_observe_join_receipt_and_preserves_actual_join_error() {
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::sync::Mutex;
        use std::time::Duration;

        use crate::WorkerReaperRelease;
        // Playback/Recordの両方で通常・異常join、初回／再照会／最終区間を確認する。
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for (fail_join, late_receipt, first_query, final_interval, contended_budget) in [
                (false, false, false, false, None),
                (false, true, false, false, None),
                (false, true, true, false, None),
                (false, false, true, false, None),
                (false, false, false, true, None),
                (true, false, false, true, None),
                (false, false, true, false, Some(Duration::ZERO)),
                (false, false, true, false, Some(Duration::from_millis(30))),
                (false, false, false, false, Some(Duration::from_millis(30))),
            ] {
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                let (demux, _) = runtime
                    .lock()
                    .unwrap()
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::Demux)
                    .unwrap();
                let dvr = crate::tests::open_committed_test_dvr(&runtime, &demux, kind);
                let worker = DvrNotifierStart::register(
                    &mut runtime.lock().unwrap(),
                    dvr.object_id(),
                    dvr.generation(),
                )
                .unwrap()
                .spawn(
                    "dvr-notifier-receipt".to_string(),
                    |cancel| {
                        while !cancel.stop_requested() {
                            cancel.wait_until(None);
                        }
                        Ok(())
                    },
                    move || {
                        if fail_join {
                            panic!("実thread join失敗の注入");
                        }
                    },
                )
                .unwrap();
                let mut attempt = {
                    let mut service = runtime.lock().unwrap();
                    close_object_use_case(
                        &mut service,
                        dvr.object_id(),
                        dvr.generation(),
                        AidlObjectKind::Dvr,
                        AidlMethodCall::DvrClose,
                    )
                    .unwrap()
                    .begin_cleanup_attempt(&mut service)
                    .unwrap()
                };
                let target = attempt.artifact_cleanup_commands.pop().unwrap();
                assert_eq!(target.kind, ObjectArtifactCleanupKind::DvrStatusNotifier);
                let command = ObjectArtifactCleanupCommand::new(
                    target,
                    ObjectCleanupExecutionFence::new(
                        runtime.lock().unwrap().object_table(),
                        dvr.object_id(),
                        dvr.generation(),
                        Some(attempt.completion.key),
                    ),
                );
                let pending = || {
                    command
                        .dvr_notifier_cleanup_release(&runtime.lock().unwrap())
                        .map_err(ObjectCloseCleanupFailure::into_error)
                };
                assert_eq!(pending(), Ok(WorkerReaperRelease::Pending));
                assert!(
                    !crate::WorkerRuntime::wait_for_reaper_release(Instant::now(), pending)
                        .unwrap()
                );
                worker.request_stop();
                let (terminal, receipt) =
                    worker.join(|error| panic!("unexpected notice: {error:?}"));
                assert_eq!(
                    pending(),
                    Ok(WorkerReaperRelease::Pending),
                    "物理join後も完了票受理までは未完"
                );
                if let Some(budget) = contended_budget {
                    use std::sync::mpsc;
                    std::thread::scope(|scope| {
                        let (start_tx, start_rx) = mpsc::channel();
                        let (locked_tx, locked_rx) = mpsc::channel();
                        let (returned_tx, returned_rx) = mpsc::channel();
                        let runtime = &runtime;
                        let accept = scope.spawn(move || {
                            start_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let mut service = runtime.lock().unwrap();
                            locked_tx.send(()).unwrap();
                            // 期限付き照会が復帰するまでは完了票を受理しない。
                            let returned = returned_rx.recv_timeout(Duration::from_millis(200));
                            receipt.finish(&mut service).unwrap();
                            returned
                        });
                        if first_query {
                            start_tx.send(()).unwrap();
                            locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let mut first = !first_query;
                        let released = crate::WorkerRuntime::wait_for_reaper_release(
                            Instant::now() + budget,
                            || {
                                if first {
                                    first = false;
                                    assert_eq!(pending()?, WorkerReaperRelease::Pending);
                                    start_tx.send(()).unwrap();
                                    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                    Ok(WorkerReaperRelease::Pending)
                                } else {
                                    let Some(service) = TunerServiceRuntime::try_lock_shared(
                                        runtime,
                                        "DVRの回収待機試験",
                                    )?
                                    else {
                                        return Ok(WorkerReaperRelease::Contended);
                                    };
                                    command
                                        .dvr_notifier_cleanup_release(&service)
                                        .map_err(ObjectCloseCleanupFailure::into_error)
                                }
                            },
                        );
                        let _ = returned_tx.send(());
                        assert!(
                            accept.join().unwrap().is_ok(),
                            "runtime保持中に照会が復帰しませんでした"
                        );
                        assert_eq!(released, Ok(false));
                    });
                    assert!(
                        crate::WorkerRuntime::wait_for_reaper_release(Instant::now(), pending)
                            .unwrap()
                    );
                } else if final_interval {
                    let deadline = Instant::now() + Duration::from_millis(7);
                    let mut receipt = Some(receipt);
                    let result = crate::WorkerRuntime::wait_for_reaper_release(deadline, || {
                        if let Some(receipt) = receipt.take() {
                            assert_eq!(pending()?, WorkerReaperRelease::Pending);
                            receipt.finish(&mut runtime.lock().unwrap())?;
                            assert!(Instant::now() <= deadline);
                            Ok(WorkerReaperRelease::Pending)
                        } else {
                            pending()
                        }
                    });
                    if fail_join {
                        let crate::ClassifiedWorkerTerminalResult::Failure { error, .. } = terminal
                        else {
                            panic!("実join失敗を観測する")
                        };
                        assert_eq!(result, Err(error.clone()));
                        assert_eq!(pending(), Err(error));
                    } else {
                        assert_eq!(result, Ok(true));
                        assert!(crate::WorkerRuntime::wait_for_reaper_release(
                            Instant::now(),
                            pending
                        )
                        .unwrap());
                    }
                    if fail_join {
                        assert!(DvrNotifierStart::register(
                            &mut runtime.lock().unwrap(),
                            dvr.object_id(),
                            dvr.generation()
                        )
                        .is_err());
                    }
                } else {
                    use std::sync::mpsc;
                    let budget = Duration::from_millis(100);
                    let (start_tx, start_rx) = mpsc::channel();
                    let (locked_tx, locked_rx) = mpsc::channel();
                    let (observe_tx, observe_rx) = mpsc::channel();
                    std::thread::scope(|scope| {
                        let runtime = &runtime;
                        let accept = scope.spawn(move || {
                            start_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let mut service = runtime.lock().unwrap();
                            locked_tx.send(()).unwrap();
                            // 再照会の開始後、状態ロックを保持したまま完了票受理を遅らせる。
                            observe_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            if late_receipt {
                                std::thread::sleep(budget);
                            }
                            receipt.finish(&mut service).unwrap();
                        });
                        if first_query {
                            start_tx.send(()).unwrap();
                            locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let mut first = !first_query;
                        let result = crate::WorkerRuntime::wait_for_reaper_release(
                            Instant::now() + budget,
                            || {
                                if first {
                                    first = false;
                                    assert_eq!(pending()?, WorkerReaperRelease::Pending);
                                    start_tx.send(()).unwrap();
                                    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                    Ok(WorkerReaperRelease::Pending)
                                } else {
                                    observe_tx.send(()).unwrap();
                                    pending()
                                }
                            },
                        );
                        accept.join().unwrap();
                        assert_eq!(result, Ok(!late_receipt));
                    });
                    assert!(
                        crate::WorkerRuntime::wait_for_reaper_release(Instant::now(), pending)
                            .unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn real_open_close_retains_the_group_until_runner_returns() {
        use crate::worker_runtime::{WorkerContext, WorkerRuntime};
        use std::sync::{mpsc, Arc, Condvar, Mutex};
        use std::time::{Duration, Instant};

        // テスト途中のpanicでも全runnerを必ず解放する。
        struct ReleaseGateOnDrop(Arc<(Mutex<bool>, Condvar)>);
        impl ReleaseGateOnDrop {
            fn release(&self) {
                let (lock, wake) = &*self.0;
                *lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                wake.notify_all();
            }
        }
        impl Drop for ReleaseGateOnDrop {
            fn drop(&mut self) {
                self.release();
            }
        }

        // 製品既定の公開能力・自動AIDL ID発行・正規Demux open/closeを使う。
        // runnerは実close完了を確定した後でgroup解放直前だけ同期的に停止する。
        let snapshot = crate::CapabilitySnapshot::product_default();
        snapshot.validate_dependency_closures().unwrap();
        // 予約容量1で同じ境界を検証し、製品容量の飽和は別試験で検査する。
        let capacity = 1;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        assert_eq!(runtime.lock().unwrap().capability_snapshot(), snapshot);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release_gate = ReleaseGateOnDrop(Arc::clone(&gate));
        let worker_gate = Arc::clone(&gate);
        let worker_runtime = Arc::clone(&runtime);
        let (finished_tx, finished_rx) = mpsc::channel();
        let runner = Arc::new(
            move |(entry, completion): (RuntimeObjectEntry, CloseCleanupAttemptIdentity),
                  _: _,
                  _: WorkerContext| {
                {
                    let mut runtime = worker_runtime.lock().unwrap();
                    runtime
                        .validate_public_runtime_for_closed_aidl_entry(&entry)
                        .unwrap();
                    runtime
                        .unregister_public_runtime_for_closed_aidl_entry(&entry)
                        .unwrap();
                    finish_simulated_close(&mut runtime, completion, Ok(())).unwrap();
                    assert_eq!(
                        runtime
                            .object_table()
                            .entry(entry.object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::Closed
                    );
                }
                finished_tx
                    .send((entry.object_id(), entry.generation()))
                    .unwrap();
                // 正規runner終了後のpending.release_group直前でworkerが
                // スケジューリング停止する区間を、同期ゲートで再現する。
                let (lock, wake) = &*worker_gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = wake.wait(released).unwrap();
                }
            },
        );
        // Worker側のrunner参照が全て解放されたらlaneが正常に終了したと判断する。
        let weak_runner = Arc::downgrade(&runner);
        let reaper = WorkerRuntime::start_reaper_queue::<
            (AidlObjectId, AidlObjectGeneration),
            CleanupStep,
            (RuntimeObjectEntry, CloseCleanupAttemptIdentity),
        >(capacity, "product-demux-close-overlap", runner)
        .unwrap();
        let (entry, completion) = {
            let mut runtime = runtime.lock().unwrap();
            let entry = runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .expect("公開Demux枠を再獲得");
            let plan = close_object_use_case(
                &mut runtime,
                entry.object_id(),
                entry.generation(),
                AidlObjectKind::Demux,
                AidlMethodCall::DemuxClose,
            )
            .expect("正規close権限の発行");
            let completion = plan
                .begin_cleanup_attempt(&mut runtime)
                .expect("cleanup実行権限の確保")
                .completion;
            (entry, completion)
        };
        let key = (entry.object_id(), entry.generation());
        reaper
            .enqueue_reserved((entry, completion), [(key, CleanupStep::ReleaseBackend)])
            .expect("製品容量までは正規reaperへ受付");
        assert_eq!(
            finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            key
        );
        assert!(reaper.pending_value(&key).unwrap().is_some());
        // 実open/closeでClosed確定済み、
        // ただしworker内に留まる間は同世代の正規groupを返却できない。
        let extra = {
            let mut runtime = runtime.lock().unwrap();
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .expect("旧世代は閉じているため次のDemuxをopenできる")
        };
        assert_ne!(key.0, extra.object_id());
        let capacity_error = reaper
            .reserve_pending([(
                (extra.object_id(), extra.generation()),
                CleanupStep::ReleaseBackend,
            )])
            .err()
            .expect("正規openから得た世代でも容量上限を超える");
        assert!(matches!(
            capacity_error,
            maleicacid_tuner_hal2_common::HalError::Busy { .. }
        ));
        release_gate.release();

        // 予約groupがworkerのrun完了後に返却されるまで有界に待機。
        reaper
            .wait_until_released([&key], std::time::Instant::now() + Duration::from_secs(10))
            .expect("workerの予約groupは期限内に解放される");
        assert!(reaper.pending_value(&key).unwrap().is_none());
        // Senderを閉じて各laneのrecvを終了させる。Weak runnerが失効するまで
        // 待つことで、テスト用のworkerを残さず終了したことを確認する。
        drop(reaper);
        let shutdown_deadline = Instant::now() + Duration::from_secs(10);
        while weak_runner.upgrade().is_some() && Instant::now() < shutdown_deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            weak_runner.upgrade().is_none(),
            "製品reaperのworkerが期限内に終了しませんでした"
        );
    }

    fn prepare_record_dvr_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        parent: &RuntimeObjectEntry,
        buffer_size: i32,
    ) -> RuntimeObjectEntry {
        use crate::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_domain_request::{DvrOpenKind, OpenDvrRequest};
        ObjectMethodUseCase::execute_after_live(
            runtime,
            parent.object_id(),
            parent.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> {
                let request = OpenDvrRequest {
                    kind: DvrOpenKind::Record,
                    buffer_size,
                };
                Ok((AidlMethodCall::DemuxOpenDvr(request.clone()), request))
            },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_dvr_child_runtime_for_demux_object(
                        parent.object_id(),
                        parent.generation(),
                        request,
                        dispatch,
                    )
            },
        )
        .unwrap()
        .runtime_entry
    }

    fn open_record_dvr_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        parent: &RuntimeObjectEntry,
        buffer_size: i32,
    ) -> RuntimeObjectEntry {
        let entry = prepare_record_dvr_for_close_test(runtime, parent, buffer_size);
        runtime
            .lock()
            .unwrap()
            .commit_prepared_child_object(entry.object_id(), entry.generation())
            .unwrap();
        entry
    }

    fn prepare_filter_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        parent: &RuntimeObjectEntry,
        open_type: maleicacid_tuner_hal2_demux::FilterOpenType,
        buffer_size: i32,
    ) -> RuntimeObjectEntry {
        use crate::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_demux::OpenFilterRequest;
        use maleicacid_tuner_hal2_domain_request::RuntimeExecutableRequest;
        ObjectMethodUseCase::execute_after_live(
            runtime,
            parent.object_id(),
            parent.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> {
                let request = OpenFilterRequest {
                    open_type,
                    buffer_size,
                    callback_present: true,
                };
                Ok((
                    AidlMethodCall::DemuxOpenFilter(RuntimeExecutableRequest::OpenFilter(
                        request.clone(),
                    )),
                    request,
                ))
            },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_filter_child_runtime_for_demux_object(
                        parent.object_id(),
                        parent.generation(),
                        &request,
                        dispatch,
                    )
            },
        )
        .unwrap()
        .runtime_entry
    }

    fn open_filter_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        parent: &RuntimeObjectEntry,
        open_type: maleicacid_tuner_hal2_demux::FilterOpenType,
        buffer_size: i32,
    ) -> RuntimeObjectEntry {
        let entry = prepare_filter_for_close_test(runtime, parent, open_type, buffer_size);
        runtime
            .lock()
            .unwrap()
            .commit_prepared_child_object(entry.object_id(), entry.generation())
            .unwrap();
        entry
    }

    fn open_demux_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
    ) -> RuntimeObjectEntry {
        runtime
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .map(|(entry, _)| entry)
            .unwrap()
    }

    fn configure_record_dvr_for_close_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        dvr: &RuntimeObjectEntry,
    ) {
        use crate::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_domain_request::{
            DvrConfigureKind, DvrConfigureRequest, DvrDataFormat,
        };
        ObjectMethodUseCase::execute_after_live(
            runtime,
            dvr.object_id(),
            dvr.generation(),
            AidlObjectKind::Dvr,
            || -> Result<_, HalError> {
                let request = DvrConfigureRequest {
                    kind: DvrConfigureKind::Record,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: 0,
                    data_format: DvrDataFormat::Ts,
                    packet_size: 188,
                };
                Ok((AidlMethodCall::DvrConfigure(request.clone()), request))
            },
            |runtime, dispatch, request| {
                runtime.configure_dvr_runtime_for_object(
                    dvr.object_id(),
                    dvr.generation(),
                    request,
                    dispatch,
                )
            },
        )
        .unwrap();
    }

    fn close_public_object_for_test(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        entry: &RuntimeObjectEntry,
        method: AidlMethodCall,
    ) {
        let mut guard = runtime.lock().unwrap();
        let plan = close_object_use_case(
            &mut guard,
            entry.object_id(),
            entry.generation(),
            entry.object_kind(),
            method,
        )
        .unwrap();
        finish_simulated_public_close(&mut guard, plan).unwrap();
        assert_eq!(
            guard
                .object_table()
                .entry(entry.object_id())
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
    }

    #[test]
    fn public_child_commit_registers_callbacks_and_close_clears_only_its_owner() {
        use crate::boot::CallbackDeliveryFailurePhase;
        use maleicacid_tuner_hal2_demux::FilterOpenType;
        use std::sync::{Arc, Mutex};

        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let parent = open_demux_for_close_test(&runtime);
        let filter =
            prepare_filter_for_close_test(&runtime, &parent, FilterOpenType::TsSection, 4096);
        let dvr = prepare_record_dvr_for_close_test(&runtime, &parent, 188);
        let mut guard = runtime.lock().unwrap();
        let demux = guard
            .registry()
            .demux_runtime(crate::registry::DemuxRuntimeId(
                i32::try_from(parent.public_runtime_id().0).unwrap(),
            ))
            .unwrap();
        assert!(
            demux
                .filter_snapshot(i32::try_from(filter.public_runtime_id().0).unwrap())
                .unwrap()
                .callback_present
        );
        assert!(
            demux
                .dvr_snapshot(i32::try_from(dvr.public_runtime_id().0).unwrap())
                .unwrap()
                .callback_present
        );
        let registered = |runtime: &TunerServiceRuntime, entry: &RuntimeObjectEntry, api| {
            runtime.has_callback_registration(
                entry.object_kind(),
                entry.object_id(),
                entry.generation(),
                api,
            )
        };
        for (entry, api) in [
            (&filter, AidlApi::DemuxOpenFilter),
            (&dvr, AidlApi::DemuxOpenDvr),
        ] {
            let rejected_generation = AidlObjectGeneration(entry.generation().0 + 1);
            let rejected_registered = |runtime: &TunerServiceRuntime| {
                runtime.has_callback_registration(
                    entry.object_kind(),
                    entry.object_id(),
                    rejected_generation,
                    api,
                )
            };
            assert!(!registered(&guard, entry, api));
            assert!(!rejected_registered(&guard));
            assert!(guard
                .commit_prepared_child_object(entry.object_id(), rejected_generation)
                .is_err());
            assert!(!registered(&guard, entry, api));
            assert!(!rejected_registered(&guard));
            guard
                .commit_prepared_child_object(entry.object_id(), entry.generation())
                .unwrap();
            assert!(!rejected_registered(&guard));
        }
        assert!(registered(&guard, &filter, AidlApi::DemuxOpenFilter));
        assert!(registered(&guard, &dvr, AidlApi::DemuxOpenDvr));
        assert!(!registered(&guard, &filter, AidlApi::DemuxOpenDvr));
        let primary = HalError::callback_failed("filter wake", "wake failure");
        assert_eq!(
            guard.finish_filter_callback_delivery_failure_use_case(
                filter.object_id(),
                filter.generation(),
                CallbackDeliveryFailurePhase::RuntimePolicySkip,
                primary.clone(),
            ),
            primary
        );
        assert_eq!(guard.filter_callback_delivery_diagnostics().len(), 1);
        for (entry, api, method) in [
            (
                &filter,
                AidlApi::DemuxOpenFilter,
                AidlMethodCall::FilterClose,
            ),
            (&dvr, AidlApi::DemuxOpenDvr, AidlMethodCall::DvrClose),
        ] {
            assert!(guard
                .commit_prepared_child_object(entry.object_id(), entry.generation())
                .is_err());
            let plan = close_object_use_case(
                &mut guard,
                entry.object_id(),
                entry.generation(),
                entry.object_kind(),
                method,
            )
            .unwrap();
            finish_simulated_public_close(&mut guard, plan).unwrap();
            assert!(!registered(&guard, entry, api));
            if entry.object_kind() == AidlObjectKind::Filter {
                assert!(registered(&guard, &dvr, AidlApi::DemuxOpenDvr));
            }
        }
    }

    #[test]
    fn public_record_filter_close_detaches_only_its_relation_and_dvr_flush_still_succeeds() {
        use crate::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_demux::FilterOpenType;
        use maleicacid_tuner_hal2_domain_request::DvrFilterLinkRequest;
        use std::sync::{Arc, Mutex};

        for explicit_detach in [false, true] {
            for with_sibling in [false, true] {
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                let parent = open_demux_for_close_test(&runtime);
                let dvr = open_record_dvr_for_close_test(&runtime, &parent, 8192);
                configure_record_dvr_for_close_test(&runtime, &dvr);
                let open_filter = || {
                    open_filter_for_close_test(&runtime, &parent, FilterOpenType::TsRecord, 4096)
                };
                let change_relation = |filter: &RuntimeObjectEntry, attach| {
                    ObjectMethodUseCase::execute_after_live(
                        &runtime,
                        dvr.object_id(),
                        dvr.generation(),
                        AidlObjectKind::Dvr,
                        || -> Result<_, HalError> {
                            let request = DvrFilterLinkRequest {
                                filter_id: filter.object_id().0,
                                filter_generation: filter.generation().0,
                            };
                            let method = if attach {
                                AidlMethodCall::DvrAttachFilter(request)
                            } else {
                                AidlMethodCall::DvrDetachFilter(request)
                            };
                            Ok((method, request))
                        },
                        |runtime, dispatch, request| {
                            if attach {
                                runtime.attach_dvr_filter_for_object(
                                    dvr.object_id(),
                                    dvr.generation(),
                                    AidlObjectId(request.filter_id),
                                    AidlObjectGeneration(request.filter_generation),
                                    dispatch,
                                )
                            } else {
                                runtime.detach_dvr_filter_for_object(
                                    dvr.object_id(),
                                    dvr.generation(),
                                    AidlObjectId(request.filter_id),
                                    AidlObjectGeneration(request.filter_generation),
                                    dispatch,
                                )
                            }
                        },
                    )
                    .unwrap();
                };
                let filter = open_filter();
                change_relation(&filter, true);
                let sibling = with_sibling.then(open_filter);
                if let Some(sibling) = sibling.as_ref() {
                    change_relation(sibling, true);
                }
                let flush = || {
                    ObjectMethodUseCase::execute_after_live(
                        &runtime,
                        dvr.object_id(),
                        dvr.generation(),
                        AidlObjectKind::Dvr,
                        || -> Result<_, HalError> { Ok((AidlMethodCall::DvrFlush, ())) },
                        |runtime, dispatch, ()| {
                            runtime.flush_dvr_for_object(
                                dvr.object_id(),
                                dvr.generation(),
                                dispatch,
                            )
                        },
                    )
                    .unwrap();
                };
                flush();
                if explicit_detach {
                    change_relation(&filter, false);
                }
                let relation = || {
                    let guard = runtime.lock().unwrap();
                    let snapshot = guard
                        .registry()
                        .demux_runtime(guard.registry().demux_ids()[0])
                        .unwrap()
                        .dvr_snapshot(i32::try_from(dvr.ledger_id.0).unwrap())
                        .unwrap();
                    (
                        snapshot.record_filter_relation_generation,
                        snapshot.attached_record_filters,
                    )
                };
                let (generation_before, attached_before) = relation();
                assert_eq!(
                    attached_before.len(),
                    usize::from(with_sibling) + usize::from(!explicit_detach)
                );
                close_public_object_for_test(&runtime, &filter, AidlMethodCall::FilterClose);
                let (generation_after, attached_after) = relation();
                assert_eq!(
                    generation_after,
                    generation_before + u64::from(!explicit_detach)
                );
                assert_eq!(
                    attached_after,
                    sibling
                        .iter()
                        .map(|entry| i32::try_from(entry.ledger_id.0).unwrap())
                        .collect()
                );
                flush();
                flush();
                if let Some(sibling) = sibling {
                    close_public_object_for_test(&runtime, &sibling, AidlMethodCall::FilterClose);
                    flush();
                }
                close_public_object_for_test(&runtime, &dvr, AidlMethodCall::DvrClose);
            }
        }
    }

    #[test]
    fn public_dvr_close_after_record_event_overflow_preserves_other_filters() {
        use crate::registry::DemuxRuntimeId;
        use crate::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeState, FilterConfig, FilterConfigKind, FilterOpenType, FilterRuntimeState,
            PesSettings, PipelineGeneratedEvent, RecordIndexSettings, TsInputOrigin,
            ValidatedPacketIngressRequest, ValidatedTsPacket, DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
        };
        use maleicacid_tuner_hal2_domain_request::{
            DvrFilterLinkRequest, FilterDelayHintKind, FilterDelayHintRequest,
            RuntimeExecutableRequest,
        };
        use std::sync::{Arc, Mutex};
        let capacity =
            crate::CapabilitySnapshot::product_default().filter_pending_event_capacity_per_filter;
        // N+1個目の通知上限超過より先に遅延通知やDVR容量不足を発生させない。
        let delay_bytes = (capacity + 2) * TS_PACKET_SIZE;
        for record_sibling in [false, true] {
            for count in [capacity, capacity + 1] {
                for flush_first in [false, true] {
                    for close_record_first in [false, true] {
                        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                        let parent = open_demux_for_close_test(&runtime);
                        let dvr = open_record_dvr_for_close_test(
                            &runtime,
                            &parent,
                            i32::try_from(delay_bytes).unwrap(),
                        );
                        let dvr_call = |method,
                                        operation: fn(
                            &mut TunerServiceRuntime,
                            AidlObjectId,
                            AidlObjectGeneration,
                            crate::ObjectMethodExecutionToken,
                        )
                            -> Result<(), HalError>| {
                            ObjectMethodUseCase::execute_after_live(
                                &runtime,
                                dvr.object_id(),
                                dvr.generation(),
                                AidlObjectKind::Dvr,
                                || -> Result<_, HalError> { Ok((method, ())) },
                                |runtime, dispatch, ()| {
                                    operation(runtime, dvr.object_id(), dvr.generation(), dispatch)
                                },
                            )
                            .unwrap();
                        };
                        configure_record_dvr_for_close_test(&runtime, &dvr);
                        let failed = open_filter_for_close_test(
                            &runtime,
                            &parent,
                            FilterOpenType::TsRecord,
                            4096,
                        );
                        let sibling = open_filter_for_close_test(
                            &runtime,
                            &parent,
                            if record_sibling {
                                FilterOpenType::TsRecord
                            } else {
                                FilterOpenType::TsPes
                            },
                            4096,
                        );
                        for (filter, record) in [(&failed, true), (&sibling, record_sibling)] {
                            ObjectMethodUseCase::execute_after_live(
                                &runtime, filter.object_id(), filter.generation(), AidlObjectKind::Filter,
                                || -> Result<_, HalError> { Ok((AidlMethodCall::FilterConfigure(RuntimeExecutableRequest::ConfigureFilterByCurrentOpenType), ())) },
                                |runtime, dispatch, ()| runtime.configure_filter_runtime_for_object_with_current_open_type(filter.object_id(), filter.generation(), dispatch, |open_type| {
                                    Ok(FilterConfig {
                                        open_type,
                                        tpid: if record { 0x100 } else { 0x101 },
                                        kind: if record {
                                            FilterConfigKind::TsRecord(RecordIndexSettings {
                                                ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START, sc_index_type: RECORD_SC_TYPE_NONE, sc_index_mask: 0,
                                            })
                                        } else {
                                            FilterConfigKind::TsPes(PesSettings { stream_id: 0xffff, raw: false })
                                        },
                                    })
                                }),
                            ).unwrap();
                            ObjectMethodUseCase::execute_after_live(
                                &runtime,
                                filter.object_id(),
                                filter.generation(),
                                AidlObjectKind::Filter,
                                || -> Result<_, HalError> { Ok((AidlMethodCall::FilterStart, ())) },
                                |runtime, dispatch, ()| {
                                    runtime.start_filter_for_object(
                                        filter.object_id(),
                                        filter.generation(),
                                        dispatch,
                                    )
                                },
                            )
                            .unwrap();
                            if record {
                                ObjectMethodUseCase::execute_after_live(
                                    &runtime,
                                    dvr.object_id(),
                                    dvr.generation(),
                                    AidlObjectKind::Dvr,
                                    || -> Result<_, HalError> {
                                        let request = DvrFilterLinkRequest {
                                            filter_id: filter.object_id().0,
                                            filter_generation: filter.generation().0,
                                        };
                                        Ok((AidlMethodCall::DvrAttachFilter(request), request))
                                    },
                                    |runtime, dispatch, request| {
                                        runtime.attach_dvr_filter_for_object(
                                            dvr.object_id(),
                                            dvr.generation(),
                                            AidlObjectId(request.filter_id),
                                            AidlObjectGeneration(request.filter_generation),
                                            dispatch,
                                        )
                                    },
                                )
                                .unwrap();
                            }
                        }
                        let delay = |filter: &RuntimeObjectEntry, value| {
                            ObjectMethodUseCase::execute_after_live(
                                &runtime,
                                filter.object_id(),
                                filter.generation(),
                                AidlObjectKind::Filter,
                                || -> Result<_, HalError> {
                                    let request = FilterDelayHintRequest {
                                        kind: FilterDelayHintKind::DataSizeDelayBytes,
                                        value,
                                    };
                                    Ok((AidlMethodCall::FilterSetDelayHint(request), request))
                                },
                                |runtime, dispatch, request| {
                                    runtime.set_filter_delay_hint_for_object(
                                        filter.object_id(),
                                        filter.generation(),
                                        request,
                                        dispatch,
                                    )
                                },
                            )
                            .unwrap();
                        };
                        delay(&failed, i64::try_from(delay_bytes).unwrap());
                        if record_sibling {
                            delay(&sibling, 376);
                        }
                        dvr_call(
                            AidlMethodCall::DvrStart,
                            TunerServiceRuntime::start_dvr_for_object,
                        );
                        let demux_id = DemuxRuntimeId(i32::try_from(parent.ledger_id.0).unwrap());
                        let failed_id = i32::try_from(failed.ledger_id.0).unwrap();
                        let sibling_id = i32::try_from(sibling.ledger_id.0).unwrap();
                        let feed = |pid: u16, cc: u8| {
                            let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
                            let mut ts = [0xff; 188];
                            ts[..5].copy_from_slice(&[
                                0x47,
                                0x40 | ((pid >> 8) as u8),
                                pid as u8,
                                0x30 | cc,
                                173,
                            ]);
                            ts[5] = 0;
                            ts[178..].copy_from_slice(&pes);
                            let validated = ValidatedTsPacket::validate(&ts).unwrap();
                            let mut guard = runtime.lock().unwrap();
                            guard
                                .registry_mut()
                                .demux_runtime_mut(demux_id)
                                .unwrap()
                                .push_validated_ts_packet_from_typed_request(
                                    ValidatedPacketIngressRequest::new(
                                        &validated,
                                        TsInputOrigin::frontend(1),
                                    ),
                                )
                        };
                        for i in 0..count {
                            let _ = feed(0x100, (i & 15) as u8);
                        }
                        let assert_states = |failed_expected| {
                            let guard = runtime.lock().unwrap();
                            let demux = guard.registry().demux_runtime(demux_id).unwrap();
                            assert_eq!(demux.state(), DemuxRuntimeState::Open);
                            assert_eq!(
                                demux.filter_snapshot(sibling_id).unwrap().state,
                                FilterRuntimeState::Started
                            );
                            if let Some(state) = failed_expected {
                                assert_eq!(demux.filter_snapshot(failed_id).unwrap().state, state);
                            } else {
                                assert!(demux.filter_snapshot(failed_id).is_err());
                            }
                        };
                        let failed_state = if count > capacity {
                            FilterRuntimeState::Failed
                        } else {
                            FilterRuntimeState::Started
                        };
                        assert_states(Some(failed_state));
                        dvr_call(
                            AidlMethodCall::DvrStop,
                            TunerServiceRuntime::stop_dvr_for_object,
                        );
                        if close_record_first {
                            close_public_object_for_test(
                                &runtime,
                                &failed,
                                AidlMethodCall::FilterClose,
                            );
                        }
                        let expected = (!close_record_first).then_some(failed_state);
                        if flush_first {
                            dvr_call(
                                AidlMethodCall::DvrFlush,
                                TunerServiceRuntime::flush_dvr_for_object,
                            );
                            dvr_call(
                                AidlMethodCall::DvrFlush,
                                TunerServiceRuntime::flush_dvr_for_object,
                            );
                            assert_states(expected);
                        }
                        close_public_object_for_test(&runtime, &dvr, AidlMethodCall::DvrClose);
                        assert_states(expected);
                        if record_sibling {
                            let guard = runtime.lock().unwrap();
                            let demux = guard.registry().demux_runtime(demux_id).unwrap();
                            assert_eq!(demux.filter_snapshot(sibling_id).unwrap().queued_bytes, 0);
                        } else {
                            // 無関係のPESはclose後も別PIDのpayloadを配送する。
                            let report = feed(0x101, 0);
                            assert!(report.observations().generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::PesPacketReady { filter_id, packet, .. } if *filter_id == sibling_id && packet.raw_bytes == [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55])));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_close_retains_demux_dvr_and_filter_reservations_until_runner_returns() {
        use crate::{WorkerContext, WorkerRuntime};
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let open_demux = || {
            runtime
                .lock()
                .unwrap()
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .unwrap()
        };
        // 親を残したまま子を個別closeし、別のDemux closeと競合させる。
        let parent = open_demux();
        let demux = open_demux();
        let open_dvr =
            || crate::tests::open_committed_test_dvr(&runtime, &parent, DvrOpenKind::Record);
        let open_filter = || {
            crate::tests::open_committed_test_filter(
                &runtime,
                &parent,
                maleicacid_tuner_hal2_demux::FilterOpenType::TsRaw,
                true,
            )
        };
        let dvr = open_dvr();
        let filter = open_filter();

        type CloseJob = (
            RuntimeObjectEntry,
            Option<CloseCleanupAttemptIdentity>,
            AidlMethodCall,
        );
        let (finished_tx, finished_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let worker_runtime = Arc::clone(&runtime);
        let resume_rx = Mutex::new(resume_rx);
        let reaper = WorkerRuntime::start_reaper_queue(
            crate::CapabilitySnapshot::product_default().cleanup_reaper_capacity,
            "product-mixed-close-overlap",
            Arc::new(
                move |(entry, completion, method): CloseJob, _: _, _: WorkerContext| {
                    {
                        let mut runtime = worker_runtime.lock().unwrap();
                        let Some(completion) = completion else {
                            // 前景closeが完了した旧keyは物理処理を繰り返さず予約だけ返す。
                            let disposition = crate::aidl_object_cleanup_disposition(
                                &runtime,
                                entry.object_id(),
                                entry.generation(),
                                entry.object_kind(),
                            )
                            .unwrap();
                            assert!(disposition.recovery_settled());
                            return;
                        };
                        let failure = ObjectCloseCleanupFailure::new(
                            CleanupStep::ReleaseBackend,
                            HalError::cleanup_failed("mixed close test", "backend failure"),
                        );
                        assert!(
                            finish_simulated_close(&mut runtime, completion, Err(failure)).is_err()
                        );
                        assert_eq!(
                            runtime
                                .object_table()
                                .entry(entry.object_id())
                                .unwrap()
                                .lifecycle,
                            crate::RuntimeObjectLifecycle::CleanupPending {
                                step: CleanupStep::ReleaseBackend,
                            },
                        );
                        let plan = close_object_use_case(
                            &mut runtime,
                            entry.object_id(),
                            entry.generation(),
                            entry.object_kind(),
                            method,
                        )
                        .unwrap();
                        finish_simulated_public_close(&mut runtime, plan).unwrap();
                    }
                    let _ = finished_tx.send((entry.object_id(), entry.generation()));
                    // 失敗時も送信側のdropでworkerを解放する。
                    let _ = resume_rx.lock().unwrap().recv();
                },
            ),
        )
        .unwrap();
        let enqueue_close = |entry: RuntimeObjectEntry, method: AidlMethodCall| {
            let key = (entry.object_id(), entry.generation());
            let completion = {
                let mut runtime = runtime.lock().unwrap();
                close_object_use_case(
                    &mut runtime,
                    key.0,
                    key.1,
                    entry.object_kind(),
                    method.clone(),
                )
                .unwrap()
                .begin_cleanup_attempt(&mut runtime)
                .unwrap()
                .completion
            };
            reaper
                .enqueue_reserved(
                    (entry, Some(completion), method),
                    [(key, CleanupStep::ReleaseBackend)],
                )
                .unwrap();
            key
        };
        let keys = [
            enqueue_close(demux, AidlMethodCall::DemuxClose),
            enqueue_close(dvr, AidlMethodCall::DvrClose),
            enqueue_close(filter, AidlMethodCall::FilterClose),
        ];
        let first = finished_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = finished_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(first, second);
        assert!(keys[..2].contains(&first) && keys[..2].contains(&second));
        assert_eq!(
            keys.iter()
                .filter(|key| reaper.pending_value(key).unwrap().is_some())
                .count(),
            3,
        );

        // 旧runnerが返る前に再openし、同じ種類の新しいcloseも予約する。
        let next_demux = enqueue_close(open_demux(), AidlMethodCall::DemuxClose);
        let next_dvr = enqueue_close(open_dvr(), AidlMethodCall::DvrClose);
        assert_eq!(
            keys.iter()
                .chain([&next_demux, &next_dvr])
                .filter(|key| reaper.pending_value(key).unwrap().is_some())
                .count(),
            5,
        );
        resume_tx.send(()).unwrap();
        assert_eq!(
            finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            keys[2]
        );
        let next_filter = enqueue_close(open_filter(), AidlMethodCall::FilterClose);
        for (previous, next) in keys.into_iter().zip([next_demux, next_dvr, next_filter]) {
            assert_ne!(previous.0, next.0);
            assert!(reaper.pending_value(&next).unwrap().is_some());
        }
        assert!(reaper.pending_value(&keys[2]).unwrap().is_some());
        let all_keys = [keys[0], keys[1], keys[2], next_demux, next_dvr, next_filter];
        for _ in 1..all_keys.len() {
            resume_tx.send(()).unwrap();
        }
        reaper
            .wait_until_released(
                all_keys.each_ref(),
                std::time::Instant::now() + Duration::from_secs(10),
            )
            .unwrap();
        for _ in keys.len()..all_keys.len() {
            let finished = finished_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!([next_demux, next_dvr, next_filter].contains(&finished));
        }
        // 同じ親でRecord DVRを再取得する。完了済みの2世代が両laneに残る間に
        // 3世代目のcloseも受付できるので、2世代は種類ごとの実行時上限ではない。
        let first_dvr = enqueue_close(open_dvr(), AidlMethodCall::DvrClose);
        assert_eq!(
            finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            first_dvr
        );
        let second_dvr = enqueue_close(open_dvr(), AidlMethodCall::DvrClose);
        assert_eq!(
            finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            second_dvr
        );
        let third_dvr = enqueue_close(open_dvr(), AidlMethodCall::DvrClose);
        let triple = [first_dvr, second_dvr, third_dvr];
        assert_ne!(first_dvr, second_dvr);
        assert_ne!(second_dvr, third_dvr);
        assert_ne!(first_dvr, third_dvr);
        for key in triple {
            assert!(reaper.pending_value(&key).unwrap().is_some());
        }
        for _ in triple {
            resume_tx.send(()).unwrap();
        }
        assert_eq!(
            finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            third_dvr
        );
        reaper
            .wait_until_released(
                triple.each_ref(),
                std::time::Instant::now() + Duration::from_secs(10),
            )
            .unwrap();

        let guard = runtime.lock().unwrap();
        for key in all_keys.into_iter().chain(triple) {
            assert!(reaper.pending_value(&key).unwrap().is_none());
            assert_eq!(
                guard.object_table().entry(key.0).unwrap().lifecycle,
                crate::RuntimeObjectLifecycle::Closed,
            );
        }
        assert_eq!(
            guard
                .object_table()
                .entry(parent.object_id())
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Live,
        );
        drop(guard);

        // 両laneを止めたまま、受付後に前景で再closeできる経路を通す。
        // 1つのRecord DVRの公開枠でも閉じた旧keyがqueueの容量まで残り得る。
        let mut saturated = Vec::new();
        for _ in 0..2 {
            let dvr = enqueue_close(open_dvr(), AidlMethodCall::DvrClose);
            assert_eq!(
                finished_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                dvr
            );
            saturated.push(dvr);
        }
        let capacity = crate::CapabilitySnapshot::product_default().cleanup_reaper_capacity;
        for index in saturated.len()..=capacity {
            let entry = open_dvr();
            let key = (entry.object_id(), entry.generation());
            let begin_close = |runtime: &mut TunerServiceRuntime| {
                close_object_use_case(
                    runtime,
                    key.0,
                    key.1,
                    AidlObjectKind::Dvr,
                    AidlMethodCall::DvrClose,
                )
                .unwrap()
                .begin_cleanup_attempt(runtime)
                .unwrap()
                .completion
            };
            let mut runtime = runtime.lock().unwrap();
            let completion = begin_close(&mut runtime);
            let failure = ObjectCloseCleanupFailure::new(
                CleanupStep::ReleaseBackend,
                HalError::cleanup_failed("record DVR close test", "backend failure"),
            );
            assert!(finish_simulated_close(&mut runtime, completion, Err(failure)).is_err());
            let admission = reaper.enqueue_reserved(
                (entry.clone(), None, AidlMethodCall::DvrClose),
                [(key, CleanupStep::ReleaseBackend)],
            );
            if index == capacity {
                assert!(matches!(admission, Err(HalError::Busy { .. })));
                assert!(reaper.pending_value(&key).unwrap().is_none());
            } else {
                admission.unwrap();
                saturated.push(key);
            }
            let plan = close_object_use_case(
                &mut runtime,
                key.0,
                key.1,
                AidlObjectKind::Dvr,
                AidlMethodCall::DvrClose,
            )
            .unwrap();
            finish_simulated_public_close(&mut runtime, plan).unwrap();
        }
        assert_eq!(saturated.len(), capacity);
        for key in &saturated {
            assert!(reaper.pending_value(key).unwrap().is_some());
        }
        resume_tx.send(()).unwrap();
        resume_tx.send(()).unwrap();
        for key in &saturated {
            reaper
                .wait_until_released([key], std::time::Instant::now() + Duration::from_secs(10))
                .unwrap();
        }
    }

    #[test]
    fn product_reaper_reservation_capacity_does_not_define_worker_parallelism() {
        use crate::worker_runtime::{WorkerContext, WorkerRuntime, WorkerRuntimeReaperPending};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::{Duration, Instant};

        let capacity = crate::CapabilitySnapshot::product_default().cleanup_reaper_capacity;
        assert_eq!(capacity, 176);
        let concurrency = 2;
        let (started_tx, started_rx) = mpsc::channel::<usize>();
        let (resume_tx, resume_rx) = mpsc::channel::<()>();
        let resume_rx = Arc::new(Mutex::new(resume_rx));
        let runner = Arc::new(
            move |key: usize,
                  _: WorkerRuntimeReaperPending<usize, CleanupStep>,
                  _: WorkerContext| {
                started_tx.send(key).unwrap();
                resume_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            },
        );
        let reaper = WorkerRuntime::start_reaper_queue::<usize, CleanupStep, usize>(
            capacity,
            "product-cleanup-bounded-pool",
            runner,
        )
        .unwrap();

        for key in 0..capacity {
            reaper
                .enqueue_reserved(key, [(key, CleanupStep::ReleaseBackend)])
                .expect("予約容量の範囲内");
        }
        let mut running = std::collections::BTreeSet::new();
        for _ in 0..concurrency {
            running.insert(started_rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        // 2件が実際に開始できることを確認する。lane上限はcontrol側の試験で検証する。
        assert_eq!(running.len(), concurrency);
        assert!(matches!(
            reaper.reserve_pending([(capacity, CleanupStep::ReleaseBackend)]),
            Err(maleicacid_tuner_hal2_common::HalError::Busy { .. })
        ));
        for _ in 0..capacity {
            resume_tx.send(()).unwrap();
        }
        for _ in concurrency..capacity {
            running.insert(started_rx.recv_timeout(Duration::from_secs(10)).unwrap());
        }
        assert_eq!(running.len(), capacity);
        let deadline = Instant::now() + Duration::from_secs(10);
        for key in 0..capacity {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "回収group返却が期限を超過しました");
            reaper
                .wait_until_released([&key], std::time::Instant::now() + remaining)
                .expect("回収groupを解放");
        }
        assert!(reaper
            .reserve_pending([(capacity, CleanupStep::ReleaseBackend)])
            .is_ok());
    }

    #[test]
    fn begin_close_cascade_moves_live_object_to_closing() {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(1),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(1),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");

        begin_object_close_cascade(
            &mut runtime,
            AidlObjectId(1),
            AidlObjectGeneration(1),
            CleanupStep::StopWorker,
        )
        .expect("begin close succeeds");
    }

    #[test]
    fn begin_close_cascade_rejects_second_begin_for_same_target_object() {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(2),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(2),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");

        begin_object_close_cascade(
            &mut runtime,
            AidlObjectId(2),
            AidlObjectGeneration(1),
            CleanupStep::StopWorker,
        )
        .expect("first begin close succeeds");

        assert!(begin_object_close_cascade(
            &mut runtime,
            AidlObjectId(2),
            AidlObjectGeneration(1),
            CleanupStep::UnregisterRuntime,
        )
        .is_err());
        assert_eq!(
            runtime
                .object_table()
                .entry(AidlObjectId(2))
                .expect("object remains tracked")
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closing {
                step: CleanupStep::StopWorker
            }
        );
    }

    fn runtime_with_filter_for_close_attempt(object_id: i64) -> TunerServiceRuntime {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(object_id),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(object_id),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");
        runtime
    }

    fn begin_filter_close_plan(
        runtime: &mut TunerServiceRuntime,
        object_id: i64,
    ) -> ObjectCloseUseCasePlan {
        close_object_use_case(
            runtime,
            AidlObjectId(object_id),
            AidlObjectGeneration(1),
            AidlObjectKind::Filter,
            AidlMethodCall::FilterClose,
        )
        .expect("filter close plan begins")
    }

    #[test]
    fn demux_close_unregisters_runtime_while_start_guard_is_active() {
        use crate::boot::{FrontendProbeOutcome, ServiceBootOutcome};
        use crate::registry::{
            FrontendCapabilitySnapshot, FrontendRuntimeId, FrontendScalarCapability,
            SatellitePowerTopology,
        };
        use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendSystem};
        use maleicacid_tuner_hal2_demux::{FilterOpenType, OpenFilterRequest};

        let frontend_id = 1_000_000;
        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(frontend_id),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/px4video0".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 110_642_857,
                        max_frequency_hz: 767_642_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0000,
                    isdbt_segment: Some(crate::registry::IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready,
        );

        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsRaw,
                    buffer_size: 4096,
                    callback_present: false,
                },
            )
            .unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, frontend_id)
            .unwrap();

        let demux_object_id = AidlObjectId(90);
        let filter_object_id = AidlObjectId(91);
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: demux_object_id,
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(i64::from(demux.id.0)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .unwrap();
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: filter_object_id,
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(i64::from(filter.id.0)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Demux {
                    demux: demux_object_id,
                    generation: AidlObjectGeneration(1),
                },
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .unwrap();

        let start_guard = runtime
            .try_begin_frontend_demux_start(FrontendRuntimeId(frontend_id))
            .unwrap()
            .unwrap();

        let first = close_object_use_case(
            &mut runtime,
            demux_object_id,
            AidlObjectGeneration(1),
            AidlObjectKind::Demux,
            AidlMethodCall::DemuxClose,
        )
        .unwrap()
        .begin_cleanup_attempt(&mut runtime)
        .unwrap();

        // START一回性guardはrelation変更やcloseの拒否条件ではない。
        ObjectRuntimeCleanupCommand::new(
            first.cascade_entries.clone(),
            ObjectCleanupExecutionFence::new(
                runtime.object_table(),
                first.completion.object_id,
                first.completion.generation,
                Some(first.completion.key),
            ),
        )
        .execute(&mut runtime)
        .expect("START中もdemuxと子filterを解除できる");
        assert!(runtime.registry().demux(demux.id).is_none());
        assert!(runtime.registry().filter(filter.id).is_none());
        assert!(runtime
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .is_empty());
        finish_simulated_close(&mut runtime, first.completion, Ok(()))
            .expect("close所有者が終端を確定する");
        assert_eq!(
            runtime
                .object_table()
                .entry(demux_object_id)
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
        assert_eq!(
            runtime
                .object_table()
                .entry(filter_object_id)
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
        start_guard.release();
    }

    #[test]
    fn close_cleanup_authority_can_cross_the_reaper_thread_boundary() {
        fn assert_send<T: Send>() {}

        assert_send::<CloseCleanupAuthority>();
    }

    #[test]
    fn dropped_cleanup_authority_is_reissued_before_side_effects_start() {
        let mut runtime = runtime_with_filter_for_close_attempt(3);
        let first = begin_filter_close_plan(&mut runtime, 3);
        drop(first);

        let retry = begin_filter_close_plan(&mut runtime, 3);
        let _attempt = retry
            .begin_cleanup_attempt(&mut runtime)
            .expect("dropped authority leaves the obligation reissuable");
    }

    #[test]
    fn drop_leak_quarantine_cannot_preempt_an_active_close_cleanup() {
        let mut runtime = runtime_with_filter_for_close_attempt(30);
        let first = begin_filter_close_plan(&mut runtime, 30)
            .begin_cleanup_attempt(&mut runtime)
            .expect("既存closeがcleanup実行権限を獲得する");
        let failure_state = runtime.failure_state();
        assert!(matches!(
            quarantine_object_drop_leak_use_case(
                &mut runtime,
                AidlObjectId(30),
                AidlObjectGeneration(1)
            )
            .expect("既存cleanupの権限競合は異常ではない"),
            ObjectDropLeakQuarantineStart::ExistingCleanup
        ));
        assert!(!failure_state.snapshot().service_critical);
        assert!(matches!(
            runtime
                .object_table()
                .entry(AidlObjectId(30))
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closing { .. }
        ));

        let result = finish_simulated_close(
            &mut runtime,
            first.completion,
            Err(ObjectCloseCleanupFailure::new(
                CleanupStep::ReleaseBackend,
                HalError::cleanup_failed("テスト", "先行cleanup失敗"),
            )),
        );
        assert!(result.is_err());
        let _plan = quarantine_object_drop_leak_use_case(
            &mut runtime,
            AidlObjectId(30),
            AidlObjectGeneration(1),
        )
        .expect("先行cleanup実行権限解放後は隔離できる")
        .expect_prepared();
        assert_eq!(
            runtime
                .object_table()
                .entry(AidlObjectId(30))
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Quarantined
        );
    }

    #[test]
    fn issued_close_authority_cannot_start_after_quarantine_handoff() {
        let object_id = AidlObjectId(450);
        let generation = AidlObjectGeneration(1);
        let mut txn = ObjectCloseTxn::new();
        let authority = txn
            .issue_cleanup_authority(object_id, generation)
            .expect("close権限を取得する");
        txn.begin_quarantined_cleanup(object_id, generation, [])
            .expect("外部cleanup開始前に隔離権限へ移管する");
        assert!(
            txn.begin_cleanup_attempt(object_id, generation, authority)
                .is_err(),
            "隔離後に古いclose権限で物理cleanupを再開始してはならない"
        );
        assert!(txn.has_outstanding_obligation(object_id, generation));
    }

    #[test]
    fn quarantine_handoff_completion_is_order_independent() {
        let root = AidlObjectId(430);
        let generation = AidlObjectGeneration(1);
        let notifier = (AidlObjectId(431), generation);
        let mut txn = ObjectCloseTxn::new();
        txn.begin_quarantined_cleanup(root, generation, [notifier])
            .expect("回収対象を一度だけ登録");
        assert!(!txn
            .accept_quarantine_cleanup_report(
                root,
                generation,
                &[(notifier, DvrNotifierStopConfirmation::Confirmed)]
            )
            .expect("後片付けreportを登録"));
        assert!(txn.has_outstanding_obligation(root, generation));
        assert!(txn.issue_cleanup_authority(root, generation).is_err());
        assert_eq!(txn.notifier_joined(notifier), vec![(root, generation)]);
        assert!(!txn.has_outstanding_obligation(root, generation));
        assert!(txn.notifier_joined(notifier).is_empty());

        // Supervisorの回収完了通知が物理cleanup reportより先に到着する場合。
        let mut txn = ObjectCloseTxn::new();
        txn.begin_quarantined_cleanup(root, generation, [notifier])
            .expect("次のテストownerを登録");
        assert!(txn.notifier_joined(notifier).is_empty());
        assert!(txn.has_outstanding_obligation(root, generation));
        assert!(txn
            .accept_quarantine_cleanup_report(
                root,
                generation,
                &[(notifier, DvrNotifierStopConfirmation::Confirmed)]
            )
            .expect("先に届いたjoinを保持して完了を認める"));
        assert!(!txn.has_outstanding_obligation(root, generation));
    }

    #[test]
    fn quarantine_handoff_retains_obligation_until_both_notifiers_join() {
        let root = AidlObjectId(460);
        let generation = AidlObjectGeneration(1);
        let first = (AidlObjectId(461), generation);
        let second = (AidlObjectId(462), generation);
        let mut txn = ObjectCloseTxn::new();
        txn.begin_quarantined_cleanup(root, generation, [first, second])
            .unwrap();
        assert!(!txn
            .accept_quarantine_cleanup_report(
                root,
                generation,
                &[
                    (first, DvrNotifierStopConfirmation::Confirmed),
                    (second, DvrNotifierStopConfirmation::Confirmed)
                ]
            )
            .unwrap());
        assert!(txn.notifier_joined(first).is_empty());
        assert!(txn.has_outstanding_obligation(root, generation));
        assert_eq!(
            txn.quarantine_cleanup_status(root, generation),
            Some(QuarantineCleanupStatus::Supervised)
        );
        assert!(txn.notifier_joined(first).is_empty());
        assert_eq!(txn.notifier_joined(second), vec![(root, generation)]);
        assert!(!txn.has_outstanding_obligation(root, generation));
    }

    #[test]
    fn quarantine_handoff_cannot_be_finished_by_a_different_generation() {
        let root = AidlObjectId(440);
        let generation = AidlObjectGeneration(1);
        let notifier = (AidlObjectId(441), generation);
        let mut txn = ObjectCloseTxn::new();
        txn.begin_quarantined_cleanup(root, generation, [notifier])
            .expect("後片付けowner登録");
        assert!(!txn
            .accept_quarantine_cleanup_report(
                root,
                generation,
                &[(notifier, DvrNotifierStopConfirmation::Confirmed)]
            )
            .expect("Worker回収を待つ"));
        assert!(txn
            .notifier_joined((AidlObjectId(441), AidlObjectGeneration(2)))
            .is_empty());
        assert!(txn.has_outstanding_obligation(root, generation));
        assert_eq!(txn.notifier_joined(notifier), vec![(root, generation)]);
        assert!(!txn.has_outstanding_obligation(root, generation));
    }

    #[test]
    fn recovery_request_preserves_the_first_time_and_same_generation() {
        let mut txn = ObjectCloseTxn::new();
        let id = AidlObjectId(438);
        let generation = AidlObjectGeneration(2);
        let stale = AidlObjectGeneration(1);
        let first = Instant::now();
        let later = first + std::time::Duration::from_secs(1);

        assert!(!txn.request_recovery(id, generation, first));
        let authority = txn.issue_cleanup_authority(id, generation).unwrap();
        assert!(!txn.request_recovery(id, stale, first));
        assert!(txn.request_recovery(id, generation, first));
        assert!(txn.request_recovery(id, generation, later));
        txn.finish_recovery_admission(id, stale);
        assert_eq!(
            txn.recovery_requests().collect::<Vec<_>>(),
            [(id, generation, first)]
        );
        let attempt = txn
            .begin_cleanup_attempt(id, generation, authority)
            .unwrap();
        txn.finish_cleanup_attempt(id, generation, attempt, true)
            .unwrap();
        assert!(txn.recovery_requests().next().is_none());
    }

    #[test]
    fn failed_physical_quarantine_report_preserves_fence_and_requests_fail_stop() {
        use crate::{aidl_object_cleanup_disposition, AidlObjectCleanupDisposition};

        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .map(|(entry, _)| entry)
            .unwrap();
        let (object_id, generation) = (demux.object_id(), demux.generation());
        let _plan = quarantine_object_drop_leak_use_case(&mut runtime, object_id, generation)
            .unwrap()
            .expect_prepared();
        let disposition = |runtime: &TunerServiceRuntime| {
            aidl_object_cleanup_disposition(runtime, object_id, generation, AidlObjectKind::Demux)
                .unwrap()
        };
        assert_eq!(
            disposition(&runtime),
            AidlObjectCleanupDisposition::QuarantineAwaitingReport
        );
        assert!(!runtime.failure_state().snapshot().service_critical);
        let mut report = ObjectCleanupExecutionReport::new();
        report.push(ObjectCleanupStepOutcome::Runtime {
            kind: ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister,
            cascade_entries: vec![],
            result: Err(ObjectCloseCleanupFailure::new(
                CleanupStep::UnregisterRuntime,
                HalError::cleanup_failed("隔離", "物理回収失敗を注入"),
            )),
        });
        assert!(QuarantineCleanupReport {
            owner: runtime.object_table().domain_cleanup_identity().clone(),
            object_id,
            generation,
            report
        }
        .finish(&mut runtime)
        .0
        .is_err());
        assert_eq!(
            disposition(&runtime),
            AidlObjectCleanupDisposition::QuarantineAwaitingReport
        );
        assert!(runtime.failure_state().snapshot().service_critical);
        assert!(quarantine_object_drop_leak_use_case(&mut runtime, object_id, generation).is_err());
    }

    #[test]
    fn supervised_notifier_handoff_requires_matching_unregister_and_no_other_failures() {
        let pending = ObjectCleanupStepOutcome::Artifact {
            kind: ObjectArtifactCleanupKind::DvrStatusNotifier,
            target: ObjectCleanupObjectTarget::new(
                AidlObjectKind::Dvr,
                AidlObjectId(17),
                AidlObjectGeneration(2),
            ),
            result: Err(ObjectCloseCleanupFailure::new(
                CleanupStep::StopWorker,
                HalError::WorkerCleanupFailed {
                    kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing,
                },
            )),
        };
        let mut report = ObjectCleanupExecutionReport::new();
        report.push(pending);
        assert_eq!(drop_leak_cleanup_supervised_targets(&report), None);

        let mut safe = ObjectCleanupExecutionReport::new();
        safe.push(report.outcomes()[0].clone());
        safe.push(ObjectCleanupStepOutcome::Runtime {
            kind: ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister,
            cascade_entries: vec![RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Dvr,
                object_id: AidlObjectId(17),
                generation: AidlObjectGeneration(2),
                ledger_id: LedgerId(17),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Quarantined,
            }],
            result: Ok(()),
        });
        assert_eq!(
            drop_leak_cleanup_supervised_targets(&safe),
            Some(vec![(AidlObjectId(17), AidlObjectGeneration(2))])
        );
        safe.push(ObjectCleanupStepOutcome::Artifact {
            kind: ObjectArtifactCleanupKind::OwnerCallbackRegistration,
            target: ObjectCleanupObjectTarget::new(
                AidlObjectKind::Dvr,
                AidlObjectId(17),
                AidlObjectGeneration(2),
            ),
            result: Err(ObjectCloseCleanupFailure::new(
                CleanupStep::UnregisterRuntime,
                HalError::cleanup_failed("callback store", "解除失敗"),
            )),
        });
        assert_eq!(drop_leak_cleanup_supervised_targets(&safe), None);
    }

    #[test]
    fn cleanup_attempt_fence_allows_only_one_side_effect_executor() {
        let mut runtime = runtime_with_filter_for_close_attempt(30);
        let first = begin_filter_close_plan(&mut runtime, 30);
        let competing = begin_filter_close_plan(&mut runtime, 30);

        let _attempt = first
            .begin_cleanup_attempt(&mut runtime)
            .expect("first cleanup attempt starts");
        assert!(competing.begin_cleanup_attempt(&mut runtime).is_err());
    }

    #[test]
    fn stale_cleanup_completion_cannot_finish_a_retried_attempt() {
        let mut runtime = runtime_with_filter_for_close_attempt(31);
        let first = begin_filter_close_plan(&mut runtime, 31)
            .begin_cleanup_attempt(&mut runtime)
            .expect("first cleanup attempt starts");
        let stale_completion = CloseCleanupAttemptIdentity {
            owner: first.completion.owner.clone(),
            object_id: first.completion.object_id,
            generation: first.completion.generation,
            key: first.completion.key,
        };
        let first_result = finish_simulated_close(
            &mut runtime,
            first.completion,
            Err(ObjectCloseCleanupFailure::new(
                CleanupStep::ReleaseBackend,
                HalError::cleanup_failed("first cleanup attempt", "injected cleanup failure"),
            )),
        );
        assert!(first_result.is_err());

        let retry = begin_filter_close_plan(&mut runtime, 31)
            .begin_cleanup_attempt(&mut runtime)
            .expect("retry cleanup attempt starts");
        assert!(finish_simulated_close(&mut runtime, stale_completion, Ok(())).is_err());
        finish_simulated_close(&mut runtime, retry.completion, Ok(()))
            .expect("current cleanup attempt can finish");
    }

    #[test]
    fn closed_filter_is_not_idempotent_complete() {
        let mut runtime = runtime_with_filter_for_close_attempt(41);
        let close_plan = begin_filter_close_plan(&mut runtime, 41);
        let cleanup_attempt = close_plan
            .begin_cleanup_attempt(&mut runtime)
            .expect("cleanup試行開始が成功する");
        finish_simulated_close(&mut runtime, cleanup_attempt.completion, Ok(()))
            .expect("filter closeが成功する");

        assert!(!ObjectCloseTxn::is_idempotent_complete(
            &runtime,
            AidlObjectId(41),
            AidlObjectGeneration(1),
            AidlObjectKind::Filter,
        )
        .expect("Closed filterのidentityを引き続き読める"));
    }

    #[test]
    fn finish_close_use_case_commits_after_successful_cleanup_report() {
        let mut runtime = runtime_with_filter_for_close_attempt(4);
        let close_plan = begin_filter_close_plan(&mut runtime, 4);
        let cleanup_attempt = close_plan
            .begin_cleanup_attempt(&mut runtime)
            .expect("cleanup試行開始が成功する");
        let completion = cleanup_attempt.completion;

        finish_simulated_close(&mut runtime, completion, Ok(())).expect("finish succeeds");

        assert_eq!(
            runtime
                .object_table()
                .entry(AidlObjectId(4))
                .expect("object remains tracked")
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
    }

    #[test]
    fn finish_close_use_case_marks_cleanup_failed_after_cleanup_failure() {
        let mut runtime = runtime_with_filter_for_close_attempt(5);
        let close_plan = begin_filter_close_plan(&mut runtime, 5);
        let cleanup_attempt = close_plan
            .begin_cleanup_attempt(&mut runtime)
            .expect("cleanup試行開始が成功する");
        let completion = cleanup_attempt.completion;

        let result = finish_simulated_close(
            &mut runtime,
            completion,
            Err(ObjectCloseCleanupFailure::new(
                CleanupStep::ReleaseBackend,
                HalError::cleanup_failed(
                    "object close domain cleanup test",
                    "domain cleanup failed for close use-case test",
                ),
            )),
        );

        assert!(result.is_err());
        assert_eq!(
            runtime
                .object_table()
                .entry(AidlObjectId(5))
                .expect("object remains tracked")
                .lifecycle,
            crate::RuntimeObjectLifecycle::CleanupPending {
                step: CleanupStep::ReleaseBackend
            }
        );
    }

    #[test]
    fn plan_and_begin_close_rejects_closed_object() {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(3),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(3),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: crate::RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");
        runtime
            .object_table_mut()
            .begin_close_cascade(
                AidlObjectId(3),
                AidlObjectGeneration(1),
                CleanupStep::ReleaseBackend,
            )
            .expect("begin close succeeds");
        runtime
            .object_table_mut()
            .commit_close_cascade(AidlObjectId(3), AidlObjectGeneration(1))
            .expect("commit close succeeds");

        assert!(plan_and_begin_object_close_command_dispatch(
            &mut runtime,
            AidlObjectId(3),
            AidlObjectGeneration(1),
            AidlObjectKind::Demux,
            CommandPlan::for_api(AidlObjectKind::Demux, AidlApi::DemuxClose)
                .expect("close command plan exists"),
            None,
            CleanupStep::StopWorker,
        )
        .is_err());
        assert_eq!(
            runtime
                .object_table()
                .entry(AidlObjectId(3))
                .expect("object remains tracked")
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
    }
}

#[cfg(test)]
mod frontend_root_reopen_tests {
    use super::*;
    use crate::boot::{FrontendProbeOutcome, ServiceBootOutcome};
    use crate::registry::{
        FrontendCapabilitySnapshot, FrontendRuntimeId, FrontendScalarCapability,
        SatellitePowerTopology,
    };
    use crate::RuntimeObjectLifecycleSnapshot;
    use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendSystem};
    use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlObjectKind};
    use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

    fn runtime_with_frontend(frontend_id: i32) -> TunerServiceRuntime {
        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(frontend_id),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 473_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0007,
                    isdbt_segment: Some(crate::registry::IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        runtime
    }

    #[test]
    fn active_frontend_lease_stays_unavailable_and_has_typed_diagnostic() {
        let frontend_id = 7;
        let mut runtime = runtime_with_frontend(frontend_id);
        let first = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .expect("最初のfrontend openが成功する");

        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry),
            Err(HalError::UnsupportedDetail {
                feature: "frontend.open",
                ..
            })
        ));

        let occupant = runtime
            .runtime_object_diagnostic_snapshots()
            .into_iter()
            .find(|snapshot| {
                snapshot.object_kind() == AidlObjectKind::Frontend
                    && snapshot.public_runtime_id().0 == i64::from(frontend_id)
            })
            .expect("active frontend occupantが診断に存在する");
        assert_eq!(occupant.object_id(), first.object_id());
        assert_eq!(occupant.generation(), first.generation());
        assert_eq!(occupant.lifecycle(), RuntimeObjectLifecycleSnapshot::Live);
    }

    #[test]
    fn cleanup_pending_frontend_reopens_only_after_close_owner_completion() {
        let frontend_id = 8;
        let mut runtime = runtime_with_frontend(frontend_id);
        let first = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .expect("最初のfrontend openが成功する");

        let first_close = crate::close_object_use_case(
            &mut runtime,
            first.object_id(),
            first.generation(),
            AidlObjectKind::Frontend,
            AidlMethodCall::FrontendClose,
        )
        .expect("close plan開始が成功する");
        let first_attempt = first_close
            .begin_cleanup_attempt(&mut runtime)
            .expect("最初のcleanup試行開始が成功する");
        finish_simulated_close(
            &mut runtime,
            first_attempt.completion,
            Err(crate::ObjectCloseCleanupFailure::new(
                CleanupStep::ReleaseBackend,
                HalError::cleanup_failed(
                    "Issue #181の遅延cleanup",
                    "worker cleanupは引き続きreaperが所有しています",
                ),
            )),
        )
        .expect_err("未完了cleanupがpendingのまま残る");

        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry),
            Err(HalError::UnsupportedDetail {
                feature: "frontend.open",
                ..
            })
        ));
        assert!(runtime
            .runtime_object_diagnostic_snapshots()
            .iter()
            .any(|snapshot| {
                snapshot.object_id() == first.object_id()
                    && matches!(
                        snapshot.lifecycle(),
                        RuntimeObjectLifecycleSnapshot::CleanupPending { .. }
                    )
            }));

        let retry_close = crate::close_object_use_case(
            &mut runtime,
            first.object_id(),
            first.generation(),
            AidlObjectKind::Frontend,
            AidlMethodCall::FrontendClose,
        )
        .expect("既存close ownerがretryを受理する");
        let retry_attempt = retry_close
            .begin_cleanup_attempt(&mut runtime)
            .expect("retry cleanup試行開始が成功する");
        finish_simulated_close(&mut runtime, retry_attempt.completion, Ok(()))
            .expect("既存close ownerがClosedへ到達する");

        let reopened = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .expect("Closed後にfrontendを再openできる");
        assert_ne!(reopened.object_id(), first.object_id());
    }

    fn execute_lnb_close_attempt(
        runtime: &Arc<std::sync::Mutex<TunerServiceRuntime>>,
        object: &RuntimeObjectEntry,
        owner_loss: bool,
    ) -> (CloseCleanupAttemptIdentity, Result<(), HalError>) {
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        let mut attempt = {
            let mut service = runtime.lock().unwrap();
            let (kind, method) = if owner_loss {
                (AidlObjectKind::Frontend, AidlMethodCall::FrontendClose)
            } else {
                (AidlObjectKind::Lnb, AidlMethodCall::LnbClose)
            };
            close_object_use_case(
                &mut service,
                object.object_id(),
                object.generation(),
                kind,
                method,
            )
            .unwrap()
            .begin_cleanup_attempt(&mut service)
            .unwrap()
        };
        let command = attempt.domain_cleanup_command.take().unwrap();
        let result = if owner_loss {
            FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                runtime.clone(),
                command,
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .unwrap()
            .cleanup_result
        } else {
            crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                runtime.clone(),
                command,
            )
        };
        (attempt.completion, result)
    }

    #[test]
    fn public_close_releases_assignment_before_physical_gate_returns() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};
        use std::sync::{Arc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut service = shared_power_profile_runtime(profile);
            let frontend = FrontendRuntimeId(1);
            let lnb = LnbRuntimeId(10001);
            let peer = LnbRuntimeId(10002);
            service.set_frontend_lnb(frontend.0, lnb.0).unwrap();
            let entry = crate::tests::open_lnb(&mut service, lnb.0);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                peer.0,
                LnbVoltageRequest::Voltage15V,
            );
            let runtime = Arc::new(Mutex::new(service));
            let successor = Arc::clone(&runtime);
            crate::registry::AFTER_LNB_PHYSICAL_IO.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    let mut guard = successor.lock().unwrap();
                    // 物理gate解放直後に旧割当はすでに解除済みでなければならない。
                    assert_eq!(guard.registry().selected_lnb_for_frontend(frontend), None);
                    let maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention::New(acquisition) =
                        guard
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(frontend, lnb)
                            .unwrap()
                    else {
                        panic!("expected new fixed-power lease")
                    };
                    guard
                        .registry_mut_for_test()
                        .reopen_for_fixed_power_acquisition(&acquisition)
                        .unwrap();
                    let apply = guard
                        .lnb_control_txn()
                        .prepare_internal_fixed_15v(lnb)
                        .unwrap();
                    guard
                        .lnb_control_txn()
                        .finish(apply.complete_for_test(LnbBackendApplyOutcome::Applied))
                        .unwrap();
                    guard.set_frontend_lnb(frontend.0, lnb.0).unwrap();
                }));
            });
            let (completion, result) = execute_lnb_close_attempt(&runtime, &entry, false);
            result.unwrap();
            let mut guard = runtime.lock().unwrap();
            finish_simulated_close(&mut guard, completion, Ok(())).unwrap();
            assert_eq!(
                guard.registry().selected_lnb_for_frontend(frontend),
                Some(lnb)
            );
            assert_eq!(
                guard.registry().lnb_committed_rail_voltage(lnb),
                Some(LnbVoltage::Voltage15V)
            );
        }
    }

    #[test]
    fn public_lnb_close_changes_assignment_only_on_selected_close_success() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use std::sync::{Arc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for (selected, off_failure) in
                [(true, false), (false, false), (true, true), (false, true)]
            {
                let mut service = shared_power_profile_runtime(profile);
                let frontend = FrontendRuntimeId(1);
                let assigned = LnbRuntimeId(10001);
                let target = if selected {
                    assigned
                } else {
                    LnbRuntimeId(10002)
                };
                service.set_frontend_lnb(frontend.0, assigned.0).unwrap();
                let entry = crate::tests::open_lnb(&mut service, target.0);
                // peer需要がある場合のみ物理OFF不要と判定される。需要がなければ実ioctlが失敗する。
                let demand = if off_failure {
                    target
                } else if selected {
                    LnbRuntimeId(10002)
                } else {
                    assigned
                };
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    demand.0,
                    LnbVoltageRequest::Voltage15V,
                );
                let runtime = Arc::new(Mutex::new(service));
                let (completion, result) = execute_lnb_close_attempt(&runtime, &entry, false);
                let mut guard = runtime.lock().unwrap();
                assert_eq!(
                    result.is_err(),
                    off_failure,
                    "{profile:?} selected={selected} off_failure={off_failure}: {result:?}"
                );
                assert_eq!(
                    guard.registry().selected_lnb_for_frontend(frontend),
                    if selected && !off_failure {
                        None
                    } else {
                        Some(assigned)
                    }
                );
                let result = result.map_err(|error| {
                    ObjectCloseCleanupFailure::new(CleanupStep::ReleaseBackend, error)
                });
                assert_eq!(
                    finish_simulated_close(&mut guard, completion, result).is_err(),
                    off_failure
                );
            }
            let mut service = shared_power_profile_runtime(profile);
            let frontend = FrontendRuntimeId(1);
            let assigned = LnbRuntimeId(10001);
            service.set_frontend_lnb(frontend.0, assigned.0).unwrap();
            let entry = crate::tests::open_lnb(&mut service, assigned.0);
            let pending = service
                .lnb_control_txn()
                .prepare_voltage(assigned.0, LnbVoltageRequest::Voltage15V)
                .unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let (completion, result) = execute_lnb_close_attempt(&runtime, &entry, false);
            let mut guard = runtime.lock().unwrap();
            let error = result.expect_err("給電変更保留中のcloseは準備で拒否する");
            assert_eq!(
                guard.registry().selected_lnb_for_frontend(frontend),
                Some(assigned)
            );
            assert!(finish_simulated_close(
                &mut guard,
                completion,
                Err(ObjectCloseCleanupFailure::new(
                    CleanupStep::ReleaseBackend,
                    error
                ))
            )
            .is_err());
            guard
                .lnb_control_txn()
                .finish(
                    pending.complete_for_test(
                        maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Applied,
                    ),
                )
                .unwrap();
        }
    }

    fn lnb_close_fixture() -> (
        Arc<std::sync::Mutex<TunerServiceRuntime>>,
        RuntimeObjectEntry,
    ) {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::LnbRegistryProfile;
        let mut service = runtime_with_lnb(LnbRegistryProfile::NoPower);
        let object = crate::tests::open_lnb(&mut service, 10001);
        (Arc::new(std::sync::Mutex::new(service)), object)
    }

    fn lnb_close_plan(
        service: &mut TunerServiceRuntime,
        object: &RuntimeObjectEntry,
    ) -> ObjectCloseUseCasePlan {
        close_object_use_case(
            service,
            object.object_id(),
            object.generation(),
            AidlObjectKind::Lnb,
            AidlMethodCall::LnbClose,
        )
        .unwrap()
    }

    fn register_close_recheck_callback(
        service: &mut TunerServiceRuntime,
        entry: &RuntimeObjectEntry,
    ) {
        let api = callback_registration_api_for_close_entry(entry).unwrap();
        let outcome = service.record_callback_artifact_after_owner_ready_use_case(
            entry.object_kind(),
            entry.object_id(),
            entry.generation(),
            api,
            Ok(()),
        );
        service
            .finish_callback_registration_after_artifact_result_use_case(outcome, None)
            .unwrap();
    }

    struct CloseRecheckExecutor {
        runtime: Arc<std::sync::Mutex<TunerServiceRuntime>>,
        fail_later_step: bool,
        fail_callback: Option<AidlObjectId>,
        fail_notifier: Option<AidlObjectId>,
        notifier_worker: Option<DvrNotifierWorker>,
        callback_calls: Vec<(
            ObjectArtifactCleanupKind,
            AidlObjectId,
            AidlObjectGeneration,
        )>,
        notifier_calls: Vec<(AidlObjectId, AidlObjectGeneration)>,
    }

    impl CloseRecheckExecutor {
        fn new(
            runtime: Arc<std::sync::Mutex<TunerServiceRuntime>>,
            fail_later_step: bool,
            fail_callback: Option<AidlObjectId>,
        ) -> Self {
            Self {
                runtime,
                fail_later_step,
                fail_callback,
                fail_notifier: None,
                notifier_worker: None,
                callback_calls: Vec::new(),
                notifier_calls: Vec::new(),
            }
        }
    }

    impl ObjectArtifactCleanupExecutor for CloseRecheckExecutor {
        fn execute_callback_cleanup(
            &mut self,
            command: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            let step = command.step();
            let mut service = self.runtime.lock().unwrap();
            command.owner_callback_cleanup_command(&service)?;
            self.callback_calls
                .push((command.kind(), command.object_id(), command.generation()));
            let result = if self.fail_callback == Some(command.object_id()) {
                Err(HalError::cleanup_failed("callback解除", "未解除の対照試験"))
            } else {
                Ok(crate::boot::CallbackArtifactCleanupResult::Cleared)
            };
            service
                .finish_object_close_callback_cleanup_outcome(command, result)
                .map_err(|error| ObjectCloseCleanupFailure::new(step, error))
        }
        fn execute_dvr_status_notifier_cleanup(
            &mut self,
            command: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            command.validate_execution(&self.runtime.lock().unwrap())?;
            self.notifier_calls
                .push((command.object_id(), command.generation()));
            if let Some(worker) = &self.notifier_worker {
                assert_eq!(
                    worker.registration.key(),
                    (command.object_id(), command.generation())
                );
                worker.request_stop();
            }
            if self.fail_notifier == Some(command.object_id()) {
                return Err(ObjectCloseCleanupFailure::new(
                    command.step(),
                    HalError::WorkerCleanupFailed {
                        kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing,
                    },
                ));
            }
            if let Some(worker) = self.notifier_worker.take() {
                worker
                    .join(|error| panic!("予期しないjoin監視失敗: {error:?}"))
                    .1
                    .finish(&mut self.runtime.lock().unwrap())
                    .unwrap();
            }
            Ok(())
        }
    }

    impl ObjectDomainCleanupExecutor for CloseRecheckExecutor {
        fn execute_frontend_cleanup(
            &mut self,
            command: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            if self.fail_later_step {
                return Err(HalError::cleanup_failed(
                    "domain cleanup",
                    "別工程保留の注入",
                ));
            }
            crate::FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                Arc::clone(&self.runtime),
                command,
                maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
            )?
            .cleanup_result
        }
        fn execute_lnb_cleanup(
            &mut self,
            command: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            if self.fail_later_step {
                return Err(HalError::cleanup_failed("LNB cleanup", "別工程保留の注入"));
            }
            crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                Arc::clone(&self.runtime),
                command,
            )
        }
        fn execute_lnb_drop_leak_record(
            &mut self,
            command: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            crate::record_lnb_drop_leak_after_domain_cleanup_command(
                Arc::clone(&self.runtime),
                command,
            )
        }
    }

    impl ObjectCloseRuntimeExecutor for CloseRecheckExecutor {
        fn execute_runtime_cleanup(
            &mut self,
            command: ObjectRuntimeCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            if self.fail_later_step {
                return Err(ObjectCloseCleanupFailure::new(
                    CleanupStep::UnregisterRuntime,
                    HalError::cleanup_failed("runtime解除", "別工程保留の注入"),
                ));
            }
            command.execute(&mut self.runtime.lock().unwrap())
        }
    }

    #[test]
    fn lnb_partial_close_retry_and_deadline_preserve_new_allocation() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            FixedPowerLeaseRetention, LnbBackendApplyOutcome, LnbElectricalState, LnbRuntimeState,
            LnbVoltage,
        };
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for (domain_failed, deadline, new_lease) in [
                (false, false, false),
                (false, false, true),
                (false, true, false),
                (false, true, true),
                (true, false, false),
                (true, true, false),
            ] {
                let mut service = shared_power_profile_runtime(profile);
                let frontend = FrontendRuntimeId(1);
                let lnb = LnbRuntimeId(10001);
                let entry = crate::tests::open_lnb(&mut service, lnb.0);
                crate::tests::open_lnb(&mut service, 10002);
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    10002,
                    LnbVoltageRequest::Voltage15V,
                );
                register_close_recheck_callback(&mut service, &entry);
                service.set_frontend_lnb(frontend.0, lnb.0).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let attempt = {
                    let mut guard = runtime.lock().unwrap();
                    lnb_close_plan(&mut guard, &entry)
                        .begin_cleanup_attempt(&mut guard)
                        .unwrap()
                };
                let (completion, report) = attempt.execute_cleanup_report_with_executor(
                    &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                    &mut CloseRecheckExecutor::new(runtime.clone(), domain_failed, None),
                    &mut CloseRecheckExecutor::new(runtime.clone(), false, Some(entry.object_id())),
                );
                assert!(report.first_error().is_some());
                {
                    let mut guard = runtime.lock().unwrap();
                    assert!(finish_object_close_use_case(&mut guard, completion).is_err());
                    assert_eq!(
                        guard
                            .object_table()
                            .lnb_domain_close_completed(entry.object_id(), entry.generation()),
                        !domain_failed
                    );
                    if !domain_failed {
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb).unwrap().state(),
                            LnbRuntimeState::Closed
                        );
                        let FixedPowerLeaseRetention::New(acquisition) = guard
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(frontend, lnb)
                            .unwrap()
                        else {
                            panic!("new fixed power acquisition");
                        };
                        guard
                            .registry_mut_for_test()
                            .reopen_for_fixed_power_acquisition(&acquisition)
                            .unwrap();
                        let prepared = guard
                            .registry_mut_for_test()
                            .prepare_lnb_state_apply(
                                lnb,
                                LnbElectricalState {
                                    voltage: LnbVoltage::Voltage15V,
                                    ..LnbElectricalState::safe()
                                },
                            )
                            .unwrap();
                        guard
                            .registry_mut_for_test()
                            .finish_lnb_state_apply(lnb, prepared, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                        guard.set_frontend_lnb(frontend.0, lnb.0).unwrap();
                        if !new_lease {
                            assert_eq!(
                                guard
                                    .registry_mut_for_test()
                                    .release_frontend_fixed_power_lease(frontend)
                                    .unwrap(),
                                maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::Released
                            );
                        }
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                    }
                }
                if deadline {
                    let plan = quarantine_object_drop_leak_use_case(
                        &mut runtime.lock().unwrap(),
                        entry.object_id(),
                        entry.generation(),
                    )
                    .unwrap()
                    .expect_prepared();
                    assert_eq!(plan.domain_cleanup_command.is_some(), domain_failed);
                    let report = plan.execute_terminalization_report_with_executor(
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                    );
                    report.finish(&mut runtime.lock().unwrap()).0.unwrap();
                } else {
                    let attempt = {
                        let mut guard = runtime.lock().unwrap();
                        lnb_close_plan(&mut guard, &entry)
                            .begin_cleanup_attempt(&mut guard)
                            .unwrap()
                    };
                    assert_eq!(attempt.domain_cleanup_command.is_some(), domain_failed);
                    let (completion, report) = attempt.execute_cleanup_report_with_executor(
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                        &mut CloseRecheckExecutor::new(runtime.clone(), false, None),
                    );
                    assert!(report.first_error().is_none());
                    finish_object_close_use_case(&mut runtime.lock().unwrap(), completion).unwrap();
                }
                let guard = runtime.lock().unwrap();
                assert!(!entry_has_callback_registration(&guard, &entry));
                if !domain_failed {
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb).unwrap().state(),
                        LnbRuntimeState::Open
                    );
                    assert_eq!(
                        guard.registry().selected_lnb_for_frontend(frontend),
                        Some(lnb)
                    );
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend),
                        new_lease.then_some(lnb)
                    );
                } else {
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb).unwrap().state(),
                        if deadline {
                            LnbRuntimeState::Quarantined
                        } else {
                            LnbRuntimeState::Closed
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn previously_issued_close_rechecks_callback_registrations_after_partial_attempt() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::LnbRegistryProfile;
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::sync::{Arc, Mutex};

        for (target_kind, profile) in [
            (
                AidlObjectKind::Frontend,
                Some(LnbRegistryProfile::EarthPt1FixedLnb),
            ),
            (
                AidlObjectKind::Frontend,
                Some(LnbRegistryProfile::Px4Device15VOnly),
            ),
            (
                AidlObjectKind::Lnb,
                Some(LnbRegistryProfile::EarthPt1FixedLnb),
            ),
            (
                AidlObjectKind::Lnb,
                Some(LnbRegistryProfile::Px4Device15VOnly),
            ),
            (AidlObjectKind::Filter, None),
            (AidlObjectKind::Dvr, None),
            (AidlObjectKind::Demux, None),
        ] {
            let failed_callback_indices: &[Option<usize>] = match target_kind {
                AidlObjectKind::Frontend | AidlObjectKind::Demux => &[None, Some(0), Some(1)],
                _ => &[None, Some(0)],
            };
            let cases = failed_callback_indices
                .iter()
                .copied()
                .map(|index| (index, true))
                .chain(
                    failed_callback_indices
                        .iter()
                        .copied()
                        .filter(|index| profile.is_none() && index.is_some())
                        .map(|index| (index, false)),
                );
            for (failed_callback_index, fail_later_step) in cases {
                let runtime = Arc::new(Mutex::new(
                    profile.map_or_else(TunerServiceRuntime::new, shared_power_profile_runtime),
                ));
                let (root, callback_entries, notifier_entries, control) = if profile.is_some() {
                    let mut service = runtime.lock().unwrap();
                    // 別owner／世代の登録は一切変更されない。
                    let peer = crate::tests::open_lnb(&mut service, 10002);
                    let lnb = crate::tests::open_lnb(&mut service, 10001);
                    // 既存試験と同じ別ownerの給電需要で、実機I/Oではなく共有レールの論理解放を通す。
                    crate::tests::apply_public_voltage_for_test(
                        &mut service,
                        10002,
                        maleicacid_tuner_hal2_domain_request::LnbVoltageRequest::Voltage15V,
                    );
                    let (root, callbacks) = if target_kind == AidlObjectKind::Frontend {
                        let frontend = service
                            .root_open_txn()
                            .open_root_object(crate::RootOpenRequest::FrontendById(1))
                            .map(|(entry, _)| entry)
                            .unwrap();
                        service.set_frontend_lnb(1, 10001).unwrap();
                        assert!(service
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(
                                FrontendRuntimeId(1),
                                crate::registry::LnbRuntimeId(10001),
                            )
                            .unwrap()
                            .is_new());
                        (frontend.clone(), vec![frontend, lnb])
                    } else {
                        (lnb.clone(), vec![lnb])
                    };
                    (root, callbacks, Vec::new(), peer)
                } else {
                    let open_demux = || {
                        runtime
                            .lock()
                            .unwrap()
                            .root_open_txn()
                            .open_root_object(crate::RootOpenRequest::Demux)
                            .map(|(entry, _)| entry)
                            .unwrap()
                    };
                    let open_filter = |parent: &RuntimeObjectEntry| {
                        crate::tests::open_committed_test_filter(
                            &runtime,
                            parent,
                            maleicacid_tuner_hal2_demux::FilterOpenType::TsRaw,
                            true,
                        )
                    };
                    let parent = open_demux();
                    let filter = open_filter(&parent);
                    let dvr = crate::tests::open_committed_test_dvr(
                        &runtime,
                        &parent,
                        DvrOpenKind::Record,
                    );
                    match target_kind {
                        AidlObjectKind::Filter => (filter.clone(), vec![filter], Vec::new(), dvr),
                        AidlObjectKind::Dvr => (dvr.clone(), vec![dvr.clone()], vec![dvr], filter),
                        AidlObjectKind::Demux => (
                            parent,
                            vec![filter, dvr.clone()],
                            vec![dvr],
                            open_filter(&open_demux()),
                        ),
                        _ => panic!("対象はFilter/DVR/Demuxに限定している"),
                    }
                };

                let plan = |service: &mut TunerServiceRuntime| {
                    let method = match target_kind {
                        AidlObjectKind::Frontend => AidlMethodCall::FrontendClose,
                        AidlObjectKind::Lnb => AidlMethodCall::LnbClose,
                        AidlObjectKind::Demux => AidlMethodCall::DemuxClose,
                        AidlObjectKind::Filter => AidlMethodCall::FilterClose,
                        AidlObjectKind::Dvr => AidlMethodCall::DvrClose,
                        _ => panic!("対象は公開closeに限定している"),
                    };
                    close_object_use_case(
                        service,
                        root.object_id(),
                        root.generation(),
                        target_kind,
                        method,
                    )
                    .unwrap()
                };
                // 計画時のartifact対象・順序とdomainの挿入位置を、実行後の全報告と照合する。
                let expected_order = |attempt: &ObjectCloseCleanupAttempt| {
                    let mut order = attempt
                        .artifact_cleanup_commands
                        .iter()
                        .map(|target| {
                            (
                                ObjectCleanupExecutionKind::Artifact(target.kind),
                                Some(target.object_id),
                            )
                        })
                        .collect::<Vec<_>>();
                    if let Some(domain) = &attempt.domain_cleanup_command {
                        let owner_count = order
                            .iter()
                            .filter(|(kind, _)| {
                                *kind
                                    == ObjectCleanupExecutionKind::Artifact(
                                        ObjectArtifactCleanupKind::OwnerCallbackRegistration,
                                    )
                            })
                            .count();
                        assert!(owner_count <= 1);
                        order.insert(
                            owner_count,
                            (
                                ObjectCleanupExecutionKind::Domain(domain.cleanup_kind()),
                                Some(root.object_id()),
                            ),
                        );
                    }
                    order.push((
                        ObjectCleanupExecutionKind::Runtime(
                            ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister,
                        ),
                        None,
                    ));
                    order
                };
                let assert_order = |report: &ObjectCleanupExecutionReport, expected| {
                    assert_eq!(
                        report
                            .outcomes()
                            .iter()
                            .map(|outcome| (outcome.execution_kind(), outcome.object_id()))
                            .collect::<Vec<_>>(),
                        expected,
                    );
                    for outcome in report.outcomes() {
                        let expected_step = match outcome.execution_kind() {
                            ObjectCleanupExecutionKind::Domain(_) => CleanupStep::ReleaseBackend,
                            ObjectCleanupExecutionKind::Artifact(
                                ObjectArtifactCleanupKind::DvrStatusNotifier,
                            ) => CleanupStep::StopWorker,
                            _ => CleanupStep::UnregisterRuntime,
                        };
                        assert_eq!(outcome.step(), expected_step);
                    }
                };
                let fail_id =
                    failed_callback_index.map(|index| callback_entries[index].object_id());
                let (a, b) = {
                    let mut service = runtime.lock().unwrap();
                    for entry in callback_entries.iter().chain(std::iter::once(&control)) {
                        register_close_recheck_callback(&mut service, entry);
                    }
                    let a = plan(&mut service);
                    let b = plan(&mut service)
                        .begin_cleanup_attempt(&mut service)
                        .unwrap();
                    (a, b)
                };
                let mut artifacts_b =
                    CloseRecheckExecutor::new(Arc::clone(&runtime), true, fail_id);
                let order_b = expected_order(&b);
                let (completion_b, report_b) = b.execute_cleanup_report_with_executor(
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), fail_later_step, None),
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), fail_later_step, None),
                    &mut artifacts_b,
                );
                assert!(report_b.first_error().is_some());
                assert_order(&report_b, order_b);
                assert_eq!(artifacts_b.callback_calls.len(), callback_entries.len());
                assert_eq!(artifacts_b.notifier_calls.len(), notifier_entries.len());

                let attempt_a = {
                    let mut service = runtime.lock().unwrap();
                    assert!(finish_object_close_use_case(&mut service, completion_b).is_err());
                    assert!(matches!(
                        service
                            .object_table()
                            .entry(root.object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::CleanupPending { .. }
                    ));
                    for entry in &callback_entries {
                        assert_eq!(
                            entry_has_callback_registration(&service, entry),
                            fail_id == Some(entry.object_id())
                        );
                    }
                    assert!(entry_has_callback_registration(&service, &control));
                    if !fail_later_step {
                        for entry in &callback_entries {
                            assert!(service.object_table().runtime_unregister_completed(entry));
                            assert!(service
                                .validate_public_runtime_for_closed_aidl_entry(entry)
                                .is_err());
                        }
                        assert!(service.object_table().runtime_unregister_completed(&root));
                    }
                    a.begin_cleanup_attempt(&mut service).unwrap()
                };
                let mut artifacts_a = CloseRecheckExecutor::new(Arc::clone(&runtime), false, None);
                let order_a = expected_order(&attempt_a);
                // 本人の登録解除済み・所有LNBだけ未解除の場合でも、ドメイン回収が先行する。
                if target_kind == AidlObjectKind::Frontend && failed_callback_index == Some(1) {
                    assert_eq!(
                        order_a,
                        vec![
                            (
                                ObjectCleanupExecutionKind::Domain(
                                    ObjectDomainCleanupKind::Frontend
                                ),
                                Some(root.object_id()),
                            ),
                            (
                                ObjectCleanupExecutionKind::Artifact(
                                    ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration,
                                ),
                                fail_id,
                            ),
                            (
                                ObjectCleanupExecutionKind::Runtime(
                                    ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister,
                                ),
                                None,
                            ),
                        ]
                    );
                }
                let (completion_a, report_a) = attempt_a.execute_cleanup_report_with_executor(
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut artifacts_a,
                );
                assert_order(&report_a, order_a);
                assert_eq!(
                    artifacts_a
                        .callback_calls
                        .iter()
                        .map(|(_, id, _)| *id)
                        .collect::<Vec<_>>(),
                    fail_id.into_iter().collect::<Vec<_>>(),
                    "解除済みcallbackを再解除しない"
                );
                assert_eq!(
                    artifacts_a.notifier_calls,
                    notifier_entries
                        .iter()
                        .map(|entry| (entry.object_id(), entry.generation()))
                        .collect::<Vec<_>>()
                );
                assert!(
                    report_a.first_error().is_none(),
                    "{:?}: {:?}",
                    target_kind,
                    report_a.first_error()
                );
                let mut service = runtime.lock().unwrap();
                finish_object_close_use_case(&mut service, completion_a).unwrap();
                assert_eq!(
                    service
                        .object_table()
                        .entry(root.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::Closed
                );
                for entry in &callback_entries {
                    assert!(!entry_has_callback_registration(&service, entry));
                }
                assert!(entry_has_callback_registration(&service, &control));
                assert_eq!(
                    service
                        .object_table()
                        .entry(control.object_id())
                        .unwrap()
                        .generation(),
                    control.generation()
                );
            }
        }
    }

    #[test]
    fn demux_close_keeps_completed_unregistrations_during_notifier_cleanup() {
        use maleicacid_tuner_hal2_domain_request::{
            DvrConfigureKind, DvrConfigureRequest, DvrDataFormat, DvrOpenKind,
        };
        use std::sync::Mutex;
        // 通常retry・子の独立close後の親retry・隔離への引き継ぎ・DVR本人close。
        for case in 0..4 {
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let (demux, demux_id) = runtime
                .lock()
                .unwrap()
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .unwrap();
            let dvr =
                crate::tests::open_committed_test_dvr(&runtime, &demux, DvrOpenKind::Playback);
            let dvr_id = i32::try_from(dvr.public_runtime_id().0).unwrap();
            let worker = {
                let mut service = runtime.lock().unwrap();
                service
                    .transact_configure_dvr_runtime_request(
                        dvr_id,
                        DvrConfigureRequest {
                            kind: DvrConfigureKind::Playback,
                            status_mask: 0,
                            low_threshold_bytes: 0,
                            high_threshold_bytes: 0,
                            data_format: DvrDataFormat::Ts,
                            packet_size: 188,
                        },
                    )
                    .unwrap();
                service.transact_start_dvr_runtime(dvr_id).unwrap();
                DvrNotifierStart::register(&mut service, dvr.object_id(), dvr.generation())
                    .unwrap()
                    .spawn(
                        "close-notifier-test".to_string(),
                        |context| {
                            while !context.stop_requested() {
                                context.wait_until(None);
                            }
                            Ok(())
                        },
                        || {},
                    )
                    .unwrap()
            };
            let close = |service: &mut TunerServiceRuntime, entry: &RuntimeObjectEntry, method| {
                close_object_use_case(
                    service,
                    entry.object_id(),
                    entry.generation(),
                    entry.object_kind(),
                    method,
                )
                .unwrap()
                .begin_cleanup_attempt(service)
                .unwrap()
            };
            let mut artifacts = CloseRecheckExecutor::new(Arc::clone(&runtime), false, None);
            artifacts.notifier_worker = Some(worker);
            if case != 3 {
                artifacts.fail_notifier = Some(dvr.object_id());
            }
            let first = if case == 3 {
                close(&mut runtime.lock().unwrap(), &dvr, AidlMethodCall::DvrClose)
            } else {
                close(
                    &mut runtime.lock().unwrap(),
                    &demux,
                    AidlMethodCall::DemuxClose,
                )
            };
            let (completion, report) = first.execute_cleanup_report_with_executor(
                &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                &mut artifacts,
            );
            assert_eq!(
                artifacts.notifier_calls,
                vec![(dvr.object_id(), dvr.generation())]
            );
            if case == 3 {
                assert!(artifacts.notifier_worker.is_none());
                // 積み上げ側は公開child確定時にcallback登録も確定する。
                assert_eq!(
                    artifacts.callback_calls,
                    vec![(
                        ObjectArtifactCleanupKind::OwnerCallbackRegistration,
                        dvr.object_id(),
                        dvr.generation(),
                    )]
                );
                assert!(report.first_error().is_none());
                let mut service = runtime.lock().unwrap();
                assert!(!entry_has_callback_registration(&service, &dvr));
                finish_object_close_use_case(&mut service, completion).unwrap();
                assert_eq!(
                    service
                        .object_table()
                        .entry(dvr.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::Closed
                );
                assert!(service
                    .validate_public_runtime_for_closed_aidl_entry(&demux)
                    .is_ok());
                continue;
            }
            assert_eq!(
                report.first_error().unwrap().step(),
                CleanupStep::StopWorker
            );
            {
                let mut service = runtime.lock().unwrap();
                assert!(service
                    .validate_public_runtime_for_closed_aidl_entry(&demux)
                    .is_err());
                assert!(service
                    .validate_public_runtime_for_closed_aidl_entry(&dvr)
                    .is_err());
                assert!(service.object_table().runtime_unregister_completed(&demux));
                assert!(service.object_table().runtime_unregister_completed(&dvr));
                assert!(finish_object_close_use_case(&mut service, completion).is_err());
                assert!(matches!(
                    service
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::DemuxById(demux_id)),
                    Err(HalError::Unsupported(_))
                ));
            }
            let mut pending_worker = artifacts.notifier_worker.take();
            if case != 2 {
                pending_worker
                    .take()
                    .unwrap()
                    .join(|error| panic!("予期しないjoin監視失敗: {error:?}"))
                    .1
                    .finish(&mut runtime.lock().unwrap())
                    .unwrap();
            }
            let execute = |attempt: ObjectCloseCleanupAttempt| {
                let (completion, report) = attempt.execute_cleanup_report_with_executor(
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                );
                assert!(report.first_error().is_none(), "{:?}", report.first_error());
                finish_object_close_use_case(&mut runtime.lock().unwrap(), completion).unwrap();
            };
            if case == 1 {
                let child = close(&mut runtime.lock().unwrap(), &dvr, AidlMethodCall::DvrClose);
                execute(child);
            }
            if case == 2 {
                let plan = quarantine_object_drop_leak_use_case(
                    &mut runtime.lock().unwrap(),
                    demux.object_id(),
                    demux.generation(),
                )
                .unwrap()
                .expect_prepared();
                let mut quarantine_artifacts =
                    CloseRecheckExecutor::new(Arc::clone(&runtime), false, None);
                quarantine_artifacts.notifier_worker = pending_worker.take();
                quarantine_artifacts.fail_notifier = Some(dvr.object_id());
                let report = plan.execute_terminalization_report_with_executor(
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut CloseRecheckExecutor::new(Arc::clone(&runtime), false, None),
                    &mut quarantine_artifacts,
                );
                assert!(report.finish(&mut runtime.lock().unwrap()).0.unwrap());
                assert!(runtime
                    .lock()
                    .unwrap()
                    .object_table()
                    .runtime_unregister_completed(&demux));
                quarantine_artifacts
                    .notifier_worker
                    .take()
                    .unwrap()
                    .join(|error| panic!("予期しないjoin監視失敗: {error:?}"))
                    .1
                    .finish(&mut runtime.lock().unwrap())
                    .unwrap();
            } else {
                let retry = close(
                    &mut runtime.lock().unwrap(),
                    &demux,
                    AidlMethodCall::DemuxClose,
                );
                execute(retry);
            }
            let mut service = runtime.lock().unwrap();
            for entry in [&demux, &dvr] {
                assert_eq!(
                    service
                        .object_table()
                        .entry(entry.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::Closed
                );
                assert!(!service.object_table().runtime_unregister_completed(entry));
            }
            assert!(!service.failure_state().snapshot().service_critical);
            let (_, reopened_id) = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::DemuxById(demux_id))
                .unwrap();
            assert_eq!(reopened_id, demux_id);
        }
    }

    #[test]
    fn close_and_quarantine_reject_runtime_missing_before_first_unregister() {
        use std::sync::Mutex;
        for quarantine in [false, true] {
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let (demux, demux_id) = runtime
                .lock()
                .unwrap()
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .unwrap();
            let filter = crate::tests::open_committed_test_filter(
                &runtime,
                &demux,
                maleicacid_tuner_hal2_demux::FilterOpenType::TsRaw,
                true,
            );
            let filter_id = i32::try_from(filter.public_runtime_id().0).unwrap();
            let mut service = runtime.lock().unwrap();
            // 正規closeの外で登録を消す故障注入。完了証跡を生成してはいけない。
            assert!(service
                .transact_unregister_filter_runtime(filter_id)
                .unwrap()
                .is_some());
            let (entries, fence) = if quarantine {
                let plan = quarantine_object_drop_leak_use_case(
                    &mut service,
                    demux.object_id(),
                    demux.generation(),
                )
                .unwrap()
                .expect_prepared();
                (
                    plan.cascade_entries,
                    ObjectCleanupExecutionFence::new(
                        service.object_table(),
                        demux.object_id(),
                        demux.generation(),
                        None,
                    ),
                )
            } else {
                let attempt = close_object_use_case(
                    &mut service,
                    demux.object_id(),
                    demux.generation(),
                    AidlObjectKind::Demux,
                    AidlMethodCall::DemuxClose,
                )
                .unwrap()
                .begin_cleanup_attempt(&mut service)
                .unwrap();
                (
                    attempt.cascade_entries,
                    ObjectCleanupExecutionFence::new(
                        service.object_table(),
                        demux.object_id(),
                        demux.generation(),
                        Some(attempt.completion.key),
                    ),
                )
            };
            assert!(!service.object_table().runtime_unregister_completed(&filter));
            let error = ObjectRuntimeCleanupCommand::new(entries, fence)
                .execute(&mut service)
                .unwrap_err();
            assert_eq!(error.step(), CleanupStep::UnregisterRuntime);
            assert!(
                service.query().has_demux_id(demux_id),
                "全件preflightで他登録を維持する"
            );
            assert!(!service.object_table().runtime_unregister_completed(&demux));
        }
    }

    #[test]
    fn artifact_cleanup_uses_only_issuing_table_and_current_attempt() {
        use crate::boot::CallbackArtifactCleanupResult;

        for drop_leak in [false, true] {
            let (a, object) = lnb_close_fixture();
            let (b, peer) = lnb_close_fixture();
            let mut a = a.lock().unwrap();
            let mut b = b.lock().unwrap();
            assert_eq!(object.object_id(), peer.object_id());
            assert_eq!(object.generation(), peer.generation());
            for service in [&mut *a, &mut *b] {
                let outcome = service.record_callback_artifact_after_owner_ready_use_case(
                    AidlObjectKind::Lnb,
                    object.object_id(),
                    object.generation(),
                    AidlApi::LnbSetCallback,
                    Ok(()),
                );
                service
                    .finish_callback_registration_after_artifact_result_use_case(outcome, None)
                    .unwrap();
            }
            let (command, completion) = if drop_leak {
                let mut plan = quarantine_object_drop_leak_use_case(
                    &mut a,
                    object.object_id(),
                    object.generation(),
                )
                .unwrap()
                .expect_prepared();
                (plan.artifact_cleanup_commands.pop().unwrap(), None)
            } else {
                let mut attempt = lnb_close_plan(&mut a, &object)
                    .begin_cleanup_attempt(&mut a)
                    .unwrap();
                let completion = attempt.completion;
                let fence = ObjectCleanupExecutionFence {
                    owner: completion.owner.clone(),
                    object_id: completion.object_id,
                    generation: completion.generation,
                    close_attempt: Some(completion.key),
                };
                (
                    ObjectArtifactCleanupCommand::new(
                        attempt.artifact_cleanup_commands.pop().unwrap(),
                        fence,
                    ),
                    Some(completion),
                )
            };
            // ストアへ副作用を渡すための票は発行元の現行試行からだけ得られる。
            assert!(command.owner_callback_cleanup_command(&b).is_err());
            assert!(command.owner_callback_cleanup_command(&a).is_ok());
            assert!(b.has_callback_registration(
                AidlObjectKind::Lnb,
                object.object_id(),
                object.generation(),
                AidlApi::LnbSetCallback
            ));
            a.finish_object_close_callback_cleanup_outcome(
                command,
                Ok(CallbackArtifactCleanupResult::Cleared),
            )
            .unwrap();
            assert!(!a.has_callback_registration(
                AidlObjectKind::Lnb,
                object.object_id(),
                object.generation(),
                AidlApi::LnbSetCallback
            ));
            assert!(b.has_callback_registration(
                AidlObjectKind::Lnb,
                object.object_id(),
                object.generation(),
                AidlApi::LnbSetCallback
            ));
            if let Some(completion) = completion {
                finish_simulated_close(&mut a, completion, Ok(())).unwrap();
            }
        }
    }

    #[test]
    fn runtime_cleanup_uses_only_issuing_table_and_current_attempt() {
        for drop_leak in [false, true] {
            let mut a = TunerServiceRuntime::new();
            let mut b = TunerServiceRuntime::new();
            let open = |runtime: &mut TunerServiceRuntime| {
                runtime
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::Demux)
                    .map(|(entry, _)| entry)
                    .unwrap()
            };
            let object = open(&mut a);
            let peer = open(&mut b);
            assert_eq!(object.object_id(), peer.object_id());
            assert_eq!(object.generation(), peer.generation());
            let id = a.registry().demux_ids()[0];
            let (fence, entries, kind, completion) = if drop_leak {
                let plan = quarantine_object_drop_leak_use_case(
                    &mut a,
                    object.object_id(),
                    object.generation(),
                )
                .unwrap()
                .expect_prepared();
                (
                    ObjectCleanupExecutionFence {
                        owner: plan.owner,
                        object_id: plan.object_id,
                        generation: plan.generation,
                        close_attempt: None,
                    },
                    plan.cascade_entries,
                    ObjectRuntimeCleanupKind::DropLeakPublicRuntimeUnregister,
                    None,
                )
            } else {
                let attempt = close_object_use_case(
                    &mut a,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Demux,
                    AidlMethodCall::DemuxClose,
                )
                .unwrap()
                .begin_cleanup_attempt(&mut a)
                .unwrap();
                let completion = attempt.completion;
                (
                    ObjectCleanupExecutionFence {
                        owner: completion.owner.clone(),
                        object_id: completion.object_id,
                        generation: completion.generation,
                        close_attempt: Some(completion.key),
                    },
                    attempt.cascade_entries,
                    ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister,
                    Some(completion),
                )
            };
            assert_eq!(
                ObjectRuntimeCleanupCommand::new(entries.clone(), fence.clone()).kind(),
                kind
            );
            assert!(
                ObjectRuntimeCleanupCommand::new(entries.clone(), fence.clone())
                    .execute(&mut b)
                    .is_err()
            );
            assert!(b.registry().demux_runtime(id).is_some());
            ObjectRuntimeCleanupCommand::new(entries.clone(), fence.clone())
                .execute(&mut a)
                .unwrap();
            assert!(a.registry().demux_runtime(id).is_none());
            assert!(b.registry().demux_runtime(id).is_some());
            if let Some(completion) = completion {
                finish_simulated_close(&mut a, completion, Ok(())).unwrap();
            } else {
                a.object_table_mut()
                    .finish_quarantined_cleanup_report(object.object_id(), object.generation(), &[])
                    .unwrap();
            }
            assert!(ObjectRuntimeCleanupCommand::new(entries, fence)
                .execute(&mut a)
                .is_err());
        }
    }

    #[test]
    fn lnb_close_begin_and_completion_are_bound_to_object_table() {
        for success in [false, true] {
            let (a, a_object) = lnb_close_fixture();
            let (b, b_object) = lnb_close_fixture();
            assert_eq!(a_object.object_id(), b_object.object_id());
            assert_eq!(a_object.generation(), b_object.generation());

            let a_plan = lnb_close_plan(&mut a.lock().unwrap(), &a_object);
            let b_plan = lnb_close_plan(&mut b.lock().unwrap(), &b_object);
            assert!(a_plan
                .begin_cleanup_attempt(&mut b.lock().unwrap())
                .is_err());
            let mut b_attempt = b_plan
                .begin_cleanup_attempt(&mut b.lock().unwrap())
                .unwrap();
            let (a_completion, a_result) = execute_lnb_close_attempt(&a, &a_object, false);
            assert!(a_result.is_ok());
            let failure = || {
                Err(ObjectCloseCleanupFailure::new(
                    CleanupStep::ReleaseBackend,
                    HalError::cleanup_failed("close test", "injected cleanup failure"),
                ))
            };
            let completion = CloseCleanupAttemptCompletion {
                identity: a_completion,
                cleanup_result: if success { Ok(()) } else { failure() },
            };
            let Err(ObjectCleanupFinishError::WrongOwner { completion, .. }) =
                finish_object_close_use_case(&mut b.lock().unwrap(), completion)
            else {
                panic!("wrong owner must return completion");
            };
            assert_eq!(
                finish_object_close_use_case(&mut a.lock().unwrap(), completion).is_ok(),
                success,
            );
            let guard = a.lock().unwrap();
            assert_eq!(
                guard
                    .object_table()
                    .entry(a_object.object_id())
                    .unwrap()
                    .lifecycle,
                if success {
                    crate::RuntimeObjectLifecycle::Closed
                } else {
                    crate::RuntimeObjectLifecycle::CleanupPending {
                        step: CleanupStep::ReleaseBackend,
                    }
                }
            );
            drop(guard);
            if !success {
                let mut guard = a.lock().unwrap();
                let attempt = lnb_close_plan(&mut guard, &a_object)
                    .begin_cleanup_attempt(&mut guard)
                    .unwrap();
                assert!(attempt.domain_cleanup_command.is_none());
                finish_simulated_close(&mut guard, attempt.completion, Ok(())).unwrap();
            }
            // 別tableの完了票が正規試行を消費していないことを実際のcloseで確認する。
            let command = b_attempt.domain_cleanup_command.take().unwrap();
            crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                Arc::clone(&b),
                command,
            )
            .unwrap();
            finish_simulated_close(&mut b.lock().unwrap(), b_attempt.completion, Ok(())).unwrap();
            assert_eq!(
                b.lock()
                    .unwrap()
                    .object_table()
                    .entry(b_object.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed,
            );
        }
    }

    #[test]
    fn stale_frontend_close_command_cannot_execute_after_attempt_finishes() {
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        for retry_started in [false, true] {
            let mut service = runtime_with_frontend(8);
            let object = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(8))
                .map(|(entry, _)| entry)
                .unwrap();
            let runtime = Arc::new(std::sync::Mutex::new(service));
            let issue = || {
                let mut service = runtime.lock().unwrap();
                close_object_use_case(
                    &mut service,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Frontend,
                    AidlMethodCall::FrontendClose,
                )
                .unwrap()
                .begin_cleanup_attempt(&mut service)
                .unwrap()
            };
            let mut first = issue();
            let old = first.domain_cleanup_command.take().unwrap();
            assert!(finish_simulated_close(
                &mut runtime.lock().unwrap(),
                first.completion,
                Err(ObjectCloseCleanupFailure::new(
                    CleanupStep::ReleaseBackend,
                    HalError::cleanup_failed("close test", "injected cleanup failure"),
                )),
            )
            .is_err());
            let retry = retry_started.then(issue);
            assert!(FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                Arc::clone(&runtime),
                old,
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .is_err());
            let mut attempt = retry.unwrap_or_else(issue);
            let report = FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                Arc::clone(&runtime),
                attempt.domain_cleanup_command.take().unwrap(),
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .unwrap();
            assert!(report.cleanup_result.is_ok());
            finish_simulated_close(&mut runtime.lock().unwrap(), attempt.completion, Ok(()))
                .unwrap();
        }
    }

    #[test]
    fn stale_lnb_close_command_cannot_execute_after_attempt_finishes() {
        for retry_started in [false, true] {
            let (runtime, object) = lnb_close_fixture();
            let mut first = {
                let mut service = runtime.lock().unwrap();
                lnb_close_plan(&mut service, &object)
                    .begin_cleanup_attempt(&mut service)
                    .unwrap()
            };
            let old = first.domain_cleanup_command.take().unwrap();
            assert!(finish_simulated_close(
                &mut runtime.lock().unwrap(),
                first.completion,
                Err(ObjectCloseCleanupFailure::new(
                    CleanupStep::ReleaseBackend,
                    HalError::cleanup_failed("close test", "injected cleanup failure"),
                )),
            )
            .is_err());
            let mut retry = retry_started.then(|| {
                let mut service = runtime.lock().unwrap();
                lnb_close_plan(&mut service, &object)
                    .begin_cleanup_attempt(&mut service)
                    .unwrap()
            });
            assert!(
                crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                    Arc::clone(&runtime),
                    old,
                )
                .is_err()
            );
            let mut attempt = retry.take().unwrap_or_else(|| {
                let mut service = runtime.lock().unwrap();
                lnb_close_plan(&mut service, &object)
                    .begin_cleanup_attempt(&mut service)
                    .unwrap()
            });
            crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                Arc::clone(&runtime),
                attempt.domain_cleanup_command.take().unwrap(),
            )
            .unwrap();
            finish_simulated_close(&mut runtime.lock().unwrap(), attempt.completion, Ok(()))
                .unwrap();
        }
    }

    #[test]
    fn domain_cleanup_authority_uses_only_validated_root_and_rejects_live_sibling() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_lifecycle::{
            aidl_frontend_public_runtime_id_for_domain_cleanup,
            aidl_lnb_public_runtime_id_for_close_command, aidl_lnb_public_runtime_id_for_drop_leak,
        };
        use crate::registry::LnbRegistryProfile;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for frontend_root in [true, false] {
                for drop_leak in [true, false] {
                    let mut runtime = runtime_with_lnb(profile);
                    register_independent_frontend_with_lnb(
                        &mut runtime,
                        2,
                        profile,
                        "test-lnb",
                        Some("/dev/zero"),
                    );
                    let frontend = runtime
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(1))
                        .map(|(entry, _)| entry)
                        .unwrap();
                    let peer_frontend = runtime
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(2))
                        .map(|(entry, _)| entry)
                        .unwrap();
                    let lnb = crate::tests::open_lnb(&mut runtime, 10001);
                    let peer = crate::tests::open_lnb(&mut runtime, 10002);
                    let root = if frontend_root { &frontend } else { &lnb };
                    let command = if drop_leak {
                        let plan = quarantine_object_drop_leak_use_case(
                            &mut runtime,
                            root.object_id(),
                            root.generation(),
                        )
                        .unwrap()
                        .expect_prepared();
                        // 同じ隔離義務から新しい指示を再発行しない。
                        assert!(quarantine_object_drop_leak_use_case(
                            &mut runtime,
                            root.object_id(),
                            root.generation(),
                        )
                        .map_or(true, |plan| matches!(
                            plan,
                            ObjectDropLeakQuarantineStart::ExistingCleanup
                        )));
                        plan.domain_cleanup_command
                    } else {
                        let method = if frontend_root {
                            AidlMethodCall::FrontendClose
                        } else {
                            AidlMethodCall::LnbClose
                        };
                        close_object_use_case(
                            &mut runtime,
                            root.object_id(),
                            root.generation(),
                            root.object_kind,
                            method,
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut runtime)
                        .unwrap()
                        .domain_cleanup_command
                    };
                    let command = command.as_ref().unwrap();
                    assert_eq!(
                        (command.object_id(), command.generation()),
                        (root.object_id(), root.generation())
                    );
                    assert!(command.is_current(runtime.object_table()));
                    let resolve =
                        |runtime: &TunerServiceRuntime, command: &ObjectDomainCleanupCommand| match (
                            command.object_kind(),
                            drop_leak,
                        ) {
                            (AidlObjectKind::Frontend, _) => {
                                aidl_frontend_public_runtime_id_for_domain_cleanup(runtime, command)
                            }
                            (AidlObjectKind::Lnb, false) => {
                                aidl_lnb_public_runtime_id_for_close_command(runtime, command)
                            }
                            (AidlObjectKind::Lnb, true) => {
                                aidl_lnb_public_runtime_id_for_drop_leak(runtime, command)
                            }
                            // この試験が生成・意図的に入れ替える物理回収指示はFrontendとLNBの2種に限定する。
                            _ => unreachable!(),
                        };
                    assert_eq!(
                        resolve(&runtime, command).unwrap(),
                        if frontend_root { 1 } else { 10001 }
                    );
                    // 発行ownerの内部から不正なkindや別rootを試みても、現在の正規の試行として通らない。
                    let wrong_kind = if frontend_root {
                        AidlObjectKind::Lnb
                    } else {
                        AidlObjectKind::Frontend
                    };
                    let wrong =
                        ObjectDomainCleanupCommand::for_root(command.fence.clone(), wrong_kind)
                            .unwrap();
                    assert!(resolve(&runtime, &wrong).is_err());
                    for other in [&peer_frontend, &peer] {
                        let wrong = ObjectDomainCleanupCommand::for_root(
                            ObjectCleanupExecutionFence::new(
                                runtime.object_table(),
                                other.object_id(),
                                other.generation(),
                                command.fence.close_attempt,
                            ),
                            other.object_kind,
                        )
                        .unwrap();
                        assert!(resolve(&runtime, &wrong).is_err());
                        assert_eq!(runtime.object_table().entry(other.object_id()), Some(other));
                    }
                    if frontend_root {
                        let child = runtime.object_table().entry(lnb.object_id()).unwrap();
                        assert_eq!(
                            child.owner,
                            crate::RuntimeOwnerRelation::Frontend {
                                frontend: frontend.object_id(),
                                generation: frontend.generation(),
                            }
                        );
                        assert_eq!(
                            child.lifecycle,
                            if drop_leak {
                                crate::RuntimeObjectLifecycle::Quarantined
                            } else {
                                crate::RuntimeObjectLifecycle::Closing {
                                    step: CleanupStep::ReleaseBackend,
                                }
                            }
                        );
                        // 実際の子LNBも個別のdomain cleanup対象としては発行されない。
                        let wrong = ObjectDomainCleanupCommand::for_root(
                            ObjectCleanupExecutionFence::new(
                                runtime.object_table(),
                                lnb.object_id(),
                                lnb.generation(),
                                command.fence.close_attempt,
                            ),
                            AidlObjectKind::Lnb,
                        )
                        .unwrap();
                        assert!(resolve(&runtime, &wrong).is_err());
                    }
                }
            }
        }
    }

    #[test]
    fn exhausted_frontend_drop_cleanup_preserves_live_public_lnb_owner() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::LnbRegistryProfile;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut runtime = shared_power_profile_runtime(profile);
            let frontend = runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            let lnb = crate::tests::open_lnb(&mut runtime, 10001);
            let peer = crate::tests::open_lnb(&mut runtime, 10002);
            assert_eq!(
                runtime
                    .registry()
                    .owned_lnb_ids_for_frontend(FrontendRuntimeId(1)),
                [crate::registry::LnbRuntimeId(10001)]
            );
            for entry in [&frontend, &lnb, &peer] {
                assert_eq!(entry.owner, crate::RuntimeOwnerRelation::Root);
                assert!(entry.lifecycle.is_live());
            }
            runtime.object_table_mut().exhaust_cleanup_ids_for_test();
            assert!(quarantine_object_drop_leak_use_case(
                &mut runtime,
                frontend.object_id(),
                frontend.generation(),
            )
            .is_err());
            for entry in [&frontend, &lnb, &peer] {
                assert_eq!(runtime.object_table().entry(entry.object_id()), Some(entry));
                assert!(related_cleanup_recovery_owners_use_case(
                    &runtime,
                    entry.object_id(),
                    entry.generation()
                )
                .unwrap()
                .is_empty());
            }
        }
    }

    #[test]
    fn frontend_owner_loss_enumerates_all_owned_lnbs_and_only_their_current_objects() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};

        let profile = LnbRegistryProfile::Px4Device15VOnly;
        let mut service = shared_power_profile_runtime(profile);
        let mut extra = service.registry().lnb(LnbRuntimeId(10001)).unwrap().clone();
        extra.id = LnbRuntimeId(10003);
        service
            .registry_mut_for_test()
            .register_lnb(extra, "test-lnb".into())
            .unwrap();
        let frontend = service
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(1))
            .map(|(entry, _)| entry)
            .unwrap();
        let first = crate::tests::open_lnb(&mut service, 10001);
        let peer = crate::tests::open_lnb(&mut service, 10002);
        let extra = crate::tests::open_lnb(&mut service, 10003);
        assert_eq!(
            service
                .registry()
                .owned_lnb_ids_for_frontend(FrontendRuntimeId(1)),
            vec![LnbRuntimeId(10001), LnbRuntimeId(10003)]
        );
        let plan = close_object_use_case(
            &mut service,
            frontend.object_id(),
            frontend.generation(),
            AidlObjectKind::Frontend,
            AidlMethodCall::FrontendClose,
        )
        .unwrap();
        assert_eq!(
            plan.cascade_entries
                .iter()
                .filter(|entry| entry.object_kind == AidlObjectKind::Lnb)
                .map(|entry| (entry.object_id(), entry.generation()))
                .collect::<Vec<_>>(),
            vec![
                (first.object_id(), first.generation()),
                (extra.object_id(), extra.generation())
            ]
        );
        assert_eq!(service.object_table().entry(peer.object_id()), Some(&peer));
    }

    fn register_lnb_callback_and_apply_peer_voltage(
        service: &mut TunerServiceRuntime,
        lnb: &RuntimeObjectEntry,
        peer: crate::registry::LnbRuntimeId,
    ) {
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;

        let callback = service.record_callback_artifact_after_owner_ready_use_case(
            AidlObjectKind::Lnb,
            lnb.object_id(),
            lnb.generation(),
            AidlApi::LnbSetCallback,
            Ok(()),
        );
        service
            .finish_callback_registration_after_artifact_result_use_case(callback, None)
            .unwrap();
        crate::tests::apply_public_voltage_for_test(service, peer.0, LnbVoltageRequest::Voltage15V);
    }

    #[test]
    fn frontend_owner_loss_closes_public_lnb_and_callback_in_same_cascade() {
        use crate::boot::CallbackArtifactCleanupResult;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for lnb_first in [false, true] {
                for fail_artifact_first in [false, true] {
                    let mut service = shared_power_profile_runtime(profile);
                    let lnb_id = LnbRuntimeId(10001);
                    let peer = LnbRuntimeId(10002);
                    let mut first =
                        lnb_first.then(|| crate::tests::open_lnb(&mut service, lnb_id.0));
                    let frontend = service
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(1))
                        .map(|(entry, _)| entry)
                        .unwrap();
                    let lnb = first
                        .take()
                        .unwrap_or_else(|| crate::tests::open_lnb(&mut service, lnb_id.0));
                    service.set_frontend_lnb(1, lnb_id.0).unwrap();
                    register_lnb_callback_and_apply_peer_voltage(&mut service, &lnb, peer);
                    assert!(service
                        .registry_mut_for_test()
                        .retain_frontend_fixed_power_lease(FrontendRuntimeId(2), peer)
                        .unwrap()
                        .is_new());
                    assert!(service
                        .registry_mut_for_test()
                        .retain_frontend_fixed_power_lease(FrontendRuntimeId(1), lnb_id)
                        .unwrap()
                        .is_new());
                    let runtime = Arc::new(Mutex::new(service));
                    for attempt_no in 0..=usize::from(fail_artifact_first) {
                        let mut attempt = {
                            let mut service = runtime.lock().unwrap();
                            let plan = close_object_use_case(
                                &mut service,
                                frontend.object_id(),
                                frontend.generation(),
                                AidlObjectKind::Frontend,
                                AidlMethodCall::FrontendClose,
                            )
                            .unwrap();
                            assert!(!service
                                .object_table()
                                .entry(lnb.object_id())
                                .unwrap()
                                .lifecycle
                                .is_live());
                            assert!(service
                                .root_open_txn()
                                .open_lnb_root_object_for_id(lnb_id.0)
                                .is_err());
                            plan.begin_cleanup_attempt(&mut service).unwrap()
                        };
                        let command = attempt.domain_cleanup_command.take().unwrap();
                        assert_eq!(command.object_kind(), AidlObjectKind::Frontend);
                        let report = crate::FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                            Arc::clone(&runtime), command,
                            maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
                        ).unwrap();
                        assert_eq!(report.closed_lnb_ids, [lnb_id.0]);
                        report.cleanup_result.unwrap();
                        let mut guard = runtime.lock().unwrap();
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            LnbRuntimeState::Closed
                        );
                        assert_eq!(
                            guard
                                .registry()
                                .frontend_fixed_power_lnb(FrontendRuntimeId(1)),
                            None
                        );
                        assert_eq!(
                            guard
                                .registry()
                                .frontend_fixed_power_lnb(FrontendRuntimeId(2)),
                            Some(peer)
                        );
                        let artifact = attempt.artifact_cleanup_commands.pop().unwrap();
                        assert_eq!(
                            artifact.kind,
                            ObjectArtifactCleanupKind::LnbOwnerLossCallbackRegistration
                        );
                        assert_eq!(artifact.object_id, lnb.object_id());
                        assert_eq!(artifact.generation, lnb.generation());
                        let fence = ObjectCleanupExecutionFence {
                            owner: attempt.completion.owner.clone(),
                            object_id: attempt.completion.object_id,
                            generation: attempt.completion.generation,
                            close_attempt: Some(attempt.completion.key),
                        };
                        let command = ObjectArtifactCleanupCommand::new(artifact, fence);
                        if fail_artifact_first && attempt_no == 0 {
                            // 外部artifact失敗の場合は、両objectをpendingとして旧世代を無効のまま保つ。
                            let error = guard
                                .finish_object_close_callback_cleanup_outcome(
                                    command,
                                    Err(HalError::cleanup_failed(
                                        "owner loss",
                                        "callback cleanup failed",
                                    )),
                                )
                                .unwrap_err();
                            assert!(finish_simulated_close(
                                &mut guard,
                                attempt.completion,
                                Err(ObjectCloseCleanupFailure::new(
                                    CleanupStep::UnregisterRuntime,
                                    error
                                )),
                            )
                            .is_err());
                            assert!(guard.has_callback_registration(
                                AidlObjectKind::Lnb,
                                lnb.object_id(),
                                lnb.generation(),
                                AidlApi::LnbSetCallback
                            ));
                            continue;
                        }
                        guard
                            .finish_object_close_callback_cleanup_outcome(
                                command,
                                Ok(CallbackArtifactCleanupResult::Cleared),
                            )
                            .unwrap();
                        finish_simulated_close(&mut guard, attempt.completion, Ok(())).unwrap();
                        assert_eq!(
                            guard
                                .object_table()
                                .entry(lnb.object_id())
                                .unwrap()
                                .lifecycle,
                            crate::RuntimeObjectLifecycle::Closed
                        );
                        assert!(!guard.has_callback_registration(
                            AidlObjectKind::Lnb,
                            lnb.object_id(),
                            lnb.generation(),
                            AidlApi::LnbSetCallback
                        ));
                    }
                    let mut guard = runtime.lock().unwrap();
                    let reopened = crate::tests::open_lnb(&mut guard, lnb_id.0);
                    assert_ne!(reopened.object_id(), lnb.object_id());
                    assert!(crate::object_lifecycle::aidl_object_live(
                        &guard,
                        lnb.object_id(),
                        lnb.generation(),
                        AidlObjectKind::Lnb
                    )
                    .is_err());
                    assert!(crate::object_lifecycle::aidl_object_live(
                        &guard,
                        reopened.object_id(),
                        reopened.generation(),
                        AidlObjectKind::Lnb
                    )
                    .is_ok());
                    assert_eq!(
                        guard
                            .registry()
                            .frontend_fixed_power_lnb(FrontendRuntimeId(2)),
                        Some(peer)
                    );
                }
            }
        }
    }

    #[test]
    fn frontend_owner_loss_adopts_pending_public_lnb_close() {
        use crate::boot::CallbackArtifactCleanupResult;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::{LnbRuntimeState, LnbVoltage};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Copy)]
        enum Order {
            LnbFirst,
            FrontendPlanFirst,
            ConcurrentAttempt,
            FrontendDrop,
        }
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for order in [
                Order::LnbFirst,
                Order::FrontendPlanFirst,
                Order::ConcurrentAttempt,
                Order::FrontendDrop,
            ] {
                let mut service = shared_power_profile_runtime(profile);
                let owner = FrontendRuntimeId(1);
                let peer_owner = FrontendRuntimeId(2);
                let id = LnbRuntimeId(10001);
                let peer = LnbRuntimeId(10002);
                let frontend = service
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::FrontendById(owner.0))
                    .map(|(entry, _)| entry)
                    .unwrap();

                let lnb = crate::tests::open_lnb(&mut service, id.0);
                service.set_frontend_lnb(owner.0, id.0).unwrap();
                register_lnb_callback_and_apply_peer_voltage(&mut service, &lnb, peer);
                for (owner_id, lnb_id) in [(owner, id), (peer_owner, peer)] {
                    assert!(service
                        .registry_mut_for_test()
                        .retain_frontend_fixed_power_lease(owner_id, lnb_id)
                        .unwrap()
                        .is_new());
                }
                let parent_plan = |svc: &mut TunerServiceRuntime| {
                    close_object_use_case(
                        svc,
                        frontend.object_id(),
                        frontend.generation(),
                        AidlObjectKind::Frontend,
                        AidlMethodCall::FrontendClose,
                    )
                    .unwrap()
                };
                let queued_parent =
                    matches!(order, Order::FrontendPlanFirst).then(|| parent_plan(&mut service));
                let mut child_attempt = lnb_close_plan(&mut service, &lnb)
                    .begin_cleanup_attempt(&mut service)
                    .unwrap();
                if matches!(order, Order::ConcurrentAttempt) {
                    assert!(parent_plan(&mut service)
                        .begin_cleanup_attempt(&mut service)
                        .is_err());
                    assert!(matches!(
                        quarantine_object_drop_leak_use_case(
                            &mut service,
                            frontend.object_id(),
                            frontend.generation(),
                        )
                        .unwrap(),
                        ObjectDropLeakQuarantineStart::ExistingCleanup
                    ));
                }
                let callback = child_attempt.artifact_cleanup_commands.pop().unwrap();
                let fence = ObjectCleanupExecutionFence {
                    owner: child_attempt.completion.owner.clone(),
                    object_id: child_attempt.completion.object_id,
                    generation: child_attempt.completion.generation,
                    close_attempt: Some(child_attempt.completion.key),
                };
                service
                    .finish_object_close_callback_cleanup_outcome(
                        ObjectArtifactCleanupCommand::new(callback, fence),
                        Ok(CallbackArtifactCleanupResult::Cleared),
                    )
                    .unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let command = child_attempt.domain_cleanup_command.take().unwrap();
                let error = crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                    Arc::clone(&runtime),
                    command,
                )
                .expect_err("own fixed power lease prevents explicit LNB close");
                let requested_at = std::time::Instant::now();
                {
                    let mut service = runtime.lock().unwrap();
                    assert!(finish_simulated_close(
                        &mut service,
                        child_attempt.completion,
                        Err(ObjectCloseCleanupFailure::new(
                            CleanupStep::ReleaseBackend,
                            error
                        )),
                    )
                    .is_err());
                    assert_eq!(
                        service
                            .object_table()
                            .entry(lnb.object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::CleanupPending {
                            step: CleanupStep::ReleaseBackend
                        }
                    );
                    assert_eq!(service.registry().frontend_fixed_power_lnb(owner), Some(id));
                    service
                        .object_table_mut()
                        .request_cleanup_recovery(lnb.object_id(), lnb.generation(), requested_at)
                        .unwrap();
                }
                let assert_recovery_owner = || {
                    let service = runtime.lock().unwrap();
                    let pending = service.object_table().cleanup_recovery_requests().unwrap();
                    assert_eq!(pending.len(), 1);
                    assert_eq!(pending[0].object_id, frontend.object_id());
                    assert_eq!(pending[0].requested_at, requested_at);
                };
                if matches!(order, Order::FrontendDrop) {
                    let plan = quarantine_object_drop_leak_use_case(
                        &mut runtime.lock().unwrap(),
                        frontend.object_id(),
                        frontend.generation(),
                    )
                    .unwrap()
                    .expect_prepared();
                    assert!(plan.domain_cleanup_command.is_some());
                    assert_recovery_owner();
                    let report = plan.execute_terminalization_report_with_executor(
                        &mut DropLeakTestExecutor(Arc::clone(&runtime)),
                        &mut DropLeakTestExecutor(Arc::clone(&runtime)),
                        &mut NoDropLeakArtifacts,
                    );
                    assert!(!report.finish(&mut runtime.lock().unwrap()).0.unwrap());
                } else {
                    let mut attempt = {
                        let mut service = runtime.lock().unwrap();
                        queued_parent
                            .unwrap_or_else(|| parent_plan(&mut service))
                            .begin_cleanup_attempt(&mut service)
                            .unwrap()
                    };
                    assert_recovery_owner();
                    assert!(
                        attempt.artifact_cleanup_commands.is_empty(),
                        "completed child callback cleanup must not run again"
                    );
                    let command = attempt.domain_cleanup_command.take().unwrap();
                    crate::FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                        Arc::clone(&runtime),
                        command,
                        maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
                    )
                    .unwrap()
                    .cleanup_result
                    .unwrap();
                    finish_simulated_close(
                        &mut runtime.lock().unwrap(),
                        attempt.completion,
                        Ok(()),
                    )
                    .unwrap();
                }
                let mut service = runtime.lock().unwrap();
                for entry in [&frontend, &lnb] {
                    assert_eq!(
                        service
                            .object_table()
                            .entry(entry.object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::Closed
                    );
                    assert!(service
                        .object_table()
                        .related_cleanup_owners(entry.object_id(), entry.generation())
                        .unwrap()
                        .is_empty());
                }
                assert_eq!(service.registry().frontend_fixed_power_lnb(owner), None);
                assert_eq!(
                    service.registry().frontend_fixed_power_lnb(peer_owner),
                    Some(peer)
                );
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(peer),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    service.registry().lnb_runtime(id).unwrap().state(),
                    LnbRuntimeState::Closed
                );
                let reopened = crate::tests::open_lnb(&mut service, id.0);
                assert_ne!(reopened.object_id(), lnb.object_id());
            }
        }
    }

    #[test]
    fn dropped_frontend_owner_loss_terminalizes_public_lnb() {
        use crate::boot::CallbackArtifactCleanupResult;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
        use std::sync::{Arc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut service = shared_power_profile_runtime(profile);
            let id = LnbRuntimeId(10001);
            let peer = LnbRuntimeId(10002);
            let frontend = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            let lnb = crate::tests::open_lnb(&mut service, id.0);
            register_lnb_callback_and_apply_peer_voltage(&mut service, &lnb, peer);
            assert!(service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(FrontendRuntimeId(2), peer)
                .unwrap()
                .is_new());
            let mut plan = quarantine_object_drop_leak_use_case(
                &mut service,
                frontend.object_id(),
                frontend.generation(),
            )
            .unwrap()
            .expect_prepared();
            assert!(plan.domain_cleanup_command.is_some());
            assert_eq!(
                service
                    .object_table()
                    .entry(lnb.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Quarantined
            );
            let runtime = Arc::new(Mutex::new(service));
            let domain = plan
                .domain_cleanup_command
                .take()
                .unwrap()
                .execute_with(&mut DropLeakTestExecutor(Arc::clone(&runtime)));
            domain.result().unwrap();
            let command = plan.artifact_cleanup_commands.pop().unwrap();
            assert_eq!(command.object_id(), lnb.object_id());
            assert_eq!(command.generation(), lnb.generation());
            let mut service = runtime.lock().unwrap();
            service
                .finish_object_close_callback_cleanup_outcome(
                    command,
                    Ok(CallbackArtifactCleanupResult::Cleared),
                )
                .unwrap();
            let report = QuarantineCleanupReport {
                owner: plan.owner,
                object_id: plan.object_id,
                generation: plan.generation,
                report: ObjectCleanupExecutionReport::new(),
            };
            assert!(!report.finish(&mut service).0.unwrap());
            assert_eq!(
                service
                    .object_table()
                    .entry(lnb.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed
            );
            assert_eq!(
                service.registry().lnb_runtime(id).unwrap().state(),
                LnbRuntimeState::Closed
            );
            assert!(!service.has_callback_registration(
                AidlObjectKind::Lnb,
                lnb.object_id(),
                lnb.generation(),
                AidlApi::LnbSetCallback
            ));
            assert_eq!(
                service
                    .registry()
                    .frontend_fixed_power_lnb(FrontendRuntimeId(2)),
                Some(peer)
            );
        }
    }

    #[test]
    fn shared_peers_fixed_power_does_not_prevent_normal_endpoint_close() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRuntimeState, LnbVoltage};
        use std::sync::{Arc, Mutex};

        for (owner_loss, first_public_demand) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut service = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
            let first = LnbRuntimeId(10001);
            let last = LnbRuntimeId(10002);
            let object = if owner_loss {
                service
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::FrontendById(1))
                    .map(|(entry, _)| entry)
                    .unwrap()
            } else {
                crate::tests::open_lnb(&mut service, first.0)
            };
            for id in [first, last] {
                if id == first && !first_public_demand {
                    continue;
                }
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    id.0,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            assert!(service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(FrontendRuntimeId(2), last)
                .unwrap()
                .is_new());
            assert!(service
                .registry_mut_for_test()
                .prepare_lnb_close(
                    last,
                    maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose
                )
                .is_err());
            let runtime = Arc::new(Mutex::new(service));
            let (completion, result) = execute_lnb_close_attempt(&runtime, &object, owner_loss);
            result.unwrap();
            {
                let mut guard = runtime.lock().unwrap();
                finish_simulated_close(&mut guard, completion, Ok(())).unwrap();
                assert_eq!(
                    guard
                        .object_table()
                        .entry(object.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::Closed
                );
                assert_eq!(
                    guard.registry().lnb_runtime(first).unwrap().state(),
                    LnbRuntimeState::Closed
                );
                assert!(!guard
                    .registry()
                    .lnb_runtime(first)
                    .unwrap()
                    .has_public_voltage_demand());
                assert_eq!(
                    guard
                        .registry()
                        .frontend_fixed_power_lnb(FrontendRuntimeId(2)),
                    Some(last)
                );
                let last_runtime = guard.registry().lnb_runtime(last).unwrap();
                assert_eq!(last_runtime.state(), LnbRuntimeState::Open);
                assert_eq!(
                    last_runtime.public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    last_runtime.registry_state().voltage,
                    LnbVoltage::Voltage15V
                );
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(last),
                    Some(LnbVoltage::Voltage15V)
                );
            }
            FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                &runtime,
                FrontendRuntimeId(2),
                0,
            )
            .into_result()
            .unwrap();
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                guard
                    .registry()
                    .frontend_fixed_power_lnb(FrontendRuntimeId(2)),
                None
            );
            let prepared = guard
                .registry_mut_for_test()
                .prepare_lnb_close(
                    last,
                    maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose,
                )
                .unwrap();
            assert!(prepared.requires_backend_io());
            guard
                .registry_mut_for_test()
                .finish_lnb_close(last, prepared, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(
                guard
                    .registry()
                    .lnb_runtime(last)
                    .unwrap()
                    .registry_state()
                    .voltage,
                LnbVoltage::None
            );
        }
    }

    #[test]
    fn lnb_indeterminate_close_remains_reissuable_for_public_close_and_frontend_owner_loss() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRuntimeState};
        use std::sync::{Arc, Mutex};

        for (owner_loss, prior_public_with_fixed) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            let lnb_id = LnbRuntimeId(10001);
            let object = if owner_loss {
                service
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::FrontendById(1))
                    .map(|(entry, _)| entry)
                    .unwrap()
            } else {
                crate::tests::open_lnb(&mut service, lnb_id.0)
            };
            if prior_public_with_fixed {
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    lnb_id.0,
                    LnbVoltageRequest::Voltage15V,
                );
                assert!(service
                    .registry_mut_for_test()
                    .retain_frontend_fixed_power_lease(
                        crate::registry::FrontendRuntimeId(1),
                        lnb_id,
                    )
                    .unwrap()
                    .is_new());
            }
            let prepared = service
                .lnb_control_txn()
                .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                .unwrap();
            assert!(service
                .lnb_control_txn()
                .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Indeterminate))
                .is_err());
            let original = service
                .registry()
                .lnb_runtime(lnb_id)
                .unwrap()
                .last_failure()
                .unwrap()
                .clone();
            let runtime = Arc::new(Mutex::new(service));
            if prior_public_with_fixed && !owner_loss {
                crate::frontend_ops::FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime, crate::registry::FrontendRuntimeId(1), 0,
                ).into_result().unwrap();
            }
            for _ in 0..2 {
                let (completion, outcome) =
                    execute_lnb_close_attempt(&runtime, &object, owner_loss);
                let error = outcome.expect_err("/dev/null fails actual OFF ioctl");
                let mut service = runtime.lock().unwrap();
                assert!(finish_simulated_close(
                    &mut service,
                    completion,
                    Err(ObjectCloseCleanupFailure::new(
                        CleanupStep::ReleaseBackend,
                        error
                    )),
                )
                .is_err());
                let lnb = service.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                assert_eq!(lnb.last_failure(), Some(&original));
                assert!(matches!(
                    service
                        .object_table()
                        .entry(object.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::CleanupPending { .. }
                ));
            }
        }
    }

    fn complete_drop_leak(
        runtime: &Arc<std::sync::Mutex<TunerServiceRuntime>>,
        object: &RuntimeObjectEntry,
    ) {
        let plan = quarantine_object_drop_leak_use_case(
            &mut runtime.lock().unwrap(),
            object.object_id(),
            object.generation(),
        )
        .unwrap()
        .expect_prepared();
        let report = plan.execute_terminalization_report_with_executor(
            &mut DropLeakTestExecutor(Arc::clone(runtime)),
            &mut DropLeakTestExecutor(Arc::clone(runtime)),
            &mut NoDropLeakArtifacts,
        );
        assert!(!report.finish(&mut runtime.lock().unwrap()).0.unwrap());
    }

    type StopEvidenceKey = (AidlObjectId, AidlObjectGeneration);

    struct StopEvidenceWorker(DvrNotifierWorker);
    impl crate::WorkerRuntimeSupervisorActiveEntry for StopEvidenceWorker {
        fn supervisor_body_completion(&self) -> crate::WorkerBodyCompletionObservation {
            self.0.observe_body_completion()
        }
        fn supervisor_request_stop(&self) {
            self.0.request_stop();
        }
    }

    struct StopEvidenceReaping {
        key: StopEvidenceKey,
        worker: StopEvidenceWorker,
        transferred_at: Instant,
        restart: bool,
        deadline_reported: bool,
    }
    impl crate::WorkerRuntimeSupervisorReapingEntry<StopEvidenceKey, StopEvidenceWorker>
        for StopEvidenceReaping
    {
        type DeadlineTarget = StopEvidenceKey;
        fn from_terminal(key: StopEvidenceKey, worker: StopEvidenceWorker) -> Self {
            Self {
                key,
                worker,
                transferred_at: Instant::now(),
                restart: false,
                deadline_reported: false,
            }
        }
        fn from_stop(key: StopEvidenceKey, worker: StopEvidenceWorker) -> Self {
            Self::from_terminal(key, worker)
        }
        fn from_reset(key: StopEvidenceKey, worker: StopEvidenceWorker) -> Self {
            Self::from_terminal(key, worker)
        }
        fn supervisor_is_finished(
            &self,
            deadline: Option<Instant>,
        ) -> Result<bool, crate::WorkerRuntimeOwnerFailure> {
            self.worker.0.is_finished_by(deadline)
        }
        fn supervisor_set_restart_requested(&mut self, requested: bool) -> bool {
            std::mem::replace(&mut self.restart, requested) != requested
        }
        fn supervisor_deadline_reported(&self) -> bool {
            self.deadline_reported
        }
        fn supervisor_mark_deadline_reported(&mut self) {
            self.deadline_reported = true;
        }
        fn supervisor_transferred_at(&self) -> Instant {
            self.transferred_at
        }
        fn supervisor_deadline_target(&self) -> StopEvidenceKey {
            self.key
        }
    }
    impl crate::WorkerRuntimeSupervisorReapingEvidence for StopEvidenceReaping {
        type Evidence = DvrNotifierStopIdentity;
        fn supervisor_reaping_evidence(&self) -> Self::Evidence {
            self.worker.0.stop_identity()
        }
    }
    impl crate::WorkerRuntimeSupervisorStartOperation<StopEvidenceWorker> for StopEvidenceWorker {
        fn start(self) -> Result<Self, HalError> {
            Ok(self)
        }
    }

    #[test]
    fn quarantine_stop_receipt_matches_live_registration_and_not_other_notifiers() {
        use crate::{AidlObjectCleanupDisposition, WorkerRuntime, WorkerRuntimeSupervisorAction};
        use maleicacid_tuner_hal2_domain_request::DvrOpenKind;
        use std::{sync::Mutex, time::Duration};
        type Supervisor = crate::WorkerRuntimeSupervisor<
            StopEvidenceKey,
            StopEvidenceWorker,
            StopEvidenceReaping,
        >;
        type Receipt = crate::WorkerRuntimeSupervisorStopReceipt<DvrNotifierStopIdentity>;
        static_assertions::assert_not_impl_any!(Receipt: Clone, Copy);
        struct UnconfirmedArtifacts(Arc<Mutex<TunerServiceRuntime>>);
        impl ObjectArtifactCleanupExecutor for UnconfirmedArtifacts {
            fn execute_callback_cleanup(
                &mut self,
                command: ObjectArtifactCleanupCommand,
            ) -> Result<(), ObjectCloseCleanupFailure> {
                let step = command.step();
                let mut guard = self.0.lock().unwrap();
                command.owner_callback_cleanup_command(&guard)?;
                guard
                    .finish_object_close_callback_cleanup_outcome(
                        command,
                        Ok(crate::CallbackArtifactCleanupResult::NoArtifact),
                    )
                    .map(|_| ())
                    .map_err(|error| ObjectCloseCleanupFailure::new(step, error))
            }
            fn execute_dvr_status_notifier_cleanup(
                &mut self,
                command: ObjectArtifactCleanupCommand,
            ) -> Result<(), ObjectCloseCleanupFailure> {
                Err(ObjectCloseCleanupFailure::new(
                    command.step(),
                    HalError::Busy {
                        path: None,
                        detail: maleicacid_tuner_hal2_common::HalErrorDetail::new("停止照会競合"),
                    },
                ))
            }
        }
        let join_one = |supervisor: &Supervisor| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(WorkerRuntimeSupervisorAction::Completed(job)) =
                    supervisor.take_supervisor_action().unwrap().0
                {
                    return (job.key, job.worker.0.join(|e| panic!("{e:?}")).1);
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        };
        let fixture = |replace: Option<usize>| {
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let demux = runtime
                .lock()
                .unwrap()
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .unwrap()
                .0;
            let supervisor: Supervisor = WorkerRuntime::supervisor(2, Duration::from_secs(10));
            let start = |key: StopEvidenceKey| {
                let worker = DvrNotifierStart::register(&mut runtime.lock().unwrap(), key.0, key.1)
                    .unwrap()
                    .spawn(
                        "移管票の登録照合".into(),
                        |ctx| {
                            while !ctx.stop_requested() {
                                ctx.wait_until(None);
                            }
                            Ok(())
                        },
                        || {},
                    )
                    .unwrap();
                supervisor
                    .start_supervised(key, StopEvidenceWorker(worker))
                    .unwrap();
            };
            let keys = [DvrOpenKind::Playback, DvrOpenKind::Record].map(|kind| {
                let dvr = crate::tests::open_committed_test_dvr(&runtime, &demux, kind);
                let key = (dvr.object_id(), dvr.generation());
                start(key);
                key
            });
            let stale = replace.map(|index| {
                let key = keys[index];
                let receipt = supervisor
                    .try_request_supervised_stop_receipt(key)
                    .unwrap()
                    .unwrap();
                let (joined, completion) = join_one(&supervisor);
                assert_eq!(joined, key);
                completion.finish(&mut runtime.lock().unwrap()).unwrap();
                start(key);
                receipt
            });
            let root = (demux.object_id(), demux.generation());
            let plan =
                quarantine_object_drop_leak_use_case(&mut runtime.lock().unwrap(), root.0, root.1)
                    .unwrap()
                    .expect_prepared();
            let report = plan.execute_terminalization_report_with_executor(
                &mut DropLeakTestExecutor(Arc::clone(&runtime)),
                &mut DropLeakTestExecutor(Arc::clone(&runtime)),
                &mut UnconfirmedArtifacts(Arc::clone(&runtime)),
            );
            assert!(report.finish(&mut runtime.lock().unwrap()).0.unwrap());
            (runtime, root, keys, supervisor, stale)
        };
        for selected in [0, 1] {
            let (runtime, root, keys, supervisor, stale) = fixture(Some(selected));
            let (foreign, foreign_root, foreign_keys, foreign_supervisor, _) = fixture(None);
            assert_eq!(root, foreign_root);
            assert_eq!(keys, foreign_keys);
            let first = keys[selected];
            let second = keys[1 - selected];
            let targets =
                || quarantined_dvr_notifier_stop_targets(&runtime.lock().unwrap(), root.0, root.1);
            assert_eq!(targets(), keys);
            let apply = |key, receipt| {
                confirm_quarantined_dvr_notifier_stop(
                    &mut runtime.lock().unwrap(),
                    root.0,
                    root.1,
                    key,
                    receipt,
                )
                .unwrap()
            };
            // 同じowner・数値ID・世代でも、正常join後の再登録には旧移管票を適用しない。
            apply(first, stale);
            assert_eq!(targets(), keys);
            // 対象を所有していない監督のComplete相当の応答から移管票は生成しない。
            let empty_supervisor: Supervisor =
                WorkerRuntime::supervisor(1, Duration::from_secs(10));
            apply(
                first,
                empty_supervisor
                    .try_request_supervised_stop_receipt(first)
                    .unwrap(),
            );
            assert_eq!(targets(), keys);
            // 実Aの移管票を同じ親のBに適用しても、Bを移管済みにしない。
            apply(
                second,
                supervisor
                    .try_request_supervised_stop_receipt(first)
                    .unwrap(),
            );
            assert_eq!(targets(), keys);
            // 別runtimeの同じ数値ID・世代・実移管票も現在の登録には適用しない。
            apply(
                second,
                foreign_supervisor
                    .try_request_supervised_stop_receipt(second)
                    .unwrap(),
            );
            assert_eq!(targets(), keys);
            apply(
                first,
                supervisor
                    .try_request_supervised_stop_receipt(first)
                    .unwrap(),
            );
            assert_eq!(targets(), vec![second]);
            // jobの取出し後はComplete相当でも新たな証跡を発行しない。
            let (joined, completion) = join_one(&supervisor);
            assert_eq!(joined, first);
            assert!(supervisor
                .try_request_supervised_stop_receipt(first)
                .unwrap()
                .is_none());
            completion.finish(&mut runtime.lock().unwrap()).unwrap();
            assert_eq!(targets(), vec![second]);
            let receipt: Option<Receipt> = supervisor
                .try_request_supervised_stop_receipt(second)
                .unwrap();
            assert!(receipt.is_some());
            // 現世代joinが先着した場合は古い移管票を消費しても状態を巻き戻さない。
            let (joined, completion) = join_one(&supervisor);
            assert_eq!(joined, second);
            completion.finish(&mut runtime.lock().unwrap()).unwrap();
            apply(second, receipt);
            assert_eq!(
                crate::aidl_object_cleanup_disposition(
                    &runtime.lock().unwrap(),
                    root.0,
                    root.1,
                    AidlObjectKind::Demux
                )
                .unwrap(),
                AidlObjectCleanupDisposition::Closed
            );
            assert!(
                !runtime
                    .lock()
                    .unwrap()
                    .failure_state()
                    .snapshot()
                    .service_critical
            );
            // 別runtimeの回収も正規の実joinを受理して終了させる。
            foreign_supervisor.request_supervised_stop(first).unwrap();
            for _ in 0..2 {
                join_one(&foreign_supervisor)
                    .1
                    .finish(&mut foreign.lock().unwrap())
                    .unwrap();
            }
        }
    }

    struct DropLeakTestExecutor(Arc<std::sync::Mutex<TunerServiceRuntime>>);
    impl ObjectDomainCleanupExecutor for DropLeakTestExecutor {
        fn execute_frontend_cleanup(
            &mut self,
            command: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            assert_eq!(
                command.cleanup_kind(),
                ObjectDomainCleanupKind::FrontendQuarantine
            );
            crate::FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                Arc::clone(&self.0),
                command,
                maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
            )?
            .cleanup_result
        }

        fn execute_lnb_cleanup(&mut self, _: ObjectDomainCleanupCommand) -> Result<(), HalError> {
            panic!("fixture has no LNB")
        }

        fn execute_lnb_drop_leak_record(
            &mut self,
            command: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            crate::record_lnb_drop_leak_after_domain_cleanup_command(Arc::clone(&self.0), command)
        }
    }
    impl ObjectCloseRuntimeExecutor for DropLeakTestExecutor {
        fn execute_runtime_cleanup(
            &mut self,
            command: ObjectRuntimeCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            command.execute(&mut self.0.lock().unwrap())
        }
    }
    struct NoDropLeakArtifacts;
    impl ObjectArtifactCleanupExecutor for NoDropLeakArtifacts {
        fn execute_callback_cleanup(
            &mut self,
            _: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            panic!("fixture has no registered callbacks")
        }
        fn execute_dvr_status_notifier_cleanup(
            &mut self,
            _: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            panic!("fixture has no DVR")
        }
    }
    const _: fn(
        ObjectArtifactCleanupCommand,
        &mut NoDropLeakArtifacts,
    ) -> ObjectCleanupStepOutcome =
        ObjectArtifactCleanupCommand::execute_outcome_with::<NoDropLeakArtifacts>;
    const _: fn(
        ObjectRuntimeCleanupCommand,
        &mut DropLeakTestExecutor,
    ) -> ObjectCleanupStepOutcome =
        ObjectRuntimeCleanupCommand::execute_outcome_with::<DropLeakTestExecutor>;
    const _: fn(
        ObjectCloseUseCasePlan,
        &mut TunerServiceRuntime,
    ) -> Result<ObjectCloseCleanupAttempt, HalError> =
        ObjectCloseUseCasePlan::begin_cleanup_attempt;
    const _: fn(
        ObjectCloseCleanupAttempt,
        &mut DropLeakTestExecutor,
        &mut DropLeakTestExecutor,
        &mut NoDropLeakArtifacts,
    ) -> (CloseCleanupAttemptCompletion, ObjectCleanupExecutionReport) =
        ObjectCloseCleanupAttempt::execute_cleanup_report_with_executor::<
            DropLeakTestExecutor,
            DropLeakTestExecutor,
            NoDropLeakArtifacts,
        >;
    const _: fn(
        ObjectDropLeakQuarantinePlan,
        &mut DropLeakTestExecutor,
        &mut DropLeakTestExecutor,
        &mut NoDropLeakArtifacts,
    ) -> QuarantineCleanupReport =
        ObjectDropLeakQuarantinePlan::execute_terminalization_report_with_executor::<
            DropLeakTestExecutor,
            DropLeakTestExecutor,
            NoDropLeakArtifacts,
        >;
    const _: fn(
        &mut TunerServiceRuntime,
        CloseCleanupAttemptCompletion,
    ) -> Result<(), ObjectCleanupFinishError<CloseCleanupAttemptCompletion>> =
        finish_object_close_use_case;

    #[test]
    fn close_completion_preserves_its_own_execution_outcome() {
        use std::sync::{Arc, Mutex};
        struct RuntimeExecutor {
            runtime: Arc<Mutex<TunerServiceRuntime>>,
            fail: bool,
        }
        impl ObjectCloseRuntimeExecutor for RuntimeExecutor {
            fn execute_runtime_cleanup(
                &mut self,
                command: ObjectRuntimeCleanupCommand,
            ) -> Result<(), ObjectCloseCleanupFailure> {
                if self.fail {
                    Err(ObjectCloseCleanupFailure::new(
                        CleanupStep::UnregisterRuntime,
                        HalError::cleanup_failed("runtime unregister", "injected failure"),
                    ))
                } else {
                    command.execute(&mut self.runtime.lock().unwrap())
                }
            }
        }
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let object = runtime
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .map(|(entry, _)| entry)
            .unwrap();
        let id = runtime.lock().unwrap().registry().demux_ids()[0];
        for fail in [true, false] {
            let attempt = {
                let mut guard = runtime.lock().unwrap();
                close_object_use_case(
                    &mut guard,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Demux,
                    AidlMethodCall::DemuxClose,
                )
                .unwrap()
                .begin_cleanup_attempt(&mut guard)
                .unwrap()
            };
            let (completion, report) = attempt.execute_cleanup_report_with_executor(
                &mut RuntimeExecutor {
                    runtime: Arc::clone(&runtime),
                    fail,
                },
                &mut DropLeakTestExecutor(Arc::clone(&runtime)),
                &mut NoDropLeakArtifacts,
            );
            assert_eq!(report.first_error().is_some(), fail);
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                finish_object_close_use_case(&mut guard, completion).is_err(),
                fail
            );
            assert_eq!(guard.registry().demux_runtime(id).is_some(), fail);
            assert_eq!(
                guard
                    .object_table()
                    .entry(object.object_id())
                    .unwrap()
                    .lifecycle,
                if fail {
                    crate::RuntimeObjectLifecycle::CleanupPending {
                        step: CleanupStep::UnregisterRuntime,
                    }
                } else {
                    crate::RuntimeObjectLifecycle::Closed
                }
            );
        }
    }

    #[test]
    fn frontend_quarantine_plan_reuses_physical_cleanup_and_reopens_only_after_report() {
        use std::sync::{Arc, Mutex};
        let frontend_id = 10;
        let runtime = Arc::new(Mutex::new(runtime_with_frontend(frontend_id)));
        let (first, plan) = {
            let mut guard = runtime.lock().unwrap();
            let first = guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry)
                .unwrap();
            let rejects = |runtime: &TunerServiceRuntime, generation, cleanup_kind| {
                let command = ObjectDomainCleanupCommand::new(
                    runtime.object_table(),
                    first.object_id(),
                    generation,
                    cleanup_kind,
                );
                assert!(
                    crate::object_lifecycle::aidl_frontend_public_runtime_id_for_domain_cleanup(
                        runtime, &command,
                    )
                    .is_err()
                );
            };
            rejects(
                &guard,
                first.generation(),
                ObjectDomainCleanupKind::FrontendQuarantine,
            );
            let plan = quarantine_object_drop_leak_use_case(
                &mut guard,
                first.object_id(),
                first.generation(),
            )
            .unwrap()
            .expect_prepared();
            rejects(
                &guard,
                first.generation(),
                ObjectDomainCleanupKind::Frontend,
            );
            rejects(
                &guard,
                AidlObjectGeneration(first.generation().0 + 1),
                ObjectDomainCleanupKind::FrontendQuarantine,
            );
            rejects(
                &guard,
                first.generation(),
                ObjectDomainCleanupKind::LnbDropLeakRecord,
            );
            // 隔離中の対象は通常close用の位相を持つ指示でも取得できない。
            let close_command = ObjectDomainCleanupCommand::for_root(
                ObjectCleanupExecutionFence::new(
                    guard.object_table(),
                    first.object_id(),
                    first.generation(),
                    Some(CloseCleanupAttemptKey {
                        obligation_id: 1,
                        attempt_id: 1,
                    }),
                ),
                AidlObjectKind::Frontend,
            )
            .unwrap();
            assert!(
                crate::object_lifecycle::aidl_frontend_public_runtime_id_for_domain_cleanup(
                    &guard,
                    &close_command,
                )
                .is_err()
            );
            assert!(guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry)
                .is_err());
            (first, plan)
        };
        let report = plan.execute_terminalization_report_with_executor(
            &mut DropLeakTestExecutor(Arc::clone(&runtime)),
            &mut DropLeakTestExecutor(Arc::clone(&runtime)),
            &mut NoDropLeakArtifacts,
        );
        let mut guard = runtime.lock().unwrap();
        assert!(guard
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .is_err());
        assert!(!report.finish(&mut guard).0.unwrap());
        let completed_command = ObjectDomainCleanupCommand::new(
            guard.object_table(),
            first.object_id(),
            first.generation(),
            ObjectDomainCleanupKind::FrontendQuarantine,
        );
        assert!(
            crate::object_lifecycle::aidl_frontend_public_runtime_id_for_domain_cleanup(
                &guard,
                &completed_command,
            )
            .is_err()
        );
        let reopened = guard
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .unwrap();
        assert_ne!(reopened.object_id(), first.object_id());
        assert!(!guard.failure_state().snapshot().service_critical);
    }

    #[test]
    fn lnb_drop_leak_plan_waits_for_physical_apply_and_records_quarantine() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::{mpsc, Mutex};
        use std::time::Duration;

        let lnb_id = LnbRuntimeId(10001);
        let runtime = Arc::new(Mutex::new(runtime_with_lnb(
            LnbRegistryProfile::Px4Device15VOnly,
        )));
        let (object, authority) = {
            let mut guard = runtime.lock().unwrap();
            let object = crate::tests::open_lnb(&mut guard, lnb_id.0);
            let authority = guard.registry().lnb_physical_io_authority(lnb_id).unwrap();
            (object, authority)
        };
        let command = |table: &crate::object_table::RuntimeObjectTable, generation, kind| {
            ObjectDomainCleanupCommand::new(table, object.object_id(), generation, kind)
        };
        {
            let guard = runtime.lock().unwrap();
            assert!(
                crate::object_lifecycle::aidl_lnb_public_runtime_id_for_drop_leak(
                    &guard,
                    &command(
                        guard.object_table(),
                        object.generation(),
                        ObjectDomainCleanupKind::LnbDropLeakRecord
                    ),
                )
                .is_err()
            );
        }

        let (done_rx, worker) = authority
            .execute(|_permit| {
                let (prepared, plan) = {
                    let mut guard = runtime.lock().unwrap();
                    let prepared = guard
                        .lnb_control_txn()
                        .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                        .unwrap();
                    let plan = quarantine_object_drop_leak_use_case(
                        &mut guard,
                        object.object_id(),
                        object.generation(),
                    )
                    .unwrap()
                    .expect_prepared();
                    for invalid in [
                        command(
                            guard.object_table(),
                            AidlObjectGeneration(object.generation().0 + 1),
                            ObjectDomainCleanupKind::LnbDropLeakRecord,
                        ),
                        command(
                            guard.object_table(),
                            object.generation(),
                            ObjectDomainCleanupKind::Lnb,
                        ),
                    ] {
                        assert!(
                            crate::object_lifecycle::aidl_lnb_public_runtime_id_for_drop_leak(
                                &guard, &invalid
                            )
                            .is_err()
                        );
                    }
                    (prepared, plan)
                };
                let other = Arc::clone(&runtime);
                let (started_tx, started_rx) = mpsc::channel();
                let (done_tx, done_rx) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    started_tx.send(()).unwrap();
                    let report = plan.execute_terminalization_report_with_executor(
                        &mut DropLeakTestExecutor(Arc::clone(&other)),
                        &mut DropLeakTestExecutor(Arc::clone(&other)),
                        &mut NoDropLeakArtifacts,
                    );
                    let result = report.report().clone().into_result();
                    let pending = report.finish(&mut other.lock().unwrap()).0;
                    done_tx.send((result, pending)).unwrap();
                });
                started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                // gate保持中は漏れ記録が完了しない。runtime lockは保持しないため適用を確定できる。
                assert!(matches!(
                    done_rx.recv_timeout(Duration::from_millis(100)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                let mut guard = runtime.lock().unwrap();
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(lnb.state(), LnbRuntimeState::Applying);
                assert!(!lnb.drop_leak_recorded());
                guard
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                Ok((done_rx, worker))
            })
            .unwrap();
        let (result, pending) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        result.unwrap();
        assert!(!pending.unwrap());
        worker.join().unwrap();
        let guard = runtime.lock().unwrap();
        let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
        assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
        assert_eq!(
            guard.registry().lnb_committed_rail_voltage(lnb_id),
            Some(LnbVoltage::Voltage15V)
        );
        assert_eq!(lnb.generation(), 1);
        assert!(lnb.drop_leak_recorded());
        assert_eq!(
            lnb.last_failure().unwrap().kind,
            LnbFailureKind::DropWithoutClose
        );
        assert!(
            crate::object_lifecycle::aidl_lnb_public_runtime_id_for_drop_leak(
                &guard,
                &command(
                    guard.object_table(),
                    object.generation(),
                    ObjectDomainCleanupKind::LnbDropLeakRecord
                ),
            )
            .is_err()
        );
        assert!(!guard.failure_state().snapshot().service_critical);
    }

    fn released_drop_leak_for_test(lnb: &maleicacid_tuner_hal2_lnb::LnbRuntime) -> bool {
        use maleicacid_tuner_hal2_lnb::{LnbElectricalState, LnbFailureKind, LnbRuntimeState};
        lnb.state() == LnbRuntimeState::Quarantined
            && lnb.drop_leak_recorded()
            && !lnb.has_public_voltage_demand()
            && lnb.registry_state() == LnbElectricalState::safe()
            && lnb
                .last_failure()
                .is_some_and(|record| record.kind == LnbFailureKind::DropWithoutClose)
    }

    #[test]
    fn owner_loss_recovers_indeterminate_public_off_after_lnb_drop() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let lnb_id = LnbRuntimeId(10001);
            let mut service = runtime_with_lnb(profile);
            let frontend = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            let lnb_object = crate::tests::open_lnb(&mut service, lnb_id.0);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                lnb_id.0,
                LnbVoltageRequest::Voltage15V,
            );
            let authority = service
                .registry()
                .lnb_physical_io_authority(lnb_id)
                .unwrap();
            let off = authority.execute(|permit| {
                let prepared = service
                    .lnb_control_txn()
                    .prepare_voltage(lnb_id.0, LnbVoltageRequest::None)?;
                service
                    .lnb_control_txn()
                    .finish(prepared.execute(&permit))
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
            });
            assert!(matches!(off, Err(HalError::Internal { .. })));
            let original = service
                .registry()
                .lnb_runtime(lnb_id)
                .unwrap()
                .last_failure()
                .unwrap()
                .clone();
            assert_eq!(original.kind, LnbFailureKind::BackendApplyFailed);
            let runtime = Arc::new(Mutex::new(service));
            complete_drop_leak(&runtime, &lnb_object);
            // 既存Drop報告完了で公開objectはClosedへ終端化し、物理runtime隔離は残る。
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .object_table()
                    .entry(lnb_object.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed
            );
            let begin = || {
                let mut guard = runtime.lock().unwrap();
                close_object_use_case(
                    &mut guard,
                    frontend.object_id(),
                    frontend.generation(),
                    AidlObjectKind::Frontend,
                    AidlMethodCall::FrontendClose,
                )
                .unwrap()
                .begin_cleanup_attempt(&mut guard)
                .unwrap()
            };
            for _ in 0..2 {
                let mut attempt = begin();
                let command = attempt.domain_cleanup_command.take().unwrap();
                let result = FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                    Arc::clone(&runtime),
                    command,
                    FrontendWorkerCancelReason::FrontendClosing,
                )
                .unwrap()
                .cleanup_result;
                assert!(
                    matches!(result, Err(HalError::Internal { .. })),
                    "owner loss must reach /dev/null OFF, not reject before I/O"
                );
                let mut guard = runtime.lock().unwrap();
                assert!(finish_simulated_close(
                    &mut guard,
                    attempt.completion,
                    Err(ObjectCloseCleanupFailure::new(
                        CleanupStep::ReleaseBackend,
                        result.unwrap_err()
                    ))
                )
                .is_err());
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                assert!(lnb.drop_leak_recorded());
                assert_eq!(lnb.last_failure(), Some(&original));
                assert_eq!(lnb.public_voltage_demand(), Some(LnbVoltage::Voltage15V));
                assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
                assert!(matches!(
                    guard
                        .object_table()
                        .entry(frontend.object_id())
                        .unwrap()
                        .lifecycle,
                    crate::RuntimeObjectLifecycle::CleanupPending {
                        step: CleanupStep::ReleaseBackend
                    }
                ));
                assert!(guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(lnb_id, LnbLifecycleReason::PublicClose)
                    .is_err());
            }
            // 正規OwnerLoss回収のbackend成功境界まで確認し、成功後のFrontend closeを再実行する。
            {
                let mut guard = runtime.lock().unwrap();
                let prepared = guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(lnb_id, LnbLifecycleReason::OwnerLoss)
                    .unwrap();
                guard
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(
                        prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                    )
                    .unwrap();
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert!(released_drop_leak_for_test(lnb));
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(LnbVoltage::None)
                );
                assert!(guard.registry_mut_for_test().reopen_lnb(lnb_id).is_err());
                let no_io = guard
                    .registry_mut_for_test()
                    .prepare_lnb_close(lnb_id, LnbLifecycleReason::OwnerLoss)
                    .unwrap();
                assert!(!no_io.requires_backend_io());
                guard
                    .registry_mut_for_test()
                    .finish_lnb_close(lnb_id, no_io, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            let mut attempt = begin();
            let command = attempt.domain_cleanup_command.take().unwrap();
            FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                Arc::clone(&runtime),
                command,
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .unwrap()
            .cleanup_result
            .unwrap();
            let mut guard = runtime.lock().unwrap();
            finish_simulated_close(&mut guard, attempt.completion, Ok(())).unwrap();
            assert_eq!(
                guard
                    .object_table()
                    .entry(frontend.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed
            );
            assert_eq!(
                guard
                    .object_table()
                    .entry(lnb_object.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed
            );
            assert!(released_drop_leak_for_test(
                guard.registry().lnb_runtime(lnb_id).unwrap()
            ));
        }
    }

    fn register_independent_frontend_with_lnb(
        service: &mut TunerServiceRuntime,
        id: i32,
        profile: crate::registry::LnbRegistryProfile,
        rail_name: &str,
        independent_device_path: Option<&str>,
    ) {
        use crate::registry::{FrontendRuntimeId, LnbRegistryEntry, LnbRuntimeId};
        let other = crate::lnb_ops::wp_r11_lnb_apply_tests::fixture_frontend_on_node(
            service,
            id,
            independent_device_path,
        );
        service
            .registry_mut_for_test()
            .register_frontend(other)
            .unwrap();
        service
            .registry_mut_for_test()
            .register_lnb(
                LnbRegistryEntry {
                    id: LnbRuntimeId(10000 + id),
                    owner_frontend_id: FrontendRuntimeId(id),
                    profile,
                },
                rail_name.into(),
            )
            .unwrap();
        let fd = |id| {
            service
                .registry()
                .frontend_runtime(FrontendRuntimeId(id))
                .unwrap()
                .frontend_control_fd()
        };
        assert_eq!(fd(1) == fd(id), independent_device_path.is_none());
        let group = |id| {
            service
                .registry()
                .frontend(FrontendRuntimeId(id))
                .unwrap()
                .capability
                .exclusive_group_id
        };
        assert_eq!(group(1) == group(id), independent_device_path.is_none());
    }

    #[test]
    fn two_dropped_public_lnbs_release_logically_then_last_off_in_either_order() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for order in [[0, 1], [1, 0]] {
                let lnbs = [LnbRuntimeId(10001), LnbRuntimeId(10002)];
                let third = LnbRuntimeId(10003);
                let mut service = runtime_with_lnb(profile);
                for (id, path) in [(2, "/dev/zero"), (3, "/dev/full")] {
                    register_independent_frontend_with_lnb(
                        &mut service,
                        id,
                        profile,
                        "test-lnb",
                        Some(path),
                    );
                }
                let frontends = [1, 2].map(|id| {
                    service
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(id))
                        .map(|(entry, _)| entry)
                        .unwrap()
                });
                let lnb_objects = lnbs.map(|id| crate::tests::open_lnb(&mut service, id.0));
                for id in lnbs {
                    crate::tests::apply_public_voltage_for_test(
                        &mut service,
                        id.0,
                        LnbVoltageRequest::Voltage15V,
                    );
                }
                let runtime = Arc::new(Mutex::new(service));
                for object in &lnb_objects {
                    complete_drop_leak(&runtime, object);
                }
                let close = |index: usize| {
                    let object = &frontends[index];
                    let mut attempt = {
                        let mut guard = runtime.lock().unwrap();
                        close_object_use_case(
                            &mut guard,
                            object.object_id(),
                            object.generation(),
                            AidlObjectKind::Frontend,
                            AidlMethodCall::FrontendClose,
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut guard)
                        .unwrap()
                    };
                    let command = attempt.domain_cleanup_command.take().unwrap();
                    let result = FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                        Arc::clone(&runtime),
                        command,
                        FrontendWorkerCancelReason::FrontendClosing,
                    )
                    .unwrap()
                    .cleanup_result;
                    let finish = result.clone().map_err(|error| {
                        ObjectCloseCleanupFailure::new(CleanupStep::ReleaseBackend, error)
                    });
                    let committed = finish_simulated_close(
                        &mut runtime.lock().unwrap(),
                        attempt.completion,
                        finish,
                    );
                    assert_eq!(committed.is_ok(), result.is_ok());
                    result
                };
                let first = lnbs[order[0]];
                let last = lnbs[order[1]];
                close(order[0]).unwrap(); // /dev/nullのOFFがない論理解除だけが成功する。
                {
                    let guard = runtime.lock().unwrap();
                    let state = guard.registry().lnb_runtime(first).unwrap();
                    assert!(released_drop_leak_for_test(state));
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(first),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(
                        guard
                            .registry()
                            .lnb_runtime(last)
                            .unwrap()
                            .public_voltage_demand(),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(
                        guard
                            .object_table()
                            .entry(frontends[order[0]].object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::Closed
                    );
                }
                for _ in 0..2 {
                    assert!(
                        matches!(close(order[1]), Err(HalError::Internal { .. })),
                        "last OFF must reach backend"
                    );
                    let mut guard = runtime.lock().unwrap();
                    let state = guard.registry().lnb_runtime(last).unwrap();
                    assert!(state.drop_leak_recorded());
                    assert_eq!(
                        state.last_failure().unwrap().kind,
                        LnbFailureKind::BackendApplyFailed
                    );
                    assert_eq!(state.public_voltage_demand(), Some(LnbVoltage::Voltage15V));
                    assert!(matches!(
                        guard
                            .object_table()
                            .entry(frontends[order[1]].object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::CleanupPending {
                            step: CleanupStep::ReleaseBackend
                        }
                    ));
                    assert!(guard
                        .lnb_control_txn()
                        .prepare_voltage(third.0, LnbVoltageRequest::Voltage15V)
                        .is_err());
                }
                {
                    let mut guard = runtime.lock().unwrap();
                    let prepared = guard
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(last, LnbLifecycleReason::OwnerLoss)
                        .unwrap();
                    guard
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                }
                close(order[1]).unwrap();
                let mut guard = runtime.lock().unwrap();
                for object in &frontends {
                    assert_eq!(
                        guard
                            .object_table()
                            .entry(object.object_id())
                            .unwrap()
                            .lifecycle,
                        crate::RuntimeObjectLifecycle::Closed
                    );
                }
                for id in lnbs {
                    let state = guard.registry().lnb_runtime(id).unwrap();
                    assert_eq!(state.state(), LnbRuntimeState::Quarantined);
                    assert!(released_drop_leak_for_test(state));
                    assert!(guard.registry_mut_for_test().reopen_lnb(id).is_err());
                }
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(first),
                    Some(LnbVoltage::None)
                );
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(last),
                    Some(LnbVoltage::None)
                );
                crate::tests::apply_public_voltage_for_test(
                    &mut guard,
                    third.0,
                    LnbVoltageRequest::Voltage15V,
                );
                assert_eq!(
                    guard
                        .registry()
                        .lnb_runtime(third)
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
            }
        }
    }

    #[test]
    fn reopened_lnb_without_new_demand_does_not_block_peer_after_drop() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbElectricalState, LnbFailureKind, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for historical_demand in [false, true] {
                for drop_after_off in [None, Some(false), Some(true)] {
                    let dropped = drop_after_off.is_some();
                    let peer_off_before_drop = drop_after_off.unwrap_or(false);
                    let mut service = runtime_with_lnb(profile);
                    register_independent_frontend_with_lnb(
                        &mut service,
                        2,
                        profile,
                        "test-lnb",
                        None,
                    );
                    let a = LnbRuntimeId(10001);
                    let b = LnbRuntimeId(10002);
                    let frontend = service
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(1))
                        .map(|(entry, _)| entry)
                        .unwrap();

                    let old = crate::tests::open_lnb(&mut service, a.0);
                    let _peer = crate::tests::open_lnb(&mut service, b.0);
                    let apply = |service: &mut TunerServiceRuntime, id: LnbRuntimeId, voltage| {
                        let prepared = service
                                .lnb_control_txn()
                                .prepare_voltage(id.0, voltage)
                                .unwrap_or_else(|error| panic!("profile={profile:?} historical_demand={historical_demand} dropped={dropped} peer_off_before_drop={peer_off_before_drop} id={id:?} voltage={voltage:?}: {error:?}"));
                        service
                            .lnb_control_txn()
                            .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                    };
                    apply(&mut service, b, LnbVoltageRequest::Voltage15V);
                    if historical_demand {
                        apply(&mut service, a, LnbVoltageRequest::Voltage15V);
                    }
                    let rail_before = service.registry().lnb_committed_rail_voltage(a);
                    let runtime = Arc::new(Mutex::new(service));
                    let mut attempt = {
                        let mut guard = runtime.lock().unwrap();
                        close_object_use_case(
                            &mut guard,
                            old.object_id(),
                            old.generation(),
                            AidlObjectKind::Lnb,
                            AidlMethodCall::LnbClose,
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut guard)
                        .unwrap()
                    };
                    let command = attempt.domain_cleanup_command.take().unwrap();
                    // /dev/nullを使うfixtureで成功するのは、物理OFFを伴わない論理closeだけ。
                    crate::lnb_ops::close_lnb_explicit_after_object_close_begin_use_case(
                        runtime.clone(),
                        command,
                    )
                    .unwrap();
                    let new_object = {
                        let mut guard = runtime.lock().unwrap();
                        finish_simulated_close(&mut guard, attempt.completion, Ok(())).unwrap();
                        let lnb = guard.registry().lnb_runtime(a).unwrap();
                        assert_eq!(lnb.state(), LnbRuntimeState::Closed);
                        assert_eq!(guard.registry().lnb_committed_rail_voltage(a), rail_before);
                        assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
                        assert!(!lnb.has_public_voltage_demand());
                        let new_object = crate::tests::open_lnb(&mut guard, a.0);
                        assert_ne!(new_object.object_id(), old.object_id());
                        assert_eq!(
                            guard.registry().lnb_runtime(a).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        if peer_off_before_drop {
                            apply(&mut guard, b, LnbVoltageRequest::None);
                        }
                        new_object
                    };
                    if dropped {
                        complete_drop_leak(&runtime, &new_object);
                    }
                    {
                        let mut guard = runtime.lock().unwrap();
                        if !peer_off_before_drop {
                            apply(&mut guard, b, LnbVoltageRequest::None);
                        }
                        let peer = guard.registry().lnb_runtime(b).unwrap();
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(b),
                            Some(LnbVoltage::None)
                        );
                        assert!(!peer.has_public_voltage_demand());
                        // Aの旧寿命での給電によって新寿命のDropを物理不明と誤分類しない。
                        apply(&mut guard, b, LnbVoltageRequest::Voltage15V);
                        let a_state = guard.registry().lnb_runtime(a).unwrap();
                        assert_eq!(
                            a_state.state(),
                            if dropped {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Open
                            }
                        );
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(a),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(a_state.registry_state(), LnbElectricalState::safe());
                        assert!(!a_state.has_public_voltage_demand());
                        assert_eq!(a_state.drop_leak_recorded(), dropped);
                        if dropped {
                            assert_eq!(
                                a_state.last_failure().unwrap().kind,
                                LnbFailureKind::DropWithoutClose
                            );
                        }
                    }
                    if dropped {
                        let mut attempt = {
                            let mut guard = runtime.lock().unwrap();
                            close_object_use_case(
                                &mut guard,
                                frontend.object_id(),
                                frontend.generation(),
                                AidlObjectKind::Frontend,
                                AidlMethodCall::FrontendClose,
                            )
                            .unwrap()
                            .begin_cleanup_attempt(&mut guard)
                            .unwrap()
                        };
                        let command = attempt.domain_cleanup_command.take().unwrap();
                        let report = FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                            Arc::clone(&runtime),
                            command,
                            FrontendWorkerCancelReason::FrontendClosing,
                        )
                        .unwrap();
                        assert!(report.closed_lnb_ids.is_empty());
                        report.cleanup_result.unwrap();
                        let mut guard = runtime.lock().unwrap();
                        finish_simulated_close(&mut guard, attempt.completion, Ok(())).unwrap();
                        let state = guard.registry().lnb_runtime(a).unwrap();
                        assert_eq!(state.state(), LnbRuntimeState::Quarantined);
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(a),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(
                            guard
                                .registry()
                                .lnb_runtime(b)
                                .unwrap()
                                .public_voltage_demand(),
                            Some(LnbVoltage::Voltage15V)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn frontend_close_releases_own_fixed_power_while_peer_uses_shared_fd() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::{FrontendWorkerCancelReason, FrontendWorkerKind};
        use maleicacid_tuner_hal2_lnb::LnbVoltage;
        use std::sync::{mpsc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut service = runtime_with_lnb(profile);
            let peer = FrontendRuntimeId(2);
            let a = LnbRuntimeId(10001);
            let b = LnbRuntimeId(10002);
            register_independent_frontend_with_lnb(&mut service, peer.0, profile, "test-lnb", None);
            let object = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            for (frontend, lnb) in [(FrontendRuntimeId(1), a), (peer, b)] {
                crate::tests::acquire_probe_fixed_15v(&mut service, frontend, lnb);
            }
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut service,
                peer.0,
                FrontendWorkerKind::Tune,
                0,
                move |_| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                },
            )
            .unwrap();
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            #[cfg(feature = "test-px4-session")]
            let fd = service
                .registry()
                .frontend_runtime(peer)
                .unwrap()
                .frontend_control_fd();
            #[cfg(feature = "test-px4-session")]
            let retained = fd
                .retain_worker_for_test(|| Ok(std::fs::File::open("/dev/null").unwrap()))
                .unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let (completion, result) = execute_lnb_close_attempt(&runtime, &object, true);
            result.unwrap();
            let mut guard = runtime.lock().unwrap();
            finish_simulated_close(&mut guard, completion, Ok(())).unwrap();
            assert_eq!(
                guard
                    .object_table()
                    .entry(object.object_id())
                    .unwrap()
                    .lifecycle,
                crate::RuntimeObjectLifecycle::Closed
            );
            assert_eq!(
                guard
                    .registry()
                    .frontend_fixed_power_lnb(FrontendRuntimeId(1)),
                None
            );
            assert_eq!(guard.registry().frontend_fixed_power_lnb(peer), Some(b));
            assert_eq!(
                guard.registry().lnb_committed_rail_voltage(b),
                Some(LnbVoltage::Voltage15V)
            );
            assert!(guard
                .frontend_txn()
                .has_uncollected_frontend_cleanup(peer, None));
            #[cfg(feature = "test-px4-session")]
            {
                let fd = &fd;
                assert!(fd.has_active_worker().unwrap());
            }
            #[cfg(feature = "test-px4-session")]
            drop(retained);
            release_tx.send(()).unwrap();
            let ticket = guard.frontend_txn().request_worker_stop_for_join(
                peer,
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            drop(guard);
            assert!(matches!(
                ticket.complete(),
                maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::Completed {
                    cleanup_result: Ok(()),
                    ..
                }
            ));
        }
    }

    #[test]
    fn known_dropped_lnb_releases_demand_while_peer_worker_keeps_fixed_power() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::{FrontendWorkerCancelReason, FrontendWorkerKind};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbElectricalState, LnbVoltage};
        use std::sync::{mpsc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let a = LnbRuntimeId(10001);
            let b = LnbRuntimeId(10002);
            let peer = FrontendRuntimeId(2);
            let mut service = runtime_with_lnb(profile);
            register_independent_frontend_with_lnb(&mut service, peer.0, profile, "test-lnb", None);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                a.0,
                LnbVoltageRequest::Voltage15V,
            );
            crate::tests::acquire_probe_fixed_15v(&mut service, peer, b);
            let target = LnbElectricalState {
                voltage: LnbVoltage::Voltage15V,
                ..LnbElectricalState::safe()
            };
            service
                .lnb_mutation_context()
                .record_lnb_drop_leak(a.0)
                .unwrap();
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut service,
                peer.0,
                FrontendWorkerKind::Tune,
                0,
                move |_| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                },
            )
            .unwrap();
            started_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            #[cfg(feature = "test-px4-session")]
            let shared_fd = service
                .registry()
                .frontend_runtime(peer)
                .unwrap()
                .frontend_control_fd();
            #[cfg(feature = "test-px4-session")]
            let peer_fd = shared_fd
                .retain_worker_for_test(|| Ok(std::fs::File::open("/dev/null").unwrap()))
                .unwrap();
            #[cfg(feature = "test-px4-session")]
            {
                let fd = &shared_fd;
                assert_eq!(
                    service
                        .registry()
                        .frontend_runtime(FrontendRuntimeId(1))
                        .unwrap()
                        .frontend_control_fd(),
                    *fd
                );
                assert!(fd.has_active_worker().unwrap());
            }
            let runtime = Arc::new(Mutex::new(service));
            let outcomes = crate::lnb_ops::close_lnbs_from_frontend_owner_loss_report(
                Arc::clone(&runtime),
                FrontendRuntimeId(1),
            );
            assert_eq!(
                outcomes,
                crate::lnb_ops::OwnerLossLnbCloseReport::Enumerated {
                    lnb_outcomes: vec![(
                        a,
                        Ok(maleicacid_tuner_hal2_lnb::LnbRuntimeState::Quarantined)
                    )],
                    assignment_release_error: None,
                }
            );
            let mut guard = runtime.lock().unwrap();
            assert!(released_drop_leak_for_test(
                guard.registry().lnb_runtime(a).unwrap()
            ));
            assert_eq!(guard.registry().frontend_fixed_power_lnb(peer), Some(b));
            assert_eq!(
                guard.registry().lnb_committed_rail_voltage(b),
                Some(target.voltage)
            );
            assert!(guard
                .frontend_txn()
                .has_uncollected_frontend_cleanup(peer, None));
            #[cfg(feature = "test-px4-session")]
            {
                let fd = &shared_fd;
                assert!(fd.has_active_worker().unwrap());
            }
            #[cfg(feature = "test-px4-session")]
            drop(peer_fd);
            release_tx.send(()).unwrap();
            let ticket = guard.frontend_txn().request_worker_stop_for_join(
                peer,
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            drop(guard);
            assert!(matches!(
                ticket.complete(),
                maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::Completed {
                    result: Ok(()),
                    cleanup_result: Ok(()),
                    ..
                }
            ));
        }
    }

    #[test]
    fn released_fixed_power_with_live_peer_does_not_block_peer_reapply_after_drop() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbElectricalState, LnbFailureKind, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for fixed_history in [false, true] {
                for drop_stage in [None, Some(0), Some(1), Some(2)] {
                    let dropped = drop_stage.is_some();
                    let mut service = shared_power_profile_runtime(profile);
                    let a = LnbRuntimeId(10001);
                    let b = LnbRuntimeId(10002);
                    let frontend = FrontendRuntimeId(1);
                    let object = crate::tests::open_lnb(&mut service, a.0);
                    let apply = |service: &mut TunerServiceRuntime, voltage| {
                        let p = service.lnb_control_txn().prepare_voltage(b.0, voltage)
                                .unwrap_or_else(|e| panic!("{profile:?} fixed={fixed_history} dropped={dropped} drop_stage={drop_stage:?} voltage={voltage:?}: {e:?}"));
                        service
                            .lnb_control_txn()
                            .finish(p.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                    };
                    apply(&mut service, LnbVoltageRequest::Voltage15V);
                    if fixed_history {
                        crate::tests::acquire_probe_fixed_15v(&mut service, frontend, a);
                    }
                    let runtime = Arc::new(Mutex::new(service));
                    let drop_at = |stage| {
                        if drop_stage == Some(stage) {
                            complete_drop_leak(&runtime, &object);
                        }
                    };
                    drop_at(0);
                    FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                        &runtime, frontend, 0,
                    )
                    .into_result()
                    .unwrap();
                    {
                        let guard = runtime.lock().unwrap();
                        assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend), None);
                        assert_eq!(
                            guard
                                .registry()
                                .lnb_runtime(b)
                                .unwrap()
                                .public_voltage_demand(),
                            Some(LnbVoltage::Voltage15V)
                        );
                    }
                    drop_at(1);
                    apply(&mut runtime.lock().unwrap(), LnbVoltageRequest::None);
                    drop_at(2);
                    let mut guard = runtime.lock().unwrap();
                    apply(&mut guard, LnbVoltageRequest::Voltage15V);
                    let state = guard.registry().lnb_runtime(a).unwrap();
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(state.registry_state(), LnbElectricalState::safe());
                    assert!(!state.has_public_voltage_demand());
                    assert_eq!(state.drop_leak_recorded(), dropped);
                    assert_eq!(
                        state.state(),
                        if dropped {
                            LnbRuntimeState::Quarantined
                        } else {
                            LnbRuntimeState::Open
                        }
                    );
                    if dropped {
                        assert_eq!(
                            state.last_failure().unwrap().kind,
                            LnbFailureKind::DropWithoutClose
                        );
                    }
                }
            }
        }
    }

    fn assert_stable_lnb_voltage(
        runtime: &crate::object_method_use_case::SharedObjectMethodRuntime,
        frontend: &RuntimeObjectEntry,
        expected: crate::object_method_use_case::ObjectFrontendStatusValue,
    ) {
        use crate::object_method_use_case::{
            ObjectFrontendStatusReadinessValue, ObjectFrontendStatusType, ObjectMethodUseCase,
            ObjectQueryRequest, ObjectQueryResponse,
        };
        let query = |request| {
            ObjectMethodUseCase::execute_query_after_live(
                runtime,
                frontend.object_id(),
                frontend.generation(),
                AidlObjectKind::Frontend,
                request,
            )
            .unwrap()
        };
        match query(ObjectQueryRequest::FrontendGetStatus {
            status_types: vec![ObjectFrontendStatusType::LnbVoltage],
        }) {
            ObjectQueryResponse::FrontendStatus(values) => assert_eq!(values, vec![expected]),
            other => panic!("unexpected query: {other:?}"),
        }
        match query(ObjectQueryRequest::FrontendGetFrontendStatusReadiness {
            status_types: vec![ObjectFrontendStatusType::LnbVoltage],
        }) {
            ObjectQueryResponse::FrontendStatusReadiness(values) => {
                assert_eq!(values, vec![ObjectFrontendStatusReadinessValue::Stable])
            }
            other => panic!("unexpected readiness: {other:?}"),
        }
    }

    #[test]
    fn frontend_voltage_stays_confirmed_during_peer_logical_close() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_method_use_case::ObjectFrontendStatusValue;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason};
        use std::sync::Mutex;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut service = runtime_with_lnb(profile);
            register_independent_frontend_with_lnb(&mut service, 2, profile, "test-lnb", None);
            let frontend = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            for id in [10001, 10002] {
                crate::tests::open_lnb(&mut service, id);
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    id,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            let runtime = Arc::new(Mutex::new(service));
            let check = || {
                assert_stable_lnb_voltage(
                    &runtime,
                    &frontend,
                    ObjectFrontendStatusValue::LnbVoltage15V,
                )
            };
            check();
            let prepared = runtime
                .lock()
                .unwrap()
                .lnb_mutation_context()
                .prepare_lnb_lifecycle_close(LnbRuntimeId(10002), LnbLifecycleReason::PublicClose)
                .unwrap();
            check();
            runtime
                .lock()
                .unwrap()
                .lnb_mutation_context()
                .finish_lnb_lifecycle_close(
                    prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                )
                .unwrap();
            check();
        }
    }

    #[test]
    fn frontend_voltage_query_follows_confirmed_rail_not_endpoint_history() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_method_use_case::{
            ObjectFrontendStatusReadinessValue, ObjectFrontendStatusType,
            ObjectFrontendStatusValue, ObjectMethodUseCase, ObjectQueryRequest,
            ObjectQueryResponse,
        };
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::{
            LnbSetSatellitePositionRequest, LnbToneRequest, LnbVoltageRequest,
        };
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason,
        };
        use std::sync::Mutex;

        for (profile, initial, initial_status, next, next_status) in [
            (
                LnbRegistryProfile::Px4Device15VOnly,
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage11V,
                ObjectFrontendStatusValue::LnbVoltage11V,
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
                LnbVoltageRequest::Voltage11V,
                ObjectFrontendStatusValue::LnbVoltage11V,
            ),
        ] {
            for same_rail in [true, false] {
                for operation in 0..4 {
                    for last_close in [false, true] {
                        let mut service = runtime_with_lnb(profile);
                        register_independent_frontend_with_lnb(
                            &mut service,
                            2,
                            profile,
                            if same_rail {
                                "test-lnb"
                            } else {
                                "independent-lnb"
                            },
                            (!same_rail).then_some("/dev/zero"),
                        );
                        let frontend = service
                            .root_open_txn()
                            .open_root_object(crate::RootOpenRequest::FrontendById(1))
                            .map(|(entry, _)| entry)
                            .unwrap();
                        let lnb_objects =
                            [10001, 10002].map(|id| crate::tests::open_lnb(&mut service, id));
                        let close = |service: &mut TunerServiceRuntime, index: usize| {
                            let object = &lnb_objects[index];
                            let mut attempt = close_object_use_case(
                                service,
                                object.object_id(),
                                object.generation(),
                                AidlObjectKind::Lnb,
                                AidlMethodCall::LnbClose,
                            )
                            .unwrap()
                            .begin_cleanup_attempt(service)
                            .unwrap();
                            let command = attempt.domain_cleanup_command.take().unwrap();
                            let id =
                            crate::object_lifecycle::aidl_lnb_public_runtime_id_for_close_command(
                                service, &command,
                            )
                            .unwrap();
                            let prepared = service
                                .lnb_mutation_context()
                                .prepare_lnb_lifecycle_close(
                                    LnbRuntimeId(id),
                                    LnbLifecycleReason::PublicClose,
                                )
                                .unwrap();
                            service
                                .lnb_mutation_context()
                                .finish_lnb_lifecycle_close(
                                    prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                                )
                                .unwrap();
                            finish_simulated_close(service, attempt.completion, Ok(())).unwrap();
                        };
                        crate::tests::apply_public_voltage_for_test(&mut service, 10002, initial);
                        match operation {
                            1 | 2 => {
                                let result = if operation == 1 {
                                    service
                                        .lnb_control_txn()
                                        .reject_unsupported_tone(10001, LnbToneRequest::None)
                                } else {
                                    service
                                        .lnb_control_txn()
                                        .reject_unsupported_satellite_position(
                                            10001,
                                            LnbSetSatellitePositionRequest { position: 0 },
                                        )
                                };
                                assert!(matches!(result, Err(HalError::Unsupported(_))));
                            }
                            3 => {
                                crate::tests::apply_public_voltage_for_test(
                                    &mut service,
                                    10001,
                                    initial,
                                );
                                close(&mut service, 0);
                            }
                            _ => {}
                        }
                        let candidate = service
                            .registry()
                            .lnb_runtime(crate::registry::LnbRuntimeId(10001))
                            .unwrap()
                            .registry_state();
                        let shared = Arc::new(Mutex::new(service));
                        let query = |request| {
                            ObjectMethodUseCase::execute_query_after_live(
                                &shared,
                                frontend.object_id(),
                                frontend.generation(),
                                AidlObjectKind::Frontend,
                                request,
                            )
                        };
                        let assert_voltage =
                            |expected| assert_stable_lnb_voltage(&shared, &frontend, expected);
                        assert_voltage(if same_rail {
                            initial_status.clone()
                        } else {
                            ObjectFrontendStatusValue::LnbVoltageNone
                        });
                        {
                            let mut guard = shared.lock().unwrap();
                            if last_close {
                                close(&mut guard, 1);
                                crate::tests::open_lnb(&mut guard, 10002);
                            } else {
                                crate::tests::apply_public_voltage_for_test(
                                    &mut guard,
                                    10002,
                                    LnbVoltageRequest::None,
                                );
                            }
                        }
                        assert_voltage(ObjectFrontendStatusValue::LnbVoltageNone);
                        crate::tests::apply_public_voltage_for_test(
                            &mut shared.lock().unwrap(),
                            10002,
                            next,
                        );
                        assert_voltage(if same_rail {
                            next_status.clone()
                        } else {
                            ObjectFrontendStatusValue::LnbVoltageNone
                        });
                        assert_eq!(
                            shared
                                .lock()
                                .unwrap()
                                .registry()
                                .lnb_runtime(crate::registry::LnbRuntimeId(10001))
                                .unwrap()
                                .registry_state(),
                            candidate
                        );
                        if operation == 1 && !last_close {
                            let assert_unconfirmed = || {
                                if same_rail {
                                    assert!(matches!(
                                        query(ObjectQueryRequest::FrontendGetStatus {
                                            status_types: vec![
                                                ObjectFrontendStatusType::LnbVoltage
                                            ]
                                        }),
                                        Err(HalError::Unsupported(_))
                                    ));
                                    match query(
                                        ObjectQueryRequest::FrontendGetFrontendStatusReadiness {
                                            status_types: vec![
                                                ObjectFrontendStatusType::LnbVoltage,
                                            ],
                                        },
                                    )
                                    .unwrap()
                                    {
                                        ObjectQueryResponse::FrontendStatusReadiness(values) => {
                                            assert_eq!(
                                                values,
                                                vec![
                                                    ObjectFrontendStatusReadinessValue::Unavailable
                                                ]
                                            )
                                        }
                                        other => panic!("unexpected readiness: {other:?}"),
                                    }
                                } else {
                                    assert_voltage(ObjectFrontendStatusValue::LnbVoltageNone);
                                }
                            };
                            let prepared = shared
                                .lock()
                                .unwrap()
                                .lnb_control_txn()
                                .prepare_voltage(10002, LnbVoltageRequest::None)
                                .unwrap();
                            assert_unconfirmed();
                            assert!(shared
                                .lock()
                                .unwrap()
                                .lnb_control_txn()
                                .finish(prepared.complete_for_test(
                                    LnbBackendApplyOutcome::Rejected(
                                        LnbFailureKind::BackendApplyFailed
                                    )
                                ))
                                .is_err());
                            assert_voltage(if same_rail {
                                next_status.clone()
                            } else {
                                ObjectFrontendStatusValue::LnbVoltageNone
                            });
                            let prepared = shared
                                .lock()
                                .unwrap()
                                .lnb_control_txn()
                                .prepare_voltage(10002, LnbVoltageRequest::None)
                                .unwrap();
                            assert!(shared
                                .lock()
                                .unwrap()
                                .lnb_control_txn()
                                .finish(
                                    prepared
                                        .complete_for_test(LnbBackendApplyOutcome::Indeterminate)
                                )
                                .is_err());
                            assert_unconfirmed();
                            close(&mut shared.lock().unwrap(), 1);
                            assert_voltage(ObjectFrontendStatusValue::LnbVoltageNone);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn non_voltage_operations_do_not_create_local_voltage_demand_after_drop() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::{
            LnbSetSatellitePositionRequest, LnbToneRequest, LnbVoltageRequest,
        };
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for (profile, initial, next, expected_voltage, fixed) in [
            (
                LnbRegistryProfile::Px4Device15VOnly,
                LnbVoltageRequest::Voltage15V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                false,
            ),
            (
                LnbRegistryProfile::Px4Device15VOnly,
                LnbVoltageRequest::Voltage15V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                true,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage11V,
                LnbVoltageRequest::Voltage11V,
                LnbVoltage::Voltage11V,
                false,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage11V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                false,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage11V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                true,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage15V,
                LnbVoltageRequest::Voltage11V,
                LnbVoltage::Voltage11V,
                false,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage15V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                false,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage15V,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
                true,
            ),
        ] {
            for operation in [None, Some(false), Some(true)] {
                for drop_after_off in [None, Some(false), Some(true)] {
                    for close_peer in [false, true] {
                        let a = LnbRuntimeId(10001);
                        let b = LnbRuntimeId(10002);
                        let mut service = shared_power_profile_runtime(profile);

                        let object = crate::tests::open_lnb(&mut service, a.0);
                        let peer = crate::tests::open_lnb(&mut service, b.0);
                        crate::tests::apply_public_voltage_for_test(&mut service, b.0, initial);
                        if let Some(position) = operation {
                            let result = if position {
                                service
                                    .lnb_control_txn()
                                    .reject_unsupported_satellite_position(
                                        a.0,
                                        LnbSetSatellitePositionRequest { position: 0 },
                                    )
                            } else {
                                service
                                    .lnb_control_txn()
                                    .reject_unsupported_tone(a.0, LnbToneRequest::None)
                            };
                            assert!(matches!(result, Err(HalError::Unsupported(_))));
                        }
                        let candidate = service.registry().lnb_runtime(a).unwrap().registry_state();
                        let runtime = Arc::new(Mutex::new(service));
                        let drop_at = |after| {
                            if drop_after_off == Some(after) {
                                complete_drop_leak(&runtime, &object);
                            }
                        };
                        drop_at(false);
                        {
                            let mut guard = runtime.lock().unwrap();
                            if close_peer {
                                let mut attempt = close_object_use_case(
                                    &mut guard,
                                    peer.object_id(),
                                    peer.generation(),
                                    AidlObjectKind::Lnb,
                                    AidlMethodCall::LnbClose,
                                )
                                .unwrap()
                                .begin_cleanup_attempt(&mut guard)
                                .unwrap();
                                let command = attempt.domain_cleanup_command.take().unwrap();
                                assert_eq!(crate::object_lifecycle::aidl_lnb_public_runtime_id_for_close_command(&guard, &command).unwrap(), b.0);
                                // ホストの実適用結果注入: 通常の準備票と確定処理を使う。
                                let prepared = guard
                                    .lnb_mutation_context()
                                    .prepare_lnb_lifecycle_close(b, LnbLifecycleReason::PublicClose)
                                    .unwrap();
                                guard
                                    .lnb_mutation_context()
                                    .finish_lnb_lifecycle_close(
                                        prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                                    )
                                    .unwrap();
                                finish_simulated_close(&mut guard, attempt.completion, Ok(()))
                                    .unwrap();
                                let new_peer = crate::tests::open_lnb(&mut guard, b.0);
                                assert_ne!(new_peer.object_id(), peer.object_id());
                            } else {
                                crate::tests::apply_public_voltage_for_test(
                                    &mut guard,
                                    b.0,
                                    LnbVoltageRequest::None,
                                );
                            }
                        }
                        drop_at(true);
                        let mut guard = runtime.lock().unwrap();
                        let peer_lnb = guard.registry().lnb_runtime(b).unwrap();
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(b),
                            Some(LnbVoltage::None)
                        );
                        assert!(!peer_lnb.has_public_voltage_demand());
                        let prepared = if fixed {
                            assert!(guard.registry_mut_for_test().retain_frontend_fixed_power_lease(FrontendRuntimeId(2), b).unwrap().is_new());
                            guard.lnb_control_txn().prepare_internal_fixed_15v(b)
                        } else {
                            guard.lnb_control_txn().prepare_voltage(b.0, next)
                        }.unwrap_or_else(|e| panic!("{profile:?} {initial:?}->{next:?} fixed={fixed} op={operation:?} drop={drop_after_off:?} close={close_peer}: {e:?}"));
                        guard
                            .lnb_control_txn()
                            .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                        let peer_lnb = guard.registry().lnb_runtime(b).unwrap();
                        assert_eq!(peer_lnb.registry_state().voltage, expected_voltage);
                        let own = guard.registry().lnb_runtime(a).unwrap();
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(a),
                            Some(expected_voltage)
                        );
                        assert_eq!(own.registry_state(), candidate);
                        assert!(!own.has_public_voltage_demand());
                        assert_eq!(
                            guard
                                .registry()
                                .frontend_fixed_power_lnb(FrontendRuntimeId(1)),
                            None
                        );
                        assert_eq!(
                            own.state(),
                            if drop_after_off.is_some() {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Open
                            }
                        );
                        if drop_after_off.is_some() {
                            assert!(own.drop_leak_recorded());
                            assert_eq!(
                                own.last_failure().unwrap().kind,
                                LnbFailureKind::DropWithoutClose
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn frontend_close_records_only_actual_fixed_power_release_after_reservation_settlement() {
        use crate::frontend_worker_txn::{
            FrontendWorkerCleanupDiagnosticKind, FrontendWorkerCleanupStepOutcome,
        };
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::{FrontendTuneScanTxn, FrontendWorkerTerminationUseCase};
        use maleicacid_tuner_hal2_common::{
            FrontendIsdbtPartialReceptionRequirement, FrontendSystem, FrontendTuneRequest,
        };
        use maleicacid_tuner_hal2_device::{FrontendWorkerCancelReason, FrontendWorkerKind};
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbElectricalState, LnbVoltage};
        use std::sync::Mutex;
        use std::time::Duration;

        for kind in [
            None,
            Some(FrontendWorkerKind::Tune),
            Some(FrontendWorkerKind::Scan),
        ] {
            for public_voltage in [false, true] {
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let object = service
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id.0))
                    .map(|(entry, _)| entry)
                    .unwrap();
                let registry = service.registry_mut_for_test();
                assert!(registry
                    .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                    .unwrap()
                    .is_new());
                let electrical = LnbElectricalState {
                    voltage: LnbVoltage::Voltage15V,
                    ..LnbElectricalState::safe()
                };
                let prepared = if public_voltage {
                    registry.prepare_public_lnb_voltage_apply(lnb_id, electrical)
                } else {
                    registry.prepare_lnb_state_apply(lnb_id, electrical)
                }
                .unwrap();
                registry
                    .finish_lnb_state_apply(lnb_id, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                if let Some(kind) = kind {
                    let request = FrontendTuneRequest {
                        system: FrontendSystem::IsdbS,
                        frequency: 1_049_480_000,
                        end_frequency: None,
                        stream_id: None,
                        stream_id_kind: None,
                        bandwidth_hz: None,
                        symbol_rate: Some(28_860_000),
                        isdbt_layer_settings: Vec::new(),
                        partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
                    };
                    let generation = if kind == FrontendWorkerKind::Tune {
                        crate::tests::commit_tune_for_test(&mut service, frontend_id.0, request)
                    } else {
                        crate::tests::commit_single_candidate_auto_scan_for_test(
                            &mut service,
                            frontend_id.0,
                            &request,
                        )
                    };
                    crate::tests::start_frontend_worker_fixture(
                        &mut service,
                        frontend_id.0,
                        kind,
                        generation,
                        move |ctx| {
                            let deadline = Instant::now() + Duration::from_secs(2);
                            while !ctx.cancel_pending() {
                                assert!(Instant::now() < deadline);
                                std::thread::yield_now();
                            }
                            Ok(())
                        },
                    )
                    .unwrap();
                }
                let runtime = Arc::new(Mutex::new(service));
                let held = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    None,
                )
                .unwrap();
                assert!(runtime
                    .lock()
                    .unwrap()
                    .registry()
                    .fixed_power_begin_pending(frontend_id));
                let mut attempt = {
                    let mut guard = runtime.lock().unwrap();
                    close_object_use_case(
                        &mut guard,
                        object.object_id(),
                        object.generation(),
                        AidlObjectKind::Frontend,
                        AidlMethodCall::FrontendClose,
                    )
                    .unwrap()
                    .begin_cleanup_attempt(&mut guard)
                    .unwrap()
                };
                let report = FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
                    Arc::clone(&runtime),
                    attempt.domain_cleanup_command.take().unwrap(),
                    FrontendWorkerCancelReason::FrontendClosing,
                )
                .unwrap();
                let releases = |guard: &TunerServiceRuntime| {
                    guard
                        .frontend_worker_cleanup_diagnostics()
                        .unwrap()
                        .records()
                        .iter()
                        .flat_map(|r| r.report().outcomes())
                        .filter_map(|step| match step {
                            FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                operation_generation,
                                result,
                                ..
                            } => Some((*operation_generation, result.is_ok())),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                };
                let generation = {
                    let guard = runtime.lock().unwrap();
                    let generation = guard
                        .query()
                        .frontend_runtime_generation(frontend_id)
                        .unwrap();
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let close = diagnostics
                        .records()
                        .iter()
                        .find(|r| r.kind() == FrontendWorkerCleanupDiagnosticKind::FrontendClose)
                        .unwrap();
                    assert_eq!(close.public_error(), report.cleanup_result.as_ref().err());
                    assert!(releases(&guard).is_empty());
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    generation
                };
                assert!(report.cleanup_result.is_err());
                let primary = HalError::Unsupported("injected other begin failure");
                let failure = FrontendTuneScanTxn::finish_fixed_power_after_begin(
                    held,
                    Err(primary.clone()),
                    None,
                )
                .unwrap_err();
                assert_eq!(failure.primary_error(), &primary);
                assert_eq!(failure.cleanup_error().is_some(), !public_voltage);
                let mut guard = runtime.lock().unwrap();
                assert_eq!(releases(&guard), vec![(generation, public_voltage)]);
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    (!public_voltage).then_some(lnb_id)
                );
                let finish = report.cleanup_result.map_err(|error| {
                    ObjectCloseCleanupFailure::new(CleanupStep::ReleaseBackend, error)
                });
                assert!(finish_simulated_close(&mut guard, attempt.completion, finish).is_err());
            }
        }
    }

    #[test]
    fn safe_recovered_drop_does_not_block_other_lnb_voltage() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for same_rail in [false, true] {
                let mut service = power_profile_pair_runtime_on_device(
                    profile,
                    "/dev/null",
                    if same_rail { "/dev/null" } else { "/dev/zero" },
                    same_rail,
                );
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10002);
                let frontend = FrontendRuntimeId(1);
                let object = crate::tests::open_lnb(&mut service, a.0);
                crate::tests::acquire_probe_fixed_15v(&mut service, frontend, a);
                let runtime = Arc::new(Mutex::new(service));
                complete_drop_leak(&runtime, &object);
                assert!(
                    FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                        &runtime, frontend
                    )
                    .into_result()
                    .is_err()
                );
                let mut guard = runtime.lock().unwrap();
                let lnb = guard.registry().lnb_runtime(a).unwrap();
                assert_eq!(
                    lnb.last_failure().unwrap().kind,
                    LnbFailureKind::BackendApplyFailed
                );
                assert!(!released_drop_leak_for_test(lnb));
                let before = guard
                    .lnb_control_txn()
                    .prepare_voltage(b.0, LnbVoltageRequest::Voltage15V);
                assert_eq!(before.is_err(), same_rail);
                if let Ok(prepared) = before {
                    guard
                        .lnb_control_txn()
                        .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                        .unwrap();
                }
                assert_eq!(
                    guard
                        .registry_mut_for_test()
                        .release_frontend_fixed_power_lease(frontend)
                        .unwrap(),
                    maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::RequiresOff(a)
                );
                let prepared = guard
                    .lnb_control_txn()
                    .prepare_internal_fixed_off(a, frontend)
                    .unwrap();
                guard
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                assert!(released_drop_leak_for_test(
                    guard.registry().lnb_runtime(a).unwrap()
                ));
                assert_eq!(
                    guard.registry().lnb_runtime(a).unwrap().state(),
                    LnbRuntimeState::Quarantined
                );
                assert!(guard
                    .lnb_control_txn()
                    .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)
                    .is_err());
                assert!(guard.registry_mut_for_test().reopen_lnb(a).is_err());
                crate::tests::apply_public_voltage_for_test(
                    &mut guard,
                    b.0,
                    LnbVoltageRequest::Voltage15V,
                );
                assert_eq!(
                    guard
                        .registry()
                        .lnb_runtime(b)
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                // peerに給電需要がある場合でも、物理回収済みのAのowner lossにI/Oは不要。
                let prepared = guard
                    .registry_mut_for_test()
                    .prepare_lnb_close(a, LnbLifecycleReason::OwnerLoss)
                    .unwrap();
                assert!(!prepared.requires_backend_io());
                guard
                    .registry_mut_for_test()
                    .finish_lnb_close(a, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(b),
                    Some(LnbVoltage::Voltage15V)
                );
            }
        }
    }

    #[test]
    fn fixed_power_off_recovery_survives_public_lnb_drop_leak_in_both_orders() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use crate::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbElectricalState, LnbFailureKind, LnbFailureStep,
            LnbRuntimeState, LnbVoltage,
        };
        use std::sync::Mutex;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for drop_first in [false, true] {
                let lnb_id = LnbRuntimeId(10001);
                let frontend_id = FrontendRuntimeId(1);
                let mut service = runtime_with_lnb(profile);
                let object = crate::tests::open_lnb(&mut service, lnb_id.0);
                crate::tests::acquire_probe_fixed_15v(&mut service, frontend_id, lnb_id);
                let target = LnbElectricalState {
                    voltage: LnbVoltage::Voltage15V,
                    ..LnbElectricalState::safe()
                };
                let runtime = Arc::new(Mutex::new(service));
                let release = || {
                    FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                        &runtime,
                        frontend_id,
                    )
                    .into_result()
                };
                if !drop_first {
                    assert!(matches!(release(), Err(HalError::Internal { .. })));
                }
                complete_drop_leak(&runtime, &object);
                {
                    let guard = runtime.lock().unwrap();
                    let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                    assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                    assert!(lnb.drop_leak_recorded());
                    assert_eq!(
                        lnb.last_failure().unwrap().kind,
                        if drop_first {
                            LnbFailureKind::DropWithoutClose
                        } else {
                            LnbFailureKind::BackendApplyFailed
                        }
                    );
                }
                // 実OFF処理は/dev/nullで失敗する。Drop順序にかかわらずI/O前のInvalidStateにはしない。
                for _ in 0..2 {
                    assert!(matches!(release(), Err(HalError::Internal { .. })));
                    let guard = runtime.lock().unwrap();
                    let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    assert_eq!(lnb.registry_state(), target);
                    assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
                    assert_eq!(lnb.generation(), 1);
                    assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                    assert!(lnb.drop_leak_recorded());
                    assert_eq!(
                        lnb.last_failure().unwrap().kind,
                        LnbFailureKind::BackendApplyFailed
                    );
                    assert_eq!(
                        lnb.last_failure().unwrap().step,
                        LnbFailureStep::ApplyBackend
                    );
                }
                let mut guard = runtime.lock().unwrap();
                assert!(guard
                    .lnb_control_txn()
                    .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                    .is_err());
                // 成功結果だけを通常の固定OFF完了境界へ注入する。物理給電の解除は実機で未検証。
                assert_eq!(
                    guard
                        .registry_mut_for_test()
                        .release_frontend_fixed_power_lease(frontend_id)
                        .unwrap(),
                    maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::RequiresOff(lnb_id)
                );
                assert!(guard
                    .registry_mut_for_test()
                    .prepare_lnb_close(
                        lnb_id,
                        maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose
                    )
                    .is_err());
                let prepared = guard
                    .lnb_control_txn()
                    .prepare_internal_fixed_off(lnb_id, frontend_id)
                    .unwrap();
                guard
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(LnbVoltage::None)
                );
                assert_eq!(lnb.generation(), 2);
                assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                assert!(lnb.drop_leak_recorded());
                assert_eq!(
                    lnb.last_failure().unwrap().kind,
                    LnbFailureKind::DropWithoutClose
                );
                assert!(guard.registry_mut_for_test().reopen_lnb(lnb_id).is_err());
                assert!(guard
                    .lnb_control_txn()
                    .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                    .is_err());
            }
        }
    }

    #[test]
    fn all_domain_cleanup_command_kinds_require_issuing_object_table() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_lifecycle::{
            aidl_frontend_public_runtime_id_for_domain_cleanup,
            aidl_lnb_public_runtime_id_for_close_command, aidl_lnb_public_runtime_id_for_drop_leak,
        };
        use crate::registry::LnbRegistryProfile;
        for kind in [
            ObjectDomainCleanupKind::Frontend,
            ObjectDomainCleanupKind::FrontendQuarantine,
            ObjectDomainCleanupKind::Lnb,
            ObjectDomainCleanupKind::LnbDropLeakRecord,
        ] {
            let make = || {
                let mut runtime = runtime_with_lnb(LnbRegistryProfile::NoPower);
                let frontend = matches!(
                    kind,
                    ObjectDomainCleanupKind::Frontend | ObjectDomainCleanupKind::FrontendQuarantine
                );
                let object = if frontend {
                    runtime
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(1))
                        .map(|(entry, _)| entry)
                        .unwrap()
                } else {
                    crate::tests::open_lnb(&mut runtime, 10001)
                };
                let command = if matches!(
                    kind,
                    ObjectDomainCleanupKind::FrontendQuarantine
                        | ObjectDomainCleanupKind::LnbDropLeakRecord
                ) {
                    let mut plan = quarantine_object_drop_leak_use_case(
                        &mut runtime,
                        object.object_id(),
                        object.generation(),
                    )
                    .unwrap()
                    .expect_prepared();
                    plan.domain_cleanup_command.take().unwrap()
                } else {
                    let method = if frontend {
                        AidlMethodCall::FrontendClose
                    } else {
                        AidlMethodCall::LnbClose
                    };
                    let mut attempt = close_object_use_case(
                        &mut runtime,
                        object.object_id(),
                        object.generation(),
                        object.object_kind,
                        method,
                    )
                    .unwrap()
                    .begin_cleanup_attempt(&mut runtime)
                    .unwrap();
                    attempt.domain_cleanup_command.take().unwrap()
                };
                (runtime, command)
            };
            let (mut a, a_command) = make();
            let (b, b_command) = make();
            assert_eq!(a_command.object_id(), b_command.object_id());
            assert_eq!(a_command.generation(), b_command.generation());
            assert_eq!(a_command.cleanup_kind(), kind);
            let resolve =
                |runtime: &TunerServiceRuntime, command: &ObjectDomainCleanupCommand| match kind {
                    ObjectDomainCleanupKind::Frontend
                    | ObjectDomainCleanupKind::FrontendQuarantine => {
                        aidl_frontend_public_runtime_id_for_domain_cleanup(runtime, command)
                    }
                    ObjectDomainCleanupKind::Lnb => {
                        aidl_lnb_public_runtime_id_for_close_command(runtime, command)
                    }
                    ObjectDomainCleanupKind::LnbDropLeakRecord => {
                        aidl_lnb_public_runtime_id_for_drop_leak(runtime, command)
                    }
                };
            assert!(resolve(&a, &a_command).is_ok());
            assert!(resolve(&b, &b_command).is_ok());
            assert!(resolve(&a, &b_command).is_err());
            assert!(resolve(&b, &a_command).is_err());
            a.object_table_mut().clear();
            assert!(!a_command.is_current(a.object_table()));
        }
    }

    #[test]
    fn lnb_drop_plan_domain_executor_rejects_other_object_table() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
        use std::sync::Mutex;

        let lnb = LnbRuntimeId(10001);
        let make = || {
            let mut service = runtime_with_lnb(LnbRegistryProfile::NoPower);
            let entry = crate::tests::open_lnb(&mut service, lnb.0);
            let plan = quarantine_object_drop_leak_use_case(
                &mut service,
                entry.object_id(),
                entry.generation(),
            )
            .unwrap()
            .expect_prepared();
            (Arc::new(Mutex::new(service)), entry, plan)
        };
        let (a, a_entry, a_plan) = make();
        let (b, b_entry, b_plan) = make();
        assert_eq!(a_entry.object_id(), b_entry.object_id());
        assert_eq!(a_entry.generation(), b_entry.generation());
        let report = a_plan.execute_terminalization_report_with_executor(
            &mut DropLeakTestExecutor(Arc::clone(&a)),
            &mut DropLeakTestExecutor(Arc::clone(&b)),
            &mut NoDropLeakArtifacts,
        );
        assert!(report.report().clone().into_result().is_err());
        for runtime in [&a, &b] {
            let guard = runtime.lock().unwrap();
            let state = guard.registry().lnb_runtime(lnb).unwrap();
            assert_eq!(state.state(), LnbRuntimeState::Open);
            assert!(!state.drop_leak_recorded());
            assert_eq!(
                guard
                    .object_table()
                    .quarantine_cleanup_status(a_entry.object_id(), a_entry.generation()),
                Some(QuarantineCleanupStatus::AwaitingReport)
            );
        }
        // 未報告であっても別tableの報告を確定してはいけない。
        let Err(ObjectCleanupFinishError::WrongOwner { completion, .. }) =
            report.finish(&mut b.lock().unwrap()).0
        else {
            panic!("wrong owner must return completion");
        };
        assert!(matches!(
            completion.finish(&mut a.lock().unwrap()).0,
            Err(ObjectCleanupFinishError::Failed(_))
        ));
        assert!(
            a.lock()
                .unwrap()
                .failure_state()
                .snapshot()
                .service_critical
        );
        assert!(
            !b.lock()
                .unwrap()
                .failure_state()
                .snapshot()
                .service_critical
        );
        let report = b_plan.execute_terminalization_report_with_executor(
            &mut DropLeakTestExecutor(Arc::clone(&b)),
            &mut DropLeakTestExecutor(Arc::clone(&b)),
            &mut NoDropLeakArtifacts,
        );
        let Err(ObjectCleanupFinishError::WrongOwner { completion, .. }) =
            report.finish(&mut a.lock().unwrap()).0
        else {
            panic!("wrong owner must return successful completion");
        };
        assert!(!completion.finish(&mut b.lock().unwrap()).0.unwrap());
        assert_eq!(
            b.lock()
                .unwrap()
                .object_table()
                .entry(b_entry.object_id())
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Closed
        );
        assert!(b
            .lock()
            .unwrap()
            .registry()
            .lnb_runtime(lnb)
            .unwrap()
            .drop_leak_recorded());
        assert!(!a
            .lock()
            .unwrap()
            .registry()
            .lnb_runtime(lnb)
            .unwrap()
            .drop_leak_recorded());
    }

    #[test]
    fn quarantined_frontend_remains_fail_closed() {
        let frontend_id = 9;
        let mut runtime = runtime_with_frontend(frontend_id);
        let first = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .expect("最初のfrontend openが成功する");
        runtime
            .object_table_mut()
            .quarantine_cascade(first.object_id(), first.generation())
            .expect("quarantineが成功する");

        assert_eq!(
            runtime
                .object_table()
                .quarantine_cleanup_status(first.object_id(), first.generation()),
            None
        );
        let command = ObjectDomainCleanupCommand::new(
            runtime.object_table(),
            first.object_id(),
            first.generation(),
            crate::ObjectDomainCleanupKind::FrontendQuarantine,
        );
        assert!(
            crate::object_lifecycle::aidl_frontend_public_runtime_id_for_domain_cleanup(
                &runtime, &command,
            )
            .is_err()
        );

        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry),
            Err(HalError::UnsupportedDetail {
                feature: "frontend.open",
                ..
            })
        ));
    }
}
