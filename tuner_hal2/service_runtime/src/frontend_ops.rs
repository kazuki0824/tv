use crate::boot::TunerServiceRuntime;
use crate::diagnostics::WorkerFailureCategory;
use crate::frontend_worker_termination_use_case::FrontendWorkerTerminationUseCase;
use crate::frontend_worker_txn::{
    record_deferred_fixed_power_release, record_frontend_worker_terminal_failure,
    start_frontend_backend_scan_session_worker, start_frontend_backend_tune_worker,
    stop_frontend_scan_object, stop_frontend_tune_object, FrontendReaperReleaseWait,
    FrontendScanNotification, FrontendScanNotifier, FrontendTuneNotification, FrontendTuneNotifier,
    SharedFrontendWorkerCleanupDiagnostics,
};
use crate::object_method_use_case::ObjectMethodExecutionToken;
use crate::registry::{FrontendRuntimeId, LnbRuntimeId, SatellitePowerTopology};
use crate::worker_failure_classifier::WorkerFailureClassifier;
use crate::worker_runtime::WorkerTerminalResult;
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, fail_after_cleanup, FrontendScanMode, FrontendScanRequest,
    FrontendTuneRequest, HalError, HalInternalKind,
};
use maleicacid_tuner_hal2_control_core::WorkerExit;
use maleicacid_tuner_hal2_device::{
    FrontendRuntimeState, FrontendWorkerCancelReason, FrontendWorkerKind,
    FrontendWorkerStopOutcome, FrontendWorkerTerminal,
};
use maleicacid_tuner_hal2_domain_request::{
    AidlObjectGeneration, AidlObjectId, AidlObjectKind, FrontendSettingsRequest,
};

use maleicacid_tuner_hal2_lnb::{
    FixedPowerBeginReservation, FixedPowerLeaseIdentity, FixedPowerLeaseRelease,
    FixedPowerLeaseRetention,
};

mod fixed_power_release_update;
pub(crate) use fixed_power_release_update::{FixedPowerReleaseAction, FixedPowerReleaseUpdate};

#[cfg(test)]
thread_local! {
    pub(crate) static FIXED_POWER_AFTER_BEGIN_SETTLEMENT: std::cell::RefCell<
        Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };
    pub(crate) static FIXED_POWER_BEFORE_REVALIDATION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

pub type SharedFrontendRuntime = std::sync::Arc<std::sync::Mutex<TunerServiceRuntime>>;

pub(crate) enum FrontendOperationEvent {
    Tune {
        notifier: FrontendTuneNotifier,
        notification: FrontendTuneNotification,
    },
    Scan {
        notifier: FrontendScanNotifier,
        notification: FrontendScanNotification,
    },
    StreamIdList {
        stream_ids: Vec<i32>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrontendOperationEventAcceptance {
    Accepted,
    AcceptedCallbackFailure,
    DiscardedStale,
}

pub(crate) struct FrontendWorkerTerminalEvent {
    frontend_id: FrontendRuntimeId,
    owner_generation: u64,
    worker_kind: FrontendWorkerKind,
    terminal_result: WorkerTerminalResult<()>,
    cleanup_succeeded: bool,
    // 実workerの操作診断は発行元が所有する。停止要求などの擬似終端はここで記録する。
    worker_diagnostic_owned: bool,
}

impl FrontendWorkerTerminalEvent {
    #[cfg(test)]
    pub(crate) fn new(
        frontend_id: FrontendRuntimeId,
        owner_generation: u64,
        worker_kind: FrontendWorkerKind,
        terminal_result: WorkerTerminalResult<()>,
        cleanup_succeeded: bool,
    ) -> Self {
        Self {
            frontend_id,
            owner_generation,
            worker_kind,
            terminal_result,
            cleanup_succeeded,
            worker_diagnostic_owned: false,
        }
    }

    fn from_worker_completion(terminal: &FrontendWorkerTerminal<'_>) -> Self {
        let ctx = terminal.context();
        let completion = terminal.completion();
        Self {
            frontend_id: ctx.frontend_id(),
            owner_generation: ctx.generation(),
            worker_kind: ctx.kind(),
            terminal_result: match &completion.result {
                Ok(()) if ctx.cancel_requested() => WorkerTerminalResult::StopRequested,
                Ok(()) => WorkerTerminalResult::Normal(()),
                Err(error) => WorkerTerminalResult::RuntimeFailure(error.clone()),
            },
            cleanup_succeeded: completion.cleanup_result.is_ok(),
            worker_diagnostic_owned: true,
        }
    }

    pub(crate) fn into_terminal_failure(
        self,
        runtime: &TunerServiceRuntime,
    ) -> Option<(WorkerFailureCategory, HalError)> {
        let failure = WorkerFailureClassifier::classify_terminal(
            self.terminal_result,
            "frontend worker panicked or could not be joined",
        )
        .into_failure();
        if !self.worker_diagnostic_owned {
            if let Some((category, error)) = failure.as_ref() {
                // 記録失敗は既存counterに残り、正本状態の受理とは区別する。
                let _diagnostic_result = record_frontend_worker_terminal_failure(
                    &runtime.frontend_worker_cleanup_diagnostic_sink(),
                    self.frontend_id,
                    self.worker_kind,
                    self.owner_generation,
                    *category,
                    error.clone(),
                );
            }
        }
        failure
    }

    pub(crate) const fn frontend_id(&self) -> FrontendRuntimeId {
        self.frontend_id
    }

    pub(crate) const fn owner_generation(&self) -> u64 {
        self.owner_generation
    }

    pub(crate) const fn worker_kind(&self) -> FrontendWorkerKind {
        self.worker_kind
    }

    pub(crate) fn completed_normally(&self) -> bool {
        self.cleanup_succeeded && matches!(self.terminal_result, WorkerTerminalResult::Normal(()))
    }

    #[cfg(test)]
    pub(crate) fn terminal_result(&self) -> &WorkerTerminalResult<()> {
        &self.terminal_result
    }

    pub(crate) fn from_stop_outcome(outcome: &FrontendWorkerStopOutcome) -> Option<Self> {
        match outcome {
            FrontendWorkerStopOutcome::NotRunning => None,
            FrontendWorkerStopOutcome::BackendSubmitFailed {
                frontend_id,
                kind,
                generation,
                failure,
            } => Some(Self {
                frontend_id: *frontend_id,
                owner_generation: *generation,
                worker_kind: *kind,
                terminal_result: match failure.cleanup_result() {
                    Ok(()) => WorkerTerminalResult::Normal(()),
                    Err(error) => WorkerTerminalResult::RuntimeFailure(error),
                },
                cleanup_succeeded: failure.rollback_succeeded,
                worker_diagnostic_owned: false,
            }),
            FrontendWorkerStopOutcome::StopRequestFailed {
                error:
                    HalError::WorkerCleanupFailed {
                        kind:
                            maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Superseded
                            | maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing
                            | maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined
                            | maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Completed,
                    },
                ..
            } => None,
            FrontendWorkerStopOutcome::StopRequestFailed {
                frontend_id,
                kind,
                generation,
                error,
                ..
            } => Some(Self {
                frontend_id: *frontend_id,
                owner_generation: *generation,
                worker_kind: *kind,
                terminal_result: WorkerTerminalResult::RuntimeFailure(error.clone()),
                cleanup_succeeded: false,
                worker_diagnostic_owned: false,
            }),
            FrontendWorkerStopOutcome::Completed {
                frontend_id,
                kind,
                generation,
                result,
                exit,
                cleanup_result,
                ..
            } => Some(Self {
                frontend_id: *frontend_id,
                owner_generation: *generation,
                worker_kind: *kind,
                terminal_result: match (exit, result) {
                    (WorkerExit::PanicOrJoinFailure, _) => WorkerTerminalResult::PanicOrJoinFailure,
                    (_, Err(error)) => WorkerTerminalResult::RuntimeFailure(error.clone()),
                    (WorkerExit::StopRequested(_), Ok(())) => WorkerTerminalResult::StopRequested,
                    (_, Ok(())) => WorkerTerminalResult::Normal(()),
                },
                cleanup_succeeded: cleanup_result.is_ok(),
                worker_diagnostic_owned: true,
            }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FrontendWorkerTerminalEventAcceptance {
    Accepted,
    DiscardedStale,
    AcceptedFixedPowerFailure(HalError),
}

/// frontend tune/scan orchestrationを所有する唯一のcall-local owner。
/// worker終端・通知の受付は内部worker/回収txnからのみ行う。
///
/// ```compile_fail
/// use maleicacid_tuner_hal2_service_runtime::FrontendWorkerTerminalEvent;
/// ```
/// ```compile_fail
/// let _ = maleicacid_tuner_hal2_service_runtime::FrontendTuneScanTxn::accept_worker_terminal;
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_service_runtime::FrontendOperationEvent;
/// ```
/// ```compile_fail
/// let _ = maleicacid_tuner_hal2_service_runtime::FrontendTuneScanTxn::accept_operation_event;
/// ```
/// ```
/// let _ = maleicacid_tuner_hal2_service_runtime::FrontendTuneScanTxn::begin_tune;
/// ```
pub struct FrontendTuneScanTxn;

#[derive(Debug)]
#[must_use = "frontend固定電源の準備値は完了またはrollbackで消費する必要があります"]
pub(crate) enum FrontendFixedPowerPreparation {
    NotRequired,
    Reserved(ReservedFixedPowerBegin),
    LockedScanContinuation,
}

#[must_use = "固定給電開始予約は発行元で精算する必要があります"]
pub(crate) struct ReservedFixedPowerBegin {
    runtime: SharedFrontendRuntime,
    reservation: FixedPowerBeginReservation,
}

impl std::fmt::Debug for ReservedFixedPowerBegin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReservedFixedPowerBegin")
            .field("reservation", &self.reservation)
            .finish_non_exhaustive()
    }
}

impl FrontendFixedPowerPreparation {
    fn reserved(runtime: &SharedFrontendRuntime, reservation: FixedPowerBeginReservation) -> Self {
        Self::Reserved(ReservedFixedPowerBegin {
            runtime: std::sync::Arc::clone(runtime),
            reservation,
        })
    }
}

enum FrontendFixedPowerAttempt {
    Ready(FrontendFixedPowerPreparation, std::time::Instant),
    Waiting {
        wait: FrontendReaperReleaseWait,
        deadline: std::time::Instant,
    },
    Contended,
}

enum FixedPowerRelease {
    Generation(u64),
    Pending(crate::registry::FixedPowerReleaseEvidence),
    BeginFailure {
        lease: FixedPowerLeaseIdentity,
        generation: u64,
    },
    Close,
}

// 解放工程を実行したかどうかと、公開操作の結果を一度だけ分類する。
#[must_use]
pub(crate) enum FixedPowerReleaseCompletion {
    NotAttempted(Result<(), HalError>),
    Attempted(Result<(), HalError>),
}

impl FixedPowerReleaseCompletion {
    pub(crate) fn diagnostic_result(&self) -> Option<&Result<(), HalError>> {
        match self {
            Self::NotAttempted(_) => None,
            Self::Attempted(result) => Some(result),
        }
    }

    pub(crate) fn into_result(self) -> Result<(), HalError> {
        match self {
            Self::NotAttempted(result) | Self::Attempted(result) => result,
        }
    }
}

#[derive(Clone, Copy)]
enum FixedPowerReleaseResultPolicy {
    RespectContinuation,
    AcceptedOperation,
    EndAcceptanceFailed,
}

/// 実際に継続を確定した呼出しだけが精算・解放へ進める非複製票。
#[must_use]
pub(crate) struct CommittedScanContinuation {
    runtime: SharedFrontendRuntime,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    lease: Option<FixedPowerLeaseIdentity>,
    inherited_release: bool,
}

/// 継続の確定に用いる状態lockと発行元を、別々に指定できない形で保持する。
pub(crate) struct LockedScanReplacement<'a> {
    runtime: &'a SharedFrontendRuntime,
    guard: std::sync::MutexGuard<'a, TunerServiceRuntime>,
}

impl<'a> LockedScanReplacement<'a> {
    pub(crate) fn lock(
        runtime: &'a SharedFrontendRuntime,
        context: &'static str,
    ) -> Result<Self, HalError> {
        Ok(Self {
            runtime,
            guard: TunerServiceRuntime::lock_shared(runtime.as_ref(), context)?,
        })
    }
}

impl std::ops::Deref for LockedScanReplacement<'_> {
    type Target = TunerServiceRuntime;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl std::ops::DerefMut for LockedScanReplacement<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

// 呼び出しは終端受理・継続確定・物理gate内の開始/解除に限定する。
fn update_fixed_power_release(
    runtime: &mut TunerServiceRuntime,
    id: FrontendRuntimeId,
    generation: u64,
    action: FixedPowerReleaseAction,
) -> Option<crate::registry::FixedPowerReleaseEvidence> {
    let lease = runtime.registry().fixed_power_lease_identity(id)?;
    runtime
        .registry_mut()
        .apply_fixed_power_release_update(FixedPowerReleaseUpdate {
            id,
            lease,
            generation,
            action,
        })
}

impl FixedPowerRelease {
    fn matches_generation(&self, generation: u64) -> bool {
        match self {
            Self::Generation(expected)
            | Self::BeginFailure {
                generation: expected,
                ..
            } => *expected == generation,
            Self::Pending(proof) => proof.generation == generation,
            Self::Close => true,
        }
    }
}

impl FrontendTuneScanTxn {
    pub fn begin_tune(
        runtime: SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        mut converted: FrontendSettingsRequest,
        notifier: FrontendTuneNotifier,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        converted.request = converted.request.normalized_for_non_blind_operation();
        Self::preflight_begin(&runtime, object_id, object_generation, &converted, None)?;
        let fixed_power = Self::ensure_frontend_fixed_power_for_object(
            &runtime,
            object_id,
            object_generation,
            None,
        )?;
        let result = start_frontend_backend_tune_worker(
            runtime,
            object_id,
            object_generation,
            converted.request,
            notifier,
            dispatch,
        );
        Self::finish_fixed_power_after_begin(fixed_power, result, None)
    }

    pub fn begin_scan(
        runtime: SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        mut converted: FrontendSettingsRequest,
        scan_mode: FrontendScanMode,
        notifier: FrontendScanNotifier,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        converted.request = converted.request.normalized_for_non_blind_operation();
        let candidates = Self::preflight_begin(
            &runtime,
            object_id,
            object_generation,
            &converted,
            Some(scan_mode),
        )?;
        start_frontend_backend_scan_session_worker(
            runtime,
            object_id,
            object_generation,
            (scan_mode, converted.request),
            candidates,
            notifier,
            dispatch,
        )
    }

    pub fn stop_tune(
        runtime: SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        reason: FrontendWorkerCancelReason,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        stop_frontend_tune_object(
            std::sync::Arc::clone(&runtime),
            object_id,
            object_generation,
            reason,
            dispatch,
        )
    }

    pub fn stop_scan(
        runtime: SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        reason: FrontendWorkerCancelReason,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        stop_frontend_scan_object(
            std::sync::Arc::clone(&runtime),
            object_id,
            object_generation,
            reason,
            dispatch,
        )
    }

    pub(crate) fn accept_operation_event(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        operation_generation: u64,
        event: FrontendOperationEvent,
    ) -> Result<FrontendOperationEventAcceptance, HalError> {
        if let FrontendOperationEvent::StreamIdList { stream_ids } = event {
            let mut guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "TMCC stream ID受付中にservice runtimeのロックが汚染されました",
            )?;
            if guard.query().frontend_runtime_generation(frontend_id)? != operation_generation {
                return Ok(FrontendOperationEventAcceptance::DiscardedStale);
            }
            guard.frontend_txn().record_frontend_stream_id_list(
                frontend_id,
                operation_generation,
                stream_ids,
            )?;
            return Ok(FrontendOperationEventAcceptance::Accepted);
        }

        let is_current = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "frontend操作event検証中にservice runtimeのロックが汚染されました",
        )?
        .query()
        .frontend_runtime_generation(frontend_id)?
            == operation_generation;
        if !is_current {
            return Ok(FrontendOperationEventAcceptance::DiscardedStale);
        }
        let delivery = match event {
            FrontendOperationEvent::Tune {
                notifier,
                notification,
            } => notifier(frontend_id.0, operation_generation, notification),
            FrontendOperationEvent::Scan {
                notifier,
                notification,
            } => notifier(frontend_id.0, operation_generation, notification),
            FrontendOperationEvent::StreamIdList { .. } => {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "TMCC stream-ID event escaped its canonical state-commit path",
                ));
            }
        };
        let acceptance = if delivery.is_ok() {
            FrontendOperationEventAcceptance::Accepted
        } else {
            // AIDL notifierは分類済みpost-commit callback failureを
            // WorkerFailureClassifier -> PostCommitCallbackFailureTxn経由で既にcommitしている。
            // commit済みtune/scan operationを維持し、delivery outcomeを黙って破棄せず明示する。
            FrontendOperationEventAcceptance::AcceptedCallbackFailure
        };
        // 通常走査のEND後も、固定給電解放は物理回収済みの実worker終端で行う。
        // OFF失敗を操作本体の失敗へ混ぜず、専用診断と公開結果に接続する。
        Ok(acceptance)
    }

    #[cfg(test)]
    pub(crate) fn accept_worker_terminal(
        runtime: &SharedFrontendRuntime,
        event: FrontendWorkerTerminalEvent,
    ) -> Result<FrontendWorkerTerminalEventAcceptance, HalError> {
        // 実workerを生成しない既存の操作状態fixture専用。製品の終端受付からは到達しない。
        let frontend_id = event.frontend_id();
        let (acceptance, pending_release, sink) = {
            let mut guard = TunerServiceRuntime::lock_shared(runtime.as_ref(), "test terminal")?;
            let (acceptance, pending_release) =
                Self::accept_worker_terminal_locked(&mut guard, event)?;
            (
                acceptance,
                pending_release,
                guard.frontend_worker_cleanup_diagnostic_sink(),
            )
        };
        Ok(Self::finish_worker_terminal_power_release(
            runtime,
            frontend_id,
            acceptance,
            pending_release,
            &sink,
        ))
    }

    pub(crate) fn accept_worker_terminal_from_worker(
        runtime: &SharedFrontendRuntime,
        terminal: &mut FrontendWorkerTerminal<'_>,
    ) -> Result<FrontendWorkerTerminalEventAcceptance, HalError> {
        let frontend_id = terminal.context().frontend_id();
        let cleanup_succeeded = terminal.completion().cleanup_result.is_ok();
        let (acceptance, pending_release, sink) = {
            let mut guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "frontendワーカー終端受付中にservice runtimeのロックが汚染されました",
            )?;
            // 旧slot/他serviceの同値IDからは、現行Frontend状態も給電証跡も更新しない。
            // detached slotは既存stop/close/reaperが回収票によって終端を受理する。
            if !guard
                .frontend_txn()
                .owns_frontend_worker_context(terminal.context())
            {
                return Ok(FrontendWorkerTerminalEventAcceptance::DiscardedStale);
            }
            let event = FrontendWorkerTerminalEvent::from_worker_completion(terminal);
            let accepted = Self::accept_worker_terminal_locked(&mut guard, event)?;
            if cleanup_succeeded && accepted.0 == FrontendWorkerTerminalEventAcceptance::Accepted {
                terminal.accept_physical_cleanup();
            }
            (
                accepted.0,
                accepted.1,
                guard.frontend_worker_cleanup_diagnostic_sink(),
            )
        };
        Ok(Self::finish_worker_terminal_power_release(
            runtime,
            frontend_id,
            acceptance,
            pending_release,
            &sink,
        ))
    }

    fn accept_worker_terminal_locked(
        guard: &mut TunerServiceRuntime,
        event: FrontendWorkerTerminalEvent,
    ) -> Result<
        (
            FrontendWorkerTerminalEventAcceptance,
            Option<crate::registry::FixedPowerReleaseEvidence>,
        ),
        HalError,
    > {
        let frontend_id = event.frontend_id();
        let generation = event.owner_generation();
        let cleanup_succeeded = event.cleanup_succeeded;
        let acceptance = FrontendWorkerTerminationUseCase::accept_worker_terminal(guard, event)?;
        let pending_release =
            if cleanup_succeeded && acceptance == FrontendWorkerTerminalEventAcceptance::Accepted {
                update_fixed_power_release(
                    guard,
                    frontend_id,
                    generation,
                    FixedPowerReleaseAction::Terminal,
                )
            } else {
                None
            };
        Ok((acceptance, pending_release))
    }

    fn finish_worker_terminal_power_release(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        acceptance: FrontendWorkerTerminalEventAcceptance,
        pending_release: Option<crate::registry::FixedPowerReleaseEvidence>,
        sink: &SharedFrontendWorkerCleanupDiagnostics,
    ) -> FrontendWorkerTerminalEventAcceptance {
        if let Some(proof) = pending_release {
            if let Err(error) = Self::release_pending_evidence(
                runtime,
                frontend_id,
                proof,
                sink,
                FixedPowerReleaseResultPolicy::RespectContinuation,
            ) {
                return FrontendWorkerTerminalEventAcceptance::AcceptedFixedPowerFailure(error);
            }
        }
        acceptance
    }

    fn rollback_new_fixed_power_lease(
        runtime: &mut TunerServiceRuntime,
        acquisition: FixedPowerLeaseRetention,
        primary: HalError,
    ) -> HalError {
        let FixedPowerLeaseRetention::New(acquisition) = acquisition else {
            return primary;
        };
        match runtime
            .registry_mut()
            .rollback_frontend_fixed_power_acquisition(acquisition)
        {
            Ok(()) => primary,
            // 発行元のserviceと同じ物理gateを保持しており、レール競合は発生しない。
            // 取消拒否は取得票の不変条件違反であり、別serviceへの再試行は不要。
            Err((cleanup, _acquisition)) => compose_primary_cleanup_failure(
                "fixed LNB power preparation and rail lease rollback both failed",
                primary,
                cleanup,
            ),
        }
    }

    fn fixed_power_is_confirmed(runtime: &TunerServiceRuntime, lnb_id: LnbRuntimeId) -> bool {
        runtime.registry().lnb_committed_rail_voltage(lnb_id)
            == Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V)
            && runtime.registry().lnb_runtime(lnb_id).is_some_and(|lnb| {
                lnb.state() == maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open
                    && lnb.registry_state().voltage
                        == maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V
            })
    }

    // 開始・再入を確定する状態lock内でだけ、準備後に失われた給電を拒否する。
    // 開始予約が残る間はlease寿命を変更できない。未確定時の再適用は開始処理では行わない。
    pub(crate) fn validate_fixed_power_before_begin(
        runtime: &TunerServiceRuntime,
        entry: &crate::registry::FrontendRegistryEntry,
    ) -> Result<(), HalError> {
        if entry.satellite_power_topology != SatellitePowerTopology::InternalFixed15V {
            return Ok(());
        }
        let registry = runtime.registry();
        if registry.lnb_for_frontend(entry.id).is_some_and(|lnb| {
            registry.frontend_fixed_power_lnb(entry.id) == Some(lnb.id)
                && registry.fixed_power_begin_pending(entry.id)
                && Self::fixed_power_is_confirmed(runtime, lnb.id)
        }) {
            Ok(())
        } else {
            Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "frontend fixed-power preparation is no longer confirmed",
            ))
        }
    }

    pub(crate) fn ensure_frontend_fixed_power_for_object(
        runtime: &SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        scan_request: Option<&FrontendScanRequest>,
    ) -> Result<FrontendFixedPowerPreparation, HalError> {
        let (frontend_id, lnb_id, authority) = {
            let guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "固定給電の事前確認中にservice runtimeのロックが汚染されました",
            )?;
            let frontend = guard
                .query()
                .frontend_entry_for_aidl_object(object_id, object_generation)?;
            let frontend_id = frontend.id;
            if frontend.satellite_power_topology != SatellitePowerTopology::InternalFixed15V {
                return Ok(FrontendFixedPowerPreparation::NotRequired);
            }
            let lnb_id = guard
                .registry()
                .lnb_for_frontend(frontend_id)
                .map(|entry| entry.id)
                .ok_or(HalError::Unsupported(
                    "internal fixed-15V frontend has no registered LNB rail",
                ))?;
            let authority = guard
                .registry()
                .lnb_physical_io_authority(lnb_id)
                .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
            (frontend_id, lnb_id, authority)
        };

        let attempt = |permit: crate::registry::LnbPhysicalIoPermit<'_>,
                       retry: bool,
                       deadline: Option<std::time::Instant>| {
            let (prepared, newly_retained, admitted_at) = {
                let mut guard = if retry {
                    let Some(guard) = TunerServiceRuntime::try_lock_shared(
                        runtime.as_ref(),
                        "固定給電の準備中にservice runtimeのロックが汚染されました",
                    )?
                    else {
                        return Ok(FrontendFixedPowerAttempt::Contended);
                    };
                    guard
                } else {
                    TunerServiceRuntime::lock_shared(
                        runtime.as_ref(),
                        "固定給電の準備中にservice runtimeのロックが汚染されました",
                    )?
                };
                let current = guard
                    .query()
                    .frontend_entry_for_aidl_object(object_id, object_generation)?;
                if current.id != frontend_id
                    || current.satellite_power_topology != SatellitePowerTopology::InternalFixed15V
                {
                    return Err(HalError::invalid_state(
                        maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                        "frontend fixed-power topology changed before rail preparation",
                    ));
                }
                // 初回のRunning判定後に旧workerがLOCKEDへ進む場合がある。
                // 物理gateとservice lockの両方を保持して再確認してからleaseを取得する。
                if let Some(request) = scan_request {
                    if guard
                        .query()
                        .frontend_runtime(frontend_id)?
                        .is_locked_scan_continuation(request)
                    {
                        let admitted_at = std::time::Instant::now();
                        if deadline.is_some_and(|deadline| admitted_at > deadline) {
                            return Ok(FrontendFixedPowerAttempt::Contended);
                        }
                        return Ok(FrontendFixedPowerAttempt::Ready(
                            FrontendFixedPowerPreparation::LockedScanContinuation,
                            admitted_at,
                        ));
                    }
                }
                // 旧workerの回収待機に先行して新規leaseを取得すると、begin失敗時の
                // 解放が旧workerの回収義務に阻まれる。既存leaseはその回収元で処理する。
                if retry
                    || guard
                        .registry()
                        .frontend_fixed_power_lnb(frontend_id)
                        .is_none()
                {
                    if let Some(reaper) = guard.frontend_worker_reaper_handle() {
                        if retry {
                            match reaper.try_has_pending_frontend(frontend_id)? {
                                None => return Ok(FrontendFixedPowerAttempt::Contended),
                                Some(true) => return Err(HalError::cleanup_failed(
                                    "frontend worker reaperの受付",
                                    "runtime再取得中に新しいfrontend reaper ownershipが開始されました",
                                )),
                                Some(false) => {}
                            }
                        } else if let Some((wait, deadline)) = reaper.begin_release_wait(
                            frontend_id,
                            guard.capability_snapshot().worker_reaper_deadline_ms,
                        )? {
                            return Ok(FrontendFixedPowerAttempt::Waiting { wait, deadline });
                        }
                    } else if retry {
                        return Err(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "frontend worker reaper is missing",
                        ));
                    }
                }
                if guard
                    .registry()
                    .lnb_for_frontend(frontend_id)
                    .map(|lnb| lnb.id)
                    != Some(lnb_id)
                    || !guard
                        .registry()
                        .lnb_physical_io_authority(lnb_id)
                        .is_some_and(|current| current.matches_permit(&permit))
                {
                    return Err(HalError::invalid_state(
                        maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                        "frontend fixed-power rail changed before lease acquisition",
                    ));
                }
                let admitted_at = std::time::Instant::now();
                if deadline.is_some_and(|deadline| admitted_at > deadline) {
                    return Ok(FrontendFixedPowerAttempt::Contended);
                }
                let newly_retained = guard
                    .registry_mut()
                    .retain_frontend_fixed_power_lease(frontend_id, lnb_id)?;
                // 別IDのI/Oはこのendpointの過去の確定値を変更しない。
                // 共有レールではローカルの15Vだけから再適用不要とは証明できない。
                // 継続中の自frontend leaseは他IDからの電圧変更を排除している。
                // 新規leaseだけは共有レール上の過去の個別状態を再利用しない。
                // 物理状態が既知のdrop隔離は、未確定の電圧適用とは区別する。
                let already_applied = (!newly_retained.is_new()
                    || !guard.registry().lnb_rail_is_shared(lnb_id))
                    && Self::fixed_power_is_confirmed(&guard, lnb_id);
                if already_applied {
                    let reservation = guard
                        .registry_mut()
                        .reserve_fixed_power_begin(frontend_id)?;
                    return Ok(FrontendFixedPowerAttempt::Ready(
                        FrontendFixedPowerPreparation::reserved(runtime, reservation),
                        admitted_at,
                    ));
                }
                if guard.registry().lnb_runtime(lnb_id).is_some_and(|lnb| {
                    lnb.state() == maleicacid_tuner_hal2_lnb::LnbRuntimeState::Closed
                }) {
                    let reopened = match &newly_retained {
                        FixedPowerLeaseRetention::New(acquisition) => guard
                            .registry_mut()
                            .reopen_for_fixed_power_acquisition(acquisition),
                        FixedPowerLeaseRetention::Existing => guard
                            .registry_mut()
                            .reopen_lnb(lnb_id)
                            .map_err(crate::boot::lnb_txn::map_lnb_failure),
                    };
                    if let Err(error) = reopened {
                        return Err(Self::rollback_new_fixed_power_lease(
                            &mut guard,
                            newly_retained,
                            error,
                        ));
                    }
                }
                let prepared = match guard.lnb_control_txn().prepare_internal_fixed_15v(lnb_id) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        return Err(Self::rollback_new_fixed_power_lease(
                            &mut guard,
                            newly_retained,
                            error,
                        ));
                    }
                };
                (prepared, newly_retained, admitted_at)
            };

            let completed = prepared.execute(&permit);
            let backend_result = completed.backend_result();
            let mut guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "固定給電の完了処理中にservice runtimeのロックが汚染されました",
            )?;
            let finish_result = guard
                .lnb_control_txn()
                .finish(completed)
                .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure);
            match finish_result {
                Ok(()) => {
                    let reservation = guard
                        .registry_mut()
                        .reserve_fixed_power_begin(frontend_id)?;
                    Ok(FrontendFixedPowerAttempt::Ready(
                        FrontendFixedPowerPreparation::reserved(runtime, reservation),
                        admitted_at,
                    ))
                }
                Err(error)
                    if matches!(
                        backend_result,
                        maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Rejected(_)
                    ) =>
                {
                    Err(Self::rollback_new_fixed_power_lease(
                        &mut guard,
                        newly_retained,
                        error,
                    ))
                }
                Err(error) => Err(error),
            }
        };
        let (wait, deadline) = match authority.execute(|permit| attempt(permit, false, None))? {
            FrontendFixedPowerAttempt::Ready(preparation, _) => return Ok(preparation),
            FrontendFixedPowerAttempt::Waiting { wait, deadline } => (wait, deadline),
            FrontendFixedPowerAttempt::Contended => {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "固定給電の初回照会は再検証ではありません",
                ))
            }
        };
        // 回収には物理gateとservice lockが必要となる。初回観測票を両方のロック外へ引き継ぐ。
        wait.wait(deadline)?;
        #[cfg(test)]
        if let Some(hook) = FIXED_POWER_BEFORE_REVALIDATION.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
        // 期限内の回収完了後は、即時取得できるgate・runtime・予約状態を検証して開始できる。
        // 競合した場合だけ既存期限内に再照会し、取得が遅れた場合はlease取得前に拒否する。
        let mut preparation = None;
        let mut retry = |bounded: bool| match authority
            .try_execute(|permit| attempt(permit, true, bounded.then_some(deadline)))?
        {
            Some(FrontendFixedPowerAttempt::Ready(ready, admitted_at)) => {
                preparation = Some(ready);
                Ok(crate::WorkerReaperRelease::Released(Some(admitted_at)))
            }
            None | Some(FrontendFixedPowerAttempt::Contended) => {
                Ok(crate::WorkerReaperRelease::Contended)
            }
            Some(FrontendFixedPowerAttempt::Waiting { .. }) => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "固定給電の再検証は新しい回収待機を発行しません",
            )),
        };
        if !matches!(retry(false)?, crate::WorkerReaperRelease::Released(_))
            && !crate::WorkerRuntime::wait_for_reaper_release(deadline, || retry(true))?
        {
            return Err(HalError::cleanup_failed(
                "frontend worker reaperの受付",
                "固定給電の回収予約を期限内に再検証できませんでした",
            ));
        }
        preparation.ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "固定給電の再検証で準備票がありません",
            )
        })
    }

    pub(crate) fn release_frontend_fixed_power_after_operation(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
    ) -> FixedPowerReleaseCompletion {
        Self::release_fixed_power(runtime, frontend_id, FixedPowerRelease::Close)
    }

    pub(crate) fn release_frontend_fixed_power_for_generation(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> FixedPowerReleaseCompletion {
        Self::release_fixed_power(
            runtime,
            frontend_id,
            FixedPowerRelease::Generation(generation),
        )
    }

    pub(crate) fn release_cancelled_replacement_fixed_power(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        sink: &crate::frontend_worker_txn::SharedFrontendWorkerCleanupDiagnostics,
    ) -> Result<(), HalError> {
        let result = Self::release_fixed_power(
            runtime,
            frontend_id,
            FixedPowerRelease::Generation(generation),
        );
        // 予約精算側へ移譲した場合は実際の解放結果をそちらで記録する。
        if let Some(outcome) = result.diagnostic_result() {
            record_deferred_fixed_power_release(sink, frontend_id, generation, outcome.clone());
        }
        result.into_result()
    }

    pub(crate) fn complete_locked_scan_continuation(
        locked: &mut LockedScanReplacement<'_>,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<CommittedScanContinuation, HalError> {
        // 旧workerの正常回収と置換fenceの照合を完了したscan継続だけがここへ進む。
        let origin = std::sync::Arc::clone(locked.runtime);
        let runtime = &mut **locked;
        let previous_generation = runtime
            .query()
            .frontend_runtime(frontend_id)?
            .active_scan_session()
            .map(|session| session.generation());
        runtime
            .frontend_txn()
            .complete_locked_frontend_scan_continuation_after_fence(
                frontend_id,
                generation,
                scan_request,
                candidates,
            )?;
        let inherited_release = previous_generation.is_some_and(|previous_generation| {
            update_fixed_power_release(
                runtime,
                frontend_id,
                generation,
                FixedPowerReleaseAction::AdvanceContinuation {
                    previous_generation,
                },
            )
            .is_some_and(|proof| !proof.attempted)
        });
        Ok(CommittedScanContinuation {
            runtime: origin,
            frontend_id,
            generation,
            lease: runtime.registry().fixed_power_lease_identity(frontend_id),
            inherited_release,
        })
    }

    fn release_pending_frontend_fixed_power(
        continuation: CommittedScanContinuation,
        preserve_end_failure: bool,
    ) -> Result<(), HalError> {
        if !continuation.inherited_release {
            return Ok(());
        }
        let runtime = &continuation.runtime;
        let frontend_id = continuation.frontend_id;
        let guard =
            TunerServiceRuntime::lock_shared(runtime.as_ref(), "pending fixed-power release")?;
        let proof = guard
            .registry()
            .fixed_power_release_evidence(frontend_id)
            .filter(|proof| {
                proof.generation == continuation.generation
                    && !proof.attempted
                    && continuation.lease.as_ref() == Some(&proof.lease)
            });
        let Some(proof) = proof else {
            return Ok(());
        };
        let sink = guard.frontend_worker_cleanup_diagnostic_sink();
        drop(guard);
        Self::release_pending_evidence(
            runtime,
            frontend_id,
            proof,
            &sink,
            if preserve_end_failure {
                FixedPowerReleaseResultPolicy::EndAcceptanceFailed
            } else {
                FixedPowerReleaseResultPolicy::AcceptedOperation
            },
        )
    }

    fn release_pending_evidence(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        proof: crate::registry::FixedPowerReleaseEvidence,
        sink: &SharedFrontendWorkerCleanupDiagnostics,
        policy: FixedPowerReleaseResultPolicy,
    ) -> Result<(), HalError> {
        let generation = proof.generation;
        let diagnose_only = match policy {
            FixedPowerReleaseResultPolicy::RespectContinuation => proof.continuation,
            FixedPowerReleaseResultPolicy::AcceptedOperation => true,
            FixedPowerReleaseResultPolicy::EndAcceptanceFailed => false,
        };
        let result =
            Self::release_fixed_power(runtime, frontend_id, FixedPowerRelease::Pending(proof));
        // 精算が実際に解放した結果だけを記録し、保留や対象消失を成功として記録しない。
        if let Some(outcome) = result.diagnostic_result() {
            record_deferred_fixed_power_release(sink, frontend_id, generation, outcome.clone());
        }
        match result.into_result() {
            Err(_) if diagnose_only => Ok(()),
            result => result,
        }
    }

    fn release_fixed_power(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        release: FixedPowerRelease,
    ) -> FixedPowerReleaseCompletion {
        // 照合や解放処理そのものの失敗は診断に残す。未完義務による延期だけを分離する。
        Self::release_fixed_power_completion(runtime, frontend_id, release)
            .unwrap_or_else(|error| FixedPowerReleaseCompletion::Attempted(Err(error)))
    }

    fn release_fixed_power_completion(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
        release: FixedPowerRelease,
    ) -> Result<FixedPowerReleaseCompletion, HalError> {
        let (lnb_id, authority, lease_identity) = {
            let guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "固定給電解放の事前確認中にservice runtimeのロックが汚染されました",
            )?;
            let Some(lnb_id) = guard.registry().frontend_fixed_power_lnb(frontend_id) else {
                return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
            };
            let authority = guard
                .registry()
                .lnb_physical_io_authority(lnb_id)
                .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
            let Some(lease_identity) = guard.registry().fixed_power_lease_identity(frontend_id)
            else {
                return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
            };
            (lnb_id, authority, lease_identity)
        };

        authority.execute(|permit| {
            let prepared = {
                let mut guard = TunerServiceRuntime::lock_shared(
                    runtime.as_ref(),
                    "固定給電解放中にservice runtimeのロックが汚染されました",
                )?;
                if guard.registry().frontend_fixed_power_lnb(frontend_id) != Some(lnb_id)
                    || guard
                        .registry()
                        .fixed_power_lease_identity(frontend_id)
                        .as_ref()
                        != Some(&lease_identity)
                {
                    return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                }
                let generation = {
                    let Some(frontend) = guard.registry().frontend_runtime(frontend_id) else {
                        return Err(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "fixed-power lease lost its frontend",
                        ));
                    };
                    let generation = frontend.generation();
                    if !matches!(
                        frontend.state(),
                        FrontendRuntimeState::Idle
                            | FrontendRuntimeState::Closing
                            | FrontendRuntimeState::Failed
                    ) || !release.matches_generation(generation)
                    {
                        return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                    }
                    generation
                };
                // 取得寿命と現世代を同じgate内で照合する。精算後に別の継続が証跡を移譲・消費した場合は何もしない。
                match &release {
                    FixedPowerRelease::Pending(proof) => {
                        if proof.attempted
                            || guard
                                .registry()
                                .fixed_power_release_evidence(frontend_id)
                                .as_ref()
                                != Some(proof)
                        {
                            return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                        }
                    }
                    FixedPowerRelease::Generation(_) => {
                        if guard
                            .registry()
                            .fixed_power_release_evidence(frontend_id)
                            .is_some_and(|proof| proof.generation == generation && proof.attempted)
                        {
                            return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                        }
                    }
                    FixedPowerRelease::BeginFailure { lease, .. } => {
                        if lease != &lease_identity
                            || guard
                                .registry()
                                .fixed_power_release_evidence(frontend_id)
                                .is_some_and(|proof| proof.generation == generation)
                        {
                            return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                        }
                    }
                    FixedPowerRelease::Close => {}
                }
                let proven_generation = match &release {
                    FixedPowerRelease::Generation(proven) => Some(*proven),
                    FixedPowerRelease::Pending(proof) => Some(proof.generation),
                    FixedPowerRelease::BeginFailure { .. } | FixedPowerRelease::Close => None,
                };
                if guard.has_frontend_cleanup_obligations(frontend_id, proven_generation) {
                    return match release {
                        FixedPowerRelease::Close => Ok(FixedPowerReleaseCompletion::NotAttempted(
                            Err(HalError::cleanup_failed(
                                "fixed LNB power close",
                                "frontend cleanup obligations remain",
                            )),
                        )),
                        _ => Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(()))),
                    };
                }
                if guard.registry().fixed_power_begin_pending(frontend_id) {
                    if !matches!(release, FixedPowerRelease::Pending(_)) {
                        update_fixed_power_release(
                            &mut guard,
                            frontend_id,
                            generation,
                            FixedPowerReleaseAction::DeferRecovery,
                        );
                    }
                    return match release {
                        FixedPowerRelease::Close => Ok(FixedPowerReleaseCompletion::NotAttempted(
                            Err(HalError::cleanup_failed(
                                "fixed LNB power close",
                                "frontend begin preparation has not completed",
                            )),
                        )),
                        _ => Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(()))),
                    };
                }
                let action = match release {
                    FixedPowerRelease::Pending(proof) => FixedPowerReleaseAction::Claim(proof),
                    _ => FixedPowerReleaseAction::AttemptRecovery,
                };
                if update_fixed_power_release(&mut guard, frontend_id, generation, action).is_none()
                {
                    return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())));
                }
                match guard
                    .registry_mut()
                    .release_frontend_fixed_power_lease(frontend_id)?
                {
                    FixedPowerLeaseRelease::Released => {
                        return Ok(FixedPowerReleaseCompletion::Attempted(Ok(())))
                    }
                    FixedPowerLeaseRelease::Absent => {
                        return Ok(FixedPowerReleaseCompletion::NotAttempted(Ok(())))
                    }
                    FixedPowerLeaseRelease::RequiresOff(released_lnb_id)
                        if released_lnb_id == lnb_id => {}
                    FixedPowerLeaseRelease::RequiresOff(_) => {
                        return Err(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "fixed-power release changed physical LNB identity",
                        ))
                    }
                }
                guard
                    .lnb_control_txn()
                    .prepare_internal_fixed_off(lnb_id, frontend_id)?
            };

            let completed = prepared.execute(&permit);
            TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "固定給電解放の完了処理中にservice runtimeのロックが汚染されました",
            )?
            .lnb_control_txn()
            .finish(completed)
            .map(|_| FixedPowerReleaseCompletion::Attempted(Ok(())))
            .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
        })
    }

    fn preflight_begin(
        runtime: &SharedFrontendRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        converted: &FrontendSettingsRequest,
        scan_mode: Option<FrontendScanMode>,
    ) -> Result<Vec<FrontendTuneRequest>, HalError> {
        let guard = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "frontend開始の事前確認中にservice runtimeのロックが汚染されました",
        )?;
        let entry = guard
            .query()
            .frontend_entry_for_aidl_object(object_id, object_generation)?;
        guard.validate_frontend_begin_request_for_entry(
            entry,
            &converted.request,
            &converted.requested_settings,
            scan_mode,
        )?;
        match scan_mode {
            Some(mode) => guard.scan_candidates_for_frontend_entry(entry, &converted.request, mode),
            None => Ok(Vec::new()),
        }
    }

    pub(crate) fn finish_fixed_power_after_begin(
        preparation: FrontendFixedPowerPreparation,
        result: Result<(), HalError>,
        mut committed_continuation: Option<CommittedScanContinuation>,
    ) -> Result<(), HalError> {
        let cleanup = (|| {
            let FrontendFixedPowerPreparation::Reserved(ReservedFixedPowerBegin {
                runtime,
                reservation,
            }) = preparation
            else {
                // 予約を持たない継続票はその発行元で別に解放する。
                return Ok(());
            };
            // 呼出元から別runtimeを受け取らず、予約を発行したserviceを精算する。
            let runtime = &runtime;
            let frontend_id = reservation.frontend_id();
            let mut guard =
                TunerServiceRuntime::lock_shared(runtime.as_ref(), "finish fixed-power begin")?;
            // 予約が残る間はleaseが解放されず、予約票は一度だけ消費される。
            // 発行元での拒否は不変条件違反であり、別serviceへの再試行は不要。
            let last = guard
                .registry_mut()
                .settle_fixed_power_begin(reservation)
                .map_err(|(error, _reservation)| error)?;
            let matched = committed_continuation.as_ref().is_some_and(|commit| {
                std::sync::Arc::ptr_eq(&commit.runtime, runtime)
                    && commit.frontend_id == frontend_id
                    && commit.lease == guard.registry().fixed_power_lease_identity(frontend_id)
            });
            // 別の予約を精算する場合、その結果を継続元のEND失敗として扱わない。
            let begin_failed = result.is_err() && (matched || committed_continuation.is_none());
            let committed_continuation_generation = if matched {
                committed_continuation
                    .take()
                    .map(|commit| commit.generation)
            } else {
                None
            };
            let current_generation = guard.query().frontend_runtime_generation(frontend_id)?;
            let evidence = guard
                .registry()
                .fixed_power_release_evidence(frontend_id)
                .filter(|proof| proof.generation == current_generation);
            let lease = guard.registry().fixed_power_lease_identity(frontend_id);
            let diagnostic_sink = guard.frontend_worker_cleanup_diagnostic_sink();
            drop(guard);
            #[cfg(test)]
            if let Some((ready, proceed)) =
                FIXED_POWER_AFTER_BEGIN_SETTLEMENT.with(|barrier| barrier.borrow_mut().take())
            {
                ready.send(()).unwrap();
                proceed
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap();
            }
            if !last {
                return Ok(());
            }
            if let Some(proof) = evidence {
                if !proof.attempted {
                    let policy = if begin_failed
                        && committed_continuation_generation == Some(proof.generation)
                    {
                        FixedPowerReleaseResultPolicy::EndAcceptanceFailed
                    } else if result.is_ok() {
                        // 受理済みの通常開始も継続と同じく、終端OFF失敗で同期結果を変更しない。
                        FixedPowerReleaseResultPolicy::AcceptedOperation
                    } else {
                        FixedPowerReleaseResultPolicy::RespectContinuation
                    };
                    return Self::release_pending_evidence(
                        runtime,
                        frontend_id,
                        proof,
                        &diagnostic_sink,
                        policy,
                    );
                }
                return Ok(());
            }
            if begin_failed && committed_continuation_generation.is_none() {
                if let Some(lease) = lease {
                    let released = Self::release_fixed_power(
                        runtime,
                        frontend_id,
                        FixedPowerRelease::BeginFailure {
                            lease,
                            generation: current_generation,
                        },
                    );
                    if let Some(outcome) = released.diagnostic_result() {
                        record_deferred_fixed_power_release(
                            &diagnostic_sink,
                            frontend_id,
                            current_generation,
                            outcome.clone(),
                        );
                    }
                    return released.into_result();
                }
            }
            Ok(())
        })();
        // 組み合わせが異なるときも、継続票は失わず元のruntime/Frontendへ戻す。
        // 一方の状態lockを解放した後に他方へ進み、二つのservice lockを同時取得しない。
        let cleanup = if let Some(continuation) = committed_continuation {
            let continuation_cleanup =
                Self::release_pending_frontend_fixed_power(continuation, result.is_err());
            match cleanup {
                Ok(()) => continuation_cleanup,
                Err(primary) => fail_after_cleanup(
                    "fixed-power begin settlement and scan continuation cleanup failed",
                    primary,
                    continuation_cleanup,
                ),
            }
        } else {
            cleanup
        };
        match result {
            Ok(()) => cleanup,
            Err(primary) => fail_after_cleanup(
                "frontend begin failed and fixed LNB power rollback failed",
                primary,
                cleanup,
            ),
        }
    }
}

pub fn set_frontend_lnb_object_use_case(
    runtime: SharedFrontendRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    lnb_id: i32,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let lnb_id = LnbRuntimeId(lnb_id);
    let (frontend_id, authority) = {
        let guard = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "frontend LNB I/O権限解決中にservice runtimeのロックが汚染されました",
        )?;
        let frontend_entry = guard
            .query()
            .frontend_entry_for_aidl_object(object_id, object_generation)?;
        let frontend_id = frontend_entry.id;
        let exported_lnb_id = guard
            .registry()
            .lnb_for_frontend(frontend_id)
            .ok_or(HalError::Unsupported("frontend has no exported LNB"))?
            .id;
        if exported_lnb_id != lnb_id {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "LNB does not belong to this frontend",
            ));
        }
        let authority = guard
            .registry()
            .lnb_physical_io_authority(lnb_id)
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        (frontend_id, authority)
    };
    authority.execute(|_permit| {
        let mut guard = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "frontend LNB割当中にservice runtimeのロックが汚染されました",
        )?;
        let current_id = dispatch.consume_for_frontend(&guard, object_id, object_generation)?;
        if current_id != frontend_id {
            return Err(HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "frontend object changed runtime id before LNB assignment",
            ));
        }
        crate::registry::FrontendLnbRelationTxn::commit(&mut guard, frontend_id, lnb_id)
    })
}

impl TunerServiceRuntime {
    pub(crate) fn validate_frontend_callback_registration_for_object(
        &mut self,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        dispatch.consume_for_object(
            self,
            object_id,
            object_generation,
            AidlObjectKind::Frontend,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod terminal_tests {
    use super::*;
    use crate::registry::{
        FrontendCapabilitySnapshot, FrontendRegistryEntry, FrontendRuntimeId,
        FrontendScalarCapability,
    };
    use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendSystem};
    use maleicacid_tuner_hal2_control_core::{WorkerFailureDomain, WorkerStopReason};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn runtime_with_frontend_generation(generation: u64) -> TunerServiceRuntime {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .registry_mut_for_test()
            .register_frontend(FrontendRegistryEntry {
                id: FrontendRuntimeId(1),
                backend: FrontendBackendKind::LinuxDvb,
                system: FrontendSystem::IsdbT,
                device_path: "/dev/dvb/adapter0/frontend0".into(),
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 767_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 1,
                    isdbt_segment: None,
                },
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
            })
            .unwrap();
        crate::tests::commit_frontend_worker_fixture(
            &mut runtime,
            1,
            generation,
            FrontendWorkerKind::Tune,
            crate::tests::isdbt_request(473_142_857),
        )
        .unwrap();
        runtime
    }

    #[test]
    fn stale_operation_event_does_not_change_current_state_or_invoke_callback() {
        let runtime = runtime_with_frontend_generation(7);
        let before = runtime.query().frontend_runtime_snapshot(1).unwrap();
        let shared = Arc::new(std::sync::Mutex::new(runtime));
        let delivered = Arc::new(AtomicBool::new(false));
        let delivered_for_notifier = Arc::clone(&delivered);
        let notifier: FrontendTuneNotifier = Arc::new(move |_, _, _| {
            delivered_for_notifier.store(true, Ordering::SeqCst);
            Ok(())
        });

        let acceptance = FrontendTuneScanTxn::accept_operation_event(
            &shared,
            FrontendRuntimeId(1),
            6,
            FrontendOperationEvent::Tune {
                notifier,
                notification: FrontendTuneNotification::Locked,
            },
        )
        .unwrap();

        assert_eq!(acceptance, FrontendOperationEventAcceptance::DiscardedStale);
        assert!(!delivered.load(Ordering::SeqCst));
        let after = TunerServiceRuntime::lock_shared(
            shared.as_ref(),
            "test frontend runtime lock poisoned",
        )
        .unwrap()
        .query()
        .frontend_runtime_snapshot(1)
        .unwrap();
        assert_eq!(after, before);
    }

    #[test]
    fn stale_worker_terminal_does_not_change_current_state_or_failure_diagnostics() {
        let runtime = runtime_with_frontend_generation(7);
        let before_state = runtime.query().frontend_runtime_snapshot(1).unwrap();
        let before_diagnostics = runtime.frontend_worker_cleanup_diagnostics().unwrap();
        let shared = Arc::new(std::sync::Mutex::new(runtime));

        let acceptance = FrontendTuneScanTxn::accept_worker_terminal(
            &shared,
            FrontendWorkerTerminalEvent::new(
                FrontendRuntimeId(1),
                6,
                FrontendWorkerKind::Tune,
                WorkerTerminalResult::RuntimeFailure(HalError::cleanup_failed(
                    "worker",
                    "stale failure",
                )),
                false,
            ),
        )
        .unwrap();

        assert_eq!(
            acceptance,
            FrontendWorkerTerminalEventAcceptance::DiscardedStale
        );
        let guard = TunerServiceRuntime::lock_shared(
            shared.as_ref(),
            "test frontend runtime lock poisoned",
        )
        .unwrap();
        assert_eq!(
            guard.query().frontend_runtime_snapshot(1).unwrap(),
            before_state
        );
        let after_diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
        assert_eq!(
            after_diagnostics.records().len(),
            before_diagnostics.records().len()
        );
        assert_eq!(
            after_diagnostics.dropped_count(),
            before_diagnostics.dropped_count()
        );
        assert_eq!(
            after_diagnostics.record_failure_count(),
            before_diagnostics.record_failure_count()
        );
    }

    #[test]
    fn refused_cleanup_authorities_do_not_become_current_worker_terminals() {
        use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for refusal in [
                WorkerCleanupFailureKind::Executing,
                WorkerCleanupFailureKind::Quarantined,
                WorkerCleanupFailureKind::Completed,
            ] {
                let mut runtime = runtime_with_frontend_generation(7);
                if kind == FrontendWorkerKind::Scan {
                    crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut runtime,
                        1,
                        &FrontendTuneRequest {
                            system: FrontendSystem::IsdbT,
                            frequency: 473_142_857,
                            end_frequency: None,
                            stream_id: None,
                            stream_id_kind: None,
                            bandwidth_hz: Some(6_000_000),
                            symbol_rate: None,
                            isdbt_layer_settings: Vec::new(),
                            partial_reception: maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
                        },
                    );
                }
                let before = runtime.query().frontend_runtime_snapshot(1).unwrap();
                assert!(matches!(
                    (kind, &before.state),
                    (
                        FrontendWorkerKind::Tune,
                        FrontendRuntimeState::Tuning { .. }
                    ) | (
                        FrontendWorkerKind::Scan,
                        FrontendRuntimeState::Scanning { .. }
                    )
                ));
                let error = HalError::WorkerCleanupFailed { kind: refusal };
                let rejected = FrontendWorkerStopOutcome::StopRequestFailed {
                    frontend_id: FrontendRuntimeId(1),
                    kind,
                    generation: before.generation,
                    reason: FrontendWorkerCancelReason::FrontendClosing,
                    error: error.clone(),
                };
                let before_diagnostics = runtime.frontend_worker_cleanup_diagnostics().unwrap();
                // 製品と同じ外形からの受理入口を通しても、実終端・状態変更は発生しない。
                if let Some(event) = FrontendWorkerTerminalEvent::from_stop_outcome(&rejected) {
                    FrontendWorkerTerminationUseCase::accept_worker_terminal(&mut runtime, event)
                        .unwrap();
                }
                let after_diagnostics = runtime.frontend_worker_cleanup_diagnostics().unwrap();
                assert_eq!(
                    after_diagnostics.records().len(),
                    before_diagnostics.records().len()
                );
                assert_eq!(
                    runtime.query().frontend_runtime_snapshot(1).unwrap(),
                    before
                );
                assert!(FrontendWorkerTerminalEvent::from_stop_outcome(&rejected).is_none());

                // 同じエラー型を本体が返した実終端は拒否扱いしない。
                let completed = FrontendWorkerStopOutcome::Completed {
                    frontend_id: FrontendRuntimeId(1),
                    kind,
                    generation: before.generation,
                    exit: WorkerExit::RuntimeFailure(
                        WorkerFailureDomain::Backend.runtime_failure_kind(),
                    ),
                    result: Err(error.clone()),
                    cleanup_result: Ok(()),
                };
                let event = FrontendWorkerTerminalEvent::from_stop_outcome(&completed).unwrap();
                assert_eq!(
                    event.terminal_result(),
                    &WorkerTerminalResult::RuntimeFailure(error)
                );
                FrontendWorkerTerminationUseCase::accept_worker_terminal(&mut runtime, event)
                    .unwrap();
                assert_eq!(
                    runtime.query().frontend_runtime_snapshot(1).unwrap().state,
                    FrontendRuntimeState::Failed
                );
            }
        }
    }

    #[test]
    fn completed_stop_outcome_keeps_terminal_classification() {
        let error = HalError::cleanup_failed("worker", "failure");
        let cases = [
            (WorkerExit::Normal, Ok(()), WorkerTerminalResult::Normal(())),
            (
                WorkerExit::StopRequested(WorkerStopReason::ExplicitClose),
                Ok(()),
                WorkerTerminalResult::StopRequested,
            ),
            (
                WorkerExit::RuntimeFailure(WorkerFailureDomain::Backend.runtime_failure_kind()),
                Err(error.clone()),
                WorkerTerminalResult::RuntimeFailure(error.clone()),
            ),
            (
                WorkerExit::PanicOrJoinFailure,
                Err(error),
                WorkerTerminalResult::PanicOrJoinFailure,
            ),
        ];
        for (exit, result, terminal) in cases {
            let outcome = FrontendWorkerStopOutcome::Completed {
                frontend_id: FrontendRuntimeId(1),
                kind: FrontendWorkerKind::Tune,
                generation: 7,
                exit,
                cleanup_result: result.clone(),
                result,
            };
            let event = FrontendWorkerTerminalEvent::from_stop_outcome(&outcome).unwrap();
            assert_eq!(event.frontend_id(), FrontendRuntimeId(1));
            assert_eq!(event.owner_generation(), 7);
            assert_eq!(event.terminal_result(), &terminal);
        }
    }
}

#[cfg(test)]
pub(crate) fn begin_frontend_tune(
    runtime: &SharedFrontendRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    request: FrontendTuneRequest,
    notifier: FrontendTuneNotifier,
) -> Result<(), crate::object_method_use_case::ObjectMethodUseCaseBuildError<HalError>> {
    use crate::object_method_use_case::ObjectMethodUseCase;
    use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
    ObjectMethodUseCase::execute_shared_after_live(
        runtime,
        object_id,
        object_generation,
        AidlObjectKind::Frontend,
        || {
            Ok::<_, HalError>((
                AidlMethodCall::FrontendTune(request.clone()),
                FrontendSettingsRequest {
                    request,
                    requested_settings: Vec::new(),
                },
            ))
        },
        |shared, token, converted| {
            FrontendTuneScanTxn::begin_tune(
                shared,
                object_id,
                object_generation,
                converted,
                notifier,
                token,
            )
        },
    )
}

#[cfg(test)]
mod fixed_power_begin_tests {
    use super::*;
    use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
    use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
    use crate::object_table::RuntimeObjectEntry;
    use crate::registry::LnbRegistryProfile;
    use crate::tests::start_frontend_worker_fixture;
    use maleicacid_tuner_hal2_common::{
        FrontendIsdbtPartialReceptionRequirement, FrontendSystem, FrontendTuneRequest,
    };
    use maleicacid_tuner_hal2_control_core::{WorkerFailureDomain, WorkerStopReason};
    use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;

    use maleicacid_tuner_hal2_lnb::{
        LnbBackendApplyOutcome, LnbElectricalState, LnbRuntimeState, LnbVoltage,
    };

    fn open_frontend(
        service: &mut TunerServiceRuntime,
        frontend_id: FrontendRuntimeId,
    ) -> RuntimeObjectEntry {
        service
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id.0))
            .map(|(entry, _)| entry)
            .unwrap()
    }

    fn isdbs_tune_request() -> FrontendTuneRequest {
        FrontendTuneRequest {
            system: FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: None,
            symbol_rate: Some(28_860_000),
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        }
    }

    #[test]
    fn earth_pt1_public_voltage_conflict_rejects_fixed_admission_before_mutation() {
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use std::sync::{Arc, Mutex};

        for (request, voltage) in [
            (LnbVoltageRequest::Voltage11V, LnbVoltage::Voltage11V),
            (LnbVoltageRequest::Voltage15V, LnbVoltage::Voltage15V),
        ] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::EarthPt1FixedLnb);
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let object = open_frontend(&mut service, frontend_id);
            crate::tests::apply_public_voltage_for_test(&mut service, lnb_id.0, request);
            let runtime = Arc::new(Mutex::new(service));
            let preparation = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                &runtime,
                object.object_id(),
                object.generation(),
                None,
            );
            if voltage == LnbVoltage::Voltage11V {
                assert!(matches!(preparation, Err(HalError::InvalidState { .. })));
            } else {
                let preparation = preparation.unwrap();
                FrontendTuneScanTxn::finish_fixed_power_after_begin(preparation, Ok(()), None)
                    .unwrap();
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    frontend_id,
                    0,
                )
                .into_result()
                .unwrap();
            }
            let guard = runtime.lock().unwrap();
            let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
            assert_eq!(lnb.registry_state().voltage, voltage);
            assert_eq!(
                guard.registry().lnb_committed_rail_voltage(lnb_id),
                Some(voltage)
            );
            assert_eq!(lnb.public_voltage_demand(), Some(voltage));
            assert_eq!(lnb.state(), LnbRuntimeState::Open);
            assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
            assert_eq!(
                guard.registry().lnb_registry().rail_reference_count(lnb_id),
                Some(0)
            );
            assert_eq!(lnb.generation(), 1, "no extra backend apply or commit");
        }
    }

    #[test]
    fn failed_fresh_fixed_power_begin_does_not_leave_a_phantom_shared_demand() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::LnbLifecycleReason;
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for (prior_drop, prior_closed) in [(false, false), (true, false), (false, true)] {
                let mut service = shared_power_profile_runtime(profile);
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10002);
                let frontend = FrontendRuntimeId(1);
                let object = open_frontend(&mut service, frontend);
                if prior_closed {
                    let close = service
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    service
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            close.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                }
                if prior_drop {
                    service
                        .lnb_mutation_context()
                        .record_lnb_drop_leak(a.0)
                        .unwrap();
                } else {
                    let apply = service
                        .lnb_control_txn()
                        .prepare_voltage(b.0, LnbVoltageRequest::Voltage15V)
                        .unwrap();
                    assert!(service
                        .lnb_control_txn()
                        .finish(apply.complete_for_test(LnbBackendApplyOutcome::Indeterminate))
                        .is_err());
                }
                let snapshot = |service: &TunerServiceRuntime, id| {
                    let lnb = service.registry().lnb_runtime(id).unwrap();
                    (
                        lnb.state(),
                        lnb.generation(),
                        lnb.registry_state(),
                        lnb.last_failure().cloned(),
                    )
                };
                let before_a = snapshot(&service, a);
                let before_b = snapshot(&service, b);
                let confirmed = service.registry().lnb_committed_rail_voltage(a);
                let request = isdbs_tune_request();
                let runtime = Arc::new(Mutex::new(service));
                let result = begin_frontend_tune(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    request,
                    Arc::new(|_, _, _| panic!("適用前拒否でworker通知してはいけません")),
                );
                assert!(matches!(
                    result,
                    Err(ObjectMethodUseCaseBuildError::Runtime(
                        HalError::InvalidState { .. }
                    ))
                ));
                let mut guard = runtime.lock().unwrap();
                assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend), None);
                assert_eq!(
                    guard.registry().lnb_requested_rail_voltage(a),
                    LnbVoltage::None
                );
                assert_eq!(guard.registry().lnb_committed_rail_voltage(a), confirmed);
                assert_eq!(snapshot(&guard, a), before_a);
                assert_eq!(snapshot(&guard, b), before_b);
                if prior_drop {
                    crate::tests::apply_public_voltage_for_test(
                        &mut guard,
                        b.0,
                        LnbVoltageRequest::Voltage15V,
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(b),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(snapshot(&guard, a), before_a);
                } else {
                    let close = guard
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(b, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    guard
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            close.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(b),
                        Some(LnbVoltage::None)
                    );
                }
            }
        }
    }

    #[test]
    fn fixed_power_cancellation_preserves_successful_public_open() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use maleicacid_tuner_hal2_lnb::{LnbFailureKind, LnbLifecycleReason};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for rejected in [false, true] {
                for public_open in [None, Some(LnbRuntimeId(10001)), Some(LnbRuntimeId(10002))] {
                    let mut service = shared_power_profile_runtime(profile);
                    let a = LnbRuntimeId(10001);
                    let frontend = FrontendRuntimeId(1);
                    let close = service
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    service
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            close.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                    let maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention::New(ticket) = service
                        .registry_mut()
                        .retain_frontend_fixed_power_lease(frontend, a)
                        .unwrap()
                    else {
                        panic!("expected new fixed-power lease")
                    };
                    service
                        .registry_mut()
                        .reopen_for_fixed_power_acquisition(&ticket)
                        .unwrap();
                    if rejected {
                        let apply = service
                            .lnb_control_txn()
                            .prepare_internal_fixed_15v(a)
                            .unwrap();
                        assert!(service
                            .lnb_control_txn()
                            .finish(apply.complete_for_test(LnbBackendApplyOutcome::Rejected(
                                LnbFailureKind::BackendApplyFailed
                            )))
                            .is_err());
                    }
                    let object = public_open.map(|id| {
                        let object = crate::tests::open_lnb(&mut service, id.0);
                        service
                            .lnb_mutation_context()
                            .set_lnb_callback_registration(id.0, true)
                            .unwrap();
                        (id, object)
                    });
                    service
                        .registry_mut()
                        .rollback_frontend_fixed_power_acquisition(ticket)
                        .unwrap();
                    assert_eq!(service.registry().frontend_fixed_power_lnb(frontend), None);
                    assert_eq!(
                        service.registry().lnb_runtime(a).unwrap().state(),
                        if public_open == Some(a) {
                            LnbRuntimeState::Open
                        } else {
                            LnbRuntimeState::Closed
                        }
                    );
                    if let Some((id, object)) = object {
                        let lnb = service.registry().lnb_runtime(id).unwrap();
                        assert_eq!(lnb.state(), LnbRuntimeState::Open);
                        assert!(lnb.callback_registered());
                        assert_eq!(
                            service
                                .object_table()
                                .entry(object.object_id())
                                .unwrap()
                                .lifecycle,
                            crate::RuntimeObjectLifecycle::Live
                        );
                        service
                            .lnb_mutation_context()
                            .set_lnb_callback_registration(id.0, true)
                            .unwrap();
                    }
                }
            }
        }
    }

    fn fixed_power_reentry_fixture(
        profile: LnbRegistryProfile,
        shared: bool,
        dvb_adapter: &crate::dvb_test_adapter::DvbTestAdapter,
    ) -> (TunerServiceRuntime, RuntimeObjectEntry) {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::{
            power_profile_pair_runtime_on_device, runtime_with_lnb_on_device,
        };

        let path = dvb_adapter.frontend_path();
        let control = if profile == LnbRegistryProfile::EarthPt1FixedLnb {
            path.to_str().unwrap()
        } else {
            "/dev/null"
        };
        let mut service = if shared {
            power_profile_pair_runtime_on_device(profile, control, control, true)
        } else {
            runtime_with_lnb_on_device(profile, control)
        };
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let object = open_frontend(&mut service, frontend_id);
        crate::tests::acquire_probe_fixed_15v(&mut service, frontend_id, lnb_id);
        (service, object)
    }

    #[test]
    fn generation_release_and_begin_rollback_share_one_attempt_in_both_orders() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        for public_voltage in [false, true] {
            for reaper_first in [false, true] {
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let frontend = FrontendRuntimeId(1);
                let lnb = LnbRuntimeId(10001);
                let object = open_frontend(&mut service, frontend);
                let registry = service.registry_mut_for_test();
                assert!(registry
                    .retain_frontend_fixed_power_lease(frontend, lnb)
                    .unwrap()
                    .is_new());
                let electrical = LnbElectricalState {
                    voltage: LnbVoltage::Voltage15V,
                    ..LnbElectricalState::safe()
                };
                let prepared = if public_voltage {
                    registry.prepare_public_lnb_voltage_apply(lnb, electrical)
                } else {
                    registry.prepare_lnb_state_apply(lnb, electrical)
                }
                .unwrap();
                registry
                    .finish_lnb_state_apply(lnb, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let held = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    None,
                )
                .unwrap();
                let generation = {
                    let mut guard = runtime.lock().unwrap();
                    // 旧操作はfence済み、物理回収未完義務がない状態。競合する両経路は同一世代を解放する。
                    let generation = guard
                        .frontend_txn()
                        .prepare_frontend_worker_replacement_generation(frontend)
                        .unwrap();
                    guard
                        .frontend_txn()
                        .fence_frontend_worker_replacement_generation(frontend, generation)
                        .unwrap();
                    generation
                };
                let primary = HalError::Unsupported("injected later begin failure");
                let (ready_tx, ready_rx) = mpsc::channel();
                let (resume_tx, resume_rx) = mpsc::channel();
                let finish_primary = primary.clone();
                let finish = std::thread::spawn(move || {
                    if reaper_first {
                        FIXED_POWER_AFTER_BEGIN_SETTLEMENT
                            .with(|barrier| *barrier.borrow_mut() = Some((ready_tx, resume_rx)));
                    }
                    FrontendTuneScanTxn::finish_fixed_power_after_begin(
                        held,
                        Err(finish_primary),
                        None,
                    )
                });
                let (release, failure) = if reaper_first {
                    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let release = FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                        &runtime, frontend, generation,
                    );
                    resume_tx.send(()).unwrap();
                    (release, finish.join().unwrap().unwrap_err())
                } else {
                    let failure = finish.join().unwrap().unwrap_err();
                    let release = FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                        &runtime, frontend, generation,
                    );
                    (release, failure)
                };
                assert_eq!(failure.primary_error(), &primary);
                assert_eq!(
                    failure.cleanup_error().is_some(),
                    !public_voltage && !reaper_first
                );
                assert_eq!(
                    release.diagnostic_result().map(Result::is_ok),
                    reaper_first.then_some(public_voltage)
                );
                assert_eq!(
                    release.into_result().is_err(),
                    reaper_first && !public_voltage
                );
                let off_failures = |guard: &TunerServiceRuntime| {
                    guard.startup_diagnostic_snapshot().records().iter()
                    .filter(|entry| matches!(entry, crate::StartupDiagnosticRecord::LnbBackendFailure { record } if record.lnb_id == lnb.0)).count()
                };
                {
                    let guard = runtime.lock().unwrap();
                    assert_eq!(off_failures(&guard), usize::from(!public_voltage));
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend),
                        (!public_voltage).then_some(lnb)
                    );
                    if !public_voltage {
                        let proof = guard
                            .registry()
                            .fixed_power_release_evidence(frontend)
                            .unwrap();
                        assert_eq!(proof.generation, generation);
                        assert!(proof.attempted);
                    }
                }
                if !public_voltage {
                    // 明示closeによる正規の物理回復は同世代でも禁止しない。
                    assert!(
                        FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                            &runtime, frontend
                        )
                        .into_result()
                        .is_err()
                    );
                    assert_eq!(off_failures(&runtime.lock().unwrap()), 2);
                }
            }
        }
    }

    #[test]
    fn foreign_fixed_power_tickets_can_be_retried_by_their_issuer() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use maleicacid_tuner_hal2_lnb::{
            FixedPowerLeaseRelease, LnbLifecycleReason, LnbRuntimeState,
        };
        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            let (mut issuer, _) = fixed_power_reentry_fixture(profile, false, &dvb_adapter);
            let (mut receiver, _) = fixed_power_reentry_fixture(profile, false, &dvb_adapter);
            let first = issuer
                .registry_mut()
                .reserve_fixed_power_begin(frontend)
                .unwrap();
            let second = receiver
                .registry_mut()
                .reserve_fixed_power_begin(frontend)
                .unwrap();
            let (error, first) = receiver
                .registry_mut()
                .settle_fixed_power_begin(first)
                .unwrap_err();
            assert!(matches!(error, HalError::InvalidState { .. }));
            for service in [&mut issuer, &mut receiver] {
                assert!(service.registry().fixed_power_begin_pending(frontend));
                assert!(service
                    .registry_mut()
                    .release_frontend_fixed_power_lease(frontend)
                    .is_err());
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(lnb),
                    Some(LnbVoltage::Voltage15V)
                );
            }
            assert!(issuer
                .registry_mut()
                .settle_fixed_power_begin(first)
                .unwrap());
            assert_eq!(
                issuer
                    .registry_mut()
                    .release_frontend_fixed_power_lease(frontend)
                    .unwrap(),
                FixedPowerLeaseRelease::RequiresOff(lnb)
            );
            assert!(receiver.registry().fixed_power_begin_pending(frontend));
            assert!(receiver
                .registry_mut()
                .settle_fixed_power_begin(second)
                .unwrap());

            for initially_closed in [false, true] {
                let mut issuer = runtime_with_lnb(profile);
                let mut receiver = runtime_with_lnb(profile);
                for service in [&mut issuer, &mut receiver] {
                    if initially_closed {
                        let close = service
                            .lnb_mutation_context()
                            .prepare_lnb_lifecycle_close(lnb, LnbLifecycleReason::PublicClose)
                            .unwrap();
                        service
                            .lnb_mutation_context()
                            .finish_lnb_lifecycle_close(
                                close.complete_for_test(LnbBackendApplyOutcome::Applied),
                            )
                            .unwrap();
                    }
                }
                let maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention::New(first) = issuer
                    .registry_mut()
                    .retain_frontend_fixed_power_lease(frontend, lnb)
                    .unwrap()
                else {
                    panic!("expected new fixed-power lease")
                };
                let maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention::New(second) = receiver
                    .registry_mut()
                    .retain_frontend_fixed_power_lease(frontend, lnb)
                    .unwrap()
                else {
                    panic!("expected new fixed-power lease")
                };
                for (service, ticket) in [(&mut issuer, &first), (&mut receiver, &second)] {
                    service
                        .registry_mut()
                        .reopen_for_fixed_power_acquisition(ticket)
                        .unwrap();
                }
                let (error, first) = receiver
                    .registry_mut()
                    .rollback_frontend_fixed_power_acquisition(first)
                    .unwrap_err();
                assert!(matches!(error, HalError::InvalidState { .. }));
                for service in [&mut issuer, &mut receiver] {
                    assert_eq!(
                        service.registry().frontend_fixed_power_lnb(frontend),
                        Some(lnb)
                    );
                    assert_eq!(
                        service.registry().lnb_runtime(lnb).unwrap().state(),
                        LnbRuntimeState::Open
                    );
                    if initially_closed {
                        assert!(service
                            .registry_mut()
                            .release_frontend_fixed_power_lease(frontend)
                            .is_err());
                    }
                }
                issuer
                    .registry_mut()
                    .rollback_frontend_fixed_power_acquisition(first)
                    .unwrap();
                assert_eq!(
                    receiver.registry().frontend_fixed_power_lnb(frontend),
                    Some(lnb)
                );
                receiver
                    .registry_mut()
                    .rollback_frontend_fixed_power_acquisition(second)
                    .unwrap();
                for service in [&issuer, &receiver] {
                    assert_eq!(service.registry().frontend_fixed_power_lnb(frontend), None);
                    assert_eq!(
                        service.registry().lnb_runtime(lnb).unwrap().state(),
                        if initially_closed {
                            LnbRuntimeState::Closed
                        } else {
                            LnbRuntimeState::Open
                        }
                    );
                    assert_eq!(
                        service.registry().lnb_committed_rail_voltage(lnb),
                        Some(LnbVoltage::None)
                    );
                }
            }
        }
    }

    #[test]
    fn issued_worker_completion_controls_fixed_power_release() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        let id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for public_voltage in [false, true] {
                    for cleanup_succeeded in [false, true] {
                        let (mut service, _) =
                            fixed_power_reentry_fixture(profile, false, &dvb_adapter);
                        if public_voltage {
                            crate::tests::apply_public_voltage_for_test(
                                &mut service,
                                lnb_id.0,
                                LnbVoltageRequest::Voltage15V,
                            );
                        }
                        let request = isdbs_tune_request();
                        let generation = match kind {
                            FrontendWorkerKind::Tune => {
                                crate::tests::commit_tune_for_test(&mut service, id.0, request)
                            }
                            FrontendWorkerKind::Scan => {
                                crate::tests::commit_single_candidate_auto_scan_for_test(
                                    &mut service,
                                    id.0,
                                    &request,
                                )
                            }
                        };
                        let runtime = Arc::new(Mutex::new(service));
                        let worker_runtime = runtime.clone();
                        let (accepted_tx, accepted_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        crate::tests::start_frontend_worker_terminal_fixture(
                            &mut runtime.lock().unwrap(),
                            id.0,
                            kind,
                            generation,
                            move |_| {
                                FrontendWorkerCompletion::new(
                                    Err(HalError::Unsupported("worker operation failure")),
                                    if cleanup_succeeded {
                                        Ok(())
                                    } else {
                                        Err(HalError::Unsupported("worker cleanup failure"))
                                    },
                                )
                            },
                            move |terminal| {
                                let accepted =
                                    FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                        &worker_runtime,
                                        terminal,
                                    )
                                    .unwrap();
                                accepted_tx.send(accepted).unwrap();
                                resume_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            },
                        )
                        .unwrap();
                        let accepted = accepted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        if cleanup_succeeded && !public_voltage {
                            assert!(matches!(
                                accepted,
                                FrontendWorkerTerminalEventAcceptance::AcceptedFixedPowerFailure(_)
                            ));
                        } else {
                            assert_eq!(accepted, FrontendWorkerTerminalEventAcceptance::Accepted);
                        }
                        let ticket = {
                            let mut guard = runtime.lock().unwrap();
                            assert_eq!(
                                guard.has_frontend_cleanup_obligations(id, None),
                                !cleanup_succeeded
                            );
                            assert_eq!(
                                guard.registry().frontend_fixed_power_lnb(id),
                                (!cleanup_succeeded || !public_voltage).then_some(lnb_id)
                            );
                            assert_eq!(
                                guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                                if cleanup_succeeded && !public_voltage {
                                    LnbRuntimeState::Quarantined
                                } else {
                                    LnbRuntimeState::Open
                                }
                            );
                            guard.frontend_txn().request_worker_stop_for_join(
                                id,
                                kind,
                                FrontendWorkerCancelReason::FrontendClosing,
                            )
                        };
                        resume_tx.send(()).unwrap();
                        let outcome = ticket.complete();
                        assert!(
                            matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                                frontend_id, kind: completed_kind, generation: completed_generation,
                                exit: WorkerExit::RuntimeFailure(failure_kind), result, cleanup_result, ..
                            } if *frontend_id == id && *completed_kind == kind
                                && *completed_generation == generation
                                && *failure_kind == WorkerFailureDomain::Backend.runtime_failure_kind()
                                && *result == Err(HalError::Unsupported("worker operation failure"))
                                && *cleanup_result == if cleanup_succeeded {
                                    Ok(())
                                } else {
                                    Err(HalError::Unsupported("worker cleanup failure"))
                                }),
                            "{outcome:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn foreign_worker_terminal_context_cannot_change_fixed_power_or_frontend_state() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;
        let id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for public_voltage in [false, true] {
                    for foreign_same_generation in [false, true] {
                        let (mut target, _) =
                            fixed_power_reentry_fixture(profile, false, &dvb_adapter);
                        if public_voltage {
                            crate::tests::apply_public_voltage_for_test(
                                &mut target,
                                lnb_id.0,
                                LnbVoltageRequest::Voltage15V,
                            );
                        }
                        let request = isdbs_tune_request();
                        let generation = match kind {
                            FrontendWorkerKind::Tune => {
                                crate::tests::commit_tune_for_test(&mut target, id.0, request)
                            }
                            FrontendWorkerKind::Scan => {
                                let generation =
                                    crate::tests::commit_single_candidate_auto_scan_for_test(
                                        &mut target,
                                        id.0,
                                        &request,
                                    );
                                target
                                    .frontend_txn()
                                    .mark_frontend_scan_session_locked_reported(id, generation)
                                    .unwrap();
                                generation
                            }
                        };
                        let target = Arc::new(Mutex::new(target));
                        let (finish_tx, finish_rx) = mpsc::channel();
                        let (accepted_tx, accepted_rx) = mpsc::channel();
                        let terminal_target = target.clone();
                        crate::tests::start_frontend_worker_terminal_fixture(
                            &mut target.lock().unwrap(),
                            id.0,
                            kind,
                            generation,
                            move |_| {
                                finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                Ok(())
                            },
                            move |terminal| {
                                accepted_tx
                                    .send(
                                        FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                            &terminal_target,
                                            terminal,
                                        )
                                        .unwrap(),
                                    )
                                    .unwrap();
                            },
                        )
                        .unwrap();
                        let (before, lease, diagnostic_count, worker_diagnostics) = {
                            let guard = target.lock().unwrap();
                            (
                                guard.query().frontend_runtime_snapshot(id.0).unwrap(),
                                guard.registry().fixed_power_lease_identity(id).unwrap(),
                                guard.startup_diagnostic_snapshot().records().len(),
                                guard.frontend_worker_cleanup_diagnostics().unwrap(),
                            )
                        };
                        let assert_unchanged = || {
                            let guard = target.lock().unwrap();
                            assert_eq!(
                                guard.query().frontend_runtime_snapshot(id.0).unwrap(),
                                before
                            );
                            assert_eq!(
                                guard.registry().fixed_power_lease_identity(id),
                                Some(lease.clone())
                            );
                            assert_eq!(guard.registry().fixed_power_release_evidence(id), None);
                            assert_eq!(
                                guard.startup_diagnostic_snapshot().records().len(),
                                diagnostic_count
                            );
                            let after = guard.frontend_worker_cleanup_diagnostics().unwrap();
                            assert_eq!(after.records().len(), worker_diagnostics.records().len());
                            assert_eq!(after.dropped_count(), worker_diagnostics.dropped_count());
                            assert_eq!(
                                after.record_failure_count(),
                                worker_diagnostics.record_failure_count()
                            );
                        };
                        for (operation_failed, cleanup_failed) in
                            [(false, false), (true, false), (true, true)]
                        {
                            let (mut foreign, _) =
                                fixed_power_reentry_fixture(profile, false, &dvb_adapter);
                            let foreign_generation =
                                generation + u64::from(!foreign_same_generation);
                            let (foreign_tx, foreign_rx) = mpsc::channel();
                            let (resume_tx, resume_rx) = mpsc::channel();
                            let terminal_target = target.clone();
                            crate::tests::start_frontend_worker_terminal_fixture(
                                &mut foreign, id.0, kind, foreign_generation,
                                move |_| FrontendWorkerCompletion::new(
if operation_failed { Err(HalError::Unsupported("foreign terminal failure")) } else { Ok(()) },
if cleanup_failed { Err(HalError::Unsupported("foreign cleanup failure")) } else { Ok(()) },
),
                                move |terminal| {
                                    foreign_tx.send(FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                        &terminal_target, terminal).unwrap()).unwrap();
                                    resume_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                },
                            ).unwrap();
                            assert_eq!(
                                foreign_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                                FrontendWorkerTerminalEventAcceptance::DiscardedStale
                            );
                            let ticket = foreign.frontend_txn().request_worker_stop_for_join(
                                id,
                                kind,
                                FrontendWorkerCancelReason::FrontendClosing,
                            );
                            resume_tx.send(()).unwrap();
                            let outcome = ticket.complete();
                            assert!(
                                matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                                    frontend_id, kind: completed_kind, generation: completed_generation,
                                    exit, result, cleanup_result, ..
                                } if *frontend_id == id && *completed_kind == kind
                                    && *completed_generation == foreign_generation
                                    && *exit == if operation_failed {
                                        WorkerExit::RuntimeFailure(WorkerFailureDomain::Backend.runtime_failure_kind())
                                    } else {
                                        WorkerExit::StopRequested(WorkerStopReason::OwnerLoss)
                                    }
                                    && *result == if operation_failed {
                                        Err(HalError::Unsupported("foreign terminal failure"))
                                    } else {
                                        Ok(())
                                    }
                                    && *cleanup_result == if cleanup_failed {
                                        Err(HalError::Unsupported("foreign cleanup failure"))
                                    } else {
                                        Ok(())
                                    }),
                                "{outcome:?}"
                            );
                            assert_unchanged();
                            assert!(target
                                .lock()
                                .unwrap()
                                .has_frontend_cleanup_obligations(id, None));
                        }
                        // 切離し後に実workerの終端を通し、stop所有者だけが回収票を受理する。
                        let ticket = target
                            .lock()
                            .unwrap()
                            .frontend_txn()
                            .request_worker_stop_for_join(
                                id,
                                kind,
                                FrontendWorkerCancelReason::FrontendClosing,
                            );
                        finish_tx.send(()).unwrap();
                        assert_eq!(
                            accepted_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                            FrontendWorkerTerminalEventAcceptance::DiscardedStale
                        );
                        assert_unchanged();
                        let outcome = ticket.complete();
                        assert!(
                            matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                            frontend_id, kind: completed_kind, generation: completed_generation,
                            exit: WorkerExit::StopRequested(WorkerStopReason::OwnerLoss),
                            result: Ok(()), cleanup_result: Ok(()), ..
                        } if *frontend_id == id && *completed_kind == kind
                            && *completed_generation == generation),
                            "{outcome:?}"
                        );
                        let event =
                            FrontendWorkerTerminalEvent::from_stop_outcome(&outcome).unwrap();
                        assert_eq!(
                            FrontendWorkerTerminationUseCase::accept_worker_terminal(
                                &mut target.lock().unwrap(),
                                event,
                            )
                            .unwrap(),
                            FrontendWorkerTerminalEventAcceptance::Accepted,
                        );
                    }
                }
            }
        }
    }

    const _: fn(CommittedScanContinuation, bool) -> Result<(), HalError> =
        FrontendTuneScanTxn::release_pending_frontend_fixed_power;
    const _: fn(
        FrontendFixedPowerPreparation,
        Result<(), HalError>,
        Option<CommittedScanContinuation>,
    ) -> Result<(), HalError> = FrontendTuneScanTxn::finish_fixed_power_after_begin;
    const _: fn(
        &mut crate::registry::RuntimeRegistry,
        FixedPowerReleaseUpdate,
    ) -> Option<crate::registry::FixedPowerReleaseEvidence> =
        crate::registry::RuntimeRegistry::apply_fixed_power_release_update;

    #[test]
    fn fixed_power_release_proof_is_monotone_and_bound_to_lease_lifetime() {
        use maleicacid_tuner_hal2_lnb::LnbFailureKind;
        use FixedPowerReleaseAction as Action;
        static_assertions::assert_not_impl_any!(FixedPowerReleaseUpdate: Clone, Copy);
        static_assertions::assert_not_impl_any!(CommittedScanContinuation: Clone, Copy);
        static_assertions::assert_not_impl_any!(FrontendFixedPowerPreparation: Clone, Copy);
        static_assertions::assert_not_impl_any!(ReservedFixedPowerBegin: Clone, Copy);
        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        for outcome in [
            LnbBackendApplyOutcome::Applied,
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            crate::tests::acquire_probe_fixed_15v(&mut service, frontend, lnb);
            let registry = service.registry_mut_for_test();
            let begin = registry.reserve_fixed_power_begin(frontend).unwrap();
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend, 1)
                .unwrap();
            let old =
                update_fixed_power_release(&mut service, frontend, 1, Action::Terminal).unwrap();
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend, 2)
                .unwrap();
            let current = update_fixed_power_release(
                &mut service,
                frontend,
                2,
                Action::AdvanceContinuation {
                    previous_generation: 1,
                },
            )
            .unwrap();
            assert_eq!(current.generation, 2);
            assert!(current.continuation);
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                3,
                Action::AdvanceContinuation {
                    previous_generation: 1
                }
            )
            .is_none());
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                1,
                Action::AdvanceContinuation {
                    previous_generation: 2
                }
            )
            .is_none());
            assert!(
                update_fixed_power_release(&mut service, frontend, 1, Action::Terminal).is_none()
            );
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                2,
                Action::Claim(current.clone())
            )
            .is_none());
            assert!(service
                .registry_mut_for_test()
                .settle_fixed_power_begin(begin)
                .unwrap());
            assert!(
                update_fixed_power_release(&mut service, frontend, 2, Action::Claim(old)).is_none()
            );
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                2,
                Action::Claim(current.clone())
            )
            .is_some());
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                2,
                Action::Claim(current.clone())
            )
            .is_none());
            let registry = service.registry_mut_for_test();
            let off = registry.prepare_lnb_fixed_power_off(lnb, frontend).unwrap();
            let completed = registry.finish_lnb_state_apply(lnb, off, outcome);
            if matches!(outcome, LnbBackendApplyOutcome::Applied) {
                completed.unwrap();
                assert!(registry.fixed_power_release_evidence(frontend).is_none());
            } else {
                assert!(completed.is_err());
                assert!(update_fixed_power_release(
                    &mut service,
                    frontend,
                    1,
                    Action::AttemptRecovery
                )
                .is_none());
                assert!(update_fixed_power_release(
                    &mut service,
                    frontend,
                    2,
                    Action::Claim(current.clone())
                )
                .is_none());
                service
                    .frontend_txn()
                    .fence_frontend_worker_replacement_generation(frontend, 3)
                    .unwrap();
                let attempted = update_fixed_power_release(
                    &mut service,
                    frontend,
                    3,
                    Action::AdvanceContinuation {
                        previous_generation: 2,
                    },
                )
                .unwrap();
                assert!(attempted.attempted);
                // 明示の回復はその現世代の解放票によって許可される。
                assert!(update_fixed_power_release(
                    &mut service,
                    frontend,
                    3,
                    Action::AttemptRecovery
                )
                .is_some());
                let registry = service.registry_mut_for_test();
                let retry = registry.prepare_lnb_fixed_power_off(lnb, frontend).unwrap();
                registry
                    .finish_lnb_state_apply(lnb, retry, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            let generation = service
                .registry()
                .frontend_runtime(frontend)
                .unwrap()
                .generation();
            let registry = service.registry_mut_for_test();
            assert!(registry
                .retain_frontend_fixed_power_lease(frontend, lnb)
                .unwrap()
                .is_new());
            assert_ne!(
                registry.fixed_power_lease_identity(frontend).unwrap(),
                current.lease
            );
            let stale_update = FixedPowerReleaseUpdate {
                id: frontend,
                lease: current.lease.clone(),
                generation,
                action: Action::AttemptRecovery,
            };
            assert!(registry
                .apply_fixed_power_release_update(stale_update)
                .is_none());
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                generation,
                Action::Claim(current)
            )
            .is_none());
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                generation,
                Action::Terminal
            )
            .is_none());
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend, generation + 1)
                .unwrap();
            // fenceの後に取得した寿命へ、さらに古いscanの回収を適用しない。
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                generation + 1,
                Action::AdvanceContinuation {
                    previous_generation: generation - 1,
                },
            )
            .is_none());
            assert!(update_fixed_power_release(
                &mut service,
                frontend,
                generation + 1,
                Action::Terminal
            )
            .is_some());
            // 次の独立scanが正常に回収され、継続を確定した場合だけ
            // より古い操作の証跡を新scanの証跡で更新する。
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend, generation + 2)
                .unwrap();
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend, generation + 3)
                .unwrap();
            let proof = update_fixed_power_release(
                &mut service,
                frontend,
                generation + 3,
                Action::AdvanceContinuation {
                    previous_generation: generation + 2,
                },
            )
            .unwrap();
            assert_eq!(proof.generation, generation + 3);
            assert!(proof.continuation);
            assert!(!proof.attempted);
        }
    }

    fn commit_continuation_for_test(
        runtime: &SharedFrontendRuntime,
        frontend_id: FrontendRuntimeId,
    ) -> CommittedScanContinuation {
        let mut service = LockedScanReplacement::lock(runtime, "test continuation").unwrap();
        let tune_request = isdbs_tune_request();
        let scan_request = (FrontendScanMode::Auto, tune_request.clone());
        let locked_generation = crate::tests::commit_single_candidate_auto_scan_for_test(
            &mut service,
            frontend_id.0,
            &tune_request,
        );
        let mut txn = service.frontend_txn();
        txn.mark_frontend_scan_session_locked_reported(frontend_id, locked_generation)
            .unwrap();
        let continuation_generation = txn
            .prepare_frontend_worker_replacement_generation(frontend_id)
            .unwrap();
        txn.fence_frontend_worker_replacement_generation(frontend_id, continuation_generation)
            .unwrap();
        let continuation = FrontendTuneScanTxn::complete_locked_scan_continuation(
            &mut service,
            frontend_id,
            continuation_generation,
            scan_request,
            vec![tune_request],
        )
        .unwrap();
        let proof = service
            .registry()
            .fixed_power_release_evidence(frontend_id)
            .unwrap();
        assert_eq!(proof.generation, continuation_generation);
        assert_eq!(Some(&proof.lease), continuation.lease.as_ref());
        assert!(proof.continuation);
        assert!(!proof.attempted);
        assert!(continuation.inherited_release);
        continuation
    }

    #[test]
    fn committed_scan_continuation_preserves_acceptance_and_reservation_errors() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let peer_dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/zero");
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Copy, Debug)]
        enum Pairing {
            SameReservation,
            NoReservation,
            OtherServiceReservation,
            OtherServiceWithoutReservation,
            SharedRailPeer,
            IndependentRailPeer,
        }

        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        let peer = FrontendRuntimeId(2);
        let peer_lnb = LnbRuntimeId(10002);
        let primary = HalError::Unsupported("injected END acceptance failure");
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let confirm_fixed = crate::tests::acquire_probe_fixed_15v;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for public_voltage in [false, true] {
                for delivered_failed in [false, true] {
                    for pairing in [
                        Pairing::SameReservation,
                        Pairing::NoReservation,
                        Pairing::OtherServiceReservation,
                        Pairing::OtherServiceWithoutReservation,
                        Pairing::SharedRailPeer,
                        Pairing::IndependentRailPeer,
                    ] {
                        let (mut service, _) = match pairing {
                            Pairing::IndependentRailPeer => {
                                let first_path = dvb_adapter.frontend_path();
                                let second_path = peer_dvb_adapter.frontend_path();
                                let (first, second) = if profile
                                    == LnbRegistryProfile::EarthPt1FixedLnb
                                {
                                    (first_path.to_str().unwrap(), second_path.to_str().unwrap())
                                } else {
                                    ("/dev/null", "/dev/zero")
                                };
                                let mut service = power_profile_pair_runtime_on_device(
                                    profile, first, second, false,
                                );
                                let object = open_frontend(&mut service, frontend);
                                confirm_fixed(&mut service, frontend, lnb);
                                (service, object)
                            }
                            _ => fixed_power_reentry_fixture(
                                profile,
                                matches!(pairing, Pairing::SharedRailPeer),
                                &dvb_adapter,
                            ),
                        };
                        if public_voltage {
                            let registry = service.registry_mut_for_test();
                            let voltage = registry
                                .prepare_public_lnb_voltage_apply(lnb, target)
                                .unwrap();
                            registry
                                .finish_lnb_state_apply(
                                    lnb,
                                    voltage,
                                    LnbBackendApplyOutcome::Applied,
                                )
                                .unwrap();
                        }
                        if matches!(
                            pairing,
                            Pairing::SharedRailPeer | Pairing::IndependentRailPeer
                        ) {
                            confirm_fixed(&mut service, peer, peer_lnb);
                        }
                        let runtime = Arc::new(Mutex::new(service));
                        let other = if matches!(
                            pairing,
                            Pairing::OtherServiceReservation
                                | Pairing::OtherServiceWithoutReservation
                        ) {
                            let (other, _) =
                                fixed_power_reentry_fixture(profile, false, &dvb_adapter);
                            Arc::new(Mutex::new(other))
                        } else {
                            Arc::clone(&runtime)
                        };
                        let reservation_frontend = if matches!(
                            pairing,
                            Pairing::SharedRailPeer | Pairing::IndependentRailPeer
                        ) {
                            peer
                        } else {
                            frontend
                        };
                        let preparation = if matches!(
                            pairing,
                            Pairing::NoReservation | Pairing::OtherServiceWithoutReservation
                        ) {
                            None
                        } else {
                            let reservation = other
                                .lock()
                                .unwrap()
                                .registry_mut()
                                .reserve_fixed_power_begin(reservation_frontend)
                                .unwrap();
                            Some(FrontendFixedPowerPreparation::reserved(&other, reservation))
                        };
                        let continuation = commit_continuation_for_test(&runtime, frontend);
                        let delivered = if delivered_failed {
                            Err(primary.clone())
                        } else {
                            Ok(())
                        };

                        // 予約なしの入口は呼出元からruntimeを指定できない。予約ありも
                        // Bだけを精算してAの継続票を消失させず、発行元Aで回収を一度行う。
                        let result = if let Some(preparation) = preparation {
                            FrontendTuneScanTxn::finish_fixed_power_after_begin(
                                preparation,
                                delivered,
                                Some(continuation),
                            )
                        } else if delivered_failed {
                            FrontendTuneScanTxn::finish_fixed_power_after_begin(
                                FrontendFixedPowerPreparation::NotRequired,
                                delivered,
                                Some(continuation),
                            )
                        } else {
                            FrontendTuneScanTxn::release_pending_frontend_fixed_power(
                                continuation,
                                false,
                            )
                        };
                        let logical = public_voltage || matches!(pairing, Pairing::SharedRailPeer);
                        if delivered_failed {
                            let error = result.unwrap_err();
                            assert_eq!(error.primary_error(), &primary, "{pairing:?}");
                            assert_eq!(error.cleanup_error().is_some(), !logical, "{pairing:?}");
                        } else {
                            assert!(result.is_ok(), "{pairing:?}");
                        }
                        {
                            let guard = runtime.lock().unwrap();
                            assert!(!guard.registry().fixed_power_begin_pending(frontend));
                            assert_eq!(
                                guard.registry().frontend_fixed_power_lnb(frontend),
                                (!logical).then_some(lnb),
                                "{pairing:?}"
                            );
                            if !logical {
                                assert!(
                                    guard
                                        .registry()
                                        .fixed_power_release_evidence(frontend)
                                        .unwrap()
                                        .attempted
                                );
                                assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb), None);
                            } else {
                                assert_eq!(
                                    guard.registry().lnb_committed_rail_voltage(lnb),
                                    Some(LnbVoltage::Voltage15V)
                                );
                            }
                        }
                        if !matches!(pairing, Pairing::SameReservation | Pairing::NoReservation) {
                            let guard = other.lock().unwrap();
                            assert!(!guard
                                .registry()
                                .fixed_power_begin_pending(reservation_frontend));
                            assert_eq!(
                                guard
                                    .registry()
                                    .frontend_fixed_power_lnb(reservation_frontend),
                                Some(if reservation_frontend == peer {
                                    peer_lnb
                                } else {
                                    lnb
                                })
                            );
                            assert_eq!(
                                guard.registry().lnb_committed_rail_voltage(
                                    if reservation_frontend == peer {
                                        peer_lnb
                                    } else {
                                        lnb
                                    }
                                ),
                                Some(LnbVoltage::Voltage15V)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn completed_lnb_close_releases_assignment_while_peer_applies() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let (mut service, _) =
            fixed_power_reentry_fixture(LnbRegistryProfile::Px4Device15VOnly, true, &dvb_adapter);
        let frontend = FrontendRuntimeId(1);
        let own = LnbRuntimeId(10001);
        let peer = LnbRuntimeId(10002);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        crate::registry::FrontendLnbRelationTxn::commit(&mut service, frontend, own).unwrap();
        let registry = service.registry_mut_for_test();
        let peer_demand = registry
            .prepare_public_lnb_voltage_apply(peer, target)
            .unwrap();
        registry
            .finish_lnb_state_apply(peer, peer_demand, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            registry
                .release_frontend_fixed_power_lease(frontend)
                .unwrap(),
            FixedPowerLeaseRelease::Released
        );
        // 先にLNB closeを確定し、物理gate解放後にpeerの適用を開始する。
        let close = service
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(
                own,
                maleicacid_tuner_hal2_lnb::LnbLifecycleReason::OwnerLoss,
            )
            .unwrap();
        service
            .lnb_mutation_context()
            .finish_lnb_lifecycle_close(close.complete_for_test(LnbBackendApplyOutcome::Applied))
            .unwrap();
        let apply = service
            .registry_mut_for_test()
            .prepare_public_lnb_voltage_apply(peer, target)
            .unwrap();
        crate::registry::FrontendLnbRelationTxn::release(&mut service, frontend);
        let registry = service.registry_mut_for_test();
        assert_eq!(registry.selected_lnb_for_frontend(frontend), None);
        assert_eq!(registry.lnb_registry().rail_reference_count(own), Some(0));
        assert_eq!(
            registry.lnb_runtime(own).unwrap().state(),
            LnbRuntimeState::Closed
        );
        assert_eq!(
            registry.lnb_runtime(peer).unwrap().state(),
            LnbRuntimeState::Applying
        );
        registry
            .finish_lnb_state_apply(peer, apply, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            registry.lnb_runtime(peer).unwrap().public_voltage_demand(),
            Some(LnbVoltage::Voltage15V)
        );
    }

    #[test]
    fn stable_tune_reentry_requires_exact_request_qualified_lock_worker_and_all_demuxes() {
        use maleicacid_tuner_hal2_common::FrontendStreamIdKind;
        use maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest;
        use maleicacid_tuner_hal2_device::FrontendSignalState;
        use std::sync::mpsc;
        #[derive(Clone, Copy, Debug)]
        enum Case {
            NoDemux,
            TwoOpen,
            DifferentFrequency,
            DifferentTsid,
            Unqualified,
            LockLost,
            NoWorker,
            OtherGeneration,
            OneQuarantined,
            SecondQuarantined,
        }
        let adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for case in [
                Case::NoDemux,
                Case::TwoOpen,
                Case::DifferentFrequency,
                Case::DifferentTsid,
                Case::Unqualified,
                Case::LockLost,
                Case::NoWorker,
                Case::OtherGeneration,
                Case::OneQuarantined,
                Case::SecondQuarantined,
            ] {
                let (mut service, _) = fixed_power_reentry_fixture(profile, false, &adapter);
                let frontend = FrontendRuntimeId(1);
                let request = FrontendTuneRequest {
                    stream_id: Some(0x4010),
                    stream_id_kind: Some(FrontendStreamIdKind::AbsoluteStreamId),
                    ..isdbs_tune_request()
                };
                for i in 0..match case {
                    Case::TwoOpen | Case::SecondQuarantined => 2,
                    Case::OneQuarantined => 1,
                    _ => 0,
                } {
                    let demux = service.transact_allocate_demux_runtime().unwrap();
                    service
                        .set_demux_frontend_data_source(demux.id.0, frontend.0)
                        .unwrap();
                    if matches!(case, Case::OneQuarantined)
                        || (matches!(case, Case::SecondQuarantined) && i == 1)
                    {
                        service
                            .registry_mut_for_test()
                            .demux_runtime_mut(demux.id)
                            .unwrap()
                            .quarantine_runtime_from_typed_request(
                                DemuxRuntimeQuarantineRequest::new(),
                            )
                            .unwrap();
                    }
                }
                service
                    .frontend_txn()
                    .fence_frontend_worker_replacement_generation(frontend, 1)
                    .unwrap();
                service
                    .frontend_txn()
                    .commit_frontend_tune_after_fence(frontend, 1, request.clone())
                    .unwrap();
                service
                    .frontend_txn()
                    .record_frontend_signal_state(frontend, 1, FrontendSignalState::Locked)
                    .unwrap();
                if !matches!(case, Case::Unqualified) {
                    service
                        .frontend_txn()
                        .record_frontend_tune_lock_qualified(frontend, 1)
                        .unwrap();
                }
                if matches!(case, Case::LockLost) {
                    service
                        .frontend_txn()
                        .record_frontend_signal_state(frontend, 1, FrontendSignalState::NoSignal)
                        .unwrap();
                }
                let release = if matches!(case, Case::NoWorker) {
                    None
                } else {
                    let (release_tx, release_rx) = mpsc::channel();
                    let generation = if matches!(case, Case::OtherGeneration) {
                        2
                    } else {
                        1
                    };
                    start_frontend_worker_fixture(
                        &mut service,
                        frontend.0,
                        FrontendWorkerKind::Tune,
                        generation,
                        move |_| {
                            release_rx.recv().unwrap();
                            Ok(())
                        },
                    )
                    .unwrap();
                    Some(release_tx)
                };
                let requested = match case {
                    Case::DifferentFrequency => FrontendTuneRequest {
                        frequency: 1_087_840_000,
                        ..request.clone()
                    },
                    Case::DifferentTsid => FrontendTuneRequest {
                        stream_id: Some(0x4011),
                        ..request.clone()
                    },
                    _ => request.clone(),
                };
                let expected = if matches!(case, Case::NoDemux | Case::TwoOpen) {
                    Some(1)
                } else {
                    None
                };
                assert_eq!(
                    service
                        .frontend_txn()
                        .stable_locked_tune_reentry_generation(frontend, &requested)
                        .unwrap(),
                    expected,
                    "{profile:?} {case:?}"
                );
                if let Some(release) = release {
                    release.send(()).unwrap();
                    let outcome = service
                        .frontend_txn()
                        .request_worker_stop_for_join(
                            frontend,
                            FrontendWorkerKind::Tune,
                            maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::StopRequested,
                        )
                        .complete();
                    let expected_generation = if matches!(case, Case::OtherGeneration) {
                        2
                    } else {
                        1
                    };
                    assert!(
                        matches!(outcome,
                            FrontendWorkerStopOutcome::Completed {
                                frontend_id, kind: FrontendWorkerKind::Tune, generation,
                                result: Ok(()), cleanup_result: Ok(()), ..
                            } if frontend_id == frontend && generation == expected_generation
                        ),
                        "{outcome:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn shared_rail_stable_tune_reentry_reuses_existing_fixed_lease() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use maleicacid_tuner_hal2_device::FrontendSignalState;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbFailureKind, LnbLifecycleReason};
        use std::sync::{mpsc, Arc, Mutex};

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Peer {
            Unopened,
            Open,
            DropWithoutDemand,
            DropWithDemand,
            ReleasedDrop,
            Indeterminate,
        }

        for (profile, shared, peer) in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ]
        .into_iter()
        .flat_map(|profile| {
            [
                (false, Peer::Unopened),
                (true, Peer::Unopened),
                (true, Peer::Open),
                (true, Peer::DropWithoutDemand),
                (true, Peer::DropWithDemand),
                (true, Peer::ReleasedDrop),
                (true, Peer::Indeterminate),
            ]
            .map(|(shared, peer)| (profile, shared, peer))
        }) {
            let (mut service, object) = fixed_power_reentry_fixture(profile, shared, &dvb_adapter);
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let request = isdbs_tune_request();
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend_id, 1)
                .unwrap();
            service
                .frontend_txn()
                .commit_frontend_tune_after_fence(frontend_id, 1, request.clone())
                .unwrap();
            service
                .frontend_txn()
                .record_frontend_signal_state(frontend_id, 1, FrontendSignalState::Locked)
                .unwrap();
            service
                .frontend_txn()
                .record_frontend_tune_lock_qualified(frontend_id, 1)
                .unwrap();
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut service,
                frontend_id.0,
                FrontendWorkerKind::Tune,
                1,
                move |_| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                },
            )
            .unwrap();
            started_rx.recv().unwrap();
            assert_eq!(
                service
                    .frontend_txn()
                    .stable_locked_tune_reentry_generation(frontend_id, &request)
                    .unwrap(),
                Some(1)
            );
            if peer != Peer::Unopened {
                crate::tests::open_lnb(&mut service, 10002);
                if peer != Peer::DropWithoutDemand {
                    let prepared = service
                        .lnb_control_txn()
                        .prepare_voltage(10002, LnbVoltageRequest::Voltage15V)
                        .unwrap();
                    if peer == Peer::Indeterminate {
                        assert!(service
                            .lnb_control_txn()
                            .finish(
                                prepared.complete_for_test(LnbBackendApplyOutcome::Indeterminate)
                            )
                            .is_err());
                    } else {
                        service
                            .lnb_control_txn()
                            .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                    }
                }
                if matches!(
                    peer,
                    Peer::DropWithoutDemand | Peer::DropWithDemand | Peer::ReleasedDrop
                ) {
                    service
                        .lnb_mutation_context()
                        .record_lnb_drop_leak(10002)
                        .unwrap();
                    if peer == Peer::ReleasedDrop {
                        let prepared = service
                            .lnb_mutation_context()
                            .prepare_lnb_lifecycle_close(
                                LnbRuntimeId(10002),
                                LnbLifecycleReason::OwnerLoss,
                            )
                            .unwrap();
                        service
                            .lnb_mutation_context()
                            .finish_lnb_lifecycle_close(
                                prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                            )
                            .unwrap();
                    }
                }
            }
            assert_eq!(
                service.registry().lnb_committed_rail_voltage(lnb_id),
                if peer == Peer::Indeterminate {
                    None
                } else {
                    Some(LnbVoltage::Voltage15V)
                }
            );
            let runtime = Arc::new(Mutex::new(service));
            let (locked_tx, locked_rx) = mpsc::channel();
            let result = begin_frontend_tune(
                &runtime,
                object.object_id(),
                object.generation(),
                request,
                Arc::new(move |_, generation, notification| {
                    assert_eq!(notification, FrontendTuneNotification::Locked);
                    locked_tx.send(generation).unwrap();
                    Ok(())
                }),
            );
            if peer == Peer::Indeterminate {
                assert!(
                    matches!(
                        result,
                        Err(ObjectMethodUseCaseBuildError::Runtime(
                            HalError::InvalidState { .. }
                        ))
                    ),
                    "{profile:?} {peer:?}: {result:?}"
                );
                assert!(locked_rx.try_recv().is_err());
            } else {
                assert!(result.is_ok(), "{profile:?} {peer:?}: {result:?}");
                assert_eq!(
                    locked_rx
                        .recv_timeout(std::time::Duration::from_secs(2))
                        .unwrap(),
                    1
                );
            }
            let mut guard = runtime.lock().unwrap();
            let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
            if peer != Peer::Indeterminate {
                assert_eq!(lnb.state(), LnbRuntimeState::Open);
                assert_eq!(lnb.generation(), 1);
            }
            if peer == Peer::DropWithDemand {
                let other = guard.registry().lnb_runtime(LnbRuntimeId(10002)).unwrap();
                assert_eq!(other.state(), LnbRuntimeState::Quarantined);
                assert_eq!(other.public_voltage_demand(), Some(LnbVoltage::Voltage15V));
                assert_eq!(
                    other.last_failure().unwrap().kind,
                    LnbFailureKind::DropWithoutClose
                );
            }
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            let ticket = guard.frontend_txn().request_worker_stop_for_join(
                frontend_id,
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            drop(guard);
            release_tx.send(()).unwrap();
            assert!(matches!(
                ticket.complete(),
                FrontendWorkerStopOutcome::Completed {
                    cleanup_result: Ok(()),
                    ..
                }
            ));
        }
    }

    #[test]
    fn other_id_off_or_close_invalidates_fixed_begin_only_on_shared_rail() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use std::sync::{Arc, Mutex};

        for (shared_rail, second_node, close, non_voltage_operation) in [
            (true, "/dev/null"),
            (true, "/dev/zero"),
            (false, "/dev/zero"),
        ]
        .into_iter()
        .flat_map(|(shared_rail, second_node)| {
            [
                (false, None),
                (true, None),
                (false, Some(false)),
                (true, Some(true)),
            ]
            .map(|(close, operation)| (shared_rail, second_node, close, operation))
        }) {
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let other_id = LnbRuntimeId(10002);
            let mut service = power_profile_pair_runtime_on_device(
                LnbRegistryProfile::Px4Device15VOnly,
                "/dev/null",
                second_node,
                shared_rail,
            );
            let object = open_frontend(&mut service, frontend_id);
            crate::tests::acquire_probe_fixed_15v(&mut service, frontend_id, lnb_id);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                other_id.0,
                LnbVoltageRequest::Voltage15V,
            );
            if shared_rail {
                // 他方のOFFは現役固定給電を解除できない。
                assert!(service
                    .lnb_control_txn()
                    .prepare_voltage(other_id.0, LnbVoltageRequest::None)
                    .is_err());
            }
            let runtime = Arc::new(Mutex::new(service));
            if shared_rail {
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    frontend_id,
                    0,
                )
                .into_result()
                .unwrap();
            }
            let expected_voltage = if shared_rail {
                LnbVoltage::None
            } else {
                LnbVoltage::Voltage15V
            };
            {
                let mut guard = runtime.lock().unwrap();
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    (!shared_rail).then_some(lnb_id)
                );
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(LnbVoltage::Voltage15V)
                );
                if close {
                    let prepared = guard
                        .registry_mut_for_test()
                        .prepare_lnb_close(
                            other_id,
                            maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose,
                        )
                        .unwrap();
                    assert!(prepared.requires_backend_io());
                    guard
                        .registry_mut_for_test()
                        .finish_lnb_close(other_id, prepared, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                } else {
                    crate::tests::apply_public_voltage_for_test(
                        &mut guard,
                        other_id.0,
                        LnbVoltageRequest::None,
                    );
                }
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                // 同一レールの最後の要求だけが物理OFFを確定する。別基板には波及しない。
                assert_eq!(lnb.registry_state().voltage, expected_voltage);
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(expected_voltage)
                );
                assert_eq!(
                    guard
                        .registry()
                        .lnb_runtime(other_id)
                        .unwrap()
                        .registry_state()
                        .voltage,
                    LnbVoltage::None
                );
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(other_id),
                    Some(LnbVoltage::None)
                );
            }
            if let Some(position) = non_voltage_operation {
                // 未対応操作は自身の給電状態・レール確定値を変更しない。
                let mut guard = runtime.lock().unwrap();
                let result = if position {
                    guard
                        .lnb_control_txn()
                        .reject_unsupported_satellite_position(
                            lnb_id.0,
                            maleicacid_tuner_hal2_domain_request::LnbSetSatellitePositionRequest {
                                position: 0,
                            },
                        )
                } else {
                    guard.lnb_control_txn().reject_unsupported_tone(
                        lnb_id.0,
                        maleicacid_tuner_hal2_domain_request::LnbToneRequest::None,
                    )
                };
                assert!(matches!(result, Err(HalError::Unsupported(_))));
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(lnb.registry_state().voltage, expected_voltage);
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(expected_voltage)
                );
                assert!(!lnb.has_public_voltage_demand());
                continue;
            }
            // 同一レールでOFFした場合は /dev/null の再適用失敗に到達する。
            // 別レールのOFFでは自frontendの既存leaseを再利用できる。
            let preparation = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                &runtime,
                object.object_id(),
                object.generation(),
                None,
            );
            if shared_rail {
                assert!(preparation.is_err());
            } else {
                FrontendTuneScanTxn::finish_fixed_power_after_begin(
                    preparation.unwrap(),
                    Ok(()),
                    None,
                )
                .unwrap();
            }
            let guard = runtime.lock().unwrap();
            assert_eq!(
                guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                if shared_rail {
                    LnbRuntimeState::Quarantined
                } else {
                    LnbRuntimeState::Open
                }
            );
            if !shared_rail {
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(LnbVoltage::Voltage15V)
                );
            }
        }
    }

    #[test]
    fn failed_begin_honors_deferred_current_terminal_cleanup_before_worker_returns() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let registry = service.registry_mut_for_test();
            assert!(registry
                .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                .unwrap()
                .is_new());
            let reservation = registry.reserve_fixed_power_begin(frontend_id).unwrap();

            let runtime = Arc::new(Mutex::new(service));
            let worker_runtime = runtime.clone();
            let (terminal_tx, terminal_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut runtime.lock().unwrap(),
                frontend_id.0,
                kind,
                0,
                move |_| {
                    FrontendTuneScanTxn::accept_worker_terminal(
                        &worker_runtime,
                        FrontendWorkerTerminalEvent::new(
                            frontend_id,
                            0,
                            kind,
                            WorkerTerminalResult::Normal(()),
                            true,
                        ),
                    )
                    .unwrap();
                    terminal_tx.send(()).unwrap();
                    done_rx.recv().unwrap();
                    Ok(())
                },
            )
            .unwrap();
            terminal_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let primary = HalError::Unsupported("begin failed before replacing terminal worker");
            assert_eq!(
                FrontendTuneScanTxn::finish_fixed_power_after_begin(
                    FrontendFixedPowerPreparation::reserved(&runtime, reservation),
                    Err(primary.clone()),
                    None,
                ),
                Err(primary)
            );
            let ticket = {
                let mut guard = runtime.lock().unwrap();
                assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                guard.frontend_txn().request_worker_stop_for_join(
                    frontend_id,
                    kind,
                    FrontendWorkerCancelReason::StopRequested,
                )
            };
            done_tx.send(()).unwrap();
            assert!(matches!(
                ticket.complete(),
                FrontendWorkerStopOutcome::Completed {
                    cleanup_result: Ok(()),
                    ..
                }
            ));
        }
    }

    #[test]
    fn failed_begin_does_not_join_thread_local_teardown_under_service_lock() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;
        struct Teardown(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for Teardown {
            fn drop(&mut self) {
                // 試験の失敗・期限切れで観測側が消滅しても、TLS破棄中にpanicしない。
                // 同期の成立は試験本体で検査する。通知できた場合だけ解放を待つ。
                if self.0.send(()).is_ok() {
                    let _ = self.1.recv();
                }
            }
        }
        thread_local! {
            static TEARDOWN: std::cell::RefCell<Option<Teardown>> = const { std::cell::RefCell::new(None) };
        }
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for accepted in [false, true] {
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let registry = service.registry_mut_for_test();
                assert!(registry
                    .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                    .unwrap()
                    .is_new());
                let reservation = registry.reserve_fixed_power_begin(frontend_id).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let worker_runtime = runtime.clone();
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut runtime.lock().unwrap(),
                    frontend_id.0,
                    kind,
                    0,
                    move |_| {
                        if accepted {
                            FrontendTuneScanTxn::accept_worker_terminal(
                                &worker_runtime,
                                FrontendWorkerTerminalEvent::new(
                                    frontend_id,
                                    0,
                                    kind,
                                    WorkerTerminalResult::Normal(()),
                                    true,
                                ),
                            )
                            .unwrap();
                        }
                        TEARDOWN.with(|slot| {
                            *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx))
                        });
                        Ok(())
                    },
                )
                .unwrap();
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let failure_runtime = runtime.clone();
                let (result_tx, result_rx) = mpsc::channel();
                let begin = std::thread::spawn(move || {
                    result_tx
                        .send(FrontendTuneScanTxn::finish_fixed_power_after_begin(
                            FrontendFixedPowerPreparation::reserved(&failure_runtime, reservation),
                            Err(HalError::Unsupported("injected begin failure")),
                            None,
                        ))
                        .unwrap();
                });
                // TLS破棄を止めたまま失敗応答を観測する。失敗時も先にworkerを解放する。
                let result = result_rx.recv_timeout(Duration::from_secs(2));
                let before = runtime
                    .try_lock()
                    .ok()
                    .map(|guard| guard.registry().frontend_fixed_power_lnb(frontend_id));
                release_tx.send(()).unwrap();
                begin.join().unwrap();
                assert_eq!(
                    result.unwrap(),
                    Err(HalError::Unsupported("injected begin failure"))
                );
                assert_eq!(before, Some(if accepted { None } else { Some(lnb_id) }));
                let ticket = runtime
                    .lock()
                    .unwrap()
                    .frontend_txn()
                    .request_worker_stop_for_join(
                        frontend_id,
                        kind,
                        FrontendWorkerCancelReason::StopRequested,
                    );
                assert!(matches!(
                    ticket.complete(),
                    FrontendWorkerStopOutcome::Completed {
                        cleanup_result: Ok(()),
                        ..
                    }
                ));
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    frontend_id,
                    0,
                )
                .into_result()
                .unwrap();
                assert_eq!(
                    runtime
                        .lock()
                        .unwrap()
                        .registry()
                        .frontend_fixed_power_lnb(frontend_id),
                    None
                );
            }
        }
    }

    #[test]
    fn failed_begin_keeps_fixed_power_until_old_worker_cleanup_is_proven() {
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for cleanup_failed in [false, true] {
                let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let registry = runtime.registry_mut_for_test();
                assert!(registry
                    .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                    .unwrap()
                    .is_new());
                let prepared = registry
                    .prepare_lnb_state_apply(
                        lnb_id,
                        LnbElectricalState {
                            voltage: LnbVoltage::Voltage15V,
                            ..LnbElectricalState::safe()
                        },
                    )
                    .unwrap();
                registry
                    .finish_lnb_state_apply(lnb_id, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                let reservation = registry.reserve_fixed_power_begin(frontend_id).unwrap();
                let error = HalError::Unsupported("injected old worker stop failure");
                let old_error = error.clone();
                start_frontend_worker_fixture(&mut runtime, frontend_id.0, kind, 0, move |_| {
                    FrontendWorkerCompletion::new(
                        Ok(()),
                        if cleanup_failed {
                            Err(old_error)
                        } else {
                            Ok(())
                        },
                    )
                })
                .unwrap();
                runtime
                    .frontend_txn()
                    .fence_frontend_worker_replacement_generation(frontend_id, 1)
                    .unwrap();
                let outcome = runtime
                    .frontend_txn()
                    .request_worker_stop_for_join(
                        frontend_id,
                        kind,
                        FrontendWorkerCancelReason::SupersededByNewRequest,
                    )
                    .complete();
                assert!(
                    matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                        frontend_id: completed_id, kind: completed_kind, generation: 0,
                        exit: WorkerExit::Normal | WorkerExit::StopRequested(WorkerStopReason::Reconfigure),
                        result: Ok(()), cleanup_result, ..
                    } if *completed_id == frontend_id && *completed_kind == kind
                        && *cleanup_result == if cleanup_failed { Err(error.clone()) } else { Ok(()) }),
                    "{outcome:?}"
                );
                let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
                let result = FrontendTuneScanTxn::finish_fixed_power_after_begin(
                    FrontendFixedPowerPreparation::reserved(&runtime, reservation),
                    Err(error.clone()),
                    None,
                );
                let guard = runtime.lock().unwrap();
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    Some(lnb_id)
                );
                if cleanup_failed {
                    // 回収義務が残る間は /dev/null へのOFF ioctlに到達しない。
                    assert_eq!(result, Err(error));
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        LnbRuntimeState::Open
                    );
                } else {
                    // 回収成功ならOFFを実行し、実ioctl失敗により隔離状態とleaseを保持する。
                    assert!(matches!(result, Err(HalError::ComposedFailure { .. })));
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        LnbRuntimeState::Quarantined
                    );
                }
            }
        }
    }
}
