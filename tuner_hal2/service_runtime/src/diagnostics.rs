use maleicacid_tuner_hal2_common::{PoisonTrackedMutex, RuntimeLockKind};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use maleicacid_tuner_hal2_common::{FrontendBackendKind, HalError};
use maleicacid_tuner_hal2_demux::{
    DvrConfigureReport, FilterConfigureReport, PacketPid, QueueRuntimeError, SourceBoundaryReport,
};
use maleicacid_tuner_hal2_descrambler::DescramblerPid;
use maleicacid_tuner_hal2_device::{
    FrontendBackendFailureDiagnostic, FrontendRuntime, FrontendRuntimeSnapshot,
};
use maleicacid_tuner_hal2_domain_request::{
    AidlObjectGeneration, AidlObjectId, AidlObjectKind, RuntimeTransactionName,
};

/// 機器別の既存診断保持先から取得した、観測用の写し。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendDiagnosticSnapshot {
    pub frontend_id: i32,
    pub backend: FrontendBackendKind,
    pub records: Vec<FrontendBackendFailureDiagnostic>,
    pub dropped_count: u64,
    pub record_failure_count: u64,
}

impl FrontendBackendDiagnosticSnapshot {
    pub(crate) fn from_frontend(runtime: &FrontendRuntime, backend: FrontendBackendKind) -> Self {
        let (records, dropped_count, record_failure_count) =
            runtime.backend_failure_diagnostic_snapshot(backend);
        Self {
            frontend_id: runtime.frontend_id(),
            backend,
            records,
            dropped_count,
            record_failure_count,
        }
    }
}

#[cfg(test)]
mod poison_tests {
    use super::*;

    fn poison<T>(lock: &PoisonTrackedMutex<T>) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = lock.lock().unwrap();
            panic!("汚染を注入");
        }));
    }

    #[test]
    fn dvr_post_commit_record_failure_is_counted_once_by_existing_store() {
        let post = SharedDvrPostCommitNotificationDiagnostics::new(2);
        poison(&post.records);
        let record = DvrPostCommitNotificationDiagnosticRecord::new(
            DvrPostCommitNotificationPhase::InitialStatusDelivery,
            DvrPostCommitNotificationFailureKind::CallbackRegistryAccounting,
            AidlObjectId(1),
            AidlObjectGeneration(1),
            HalError::callback_failed("DVR callback", "模擬配送失敗"),
        );
        assert!(matches!(
            post.record(record),
            Err(HalError::LockPoisoned(p)) if p.lock == RuntimeLockKind::DvrPostCommitDiagnostics
        ));
        assert_eq!(post.record_failure_count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn shared_diagnostic_poison_preserves_store_identity_on_snapshot_and_clear() {
        let post = SharedDvrPostCommitNotificationDiagnostics::new(2);
        let notifier = SharedDvrStatusNotifierCleanupDiagnostics::new(2);
        let split = SharedCallbackArtifactRuntimeSplitDiagnostics::new();
        poison(&post.records);
        poison(&notifier.records);
        poison(&split.records);
        for (result, kind) in [
            (
                post.snapshot().map(|_| ()),
                RuntimeLockKind::DvrPostCommitDiagnostics,
            ),
            (
                notifier.snapshot().map(|_| ()),
                RuntimeLockKind::DvrNotifierCleanupDiagnostics,
            ),
            (
                split.snapshot().map(|_| ()),
                RuntimeLockKind::CallbackRuntimeSplitDiagnostics,
            ),
        ] {
            assert!(
                matches!(result, Err(HalError::LockPoisoned(p)) if p.lock == kind && p.poison_count == 1)
            );
        }
        for result in [post.clear(), notifier.clear(), split.clear()] {
            assert!(matches!(result, Err(HalError::LockPoisoned(p)) if p.poison_count == 2));
        }
    }
}

/// フロントエンド所有者の既存状態・診断を、対象識別子とともに取得する写し。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendDiagnosticSnapshot {
    pub frontend_id: i32,
    pub backend: FrontendBackendKind,
    pub runtime: FrontendRuntimeSnapshot,
}

impl FrontendDiagnosticSnapshot {
    pub(crate) fn from_frontend(runtime: &FrontendRuntime) -> Self {
        Self {
            frontend_id: runtime.frontend_id(),
            backend: runtime.backend_kind(),
            runtime: runtime.snapshot(),
        }
    }
}

pub const DEFAULT_DIAGNOSTIC_STORE_LIMIT: usize = 128;

/// パケット処理で破棄・配送失敗が起きた分離器と、その時点の世代。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PacketPipelineDiagnosticRecord {
    pub demux_id: i32,
    pub demux_generation: u64,
    pub diagnostic: maleicacid_tuner_hal2_demux::PipelineDiagnostic,
    pub recorded_unix_us: Option<u64>,
    pub frontend_input: Option<FrontendPacketHeader>,
}

/// 破棄を検出した入力のヘッダー。破棄されたPESの先頭とは限らない。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontendPacketHeader {
    pub pid: maleicacid_tuner_hal2_demux::PacketPid,
    pub cc: u8,
    pub tei: bool,
    pub pusi: bool,
    pub discontinuity: bool,
    pub tsc: u8,
}

impl FrontendPacketHeader {
    pub(crate) fn from_validated(
        input: maleicacid_tuner_hal2_demux::ValidatedTsPacket<'_>,
    ) -> Self {
        Self {
            pid: input.pid(),
            cc: input.continuity_counter(),
            tei: input.transport_error_indicator(),
            pusi: input.payload_unit_start(),
            discontinuity: input.discontinuity_indicator(),
            tsc: input.scrambling_control(),
        }
    }
}

/// 有界パケット診断履歴の古い記録が脱落しても、配送失敗の累積件数を保持する。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PacketDeliveryFailureTotals {
    pub capacity_exceeded: u64,
    pub queue_runtime_failed: u64,
    pub write_failed: u64,
    pub short_write: u64,
    pub wake_failed: u64,
    pub other_failed: u64,
}

impl PacketDeliveryFailureTotals {
    pub(crate) fn record(&mut self, diagnostic: &maleicacid_tuner_hal2_demux::PipelineDiagnostic) {
        use maleicacid_tuner_hal2_common::FmqFailureKind;
        use maleicacid_tuner_hal2_demux::{DemuxRuntimeErrorKind, PipelineDiagnostic};
        let (counter, kind) = match diagnostic {
            PipelineDiagnostic::FilterQueueWakeDeferred { .. } => {
                (&mut self.wake_failed, "wake_failed")
            }
            PipelineDiagnostic::FilterQueuePayloadDeliveryFailure { error, .. } => {
                match error.kind {
                    DemuxRuntimeErrorKind::QueueCapacityExceeded => {
                        (&mut self.capacity_exceeded, "capacity_exceeded")
                    }
                    DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    | DemuxRuntimeErrorKind::QueueRuntimeFailure => {
                        (&mut self.queue_runtime_failed, "queue_runtime_failed")
                    }
                    DemuxRuntimeErrorKind::FmqDeliveryFailed(FmqFailureKind::WriteFailed) => {
                        (&mut self.write_failed, "write_failed")
                    }
                    DemuxRuntimeErrorKind::FmqDeliveryFailed(FmqFailureKind::ShortWrite) => {
                        (&mut self.short_write, "short_write")
                    }
                    DemuxRuntimeErrorKind::FmqDeliveryFailed(
                        FmqFailureKind::EventFlagWakeFailed,
                    ) => (&mut self.wake_failed, "wake_failed"),
                    _ => (&mut self.other_failed, "other_failed"),
                }
            }
            _ => return,
        };
        let previous = *counter;
        *counter = previous.saturating_add(1);
        if previous == u64::MAX - 1 {
            eprintln!(
                "diagnostic_counter_saturated counter={kind} owner=PacketDeliveryFailureTotals"
            );
        }
    }
}

pub(crate) fn saturating_increment_atomic_u64(counter: &AtomicU64, owner: &'static str) {
    let previous = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        Some(value.saturating_add(1))
    });
    if matches!(previous, Ok(value) if value >= u64::MAX - 1) {
        let _diagnostic_result = writeln!(
            std::io::stderr(),
            "diagnostic_counter_saturated counter=record_failure_count owner={owner} instance={counter:p}"
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundedDiagnosticStore<T> {
    records: Vec<T>,
    dropped_count: u64,
    limit: usize,
}

impl<T> BoundedDiagnosticStore<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            records: Vec::new(),
            dropped_count: 0,
            limit,
        }
    }

    pub fn push(&mut self, record: T) {
        self.push_with(|| record);
    }

    pub fn push_with(&mut self, record: impl FnOnce() -> T) {
        if self.limit == 0 {
            self.increment_dropped_count();
            return;
        }
        if self.records.len() >= self.limit {
            self.records.remove(0);
            self.increment_dropped_count();
        }
        self.records.push(record());
    }

    fn increment_dropped_count(&mut self) {
        if self.dropped_count >= u64::MAX - 1 {
            let _diagnostic_result = writeln!(
                std::io::stderr(),
                "diagnostic_counter_saturated counter=dropped_count owner={} instance={:p}",
                std::any::type_name::<Self>(),
                self,
            );
        }
        self.dropped_count = self.dropped_count.saturating_add(1);
    }

    pub fn as_slice(&self) -> &[T] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn limit(&self) -> usize {
        self.limit
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.dropped_count = 0;
    }

    pub fn clear_records_preserving_dropped_count(&mut self) {
        self.records.clear();
    }
}

impl<T> Default for BoundedDiagnosticStore<T> {
    fn default() -> Self {
        Self::new(DEFAULT_DIAGNOSTIC_STORE_LIMIT)
    }
}

#[derive(Clone, Debug)]
pub struct DiagnosticSnapshot<TRecord> {
    records: Vec<TRecord>,
    dropped_count: u64,
}

impl<TRecord> DiagnosticSnapshot<TRecord> {
    pub fn new(records: Vec<TRecord>, dropped_count: u64) -> Self {
        Self {
            records,
            dropped_count,
        }
    }

    pub fn records(&self) -> &[TRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupDiagnosticKind {
    DeviceProbeFailed,
    DeviceMissing,
    DeviceOpenFailed,
    CapabilitySuppressed,
    DuplicateFrontendId,
    DuplicateLnbId,
    CallbackArtifactRuntimeSplitDiagnosticClearFailed,
    DvrPostCommitNotificationDiagnosticClearFailed,
    DvrPostCommitNotificationDiagnosticRecordFailed,
    DvrStatusNotifierCleanupDiagnosticClearFailed,
    DvrStatusNotifierCleanupDiagnosticRecordFailed,
    ObjectCleanupDiagnosticClearFailed,
    FrontendWorkerCleanupDiagnosticClearFailed,
    RuntimeDispatchMissing,
    LnbBackendFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupDiagnosticPhase {
    ProbeDevice,
    OpenDevice,
    CapabilityFilter,
    RegistryCommit,
    DiagnosticReset,
    DispatchValidation,
    RuntimeBackend,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbBackendFailureClass {
    Rejected,
    Indeterminate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerFailureCategory {
    BackendControl,
    Fmq,
    EventFlag,
    Cleanup,
    LockPoison,
    CallbackCommit,
    CallbackArtifact,
    CallbackPolicy,
    CallbackConversion,
    CallbackBinder,
    CallbackNotifierTerminal,
    CallbackCleanup,
    Join,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClassifiedWorkerTerminalResult<T> {
    Normal(T),
    StopRequested,
    Failure {
        category: WorkerFailureCategory,
        error: HalError,
    },
}

impl<T> ClassifiedWorkerTerminalResult<T> {
    pub fn into_failure(self) -> Option<(WorkerFailureCategory, HalError)> {
        match self {
            Self::Failure { category, error } => Some((category, error)),
            Self::Normal(_) | Self::StopRequested => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbBackendFailureDiagnosticRecord {
    pub lnb_id: i32,
    pub frontend_id: i32,
    pub backend: FrontendBackendKind,
    pub device_path: PathBuf,
    pub class: LnbBackendFailureClass,
    pub error: HalError,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilitySuppressionReason {
    UnsupportedDeliverySystem,
    DeviceFamilyDisabled,
    NoExportableFrontend,
    InvalidCapabilityProfile,
    RuntimeCapacityExhausted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StartupDiagnosticRecord {
    DeviceProbeFailed {
        backend: FrontendBackendKind,
        path: PathBuf,
        error: HalError,
    },
    DeviceMissing {
        backend: FrontendBackendKind,
        path: PathBuf,
        error: HalError,
    },
    DeviceOpenFailed {
        backend: FrontendBackendKind,
        path: PathBuf,
        error: HalError,
    },
    CapabilitySuppressed {
        backend: FrontendBackendKind,
        path: PathBuf,
        reason: CapabilitySuppressionReason,
    },
    DuplicateFrontendId {
        backend: FrontendBackendKind,
        path: PathBuf,
    },
    DuplicateLnbId {
        backend: FrontendBackendKind,
        path: PathBuf,
    },
    CallbackArtifactRuntimeSplitDiagnosticClearFailed {
        error: HalError,
    },
    DvrPostCommitNotificationDiagnosticClearFailed {
        error: HalError,
    },
    DvrPostCommitNotificationDiagnosticRecordFailed {
        error: HalError,
    },
    DvrStatusNotifierCleanupDiagnosticClearFailed {
        error: HalError,
    },
    DvrStatusNotifierCleanupDiagnosticRecordFailed {
        error: HalError,
    },
    ObjectCleanupDiagnosticClearFailed {
        error: HalError,
    },
    FrontendWorkerCleanupDiagnosticClearFailed {
        error: HalError,
    },
    RuntimeDispatchMissing {
        transaction: RuntimeTransactionName,
    },
    LnbBackendFailure {
        record: LnbBackendFailureDiagnosticRecord,
    },
}

impl StartupDiagnosticRecord {
    pub fn device_missing(backend: FrontendBackendKind, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::DeviceMissing {
            backend,
            error: HalError::DeviceMissing(path.clone()),
            path,
        }
    }

    pub fn device_open_failed(
        backend: FrontendBackendKind,
        path: impl Into<PathBuf>,
        error: HalError,
    ) -> Self {
        Self::DeviceOpenFailed {
            backend,
            path: path.into(),
            error,
        }
    }

    pub fn capability_suppressed(
        backend: FrontendBackendKind,
        path: impl Into<PathBuf>,
        reason: CapabilitySuppressionReason,
    ) -> Self {
        Self::CapabilitySuppressed {
            backend,
            path: path.into(),
            reason,
        }
    }

    pub fn duplicate_frontend_id(backend: FrontendBackendKind, path: impl Into<PathBuf>) -> Self {
        Self::DuplicateFrontendId {
            backend,
            path: path.into(),
        }
    }

    pub fn duplicate_lnb_id(backend: FrontendBackendKind, path: impl Into<PathBuf>) -> Self {
        Self::DuplicateLnbId {
            backend,
            path: path.into(),
        }
    }

    pub fn callback_artifact_runtime_split_diagnostic_clear_failed(error: HalError) -> Self {
        Self::CallbackArtifactRuntimeSplitDiagnosticClearFailed { error }
    }

    pub fn dvr_post_commit_notification_diagnostic_clear_failed(error: HalError) -> Self {
        Self::DvrPostCommitNotificationDiagnosticClearFailed { error }
    }

    pub fn dvr_post_commit_notification_diagnostic_record_failed(error: HalError) -> Self {
        Self::DvrPostCommitNotificationDiagnosticRecordFailed { error }
    }

    pub fn dvr_status_notifier_cleanup_diagnostic_clear_failed(error: HalError) -> Self {
        Self::DvrStatusNotifierCleanupDiagnosticClearFailed { error }
    }

    pub fn dvr_status_notifier_cleanup_diagnostic_record_failed(error: HalError) -> Self {
        Self::DvrStatusNotifierCleanupDiagnosticRecordFailed { error }
    }

    pub fn object_cleanup_diagnostic_clear_failed(error: HalError) -> Self {
        Self::ObjectCleanupDiagnosticClearFailed { error }
    }

    pub fn frontend_worker_cleanup_diagnostic_clear_failed(error: HalError) -> Self {
        Self::FrontendWorkerCleanupDiagnosticClearFailed { error }
    }

    pub fn runtime_dispatch_missing(transaction: RuntimeTransactionName) -> Self {
        Self::RuntimeDispatchMissing { transaction }
    }

    pub fn lnb_backend_failure(record: LnbBackendFailureDiagnosticRecord) -> Self {
        Self::LnbBackendFailure { record }
    }

    pub const fn kind(&self) -> StartupDiagnosticKind {
        match self {
            Self::DeviceProbeFailed { .. } => StartupDiagnosticKind::DeviceProbeFailed,
            Self::DeviceMissing { .. } => StartupDiagnosticKind::DeviceMissing,
            Self::DeviceOpenFailed { .. } => StartupDiagnosticKind::DeviceOpenFailed,
            Self::CapabilitySuppressed { .. } => StartupDiagnosticKind::CapabilitySuppressed,
            Self::DuplicateFrontendId { .. } => StartupDiagnosticKind::DuplicateFrontendId,
            Self::DuplicateLnbId { .. } => StartupDiagnosticKind::DuplicateLnbId,
            Self::CallbackArtifactRuntimeSplitDiagnosticClearFailed { .. } => {
                StartupDiagnosticKind::CallbackArtifactRuntimeSplitDiagnosticClearFailed
            }
            Self::DvrPostCommitNotificationDiagnosticClearFailed { .. } => {
                StartupDiagnosticKind::DvrPostCommitNotificationDiagnosticClearFailed
            }
            Self::DvrPostCommitNotificationDiagnosticRecordFailed { .. } => {
                StartupDiagnosticKind::DvrPostCommitNotificationDiagnosticRecordFailed
            }
            Self::DvrStatusNotifierCleanupDiagnosticClearFailed { .. } => {
                StartupDiagnosticKind::DvrStatusNotifierCleanupDiagnosticClearFailed
            }
            Self::DvrStatusNotifierCleanupDiagnosticRecordFailed { .. } => {
                StartupDiagnosticKind::DvrStatusNotifierCleanupDiagnosticRecordFailed
            }
            Self::ObjectCleanupDiagnosticClearFailed { .. } => {
                StartupDiagnosticKind::ObjectCleanupDiagnosticClearFailed
            }
            Self::FrontendWorkerCleanupDiagnosticClearFailed { .. } => {
                StartupDiagnosticKind::FrontendWorkerCleanupDiagnosticClearFailed
            }
            Self::RuntimeDispatchMissing { .. } => StartupDiagnosticKind::RuntimeDispatchMissing,
            Self::LnbBackendFailure { .. } => StartupDiagnosticKind::LnbBackendFailure,
        }
    }

    pub const fn phase(&self) -> StartupDiagnosticPhase {
        match self {
            Self::DeviceProbeFailed { .. } => StartupDiagnosticPhase::ProbeDevice,
            Self::DeviceMissing { .. } => StartupDiagnosticPhase::ProbeDevice,
            Self::DeviceOpenFailed { .. } => StartupDiagnosticPhase::OpenDevice,
            Self::CapabilitySuppressed { .. } => StartupDiagnosticPhase::CapabilityFilter,
            Self::DuplicateFrontendId { .. } | Self::DuplicateLnbId { .. } => {
                StartupDiagnosticPhase::RegistryCommit
            }
            Self::CallbackArtifactRuntimeSplitDiagnosticClearFailed { .. }
            | Self::DvrPostCommitNotificationDiagnosticClearFailed { .. }
            | Self::DvrPostCommitNotificationDiagnosticRecordFailed { .. }
            | Self::DvrStatusNotifierCleanupDiagnosticClearFailed { .. }
            | Self::DvrStatusNotifierCleanupDiagnosticRecordFailed { .. }
            | Self::ObjectCleanupDiagnosticClearFailed { .. }
            | Self::FrontendWorkerCleanupDiagnosticClearFailed { .. } => {
                StartupDiagnosticPhase::DiagnosticReset
            }
            Self::RuntimeDispatchMissing { .. } => StartupDiagnosticPhase::DispatchValidation,
            Self::LnbBackendFailure { .. } => StartupDiagnosticPhase::RuntimeBackend,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildOpenRollbackKind {
    ObjectRegistrationRollbackFailed,
    RuntimeCleanupMissing,
    BothFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildOpenRollbackPhase {
    FilterOpen,
    DvrOpen,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChildOpenRollbackOutcome {
    ObjectRegistrationRollbackFailed {
        object_error: HalError,
    },
    RuntimeCleanupMissing {
        runtime_cleanup_error: HalError,
    },
    BothFailed {
        object_error: HalError,
        runtime_cleanup_error: HalError,
    },
}

impl ChildOpenRollbackOutcome {
    pub const fn kind(&self) -> ChildOpenRollbackKind {
        match self {
            Self::ObjectRegistrationRollbackFailed { .. } => {
                ChildOpenRollbackKind::ObjectRegistrationRollbackFailed
            }
            Self::RuntimeCleanupMissing { .. } => ChildOpenRollbackKind::RuntimeCleanupMissing,
            Self::BothFailed { .. } => ChildOpenRollbackKind::BothFailed,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChildOpenRollbackDiagnosticRecord {
    pub phase: ChildOpenRollbackPhase,
    pub object_kind: AidlObjectKind,
    pub object_id: AidlObjectId,
    pub generation: AidlObjectGeneration,
    pub runtime_id: i32,
    pub outcome: ChildOpenRollbackOutcome,
}

impl ChildOpenRollbackDiagnosticRecord {
    pub fn new(
        phase: ChildOpenRollbackPhase,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        runtime_id: i32,
        outcome: ChildOpenRollbackOutcome,
    ) -> Self {
        Self {
            phase,
            object_kind,
            object_id,
            generation,
            runtime_id,
            outcome,
        }
    }

    pub const fn kind(&self) -> ChildOpenRollbackKind {
        self.outcome.kind()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrPostCommitNotificationPhase {
    InitialStatusDelivery,
    StatusNotifierStart,
    StatusNotifierStop,
    StatusNotifierRuntimeFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrPostCommitNotificationFailureKind {
    PostDeliveryCommit,
    CallbackArtifactLookup,
    RuntimePolicySkip,
    EventConversion,
    BinderDelivery,
    PostCommitNotification,
    NotifierTerminal,
    NotifierCleanup,
    NotifierPreflight,
    CallbackRegistryAccounting,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrPostCommitNotificationDiagnosticRecord {
    pub phase: DvrPostCommitNotificationPhase,
    pub failure_kind: DvrPostCommitNotificationFailureKind,
    pub object_id: AidlObjectId,
    pub generation: AidlObjectGeneration,
    pub error: HalError,
}

#[derive(Clone, Debug)]
pub struct DvrPostCommitNotificationDiagnosticSnapshot {
    records: Vec<DvrPostCommitNotificationDiagnosticRecord>,
    dropped_count: u64,
    record_failure_count: u64,
}

impl DvrPostCommitNotificationDiagnosticSnapshot {
    pub fn records(&self) -> &[DvrPostCommitNotificationDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn record_failure_count(&self) -> u64 {
        self.record_failure_count
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DvrStatusNotifierCleanupDiagnosticRecord {
    ResetStoreRecoveredAfterPoison {
        error: HalError,
    },
    ResetNotifierCleanup {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        terminal: ClassifiedWorkerTerminalResult<()>,
    },
    WorkerTerminal {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        terminal: ClassifiedWorkerTerminalResult<()>,
    },
    SupersedeCleanup {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        terminal: ClassifiedWorkerTerminalResult<()>,
    },
    ReaperCompletion {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        terminal: ClassifiedWorkerTerminalResult<()>,
    },
    ReaperDeadline {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        error: HalError,
    },
}

impl DvrStatusNotifierCleanupDiagnosticRecord {
    pub const fn phase(&self) -> DvrPostCommitNotificationPhase {
        match self {
            Self::WorkerTerminal { .. } => {
                DvrPostCommitNotificationPhase::StatusNotifierRuntimeFailure
            }
            Self::ResetStoreRecoveredAfterPoison { .. }
            | Self::ResetNotifierCleanup { .. }
            | Self::SupersedeCleanup { .. }
            | Self::ReaperCompletion { .. }
            | Self::ReaperDeadline { .. } => DvrPostCommitNotificationPhase::StatusNotifierStop,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DvrStatusNotifierCleanupDiagnosticSnapshot {
    records: Vec<DvrStatusNotifierCleanupDiagnosticRecord>,
    dropped_count: u64,
    record_failure_count: u64,
}

impl DvrStatusNotifierCleanupDiagnosticSnapshot {
    pub fn records(&self) -> &[DvrStatusNotifierCleanupDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn record_failure_count(&self) -> u64 {
        self.record_failure_count
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueDescriptorQueryDiagnosticRecord {
    pub object_kind: AidlObjectKind,
    pub object_id: AidlObjectId,
    pub generation: AidlObjectGeneration,
    pub runtime_id: i32,
    pub error: QueueRuntimeError,
}

impl QueueDescriptorQueryDiagnosticRecord {
    pub const fn new(
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        runtime_id: i32,
        error: QueueRuntimeError,
    ) -> Self {
        Self {
            object_kind,
            object_id,
            generation,
            runtime_id,
            error,
        }
    }
}

impl DvrPostCommitNotificationDiagnosticRecord {
    pub fn new(
        phase: DvrPostCommitNotificationPhase,
        failure_kind: DvrPostCommitNotificationFailureKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        error: HalError,
    ) -> Self {
        Self {
            phase,
            failure_kind,
            object_id,
            generation,
            error,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SharedDvrPostCommitNotificationDiagnostics {
    records:
        Arc<PoisonTrackedMutex<BoundedDiagnosticStore<DvrPostCommitNotificationDiagnosticRecord>>>,
    record_failure_count: Arc<AtomicU64>,
}

impl SharedDvrPostCommitNotificationDiagnostics {
    pub fn new(limit: usize) -> Self {
        Self {
            records: Arc::new(PoisonTrackedMutex::new(
                BoundedDiagnosticStore::new(limit),
                RuntimeLockKind::DvrPostCommitDiagnostics,
            )),
            record_failure_count: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn record(
        &self,
        record: DvrPostCommitNotificationDiagnosticRecord,
    ) -> Result<(), HalError> {
        match self.records.lock() {
            Ok(mut records) => {
                records.push(record);
                Ok(())
            }
            Err(poison) => {
                saturating_increment_atomic_u64(
                    &self.record_failure_count,
                    std::any::type_name::<Self>(),
                );
                Err(HalError::LockPoisoned(poison))
            }
        }
    }

    pub fn snapshot(&self) -> Result<DvrPostCommitNotificationDiagnosticSnapshot, HalError> {
        let records = self.records.lock().map_err(HalError::LockPoisoned)?;
        Ok(DvrPostCommitNotificationDiagnosticSnapshot {
            records: records.as_slice().to_vec(),
            dropped_count: records.dropped_count(),
            record_failure_count: self.record_failure_count.load(Ordering::Relaxed),
        })
    }

    pub fn clear(&self) -> Result<(), HalError> {
        let mut records = self.records.lock().map_err(HalError::LockPoisoned)?;
        records.clear();
        self.record_failure_count.store(0, Ordering::Relaxed);
        Ok(())
    }
}

impl Default for SharedDvrPostCommitNotificationDiagnostics {
    fn default() -> Self {
        Self::new(DEFAULT_DIAGNOSTIC_STORE_LIMIT)
    }
}

#[derive(Clone, Debug)]
pub struct SharedDvrStatusNotifierCleanupDiagnostics {
    records:
        Arc<PoisonTrackedMutex<BoundedDiagnosticStore<DvrStatusNotifierCleanupDiagnosticRecord>>>,
    record_failure_count: Arc<AtomicU64>,
}

impl SharedDvrStatusNotifierCleanupDiagnostics {
    pub fn new(limit: usize) -> Self {
        Self {
            records: Arc::new(PoisonTrackedMutex::new(
                BoundedDiagnosticStore::new(limit),
                RuntimeLockKind::DvrNotifierCleanupDiagnostics,
            )),
            record_failure_count: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn record(&self, record: DvrStatusNotifierCleanupDiagnosticRecord) -> Result<(), HalError> {
        match self.records.lock() {
            Ok(mut records) => {
                records.push(record);
                Ok(())
            }
            Err(poison) => {
                saturating_increment_atomic_u64(
                    &self.record_failure_count,
                    std::any::type_name::<Self>(),
                );
                Err(HalError::LockPoisoned(poison))
            }
        }
    }

    pub fn snapshot(&self) -> Result<DvrStatusNotifierCleanupDiagnosticSnapshot, HalError> {
        let records = self.records.lock().map_err(HalError::LockPoisoned)?;
        Ok(DvrStatusNotifierCleanupDiagnosticSnapshot {
            records: records.as_slice().to_vec(),
            dropped_count: records.dropped_count(),
            record_failure_count: self.record_failure_count.load(Ordering::Relaxed),
        })
    }

    pub fn clear(&self) -> Result<(), HalError> {
        let mut records = self.records.lock().map_err(HalError::LockPoisoned)?;
        records.clear();
        self.record_failure_count.store(0, Ordering::Relaxed);
        Ok(())
    }
}

impl Default for SharedDvrStatusNotifierCleanupDiagnostics {
    fn default() -> Self {
        Self::new(DEFAULT_DIAGNOSTIC_STORE_LIMIT)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescramblerDiagnosticKind {
    KeyTokenEmpty,
    KeyTokenInvalidLength,
    KeyTokenUnknown,
    KeyTokenExpired,
    CasTokenProducerUnavailable,
    SessionClosed,
    KeyTokenReleaseFailed,
    ClearKeyPlanMismatch,
    ReplaceKeyPlanMismatch,
    PidClaimRejected,
    PacketDescrambled,
    PacketScrambledWithoutKey,
    PacketAssemblySuppressed,
    PacketDescrambleFailed,
    InvalidPacketSize,
    BadSyncByte,
    InvalidAfc,
    InvalidAdaptationField,
    InvalidTsc,
    TransportErrorRecord,
    ScrambledNullPid,
    ScrambledWithoutPayload,
    BadToken,
    Multi2Fail,
    ScrambledWithoutDescrambler,
    PacketSourceFilterInvalid,
    PacketSourceFilterGenerationMismatch,
    CleanupKeyReleaseFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescramblerDiagnosticPhase {
    SetKeyToken,
    AddPid,
    RemovePid,
    PacketPipeline,
    Cleanup,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DescramblerDiagnosticRecord {
    SetKeyTokenFailure {
        descrambler_id: i32,
        kind: DescramblerDiagnosticKind,
        error: HalError,
    },
    PidClaimRejected {
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        demux_id: i32,
        pid: DescramblerPid,
        filter_id: i32,
        error: HalError,
    },
    PidClaimRejectedWithoutDemux {
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        pid: DescramblerPid,
        filter_id: i32,
        error: HalError,
    },
    PidClaimRejectedInvalidPid {
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        demux_id: i32,
        input_pid: u16,
        filter_id: i32,
        error: HalError,
    },
    PidClaimRejectedInvalidPidWithoutDemux {
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        input_pid: u16,
        filter_id: i32,
        error: HalError,
    },
    PacketPolicy {
        demux_id: i32,
        pid: PacketPid,
        kind: DescramblerDiagnosticKind,
    },
    PacketPolicyWithoutPid {
        demux_id: i32,
        kind: DescramblerDiagnosticKind,
    },
    PacketSourceFilterValidation {
        demux_id: i32,
        pid: PacketPid,
        filter_id: i32,
        kind: DescramblerDiagnosticKind,
        error: HalError,
    },
    CleanupKeyReleaseFailed {
        descrambler_id: i32,
        error: HalError,
    },
}

impl DescramblerDiagnosticRecord {
    pub fn set_key_token(
        descrambler_id: i32,
        kind: DescramblerDiagnosticKind,
        error: HalError,
    ) -> Self {
        Self::SetKeyTokenFailure {
            descrambler_id,
            kind,
            error,
        }
    }

    pub fn pid_claim_with_demux(
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        demux_id: i32,
        pid: DescramblerPid,
        filter_id: i32,
        error: HalError,
    ) -> Self {
        Self::PidClaimRejected {
            phase,
            descrambler_id,
            demux_id,
            pid,
            filter_id,
            error,
        }
    }

    pub fn pid_claim_without_demux(
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        pid: DescramblerPid,
        filter_id: i32,
        error: HalError,
    ) -> Self {
        Self::PidClaimRejectedWithoutDemux {
            phase,
            descrambler_id,
            pid,
            filter_id,
            error,
        }
    }

    pub fn pid_claim_invalid_pid_with_demux(
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        demux_id: i32,
        input_pid: u16,
        filter_id: i32,
        error: HalError,
    ) -> Self {
        Self::PidClaimRejectedInvalidPid {
            phase,
            descrambler_id,
            demux_id,
            input_pid,
            filter_id,
            error,
        }
    }

    pub fn pid_claim_invalid_pid_without_demux(
        phase: DescramblerDiagnosticPhase,
        descrambler_id: i32,
        input_pid: u16,
        filter_id: i32,
        error: HalError,
    ) -> Self {
        Self::PidClaimRejectedInvalidPidWithoutDemux {
            phase,
            descrambler_id,
            input_pid,
            filter_id,
            error,
        }
    }

    pub fn packet_policy(demux_id: i32, pid: PacketPid, kind: DescramblerDiagnosticKind) -> Self {
        Self::PacketPolicy {
            demux_id,
            pid,
            kind,
        }
    }

    pub fn packet_policy_without_pid(demux_id: i32, kind: DescramblerDiagnosticKind) -> Self {
        Self::PacketPolicyWithoutPid { demux_id, kind }
    }

    pub fn packet_source_filter_validation(
        demux_id: i32,
        pid: PacketPid,
        filter_id: i32,
        kind: DescramblerDiagnosticKind,
        error: HalError,
    ) -> Self {
        Self::PacketSourceFilterValidation {
            demux_id,
            pid,
            filter_id,
            kind,
            error,
        }
    }

    pub fn cleanup_release_failed(descrambler_id: i32, error: HalError) -> Self {
        Self::CleanupKeyReleaseFailed {
            descrambler_id,
            error,
        }
    }

    pub const fn kind(&self) -> DescramblerDiagnosticKind {
        match self {
            Self::SetKeyTokenFailure { kind, .. } => *kind,
            Self::PidClaimRejected { .. }
            | Self::PidClaimRejectedWithoutDemux { .. }
            | Self::PidClaimRejectedInvalidPid { .. }
            | Self::PidClaimRejectedInvalidPidWithoutDemux { .. } => {
                DescramblerDiagnosticKind::PidClaimRejected
            }
            Self::PacketPolicy { kind, .. } | Self::PacketPolicyWithoutPid { kind, .. } => *kind,
            Self::PacketSourceFilterValidation { kind, .. } => *kind,
            Self::CleanupKeyReleaseFailed { .. } => {
                DescramblerDiagnosticKind::CleanupKeyReleaseFailed
            }
        }
    }

    pub const fn phase(&self) -> DescramblerDiagnosticPhase {
        match self {
            Self::SetKeyTokenFailure { .. } => DescramblerDiagnosticPhase::SetKeyToken,
            Self::PidClaimRejected { phase, .. }
            | Self::PidClaimRejectedWithoutDemux { phase, .. }
            | Self::PidClaimRejectedInvalidPid { phase, .. }
            | Self::PidClaimRejectedInvalidPidWithoutDemux { phase, .. } => *phase,
            Self::PacketPolicy { .. }
            | Self::PacketPolicyWithoutPid { .. }
            | Self::PacketSourceFilterValidation { .. } => {
                DescramblerDiagnosticPhase::PacketPipeline
            }
            Self::CleanupKeyReleaseFailed { .. } => DescramblerDiagnosticPhase::Cleanup,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CallbackArtifactRuntimeSplitDiagnosticSnapshot {
    records: Vec<CallbackArtifactRuntimeSplitDiagnosticRecord>,
    dropped_count: u64,
}

impl CallbackArtifactRuntimeSplitDiagnosticSnapshot {
    pub fn records(&self) -> &[CallbackArtifactRuntimeSplitDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }
}

#[derive(Clone, Debug)]
pub struct SharedCallbackArtifactRuntimeSplitDiagnostics {
    records: Arc<
        PoisonTrackedMutex<BoundedDiagnosticStore<CallbackArtifactRuntimeSplitDiagnosticRecord>>,
    >,
}

impl SharedCallbackArtifactRuntimeSplitDiagnostics {
    pub fn new() -> Self {
        Self {
            records: Arc::new(PoisonTrackedMutex::new(
                BoundedDiagnosticStore::default(),
                RuntimeLockKind::CallbackRuntimeSplitDiagnostics,
            )),
        }
    }

    pub fn record(
        &self,
        record: CallbackArtifactRuntimeSplitDiagnosticRecord,
    ) -> Result<(), HalError> {
        let mut records = self.records.lock().map_err(HalError::LockPoisoned)?;
        records.push(record);
        Ok(())
    }

    pub fn snapshot(&self) -> Result<CallbackArtifactRuntimeSplitDiagnosticSnapshot, HalError> {
        let records = self.records.lock().map_err(HalError::LockPoisoned)?;
        Ok(CallbackArtifactRuntimeSplitDiagnosticSnapshot {
            records: records.as_slice().to_vec(),
            dropped_count: records.dropped_count(),
        })
    }

    pub fn clear(&self) -> Result<(), HalError> {
        let mut records = self.records.lock().map_err(HalError::LockPoisoned)?;
        records.clear();
        Ok(())
    }
}

impl Default for SharedCallbackArtifactRuntimeSplitDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackArtifactRuntimeSplitPhase {
    OwnerCleanupFinish,
    RegistrationRollbackFinish,
    ObjectCloseCleanupFinish,
    ServiceBootResetFinish,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CallbackArtifactRuntimeSplitOutcome {
    ArtifactFailure {
        artifact_error: HalError,
    },
    RuntimeFinishFailure {
        runtime_error: HalError,
    },
    ArtifactAndRuntimeFailure {
        artifact_error: HalError,
        runtime_error: HalError,
    },
    RuntimeFinishAndArtifactCleanupFailure {
        runtime_error: HalError,
        cleanup_error: HalError,
    },
    RuntimeRegistryMissing,
    ServiceBootDvrNotifierFailure {
        error: HalError,
    },
    ServiceBootCallbackArtifactFailure {
        error: HalError,
    },
    ServiceBootDropLeakFailure {
        error: HalError,
    },
    ServiceBootCallbackFallbackDiagnosticClearFailure {
        error: HalError,
    },
    ServiceBootDiagnosticClearFailure {
        error: HalError,
    },
    ServiceBootRuntimeFailure {
        error: HalError,
    },
}

impl CallbackArtifactRuntimeSplitOutcome {
    pub fn from_results(
        artifact_error: Option<HalError>,
        runtime_error: Option<HalError>,
    ) -> Option<Self> {
        match (artifact_error, runtime_error) {
            (None, None) => None,
            (Some(artifact_error), None) => Some(Self::ArtifactFailure { artifact_error }),
            (None, Some(runtime_error)) => Some(Self::RuntimeFinishFailure { runtime_error }),
            (Some(artifact_error), Some(runtime_error)) => Some(Self::ArtifactAndRuntimeFailure {
                artifact_error,
                runtime_error,
            }),
        }
    }

    pub fn runtime_finish_and_artifact_cleanup_failure(
        runtime_error: HalError,
        cleanup_error: HalError,
    ) -> Self {
        Self::RuntimeFinishAndArtifactCleanupFailure {
            runtime_error,
            cleanup_error,
        }
    }

    pub fn service_boot_reset_from_attempt_results(
        dvr_notifier_result: Result<(), HalError>,
        callback_artifact_result: Result<(), HalError>,
        drop_leak_result: Result<(), HalError>,
        callback_fallback_clear_result: Result<(), HalError>,
        diagnostic_clear_result: Result<(), HalError>,
        runtime_finish_result: Result<(), HalError>,
    ) -> Vec<Self> {
        let mut outcomes = Vec::new();
        if let Err(error) = dvr_notifier_result {
            outcomes.push(Self::ServiceBootDvrNotifierFailure { error });
        }
        if let Err(error) = callback_artifact_result {
            outcomes.push(Self::ServiceBootCallbackArtifactFailure { error });
        }
        if let Err(error) = drop_leak_result {
            outcomes.push(Self::ServiceBootDropLeakFailure { error });
        }
        if let Err(error) = callback_fallback_clear_result {
            outcomes.push(Self::ServiceBootCallbackFallbackDiagnosticClearFailure { error });
        }
        if let Err(error) = diagnostic_clear_result {
            outcomes.push(Self::ServiceBootDiagnosticClearFailure { error });
        }
        if let Err(error) = runtime_finish_result {
            outcomes.push(Self::ServiceBootRuntimeFailure { error });
        }
        outcomes
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackArtifactRuntimeSplitTarget {
    Owner {
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        generation: AidlObjectGeneration,
    },
    ServiceBootReset,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallbackArtifactRuntimeSplitDiagnosticRecord {
    pub phase: CallbackArtifactRuntimeSplitPhase,
    pub target: CallbackArtifactRuntimeSplitTarget,
    pub outcome: CallbackArtifactRuntimeSplitOutcome,
}

impl CallbackArtifactRuntimeSplitDiagnosticRecord {
    pub fn owner(
        phase: CallbackArtifactRuntimeSplitPhase,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        generation: AidlObjectGeneration,
        outcome: CallbackArtifactRuntimeSplitOutcome,
    ) -> Self {
        Self {
            phase,
            target: CallbackArtifactRuntimeSplitTarget::Owner {
                owner_kind,
                owner_id,
                generation,
            },
            outcome,
        }
    }

    pub fn service_boot_reset(outcome: CallbackArtifactRuntimeSplitOutcome) -> Self {
        Self {
            phase: CallbackArtifactRuntimeSplitPhase::ServiceBootResetFinish,
            target: CallbackArtifactRuntimeSplitTarget::ServiceBootReset,
            outcome,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterCallbackDeliveryDiagnosticPhase {
    PostDeliveryCommit,
    EventDelivery,
    CallbackRegistryAccounting,
    RuntimeCallbackAccounting,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterCallbackDeliveryDiagnosticRecord {
    pub phase: FilterCallbackDeliveryDiagnosticPhase,
    pub object_id: AidlObjectId,
    pub generation: AidlObjectGeneration,
    pub error: HalError,
}

impl FilterCallbackDeliveryDiagnosticRecord {
    pub fn new(
        phase: FilterCallbackDeliveryDiagnosticPhase,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        error: HalError,
    ) -> Self {
        Self {
            phase,
            object_id,
            generation,
            error,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendCallbackDeliveryDiagnosticPhase {
    CallbackArtifactLookup,
    FrontendEventDelivery,
    ScanEndDelivery,
    ScanSessionAccounting,
    CallbackRegistryAccounting,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrontendCallbackDeliveryDiagnosticRecord {
    RetiredRegistrationDelivery {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        callback_generation: u64,
        error: HalError,
    },
    CallbackArtifactLookup {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        error: HalError,
    },
    FrontendEventDelivery {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        frontend_generation: u64,
        error: HalError,
    },
    ScanEndDelivery {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    },
    ScanSessionAccounting {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    },
    CallbackRegistryAccounting {
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    },
}

impl FrontendCallbackDeliveryDiagnosticRecord {
    pub fn callback_artifact_lookup(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        error: HalError,
    ) -> Self {
        Self::CallbackArtifactLookup {
            object_id,
            generation,
            error,
        }
    }

    pub fn scan_end_delivery(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    ) -> Self {
        Self::ScanEndDelivery {
            object_id,
            generation,
            frontend_id,
            scan_generation,
            error,
        }
    }

    pub fn frontend_event_delivery(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        frontend_generation: u64,
        error: HalError,
    ) -> Self {
        Self::FrontendEventDelivery {
            object_id,
            generation,
            frontend_id,
            frontend_generation,
            error,
        }
    }

    pub fn scan_session_accounting(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    ) -> Self {
        Self::ScanSessionAccounting {
            object_id,
            generation,
            frontend_id,
            scan_generation,
            error,
        }
    }

    pub fn callback_registry_accounting(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        error: HalError,
    ) -> Self {
        Self::CallbackRegistryAccounting {
            object_id,
            generation,
            frontend_id,
            scan_generation,
            error,
        }
    }

    pub const fn phase(&self) -> FrontendCallbackDeliveryDiagnosticPhase {
        match self {
            Self::RetiredRegistrationDelivery { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::FrontendEventDelivery
            }
            Self::CallbackArtifactLookup { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::CallbackArtifactLookup
            }
            Self::FrontendEventDelivery { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::FrontendEventDelivery
            }
            Self::ScanEndDelivery { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::ScanEndDelivery
            }
            Self::ScanSessionAccounting { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::ScanSessionAccounting
            }
            Self::CallbackRegistryAccounting { .. } => {
                FrontendCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DemuxTransactionDiagnosticId(pub u64);

impl DemuxTransactionDiagnosticId {
    pub const fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemuxTransactionDiagnosticKind {
    SourceBoundary,
    FilterConfigure,
    DvrConfigure,
    FilterRuntimeOperation,
    DvrQueueCleanup,
    ChildUnregister,
    Quarantine,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemuxUnregisterTarget {
    Filter(crate::registry::FilterRuntimeId),
    Dvr(crate::registry::DvrRuntimeId),
}

pub type StartupDiagnosticSnapshot = DiagnosticSnapshot<StartupDiagnosticRecord>;
pub type DescramblerDiagnosticSnapshot = DiagnosticSnapshot<DescramblerDiagnosticRecord>;
pub type ChildOpenRollbackDiagnosticSnapshot =
    DiagnosticSnapshot<ChildOpenRollbackDiagnosticRecord>;
pub type QueueDescriptorQueryDiagnosticSnapshot =
    DiagnosticSnapshot<QueueDescriptorQueryDiagnosticRecord>;
#[derive(Clone, Debug)]
pub struct FilterCallbackDeliveryDiagnosticSnapshot {
    records: Vec<FilterCallbackDeliveryDiagnosticRecord>,
    dropped_count: u64,
    runtime_snapshot_missing: bool,
    fallback_record_count: usize,
    fallback_dropped_count: u64,
    fallback_record_failure_count: u64,
}

impl FilterCallbackDeliveryDiagnosticSnapshot {
    pub fn new(records: Vec<FilterCallbackDeliveryDiagnosticRecord>, dropped_count: u64) -> Self {
        Self::new_with_metadata(records, dropped_count, false, 0, 0, 0)
    }

    pub fn new_with_metadata(
        records: Vec<FilterCallbackDeliveryDiagnosticRecord>,
        dropped_count: u64,
        runtime_snapshot_missing: bool,
        fallback_record_count: usize,
        fallback_dropped_count: u64,
        fallback_record_failure_count: u64,
    ) -> Self {
        Self {
            records,
            dropped_count,
            runtime_snapshot_missing,
            fallback_record_count,
            fallback_dropped_count,
            fallback_record_failure_count,
        }
    }

    pub fn records(&self) -> &[FilterCallbackDeliveryDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn runtime_snapshot_missing(&self) -> bool {
        self.runtime_snapshot_missing
    }

    pub const fn fallback_record_count(&self) -> usize {
        self.fallback_record_count
    }

    pub const fn fallback_dropped_count(&self) -> u64 {
        self.fallback_dropped_count
    }

    pub const fn fallback_record_failure_count(&self) -> u64 {
        self.fallback_record_failure_count
    }
}

#[derive(Clone, Debug)]
pub struct FrontendCallbackDeliveryDiagnosticSnapshot {
    records: Vec<FrontendCallbackDeliveryDiagnosticRecord>,
    dropped_count: u64,
    runtime_snapshot_missing: bool,
    fallback_record_count: usize,
    fallback_dropped_count: u64,
    fallback_record_failure_count: u64,
}

impl FrontendCallbackDeliveryDiagnosticSnapshot {
    pub fn new(records: Vec<FrontendCallbackDeliveryDiagnosticRecord>, dropped_count: u64) -> Self {
        Self::new_with_metadata(records, dropped_count, false, 0, 0, 0)
    }

    pub fn new_with_metadata(
        records: Vec<FrontendCallbackDeliveryDiagnosticRecord>,
        dropped_count: u64,
        runtime_snapshot_missing: bool,
        fallback_record_count: usize,
        fallback_dropped_count: u64,
        fallback_record_failure_count: u64,
    ) -> Self {
        Self {
            records,
            dropped_count,
            runtime_snapshot_missing,
            fallback_record_count,
            fallback_dropped_count,
            fallback_record_failure_count,
        }
    }

    pub fn records(&self) -> &[FrontendCallbackDeliveryDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn runtime_snapshot_missing(&self) -> bool {
        self.runtime_snapshot_missing
    }

    pub const fn fallback_record_count(&self) -> usize {
        self.fallback_record_count
    }

    pub const fn fallback_dropped_count(&self) -> u64 {
        self.fallback_dropped_count
    }

    pub const fn fallback_record_failure_count(&self) -> u64 {
        self.fallback_record_failure_count
    }
}

#[derive(Clone, Debug)]
pub struct DemuxTransactionDiagnosticSnapshot {
    records: Vec<DemuxTransactionDiagnosticRecord>,
    dropped_count: u64,
}

impl DemuxTransactionDiagnosticSnapshot {
    pub(crate) fn new(records: Vec<DemuxTransactionDiagnosticRecord>, dropped_count: u64) -> Self {
        Self {
            records,
            dropped_count,
        }
    }

    pub fn records(&self) -> &[DemuxTransactionDiagnosticRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemuxTransactionDiagnosticRecord {
    SourceBoundary {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        sink_filter_id: i32,
        source_filter_id: Option<i32>,
        report: SourceBoundaryReport,
        error: HalError,
    },
    FilterConfigure {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        filter_id: i32,
        report: FilterConfigureReport,
        error: HalError,
    },
    DvrConfigure {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        dvr_id: i32,
        report: DvrConfigureReport,
        error: HalError,
    },
    FilterRuntimeOperation {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        filter_id: i32,
        report: maleicacid_tuner_hal2_demux::FilterRuntimeOperationReport,
        error: HalError,
    },
    DvrQueueCleanup {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        dvr_id: i32,
        report: maleicacid_tuner_hal2_demux::DvrQueueCleanupReport,
        error: HalError,
    },
    ChildUnregister {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        target: DemuxUnregisterTarget,
        runtime_error: maleicacid_tuner_hal2_demux::DemuxRuntimeError,
        error: HalError,
    },
    Quarantine {
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        frontend_id: i32,
        operation_generation: u64,
        runtime_error: maleicacid_tuner_hal2_demux::DemuxRuntimeError,
    },
}

impl DemuxTransactionDiagnosticRecord {
    pub fn source_boundary(
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        report: SourceBoundaryReport,
        error: HalError,
    ) -> Self {
        let sink_filter_id = report.sink_filter_id();
        let source_filter_id = report.source_filter_id();
        Self::SourceBoundary {
            diagnostic_id,
            demux_id,
            sink_filter_id,
            source_filter_id,
            report,
            error,
        }
    }

    pub fn filter_configure(
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        filter_id: i32,
        report: FilterConfigureReport,
        error: HalError,
    ) -> Self {
        Self::FilterConfigure {
            diagnostic_id,
            demux_id,
            filter_id,
            report,
            error,
        }
    }

    pub fn dvr_configure(
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        dvr_id: i32,
        report: DvrConfigureReport,
        error: HalError,
    ) -> Self {
        Self::DvrConfigure {
            diagnostic_id,
            demux_id,
            dvr_id,
            report,
            error,
        }
    }

    pub fn filter_runtime_operation(
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        filter_id: i32,
        report: maleicacid_tuner_hal2_demux::FilterRuntimeOperationReport,
        error: HalError,
    ) -> Self {
        Self::FilterRuntimeOperation {
            diagnostic_id,
            demux_id,
            filter_id,
            report,
            error,
        }
    }

    pub fn dvr_queue_cleanup(
        diagnostic_id: DemuxTransactionDiagnosticId,
        demux_id: i32,
        dvr_id: i32,
        report: maleicacid_tuner_hal2_demux::DvrQueueCleanupReport,
        error: HalError,
    ) -> Self {
        Self::DvrQueueCleanup {
            diagnostic_id,
            demux_id,
            dvr_id,
            report,
            error,
        }
    }

    pub const fn diagnostic_id(&self) -> DemuxTransactionDiagnosticId {
        match self {
            Self::SourceBoundary { diagnostic_id, .. }
            | Self::FilterConfigure { diagnostic_id, .. }
            | Self::DvrConfigure { diagnostic_id, .. }
            | Self::FilterRuntimeOperation { diagnostic_id, .. }
            | Self::DvrQueueCleanup { diagnostic_id, .. }
            | Self::ChildUnregister { diagnostic_id, .. }
            | Self::Quarantine { diagnostic_id, .. } => *diagnostic_id,
        }
    }

    pub const fn kind(&self) -> DemuxTransactionDiagnosticKind {
        match self {
            Self::SourceBoundary { .. } => DemuxTransactionDiagnosticKind::SourceBoundary,
            Self::FilterConfigure { .. } => DemuxTransactionDiagnosticKind::FilterConfigure,
            Self::DvrConfigure { .. } => DemuxTransactionDiagnosticKind::DvrConfigure,
            Self::FilterRuntimeOperation { .. } => {
                DemuxTransactionDiagnosticKind::FilterRuntimeOperation
            }
            Self::DvrQueueCleanup { .. } => DemuxTransactionDiagnosticKind::DvrQueueCleanup,
            Self::ChildUnregister { .. } => DemuxTransactionDiagnosticKind::ChildUnregister,
            Self::Quarantine { .. } => DemuxTransactionDiagnosticKind::Quarantine,
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn assert_test_survives_stderr_failure(module: &str, test: &str) {
    let module = module.split_once("::").unwrap().1;
    let test_name = format!("{module}::{test}");
    let stderr = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test_name, "--nocapture"])
        .stderr(stderr)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{test_name}: {stdout}");
    assert!(stdout.contains("1 passed"), "{test_name}: {stdout}");
}

#[cfg(test)]
mod counter_saturation_tests {
    use super::*;

    #[test]
    fn disabled_diagnostic_store_does_not_call_record_factory() {
        for limit in [0, 2] {
            let mut records = BoundedDiagnosticStore::new(limit);
            let mut sampled = 0;
            for value in 1..=3 {
                records.push_with(|| {
                    sampled += 1;
                    value
                });
            }
            if limit == 0 {
                assert_eq!(sampled, 0);
                assert_eq!(records.dropped_count(), 3);
                assert!(records.is_empty());
            } else {
                assert_eq!(sampled, 3);
                assert_eq!(records.dropped_count(), 1);
                assert_eq!(records.as_slice(), &[2, 3]);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn drop_count_saturation_survives_stderr_failure() {
        assert_test_survives_stderr_failure(
            module_path!(),
            "saturated_drop_count_does_not_stop_record_replacement",
        );
    }

    #[test]
    fn saturated_drop_count_does_not_stop_record_replacement() {
        let mut records = BoundedDiagnosticStore::new(1);
        records.push(1);
        records.dropped_count = u64::MAX - 1;
        records.push(2);
        records.push(3);
        assert_eq!(records.dropped_count(), u64::MAX);
        assert_eq!(records.as_slice(), &[3]);
        let failures = AtomicU64::new(u64::MAX - 1);
        saturating_increment_atomic_u64(&failures, "test_owner");
        saturating_increment_atomic_u64(&failures, "test_owner");
        assert_eq!(failures.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn runtime_dispatch_diagnostic_preserves_transaction_identity() {
        let transaction = RuntimeTransactionName::FrontendTuneTxnApply;
        assert_eq!(
            StartupDiagnosticRecord::runtime_dispatch_missing(transaction),
            StartupDiagnosticRecord::RuntimeDispatchMissing { transaction }
        );
    }

    #[test]
    fn notifier_cleanup_snapshot_preserves_typed_terminal_and_target() {
        let store = SharedDvrStatusNotifierCleanupDiagnostics::new(2);
        let terminal = ClassifiedWorkerTerminalResult::Failure {
            category: WorkerFailureCategory::Join,
            error: HalError::cleanup_failed("worker", "終了待ち失敗"),
        };
        store
            .record(DvrStatusNotifierCleanupDiagnosticRecord::ReaperCompletion {
                object_id: AidlObjectId(7),
                generation: AidlObjectGeneration(2),
                terminal: terminal.clone(),
            })
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            snapshot.records(),
            &[DvrStatusNotifierCleanupDiagnosticRecord::ReaperCompletion {
                object_id: AidlObjectId(7),
                generation: AidlObjectGeneration(2),
                terminal,
            }]
        );
    }
}

#[cfg(test)]
mod backend_observation_tests {
    use super::*;
    use maleicacid_tuner_hal2_device::{
        BackendTuneRollbackFailure, BackendTuneRollbackStep, BackendTuneStep, FrontendControlFd,
    };

    #[test]
    fn observation_retains_frontend_reports_io_failure_and_loss_counters() {
        use maleicacid_tuner_hal2_common::{
            FrontendDevicePath, FrontendIsdbtPartialReceptionRequirement, FrontendSystem,
            FrontendTuneRequest, HalErrorDetail,
        };
        use maleicacid_tuner_hal2_device::{FrontendLivePumpReport, FrontendLiveReaderDescriptor};
        let mut frontend = FrontendRuntime::new_with_frontend_control_fd(
            7,
            FrontendControlFd::new(
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/dev/dvb/adapter0/frontend0"),
            ),
        );
        frontend.fence_for_worker_replacement(1).unwrap();
        frontend
            .commit_tune_after_fence(
                1,
                FrontendLiveReaderDescriptor::dvb_dvr_device(
                    7,
                    FrontendDevicePath::new("/dev/dvb/adapter0/dvr0"),
                ),
                FrontendTuneRequest {
                    system: FrontendSystem::IsdbT,
                    frequency: 473_142_857,
                    end_frequency: None,
                    stream_id: None,
                    stream_id_kind: None,
                    bandwidth_hz: Some(6_000_000),
                    symbol_rate: None,
                    isdbt_layer_settings: Vec::new(),
                    partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
                },
            )
            .unwrap();
        let report = FrontendLivePumpReport {
            packets_delivered: 8,
            malformed_bytes: u64::MAX,
            malformed_byte_counter_saturated: true,
            read_retries: 3,
            reached_eof: true,
            ..FrontendLivePumpReport::default()
        };
        for _ in 0..70 {
            frontend
                .record_live_pump_report(1, report.clone(), None)
                .unwrap();
        }
        assert!(frontend.record_live_pump_report(2, report, None).is_err());
        let failure = HalError::Io {
            backend: "dvb",
            operation: "read",
            path: Some(PathBuf::from("/dev/dvb/adapter0/dvr0")),
            errno: Some(5),
            detail: HalErrorDetail::new("読取り失敗"),
        };
        frontend
            .mark_tune_worker_failed(1, failure.clone())
            .unwrap();
        let before = frontend.snapshot();
        let observation = FrontendDiagnosticSnapshot::from_frontend(&frontend);
        assert_eq!(observation.frontend_id, 7);
        assert_eq!(observation.backend, FrontendBackendKind::LinuxDvb);
        assert_eq!(observation.runtime, before);
        assert_eq!(observation.runtime.last_error, Some(failure));
        assert_eq!(observation.runtime.generation, 1);
        assert_eq!(observation.runtime.terminal_events.len(), 1);
        assert_eq!(
            observation.runtime.live_pump_reports.len() as u64
                + observation.runtime.live_pump_reports_dropped_count,
            70
        );
        assert!(observation.runtime.live_pump_reports_dropped_count > 0);
        assert_eq!(observation.runtime.diagnostic_write_failures.len(), 1);
        for diagnostic in &observation.runtime.live_pump_reports {
            assert_eq!(diagnostic.generation, 1);
            assert_eq!(diagnostic.packets_delivered, 8);
            assert_eq!(diagnostic.malformed_bytes, u64::MAX);
            assert!(diagnostic.malformed_byte_counter_saturated);
            assert_eq!(diagnostic.read_retries, 3);
        }
        assert_eq!(frontend.snapshot(), before);
    }

    #[test]
    fn observation_retains_backend_failures_and_both_counters() {
        for (backend, name, path) in [
            (FrontendBackendKind::Px4CharDevice, "px4", "/dev/px4video0"),
            (
                FrontendBackendKind::LinuxDvb,
                "dvb",
                "/dev/dvb/adapter0/frontend0",
            ),
        ] {
            let mut frontend = FrontendRuntime::new_with_frontend_control_fd(
                7,
                FrontendControlFd::new(
                    backend,
                    maleicacid_tuner_hal2_common::FrontendDevicePath::new(path),
                ),
            );
            let generation = frontend.generation();
            let primary = HalError::IoctlFailed {
                backend: name,
                path: Some(PathBuf::from(path)),
                op: "apply_channel",
                errno: 5,
            };
            let rollback = BackendTuneRollbackFailure {
                step: BackendTuneRollbackStep::RollbackStopStreaming,
                error: HalError::IoctlFailed {
                    backend: name,
                    path: Some(PathBuf::from(path)),
                    op: "stop_streaming",
                    errno: 16,
                },
            };
            for _ in 0..70 {
                frontend
                    .record_backend_failure_diagnostic_context(
                        generation,
                        backend,
                        Some(BackendTuneStep::ApplyChannel),
                        primary.clone(),
                        Some(rollback.clone()),
                    )
                    .unwrap();
            }
            assert!(frontend
                .record_backend_failure_diagnostic(generation + 1, backend, primary.clone(),)
                .is_err());
            let before = frontend.snapshot();
            let observation = FrontendBackendDiagnosticSnapshot::from_frontend(&frontend, backend);
            assert_eq!(observation.frontend_id, 7);
            assert_eq!(observation.backend, backend);
            assert!(observation.dropped_count > 0);
            assert_eq!(
                observation.records.len() as u64 + observation.dropped_count,
                70
            );
            assert_eq!(observation.record_failure_count, 1);
            for record in &observation.records {
                assert_eq!(record.frontend_id, 7);
                assert_eq!(record.generation, generation);
                assert_eq!(record.backend, backend);
                assert_eq!(record.step, Some(BackendTuneStep::ApplyChannel));
                assert_eq!(record.primary_error, primary);
                assert_eq!(record.rollback_failure, Some(rollback.clone()));
            }
            let other = match backend {
                FrontendBackendKind::Px4CharDevice => FrontendBackendKind::LinuxDvb,
                FrontendBackendKind::LinuxDvb => FrontendBackendKind::Px4CharDevice,
            };
            let empty = FrontendBackendDiagnosticSnapshot::from_frontend(&frontend, other);
            assert!(empty.records.is_empty());
            assert_eq!((empty.dropped_count, empty.record_failure_count), (0, 0));
            assert_eq!(frontend.snapshot(), before);
        }
    }
}
