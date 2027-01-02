//! frontend 非同期worker slot所有。
//!
//! このmoduleは並行処理境界だけを所有する。tune/scan成功を装わず、呼び出し元がbackend jobを渡し、slotは完了・取消状態だけを記録する。
//! worker slotは完了・取消・失敗状態だけを保持し、実operationの成功を代用しない。

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, FrontendRuntimeId, FrontendTuneRequest, HalError,
    HalInternalKind,
};
use maleicacid_tuner_hal2_common::{PoisonTrackedMutex, RuntimeLockKind};
use maleicacid_tuner_hal2_control_core::{
    WorkerCleanupAuthority, WorkerCleanupProgress, WorkerCleanupRun, WorkerContext, WorkerExit,
    WorkerFailureDomain, WorkerRuntime, WorkerRuntimeCleanup, WorkerStopReason,
    WorkerTerminalResult,
};

use super::backend_worker::{
    FrontendBackendSession, FrontendBackendSubmitFailure, FrontendBackendSubmitTicket,
    FrontendBackendSubmitWait, FrontendBackendTunePlan,
};
use super::live_pump::FrontendLivePumpOwner;
use crate::runtime::thread_result_owner::{ThreadResultOwner, ThreadResultWaitFailure};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum FrontendWorkerKind {
    Tune,
    Scan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendWorkerCancelReason {
    StopRequested,
    SupersededByNewRequest,
    FrontendClosing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FrontendWorkerKey {
    pub frontend_id: FrontendRuntimeId,
    pub kind: FrontendWorkerKind,
}

#[derive(Debug, Eq, PartialEq)]
pub enum FrontendWorkerStartError {
    AlreadyRunning {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
    },
    #[cfg(test)]
    CompletedFailurePending {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        exit: WorkerExit,
        error: HalError,
    },
    SpawnFailed {
        error: HalError,
    },
}

/// 診断先へ渡す実終端の分類前事実。診断先はRegistry構築時に確定する。
#[derive(Clone, Debug)]
pub enum FrontendWorkerDiagnostic {
    OperationFailure(HalError),
    JoinObserverFailure(HalError),
    PanicOrJoinFailure,
}

type FrontendDiagnosticWrite = dyn Fn(FrontendRuntimeId, FrontendWorkerKind, u64, FrontendWorkerDiagnostic) -> Result<(), HalError>
    + Send
    + Sync;

// 診断先の変更口を終端や回収票へ公開しない。
#[derive(Clone)]
struct FrontendDiagnosticWriter(Arc<FrontendDiagnosticWrite>);

impl FrontendDiagnosticWriter {
    fn record_wait_failure(
        &self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        error: HalError,
    ) {
        FrontendDiagnosticDestination {
            writer: self.clone(),
            frontend_id,
            kind,
            generation,
        }
        .record(FrontendWorkerDiagnostic::JoinObserverFailure(error));
    }
}

impl std::fmt::Debug for FrontendDiagnosticWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrontendDiagnosticWriter")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
struct FrontendDiagnosticDestination {
    writer: FrontendDiagnosticWriter,
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
}

impl FrontendDiagnosticDestination {
    fn record(&self, diagnostic: FrontendWorkerDiagnostic) {
        // 既存sinkが記録失敗回数を保持する。物理回収結果は変更しない。
        let _diagnostic_result =
            (self.writer.0)(self.frontend_id, self.kind, self.generation, diagnostic);
    }

    fn record_operation(&self, result: &Result<(), HalError>, exit: WorkerExit) {
        if exit == WorkerExit::PanicOrJoinFailure {
            self.record(FrontendWorkerDiagnostic::PanicOrJoinFailure);
        } else if let Err(error) = result {
            self.record(FrontendWorkerDiagnostic::OperationFailure(error.clone()));
        }
    }
}

/// 操作結果とは独立した物理後片付けの証跡を既存の終端結果で運ぶ。
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct FrontendWorkerCompletion {
    pub result: Result<(), HalError>,
    pub cleanup_result: Result<(), HalError>,
}

impl FrontendWorkerCompletion {
    pub fn new(result: Result<(), HalError>, cleanup_result: Result<(), HalError>) -> Self {
        Self {
            result,
            cleanup_result,
        }
    }
}

impl From<Result<(), HalError>> for FrontendWorkerCompletion {
    fn from(result: Result<(), HalError>) -> Self {
        // 明示的な後片付け成功の証跡がない失敗は回収未確定とする。
        Self::new(result.clone(), result)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum FrontendWorkerStopOutcome {
    BackendSubmitFailed {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        failure: FrontendBackendSubmitFailure,
    },
    NotRunning,
    StopRequestFailed {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        reason: FrontendWorkerCancelReason,
        error: HalError,
    },
    Completed {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        exit: WorkerExit,
        result: Result<(), HalError>,
        cleanup_result: Result<(), HalError>,
    },
}

impl FrontendWorkerStopOutcome {
    // 回収不能時の既存保管値へ結果だけを引継ぐ。この引継ぎでは診断を記録しない。
    fn share_for_recovery(&self) -> Self {
        match self {
            Self::NotRunning => Self::NotRunning,
            Self::BackendSubmitFailed {
                frontend_id,
                kind,
                generation,
                failure,
            } => Self::BackendSubmitFailed {
                frontend_id: *frontend_id,
                kind: *kind,
                generation: *generation,
                failure: failure.clone(),
            },
            Self::StopRequestFailed {
                frontend_id,
                kind,
                generation,
                reason,
                error,
            } => Self::StopRequestFailed {
                frontend_id: *frontend_id,
                kind: *kind,
                generation: *generation,
                reason: *reason,
                error: error.clone(),
            },
            Self::Completed {
                frontend_id,
                kind,
                generation,
                exit,
                result,
                cleanup_result,
            } => Self::Completed {
                frontend_id: *frontend_id,
                kind: *kind,
                generation: *generation,
                exit: *exit,
                result: result.clone(),
                cleanup_result: cleanup_result.clone(),
            },
        }
    }

    fn backend_submit_completion(
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        result: Result<(), FrontendBackendSubmitFailure>,
    ) -> Self {
        match result {
            Ok(()) => Self::Completed {
                frontend_id,
                kind,
                generation,
                exit: WorkerExit::Normal,
                result: Ok(()),
                cleanup_result: Ok(()),
            },
            Err(failure) => Self::BackendSubmitFailed {
                frontend_id,
                kind,
                generation,
                failure,
            },
        }
    }
}

#[derive(Debug)]
struct FrontendWorkerDetachedJoin {
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    slot: FrontendWorkerSlot,
}

impl FrontendWorkerDetachedJoin {
    fn complete(&mut self, on_wait_failure: impl FnOnce(HalError)) -> FrontendWorkerStopOutcome {
        let (completion, exit) = self.slot.join_after_cancel(on_wait_failure);
        FrontendWorkerStopOutcome::Completed {
            frontend_id: self.frontend_id,
            kind: self.kind,
            generation: self.generation,
            exit,
            result: completion.result,
            cleanup_result: completion.cleanup_result,
        }
    }

    fn try_complete(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<FrontendWorkerStopOutcome>, HalError> {
        let Some((completion, exit)) = self.slot.completed_result(deadline)? else {
            return Ok(None);
        };
        Ok(Some(FrontendWorkerStopOutcome::Completed {
            frontend_id: self.frontend_id,
            kind: self.kind,
            generation: self.generation,
            exit,
            result: completion.result,
            cleanup_result: completion.cleanup_result,
        }))
    }

    fn wait_until_finished(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, ThreadResultWaitFailure> {
        #[cfg(test)]
        if self.slot.pending_completed.is_some() {
            return Ok(true);
        }
        let finished = self
            .slot
            .thread_result
            .as_ref()
            .ok_or_else(|| {
                ThreadResultWaitFailure::Terminal(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "終了待ち中にフロントエンドワーカーの結果所有者がありません",
                ))
            })?
            .wait_until_finished(deadline)?;
        if !finished {
            let phase = self.slot.stop_phase.load(Ordering::Acquire);
            let _diagnostic_result = writeln!(std::io::stderr(), "frontend stop phase=deadline last_phase={phase} frontend_id={} kind={:?} generation={} obligation=pending", self.frontend_id.0, self.kind, self.generation);
        }
        Ok(finished)
    }
}

#[derive(Debug)]
struct FrontendBackendSubmitDetachedJoin {
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    ticket: FrontendBackendSubmitTicket,
}

impl FrontendBackendSubmitDetachedJoin {
    fn complete(&mut self, on_wait_failure: impl FnOnce(HalError)) -> FrontendWorkerStopOutcome {
        FrontendWorkerStopOutcome::backend_submit_completion(
            self.frontend_id,
            self.kind,
            self.generation,
            self.ticket.complete_cleanup(on_wait_failure),
        )
    }

    fn try_complete(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<FrontendWorkerStopOutcome>, HalError> {
        Ok(self.ticket.try_complete_cleanup(deadline)?.map(|result| {
            FrontendWorkerStopOutcome::backend_submit_completion(
                self.frontend_id,
                self.kind,
                self.generation,
                result,
            )
        }))
    }

    fn wait_until_finished(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, ThreadResultWaitFailure> {
        self.ticket.wait_until_cleanup(deadline)
    }
}

#[derive(Debug)]
enum FrontendWorkerCleanup {
    Join(FrontendWorkerDetachedJoin),
    BackendSubmitPrepared {
        plan: FrontendBackendTunePlan,
        previous_request: Option<Box<FrontendTuneRequest>>,
    },
    BackendSubmitJoin(FrontendBackendSubmitDetachedJoin),
    Failed(FrontendWorkerStopOutcome),
}

impl FrontendWorkerCleanup {
    fn finish(
        &mut self,
        outcome: FrontendWorkerStopOutcome,
    ) -> WorkerCleanupProgress<FrontendWorkerStopOutcome> {
        let succeeded = match &outcome {
            FrontendWorkerStopOutcome::Completed { cleanup_result, .. } => cleanup_result.is_ok(),
            FrontendWorkerStopOutcome::BackendSubmitFailed { failure, .. } => {
                failure.rollback_succeeded
            }
            _ => false,
        };
        // 診断出力の成否で確定した物理回収を変更しない。
        let _diagnostic_result = writeln!(
            std::io::stderr(),
            "frontend stop phase=cleanup_final completed={succeeded} outcome={outcome:?}"
        );
        if succeeded {
            WorkerCleanupProgress::Completed(outcome)
        } else {
            if !matches!(self, Self::Join(join) if join.slot.quarantined_live_pump.get().is_some())
            {
                *self = Self::Failed(outcome.share_for_recovery());
            }
            WorkerCleanupProgress::Quarantined(outcome)
        }
    }

    fn complete(
        &mut self,
        on_wait_failure: impl FnOnce(HalError),
    ) -> WorkerCleanupProgress<FrontendWorkerStopOutcome> {
        let outcome = match self {
            Self::BackendSubmitPrepared { .. } => {
                return WorkerCleanupProgress::Completed(FrontendWorkerStopOutcome::NotRunning);
            }
            Self::Join(join) => join.complete(on_wait_failure),
            Self::BackendSubmitJoin(join) => join.complete(on_wait_failure),
            Self::Failed(outcome) => outcome.share_for_recovery(),
        };
        self.finish(outcome)
    }

    fn try_complete(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> Result<WorkerCleanupProgress<FrontendWorkerStopOutcome>, HalError> {
        let outcome = match self {
            Self::BackendSubmitPrepared { .. } => {
                return Ok(WorkerCleanupProgress::Completed(
                    FrontendWorkerStopOutcome::NotRunning,
                ));
            }
            Self::Join(join) => join.try_complete(deadline)?,
            Self::BackendSubmitJoin(join) => join.try_complete(deadline)?,
            Self::Failed(outcome) => Some(outcome.share_for_recovery()),
        };
        Ok(match outcome {
            Some(outcome) => self.finish(outcome),
            None => WorkerCleanupProgress::Pending,
        })
    }
}

#[derive(Debug)]
enum FrontendWorkerStopTicketKind {
    Immediate(FrontendWorkerStopOutcome),
    Retained {
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        reason: FrontendWorkerCancelReason,
        authority: WorkerCleanupAuthority<FrontendWorkerCleanup>,
    },
}

#[derive(Debug)]
#[must_use = "フロントエンドワーカー stop ticket must be completed or transferred to the reaper"]
pub struct FrontendWorkerStopTicket {
    kind: FrontendWorkerStopTicketKind,
    diagnostic_writer: Option<FrontendDiagnosticWriter>,
}

/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopTicket;
/// fn discard(ticket: FrontendWorkerStopTicket) { ticket.try_complete(); }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopTicket;
/// fn discard(ticket: FrontendWorkerStopTicket) { ticket.try_complete_immediate(); }
/// ```
#[derive(Debug)]
#[must_use = "保留中の停止票は回収または移管してください"]
pub enum FrontendWorkerStopPoll {
    Pending(FrontendWorkerStopTicket),
    PendingFailure {
        ticket: FrontendWorkerStopTicket,
        error: HalError,
    },
    Completed(FrontendWorkerStopOutcome),
}

/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_device::FrontendWorkerPreparedSubmitTicket;
/// fn discard(ticket: FrontendWorkerPreparedSubmitTicket) { ticket.submit_until(std::time::Instant::now()).unwrap(); }
/// ```
#[derive(Debug)]
#[must_use = "保留中の停止票は回収または移管してください"]
pub enum FrontendWorkerSubmitWait {
    Completed(Result<FrontendBackendSession, FrontendBackendSubmitFailure>),
    TimedOut(FrontendWorkerStopTicket),
    WaitFailed {
        ticket: FrontendWorkerStopTicket,
        error: HalError,
    },
}

fn cleanup_authority_failure(
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    reason: FrontendWorkerCancelReason,
    error: HalError,
    diagnostic_writer: Option<FrontendDiagnosticWriter>,
) -> FrontendWorkerStopOutcome {
    // 権限の拒否は実worker終端ではなく、停止要求結果に残す。
    if matches!(
        error,
        HalError::WorkerCleanupFailed {
            kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Superseded,
        }
    ) {
        return FrontendWorkerStopOutcome::StopRequestFailed {
            frontend_id,
            kind,
            generation,
            reason,
            error,
        };
    }
    let exit = if matches!(
        error,
        HalError::WorkerCleanupFailed {
            kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Interrupted,
        }
    ) {
        WorkerExit::PanicOrJoinFailure
    } else {
        WorkerExit::RuntimeFailure(WorkerFailureDomain::Signal.runtime_failure_kind())
    };
    let result = Err(error.clone());
    if let Some(writer) = diagnostic_writer {
        FrontendDiagnosticDestination {
            writer,
            frontend_id,
            kind,
            generation,
        }
        .record_operation(&result, exit);
    }
    FrontendWorkerStopOutcome::Completed {
        frontend_id,
        kind,
        generation,
        exit,
        result,
        cleanup_result: Err(error),
    }
}

/// 通常停止票や期限超過後の回収票を投入準備票の入口へ渡せない。
/// ```compile_fail,E0308
/// use maleicacid_tuner_hal2_device::{FrontendWorkerRegistry, FrontendWorkerStopTicket};
/// fn wrong_kind(registry: &mut FrontendWorkerRegistry, ticket: FrontendWorkerStopTicket) {
///     registry.start_with_prepared_submit(ticket, |_, _| Ok(()), |_| {}).unwrap();
/// }
/// ```
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopTicket;
/// fn wrong_kind(ticket: FrontendWorkerStopTicket) { ticket.submit_until(std::time::Instant::now()).unwrap(); }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_device::{FrontendWorkerPreparedSubmitTicket, FrontendWorkerStopTicket};
/// fn wrap(ticket: FrontendWorkerStopTicket) { let _ = FrontendWorkerPreparedSubmitTicket(ticket); }
/// ```
/// ```compile_fail,E0451
/// use maleicacid_tuner_hal2_device::FrontendWorkerPreparedSubmitTicket;
/// fn forge(ticket: FrontendWorkerPreparedSubmitTicket) { let _ = FrontendWorkerPreparedSubmitTicket { ..ticket }; }
/// ```
/// ```compile_fail,E0382
/// use maleicacid_tuner_hal2_device::FrontendWorkerPreparedSubmitTicket;
/// fn reuse(ticket: FrontendWorkerPreparedSubmitTicket) { let _ = ticket.complete(); let _ = ticket.submit(); }
/// ```
/// ```compile_fail,E0382
/// use maleicacid_tuner_hal2_device::FrontendWorkerPreparedSubmitTicket;
/// fn reuse(ticket: FrontendWorkerPreparedSubmitTicket) { let _ = ticket.submit(); let _ = ticket.complete(); }
/// ```
/// Backend投入の準備時だけ発行し、通常停止・期限超過の回収票からは生成できない。
#[derive(Debug)]
#[must_use = "準備済み投入票は実行または取消してください"]
pub struct FrontendWorkerPreparedSubmitTicket {
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    authority: WorkerCleanupAuthority<FrontendWorkerCleanup>,
    diagnostic_writer: Option<FrontendDiagnosticWriter>,
}

impl FrontendWorkerPreparedSubmitTicket {
    pub fn submit(
        self,
    ) -> Result<Result<FrontendBackendSession, FrontendBackendSubmitFailure>, HalError> {
        match self.submit_with(
            None,
            FrontendBackendSubmitTicket::start,
            FrontendBackendSubmitTicket::wait_until,
        )? {
            FrontendWorkerSubmitWait::Completed(result) => Ok(result),
            FrontendWorkerSubmitWait::TimedOut(_) => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "同期フロントエンドbackend submitが保留のままです",
            )),
            FrontendWorkerSubmitWait::WaitFailed { error, .. } => Err(error),
        }
    }

    pub fn submit_until(
        self,
        deadline: std::time::Instant,
    ) -> Result<FrontendWorkerSubmitWait, HalError> {
        self.submit_with(
            Some(deadline),
            FrontendBackendSubmitTicket::start,
            FrontendBackendSubmitTicket::wait_until,
        )
    }

    pub(super) fn submit_with(
        self,
        deadline: Option<std::time::Instant>,
        start: impl FnOnce(
            FrontendBackendTunePlan,
            Option<FrontendTuneRequest>,
        ) -> Result<FrontendBackendSubmitTicket, HalError>,
        wait_until: impl FnOnce(
            FrontendBackendSubmitTicket,
            std::time::Instant,
            &mut dyn FnMut(HalError),
        ) -> FrontendBackendSubmitWait,
    ) -> Result<FrontendWorkerSubmitWait, HalError> {
        let Self {
            frontend_id,
            kind,
            generation,
            authority,
            diagnostic_writer,
        } = self;
        let mut pending_error = None;
        let result = authority.execute(|value| {
            // 外部処理より先に結果不明の義務を置く。巻き戻し完了を観測するまで解除しない。
            let unknown = FrontendBackendSubmitFailure::indeterminate(
                generation,
                HalError::WorkerCleanupFailed {
                    kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Interrupted,
                },
            );
            let prepared = std::mem::replace(
                value,
                FrontendWorkerCleanup::Failed(FrontendWorkerStopOutcome::BackendSubmitFailed {
                    frontend_id,
                    kind,
                    generation,
                    failure: unknown.clone(),
                }),
            );
            let FrontendWorkerCleanup::BackendSubmitPrepared {
                plan,
                previous_request,
            } = prepared
            else {
                *value = prepared;
                return WorkerCleanupProgress::Quarantined(Err(unknown));
            };
            let ticket = match start(plan, previous_request.map(|request| *request)) {
                Ok(ticket) => ticket,
                Err(error) => {
                    // スレッド生成失敗では機器処理は開始されていない。
                    let mut failure =
                        FrontendBackendSubmitFailure::indeterminate(generation, error);
                    failure.rollback_succeeded = true;
                    return WorkerCleanupProgress::Completed(Err(failure));
                }
            };
            let mut on_wait_failure = |error| {
                if let Some(writer) = &diagnostic_writer {
                    writer.record_wait_failure(frontend_id, kind, generation, error);
                }
            };
            let wait = match deadline {
                Some(deadline) => wait_until(ticket, deadline, &mut on_wait_failure),
                None => FrontendBackendSubmitWait::Completed(ticket.wait(on_wait_failure)),
            };
            let ticket = match wait {
                FrontendBackendSubmitWait::Completed(result) => {
                    if let Err(failure) = &result {
                        if !failure.rollback_succeeded {
                            *value = FrontendWorkerCleanup::Failed(
                                FrontendWorkerStopOutcome::BackendSubmitFailed {
                                    frontend_id,
                                    kind,
                                    generation,
                                    failure: failure.clone(),
                                },
                            );
                            return WorkerCleanupProgress::Quarantined(result);
                        }
                    }
                    return WorkerCleanupProgress::Completed(result);
                }
                FrontendBackendSubmitWait::TimedOut(ticket) => ticket,
                FrontendBackendSubmitWait::WaitFailed { ticket, error } => {
                    pending_error = Some(error);
                    ticket
                }
            };
            *value = FrontendWorkerCleanup::BackendSubmitJoin(FrontendBackendSubmitDetachedJoin {
                frontend_id,
                kind,
                generation,
                ticket,
            });
            WorkerCleanupProgress::Pending
        })?;
        Ok(match result {
            WorkerCleanupRun::Completed(result) => FrontendWorkerSubmitWait::Completed(result),
            WorkerCleanupRun::Pending(authority) => {
                let ticket = FrontendWorkerStopTicket {
                    diagnostic_writer,
                    kind: FrontendWorkerStopTicketKind::Retained {
                        frontend_id,
                        kind,
                        generation,
                        reason: FrontendWorkerCancelReason::StopRequested,
                        authority,
                    },
                };
                match pending_error {
                    Some(error) => FrontendWorkerSubmitWait::WaitFailed { ticket, error },
                    None => FrontendWorkerSubmitWait::TimedOut(ticket),
                }
            }
        })
    }

    pub fn complete(self) -> FrontendWorkerStopOutcome {
        FrontendWorkerStopTicket {
            diagnostic_writer: self.diagnostic_writer,
            kind: FrontendWorkerStopTicketKind::Retained {
                frontend_id: self.frontend_id,
                kind: self.kind,
                generation: self.generation,
                reason: FrontendWorkerCancelReason::StopRequested,
                authority: self.authority,
            },
        }
        .complete()
    }
}

impl FrontendWorkerStopTicket {
    fn immediate(outcome: FrontendWorkerStopOutcome) -> Self {
        Self {
            kind: FrontendWorkerStopTicketKind::Immediate(outcome),
            diagnostic_writer: None,
        }
    }

    pub fn worker_generation(&self) -> Option<u64> {
        match &self.kind {
            FrontendWorkerStopTicketKind::Immediate(FrontendWorkerStopOutcome::NotRunning) => None,
            FrontendWorkerStopTicketKind::Immediate(
                FrontendWorkerStopOutcome::Completed { generation, .. }
                | FrontendWorkerStopOutcome::BackendSubmitFailed { generation, .. }
                | FrontendWorkerStopOutcome::StopRequestFailed { generation, .. },
            )
            | FrontendWorkerStopTicketKind::Retained { generation, .. } => Some(*generation),
        }
    }

    pub fn complete(self) -> FrontendWorkerStopOutcome {
        match self.kind {
            FrontendWorkerStopTicketKind::Immediate(outcome) => outcome,
            FrontendWorkerStopTicketKind::Retained {
                frontend_id,
                kind,
                generation,
                reason,
                authority,
            } => {
                let failure = match authority.execute(|cleanup| {
                    cleanup.complete(|error| {
                        if let Some(writer) = &self.diagnostic_writer {
                            writer.record_wait_failure(frontend_id, kind, generation, error);
                        }
                    })
                }) {
                    Ok(WorkerCleanupRun::Completed(outcome)) => return outcome,
                    Ok(WorkerCleanupRun::Pending(_)) => HalError::cleanup_failed(
                        "フロントエンドワーカー",
                        "同期完了処理が保留を返しました",
                    ),
                    Err(error) => error,
                };
                cleanup_authority_failure(
                    frontend_id,
                    kind,
                    generation,
                    reason,
                    failure,
                    self.diagnostic_writer,
                )
            }
        }
    }

    /// 保持された回収票には触れず、即時結果だけを取り出す。
    pub fn try_complete_immediate(self) -> FrontendWorkerStopPoll {
        match self.kind {
            FrontendWorkerStopTicketKind::Immediate(outcome) => {
                FrontendWorkerStopPoll::Completed(outcome)
            }
            kind @ FrontendWorkerStopTicketKind::Retained { .. } => {
                FrontendWorkerStopPoll::Pending(Self {
                    kind,
                    diagnostic_writer: self.diagnostic_writer,
                })
            }
        }
    }

    pub fn try_complete(self) -> FrontendWorkerStopPoll {
        self.try_complete_by(None)
    }

    pub fn try_complete_by(self, deadline: Option<std::time::Instant>) -> FrontendWorkerStopPoll {
        let diagnostic_writer = self.diagnostic_writer;
        match self.kind {
            FrontendWorkerStopTicketKind::Immediate(outcome) => {
                FrontendWorkerStopPoll::Completed(outcome)
            }
            FrontendWorkerStopTicketKind::Retained {
                frontend_id,
                kind,
                generation,
                reason,
                authority,
            } => {
                let mut pending_error = None;
                match authority.execute(|cleanup| match cleanup.try_complete(deadline) {
                    Ok(progress) => progress,
                    Err(error) => {
                        pending_error = Some(error);
                        WorkerCleanupProgress::Pending
                    }
                }) {
                    Ok(WorkerCleanupRun::Completed(outcome)) => {
                        FrontendWorkerStopPoll::Completed(outcome)
                    }
                    Ok(WorkerCleanupRun::Pending(authority)) => {
                        if let (Some(writer), Some(error)) = (&diagnostic_writer, &pending_error) {
                            writer.record_wait_failure(
                                frontend_id,
                                kind,
                                generation,
                                error.clone(),
                            );
                        }
                        let ticket = Self {
                            diagnostic_writer,
                            kind: FrontendWorkerStopTicketKind::Retained {
                                frontend_id,
                                kind,
                                generation,
                                reason,
                                authority,
                            },
                        };
                        match pending_error {
                            Some(error) => FrontendWorkerStopPoll::PendingFailure { ticket, error },
                            None => FrontendWorkerStopPoll::Pending(ticket),
                        }
                    }
                    Err(error) => FrontendWorkerStopPoll::Completed(cleanup_authority_failure(
                        frontend_id,
                        kind,
                        generation,
                        reason,
                        error,
                        diagnostic_writer,
                    )),
                }
            }
        }
    }

    pub fn wait_until_finished(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, HalError> {
        match &self.kind {
            FrontendWorkerStopTicketKind::Immediate(_) => Ok(true),
            FrontendWorkerStopTicketKind::Retained {
                frontend_id,
                kind,
                generation,
                authority,
                ..
            } => {
                let result = authority.inspect(|cleanup| match cleanup {
                    FrontendWorkerCleanup::Join(join) => join.wait_until_finished(deadline),
                    FrontendWorkerCleanup::BackendSubmitJoin(join) => {
                        join.wait_until_finished(deadline)
                    }
                    FrontendWorkerCleanup::Failed(_) => Ok(true),
                    FrontendWorkerCleanup::BackendSubmitPrepared { .. } => Ok(true),
                })?;
                match result {
                    Ok(finished) => Ok(finished),
                    Err(ThreadResultWaitFailure::Pending(error)) => {
                        if let Some(writer) = &self.diagnostic_writer {
                            writer.record_wait_failure(*frontend_id, *kind, *generation, error);
                        }
                        Ok(false)
                    }
                    Err(ThreadResultWaitFailure::Terminal(error)) => Err(error),
                }
            }
        }
    }
}

impl FrontendWorkerCancelReason {
    fn to_worker_stop_reason(self) -> WorkerStopReason {
        match self {
            FrontendWorkerCancelReason::StopRequested => WorkerStopReason::ExplicitClose,
            FrontendWorkerCancelReason::SupersededByNewRequest => WorkerStopReason::Reconfigure,
            FrontendWorkerCancelReason::FrontendClosing => WorkerStopReason::OwnerLoss,
        }
    }
}

// 既存worker所有者に従属する診断phase。資源状態とは独立している。
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
enum FrontendStopPhase {
    Running,
    CancelObserved,
    BackendStopStarted,
    BackendStopReturned,
    TerminalHandoff,
}

/// 稼働中のworker contextは終了結果を作成・確定する権限を持たない。
///
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_device::FrontendWorkerContext;
/// fn premature_terminal(context: FrontendWorkerContext) {
///     context.accept_terminal(true, || Ok(((), true))).unwrap();
/// }
/// ```
#[derive(Clone, Debug)]
pub struct FrontendWorkerContext {
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    control: WorkerContext,
    cancel_reason: Arc<PoisonTrackedMutex<Option<FrontendWorkerCancelReason>>>,
    // 診断専用。停止・再利用・回収完了の判定権限は持たない。
    stop_phase: Arc<AtomicU8>,
    quarantined_live_pump: Arc<OnceLock<(FrontendBackendSession, FrontendLivePumpOwner)>>,
}

/// worker本体の実結果から既存slotの終端受付にだけ発行する、一回の借用。
/// 稼働中contextから生成する入口はない。
///
/// ```compile_fail,E0451
/// use maleicacid_tuner_hal2_device::{FrontendWorkerContext, FrontendWorkerTerminal};
/// use std::sync::atomic::AtomicBool;
/// fn fabricated<'a>(ctx: &'a FrontendWorkerContext, flag: &'a AtomicBool) -> FrontendWorkerTerminal<'a> {
///     FrontendWorkerTerminal { context: ctx, physical_cleanup_accepted: flag, completion: Ok(()).into(), operation_failure: None }
/// }
/// ```
///
/// ```compile_fail,E0594
/// use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
/// fn replace_cleanup(terminal: &mut FrontendWorkerTerminal<'_>) {
///     terminal.completion().cleanup_result = Ok(());
/// }
/// ```
///
/// ```compile_fail,E0609
/// use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
/// fn skip_diagnostic(terminal: &FrontendWorkerTerminal<'_>) {
///     let _ = &terminal.completion().terminal_diagnostic_receipt;
/// }
/// ```
///
/// ```compile_fail,E0639
/// use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
/// fn fabricated_completion() -> FrontendWorkerCompletion {
///     FrontendWorkerCompletion { result: Ok(()), cleanup_result: Ok(()) }
/// }
/// ```
///
/// ```compile_fail,E0277
/// use maleicacid_tuner_hal2_device::{FrontendWorkerCompletion, FrontendWorkerTerminal};
/// fn clone_completion(terminal: &FrontendWorkerTerminal<'_>) {
///     let _: FrontendWorkerCompletion = <FrontendWorkerCompletion as Clone>::clone(terminal.completion());
/// }
/// ```
///
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
/// fn skip_diagnostic_from_result(terminal: &mut FrontendWorkerTerminal<'_>) {
///     terminal.completion().record_terminal_diagnostic_once(|| Ok(())).unwrap();
/// }
/// ```
///
/// ```compile_fail,E0277
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome;
/// fn clone_outcome(outcome: &FrontendWorkerStopOutcome) {
///     let _: FrontendWorkerStopOutcome = <FrontendWorkerStopOutcome as Clone>::clone(outcome);
/// }
/// ```
///
/// ```compile_fail,E0026
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome;
/// fn swap_receipts(left: &mut FrontendWorkerStopOutcome, right: &mut FrontendWorkerStopOutcome) {
///     if let (
///         FrontendWorkerStopOutcome::Completed { terminal_diagnostic_receipt: a, .. },
///         FrontendWorkerStopOutcome::Completed { terminal_diagnostic_receipt: b, .. },
///     ) = (left, right) {
///         std::mem::swap(a, b);
///     }
/// }
/// ```
///
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome;
/// fn skip_diagnostic(outcome: &mut FrontendWorkerStopOutcome) {
///     outcome.record_terminal_diagnostic_once(|| Ok(())).unwrap();
/// }
/// ```
///
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
/// fn skip_diagnostic(terminal: &mut FrontendWorkerTerminal<'_>) {
///     terminal.record_terminal_diagnostic_once(|| Ok(())).unwrap();
/// }
/// ```
///
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
/// fn alter(terminal: &mut FrontendWorkerTerminal<'_>) {
///     terminal.completion = Ok(()).into();
/// }
/// ```
pub struct FrontendWorkerTerminal<'a> {
    context: &'a FrontendWorkerContext,
    physical_cleanup_accepted: &'a AtomicBool,
    completion: FrontendWorkerCompletion,
    // 固定給電OFFは専用診断へ記録されるため、この終端処理中だけ操作障害を区別する。
    operation_failure: Option<HalError>,
}

impl FrontendWorkerTerminal<'_> {
    pub fn context(&self) -> &FrontendWorkerContext {
        self.context
    }

    pub fn completion(&self) -> &FrontendWorkerCompletion {
        &self.completion
    }

    // 終端受付では実workerの結果を置換せず、受付失敗だけを合成する。
    // 操作終端診断には受付失敗も含め、公開結果は回収側へ引き継ぐ。
    pub fn record_terminal_acceptance_failure(&mut self, error: HalError) {
        // 公開済みの物理回収証跡は取消さない。別処理が既にこの証跡でレールを
        // 解放していても、後段障害だけで回収義務を復活させない。
        if !self.physical_cleanup_accepted.load(Ordering::Acquire) {
            self.completion.cleanup_result = Err(
                match std::mem::replace(&mut self.completion.cleanup_result, Ok(())) {
                    Ok(()) => error.clone(),
                    Err(primary) => compose_primary_cleanup_failure(
                        "frontend worker cleanup and terminal acceptance both failed",
                        primary,
                        error.clone(),
                    ),
                },
            );
        }
        self.operation_failure = Some(match self.operation_failure.take() {
            Some(primary) => compose_primary_cleanup_failure(
                "frontend worker failure and terminal acceptance both failed",
                primary,
                error.clone(),
            ),
            None => error.clone(),
        });
        self.append_terminal_failure(
            "frontend worker failure and terminal acceptance both failed",
            error,
        );
    }

    /// 固定給電OFFの失敗はサービスの既存専用診断に記録済み。
    /// 操作終端診断用の障害情報は変更せず、公開結果だけに失敗を追加する。
    pub fn record_fixed_power_release_failure(&mut self, error: HalError) {
        self.append_terminal_failure(
            "frontend worker failure and fixed power release both failed",
            error,
        );
    }

    fn append_terminal_failure(&mut self, context: &'static str, error: HalError) {
        self.completion.result = Err(
            match std::mem::replace(&mut self.completion.result, Ok(())) {
                Ok(()) => error,
                Err(primary) => compose_primary_cleanup_failure(context, primary, error),
            },
        );
    }

    // ホストのservice runtime回帰で終端受付後の取消理由ロック障害を再現する。
    #[cfg(feature = "test-px4-session")]
    pub fn poison_cancel_reason_for_test(&self) {
        let reason = &self.context.cancel_reason;
        assert!(std::panic::catch_unwind(|| {
            let _guard = reason.lock().unwrap();
            panic!("取消理由ロックの汚染を注入");
        })
        .is_err());
    }

    /// serviceが現行終端を受理した状態ロック内でのみ呼ぶ。
    pub fn accept_physical_cleanup(&self) {
        if self.completion.cleanup_result.is_ok()
            && self.context.quarantined_live_pump.get().is_none()
        {
            self.physical_cleanup_accepted
                .store(true, Ordering::Release);
        }
    }
}

impl FrontendWorkerContext {
    /// workerの唯一の異常終了分岐から一度だけ呼び、直後に失敗結果を返す。
    /// cellはslotに従属し、終了結果の回収やcleanup ticketの隔離でも失われない。
    pub fn quarantine_failed_live_pump(
        &self,
        session: FrontendBackendSession,
        pump: FrontendLivePumpOwner,
    ) {
        pump.request_stop();
        self.quarantined_live_pump.get_or_init(|| (session, pump));
    }

    pub fn frontend_id(&self) -> FrontendRuntimeId {
        self.frontend_id
    }
    pub fn kind(&self) -> FrontendWorkerKind {
        self.kind
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// 状態ロック内では停止フラグだけを読み、停止観測の診断出力を行わない。
    pub fn cancel_pending(&self) -> bool {
        self.control.stop_requested()
    }
    pub fn cancel_requested(&self) -> bool {
        let requested = self.cancel_pending();
        if requested
            && self
                .stop_phase
                .compare_exchange(
                    FrontendStopPhase::Running as u8,
                    FrontendStopPhase::CancelObserved as u8,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        {
            self.log_stop_phase("cancel_observed");
        }
        requested
    }
    pub fn wait_until(&self, deadline: Option<std::time::Instant>) {
        self.control.wait_until(deadline)
    }

    pub(crate) fn wake(&self) {
        self.control.wake();
    }

    fn log_stop_phase(&self, phase: &str) {
        let _diagnostic_result = writeln!(
            std::io::stderr(),
            "frontend stop phase={phase} frontend_id={} kind={:?} generation={}",
            self.frontend_id.0,
            self.kind,
            self.generation
        );
    }

    /// 既存backend停止の境界だけを観測し、戻り値や所有権を変更しない。
    pub fn observe_backend_stop(
        &self,
        stop: impl FnOnce() -> Result<(), HalError>,
    ) -> Result<(), HalError> {
        self.stop_phase.store(
            FrontendStopPhase::BackendStopStarted as u8,
            Ordering::Release,
        );
        self.log_stop_phase("backend_stop_started");
        let started = std::time::Instant::now();
        let result = stop();
        self.stop_phase.store(
            FrontendStopPhase::BackendStopReturned as u8,
            Ordering::Release,
        );
        let _diagnostic_result = writeln!(std::io::stderr(), "frontend stop phase=backend_stop_returned frontend_id={} kind={:?} generation={} elapsed_us={} result={:?}",
            self.frontend_id.0, self.kind, self.generation, started.elapsed().as_micros(), result);
        result
    }

    pub fn cancel_reason(&self) -> Result<Option<FrontendWorkerCancelReason>, HalError> {
        self.cancel_reason
            .lock()
            .map(|guard| *guard)
            .map_err(HalError::LockPoisoned)
    }
}

#[derive(Debug)]
struct FrontendWorkerSlot {
    generation: u64,
    diagnostic_destination: Option<FrontendDiagnosticDestination>,
    // 終端受理済みの物理回収証跡。給電leaseの取得寿命とは独立し、slotとともに消える。
    physical_cleanup_accepted: Arc<AtomicBool>,
    cancel_reason: Arc<PoisonTrackedMutex<Option<FrontendWorkerCancelReason>>>,
    // 診断専用。停止・再利用・回収完了の判定権限は持たない。
    stop_phase: Arc<AtomicU8>,
    quarantined_live_pump: Arc<OnceLock<(FrontendBackendSession, FrontendLivePumpOwner)>>,
    thread_result: Option<ThreadResultOwner<(FrontendWorkerCompletion, WorkerExit)>>,
    #[cfg(test)]
    pending_completed: Option<(FrontendWorkerCompletion, WorkerExit)>,
}

impl FrontendWorkerSlot {
    fn owns_context(&self, context: &FrontendWorkerContext) -> bool {
        // 数値ID・世代だけでは別Registryの同じ値を持つslotを認証できない。
        // 既存のslot固有context資源を照合し、新たなauthorityは発行しない。
        self.generation == context.generation
            && Arc::ptr_eq(&self.quarantined_live_pump, &context.quarantined_live_pump)
    }

    fn request_stop_and_wake(&self) -> Result<(), HalError> {
        self.thread_result
            .as_ref()
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "フロントエンドワーカーの停止所有者がありません",
                )
            })?
            .request_stop();
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.thread_result
            .as_ref()
            .is_some_and(|owner| !owner.is_body_finished())
    }

    fn completed_result(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<(FrontendWorkerCompletion, WorkerExit)>, HalError> {
        #[cfg(test)]
        if let Some(completed) = self.pending_completed.take() {
            return Ok(Some(completed));
        }
        let Some(owner) = self.thread_result.as_mut() else {
            return Ok(None);
        };
        let Some(terminal) = owner.collect_terminal_if_finished(deadline)? else {
            return Ok(None);
        };
        self.thread_result = None;
        Ok(Some(self.checked_terminal(terminal)))
    }

    fn checked_terminal(
        &self,
        terminal: WorkerTerminalResult<(FrontendWorkerCompletion, WorkerExit)>,
    ) -> (FrontendWorkerCompletion, WorkerExit) {
        let synthetic = !matches!(&terminal, WorkerTerminalResult::Normal(_));
        let (mut completion, exit) = frontend_worker_terminal(terminal);
        let mut new_operation_failure = false;
        if self.quarantined_live_pump.get().is_some() && completion.cleanup_result.is_ok() {
            let error = HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend live pump remains in quarantine",
            );
            completion.cleanup_result = Err(error.clone());
            if completion.result.is_ok() {
                completion.result = Err(error);
                new_operation_failure = true;
            }
        }
        if synthetic || new_operation_failure {
            if let Some(destination) = &self.diagnostic_destination {
                destination.record_operation(&completion.result, exit);
            }
        }
        (completion, exit)
    }

    fn join_after_cancel(
        &mut self,
        on_wait_failure: impl FnOnce(HalError),
    ) -> (FrontendWorkerCompletion, WorkerExit) {
        #[cfg(test)]
        if let Some(completed) = self.pending_completed.take() {
            return completed;
        }
        let Some(owner) = self.thread_result.take() else {
            return self.checked_terminal(WorkerTerminalResult::RuntimeFailure(
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "フロントエンドワーカーの結果所有者がありません",
                ),
            ));
        };
        self.checked_terminal(owner.join_terminal_after_stop(on_wait_failure))
    }
}

fn owner_failure_exit(error: &HalError) -> WorkerExit {
    match error {
        HalError::WorkerLockPoisoned { .. }
        | HalError::LockPoisoned(_)
        | HalError::CleanupDiagnosticLockPoisoned { .. } => {
            WorkerExit::RuntimeFailure(WorkerFailureDomain::Signal.runtime_failure_kind())
        }
        _ => WorkerExit::RuntimeFailure(WorkerFailureDomain::Backend.runtime_failure_kind()),
    }
}

fn frontend_worker_terminal(
    terminal: WorkerTerminalResult<(FrontendWorkerCompletion, WorkerExit)>,
) -> (FrontendWorkerCompletion, WorkerExit) {
    match terminal {
        WorkerTerminalResult::Normal(completed) => completed,
        WorkerTerminalResult::StopRequested => (
            Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "フロントエンドワーカー終端結果にドメイン停止理由がありません",
            ))
            .into(),
            WorkerExit::RuntimeFailure(WorkerFailureDomain::Backend.runtime_failure_kind()),
        ),
        WorkerTerminalResult::RuntimeFailure(error) => {
            let exit = owner_failure_exit(&error);
            (Err(error).into(), exit)
        }
        WorkerTerminalResult::PanicOrJoinFailure => (
            Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "フロントエンドワーカーがpanicしたか、終了待ちに失敗しました",
            ))
            .into(),
            WorkerExit::PanicOrJoinFailure,
        ),
    }
}

#[derive(Debug)]
#[cfg_attr(any(test, feature = "test-px4-session"), derive(Default))]
pub struct FrontendWorkerRegistry {
    diagnostic_writer: Option<FrontendDiagnosticWriter>,
    slots: BTreeMap<FrontendWorkerKey, FrontendWorkerSlot>,
    cleanup: Vec<(
        FrontendWorkerKey,
        u64,
        WorkerRuntimeCleanup<FrontendWorkerCleanup>,
    )>,
}

impl FrontendWorkerRegistry {
    /// サービスの既存診断先をslot・回収票の発行に先立って固定する。
    pub fn with_diagnostic_writer(
        writer: impl Fn(
                FrontendRuntimeId,
                FrontendWorkerKind,
                u64,
                FrontendWorkerDiagnostic,
            ) -> Result<(), HalError>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            diagnostic_writer: Some(FrontendDiagnosticWriter(Arc::new(writer))),
            slots: BTreeMap::new(),
            cleanup: Vec::new(),
        }
    }

    pub fn has_cleanup_obligations(&self) -> bool {
        !self.slots.is_empty() || self.cleanup.iter().any(|(_, _, owner)| owner.is_pending())
    }

    /// 未回収の所有権を参照するだけで、サービス状態ロック下のjoinは行わない。
    pub fn has_uncollected_frontend_cleanup(
        &self,
        frontend_id: FrontendRuntimeId,
        kind: Option<FrontendWorkerKind>,
    ) -> bool {
        let matches = |key: &FrontendWorkerKey| {
            key.frontend_id == frontend_id && kind.map_or(true, |kind| key.kind == kind)
        };
        self.cleanup
            .iter()
            .any(|(key, _, owner)| matches(key) && owner.is_pending())
            || self.slots.iter().any(|(key, _slot)| {
                if !matches(key) {
                    return false;
                }
                #[cfg(test)]
                if let Some((completion, _)) = _slot.pending_completed.as_ref() {
                    return _slot.quarantined_live_pump.get().is_some()
                        || completion.cleanup_result.is_err();
                }
                true
            })
    }

    /// 発行済みcontextがこのRegistryの現行slotを所有するか確認する。
    pub fn owns_frontend_worker_context(&self, context: &FrontendWorkerContext) -> bool {
        self.slots
            .get(&FrontendWorkerKey {
                frontend_id: context.frontend_id,
                kind: context.kind,
            })
            .is_some_and(|slot| slot.owns_context(context))
    }

    pub fn has_frontend_cleanup_obligations(
        &self,
        frontend_id: FrontendRuntimeId,
        proven_generation: Option<u64>,
    ) -> bool {
        // detached/隔離回収義務はいかなる世代の証跡でも上書きしない。
        if self
            .cleanup
            .iter()
            .any(|(key, _, owner)| key.frontend_id == frontend_id && owner.is_pending())
        {
            return true;
        }
        self.slots.iter().any(|(key, slot)| {
            if key.frontend_id != frontend_id {
                return false;
            }
            if slot.quarantined_live_pump.get().is_some() {
                return true;
            }
            #[cfg(test)]
            if let Some((completion, _)) = slot.pending_completed.as_ref() {
                return completion.cleanup_result.is_err();
            }
            // 終端通知済みの現世代はworkerが戻る直前でも物理回収証跡を受理済み。
            !slot.physical_cleanup_accepted.load(Ordering::Acquire)
                && Some(slot.generation) != proven_generation
        })
    }

    fn issue_cleanup(
        &self,
        key: FrontendWorkerKey,
        generation: u64,
        reason: FrontendWorkerCancelReason,
        owner: &WorkerRuntimeCleanup<FrontendWorkerCleanup>,
    ) -> FrontendWorkerStopTicket {
        match owner.issue() {
            Ok(authority) => FrontendWorkerStopTicket {
                diagnostic_writer: self.diagnostic_writer.clone(),
                kind: FrontendWorkerStopTicketKind::Retained {
                    frontend_id: key.frontend_id,
                    kind: key.kind,
                    generation,
                    reason,
                    authority,
                },
            },
            Err(error) => {
                FrontendWorkerStopTicket::immediate(FrontendWorkerStopOutcome::StopRequestFailed {
                    frontend_id: key.frontend_id,
                    kind: key.kind,
                    generation,
                    reason,
                    error,
                })
            }
        }
    }

    pub fn prepare_backend_submit(
        &mut self,
        kind: FrontendWorkerKind,
        plan: FrontendBackendTunePlan,
        previous_request: Option<FrontendTuneRequest>,
    ) -> Result<FrontendWorkerPreparedSubmitTicket, HalError> {
        let (frontend_id, generation) = plan.worker_identity();
        self.cleanup.retain(|(_, _, owner)| owner.is_pending());
        let key = FrontendWorkerKey { frontend_id, kind };
        if self.cleanup.iter().any(|(pending, _, _)| *pending == key) {
            return Err(HalError::WorkerCleanupFailed {
                kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing,
            });
        }
        let owner = WorkerRuntime::retain_cleanup(FrontendWorkerCleanup::BackendSubmitPrepared {
            plan,
            previous_request: previous_request.map(Box::new),
        });
        let authority = owner.issue()?;
        self.cleanup.push((key, generation, owner));
        Ok(FrontendWorkerPreparedSubmitTicket {
            frontend_id,
            kind,
            generation,
            authority,
            diagnostic_writer: self.diagnostic_writer.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn retain_backend_submit_cleanup(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        ticket: FrontendBackendSubmitTicket,
    ) -> FrontendWorkerStopTicket {
        let key = FrontendWorkerKey { frontend_id, kind };
        let owner = WorkerRuntime::retain_cleanup(FrontendWorkerCleanup::BackendSubmitJoin(
            FrontendBackendSubmitDetachedJoin {
                frontend_id,
                kind,
                generation,
                ticket,
            },
        ));
        let ticket = self.issue_cleanup(
            key,
            generation,
            FrontendWorkerCancelReason::StopRequested,
            &owner,
        );
        self.cleanup.push((key, generation, owner));
        ticket
    }

    fn start_after_cleanup_gate<F, R, G>(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        job: F,
        finish: G,
    ) -> Result<(), FrontendWorkerStartError>
    where
        F: FnOnce(FrontendWorkerContext) -> R + Send + 'static,
        R: Into<FrontendWorkerCompletion>,
        G: FnOnce(&mut FrontendWorkerTerminal<'_>) + Send + 'static,
    {
        let key = FrontendWorkerKey { frontend_id, kind };
        if let Some(slot) = self.slots.get(&key) {
            return Err(FrontendWorkerStartError::AlreadyRunning {
                frontend_id,
                kind,
                generation: slot.generation,
            });
        }

        let cancel_reason = Arc::new(PoisonTrackedMutex::new(
            None,
            RuntimeLockKind::FrontendCancelReason,
        ));
        let quarantined_live_pump = Arc::new(OnceLock::new());
        let worker_live_pump = Arc::clone(&quarantined_live_pump);
        let worker_cancel_reason = Arc::clone(&cancel_reason);
        let stop_phase = Arc::new(AtomicU8::new(FrontendStopPhase::Running as u8));
        let worker_stop_phase = Arc::clone(&stop_phase);
        let physical_cleanup_accepted = Arc::new(AtomicBool::new(false));
        let worker_cleanup_accepted = Arc::clone(&physical_cleanup_accepted);
        let diagnostic_destination =
            self.diagnostic_writer
                .as_ref()
                .map(|writer| FrontendDiagnosticDestination {
                    writer: writer.clone(),
                    frontend_id,
                    kind,
                    generation,
                });
        let worker_diagnostic_destination = diagnostic_destination.clone();
        let thread_name: &'static str = "maleicacid-frontend-worker";
        let thread_result = ThreadResultOwner::start_controlled(thread_name, move |control| {
            let context = FrontendWorkerContext {
                frontend_id,
                kind,
                generation,
                control,
                cancel_reason: Arc::clone(&worker_cancel_reason),
                stop_phase: Arc::clone(&worker_stop_phase),
                quarantined_live_pump: Arc::clone(&worker_live_pump),
            };
            let completion = job(context.clone()).into();
            // 本体が実際の後片付け結果を返した後だけ、正規終端受付専用の証跡を発行する。
            let mut terminal = FrontendWorkerTerminal {
                context: &context,
                physical_cleanup_accepted: &worker_cleanup_accepted,
                operation_failure: completion.result.as_ref().err().cloned(),
                completion,
            };
            finish(&mut terminal);
            let exit = match &terminal.completion.result {
                Ok(()) => match worker_cancel_reason.lock() {
                    Ok(guard) => (*guard)
                        .map(|reason| WorkerExit::StopRequested(reason.to_worker_stop_reason()))
                        .unwrap_or(WorkerExit::Normal),
                    Err(poison) => {
                        // 既受理の物理回収を取り消さず、後段障害を操作終端診断と公開結果に追加する。
                        terminal.record_terminal_acceptance_failure(HalError::LockPoisoned(poison));
                        WorkerExit::RuntimeFailure(WorkerFailureDomain::Signal.runtime_failure_kind())
                    }
                },
                Err(error) => owner_failure_exit(error),
            };
            let completion = terminal.completion;
            let result = &completion.result;
            worker_stop_phase.store(FrontendStopPhase::TerminalHandoff as u8, Ordering::Release);
            let _diagnostic_result = writeln!(std::io::stderr(), "frontend stop phase=terminal_handoff frontend_id={} kind={kind:?} generation={generation} result={result:?}", frontend_id.0);
            // 終端受付も完了した実結果だけを発行前に診断する。panicなら回収側がJoinを記録する。
            if let (Some(destination), Some(error)) = (worker_diagnostic_destination.as_ref(), terminal.operation_failure) {
                destination.record(FrontendWorkerDiagnostic::OperationFailure(error));
            }
            Ok((completion, exit))
        })
        .map_err(|error| FrontendWorkerStartError::SpawnFailed { error })?;

        self.slots.insert(
            key,
            FrontendWorkerSlot {
                generation,
                diagnostic_destination,
                physical_cleanup_accepted,
                cancel_reason,
                stop_phase,
                quarantined_live_pump,
                thread_result: Some(thread_result),
                #[cfg(test)]
                pending_completed: None,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub fn start<F, R>(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        generation: u64,
        job: F,
    ) -> Result<(), FrontendWorkerStartError>
    where
        F: FnOnce(FrontendWorkerContext) -> R + Send + 'static,
        R: Into<FrontendWorkerCompletion>,
    {
        let key = FrontendWorkerKey { frontend_id, kind };
        self.cleanup.retain(|(_, _, owner)| owner.is_pending());
        if let Some((_, generation, _)) =
            self.cleanup.iter().find(|(pending, _, _)| *pending == key)
        {
            return Err(FrontendWorkerStartError::AlreadyRunning {
                frontend_id,
                kind,
                generation: *generation,
            });
        }
        let mut remove_finished_success = false;
        if let Some(slot) = self.slots.get_mut(&key) {
            match slot.completed_result(None).expect("test worker poll") {
                Some((
                    FrontendWorkerCompletion {
                        result: Ok(()),
                        cleanup_result: Ok(()),
                        ..
                    },
                    _exit,
                )) => {
                    // 正常終了済みworkerは置換できる。mutable borrowを解放してから
                    // 旧slotを削除する。
                    remove_finished_success = true;
                }
                Some((completion, exit)) => {
                    let generation = slot.generation;
                    let error = completion
                        .result
                        .clone()
                        .err()
                        .or_else(|| completion.cleanup_result.clone().err())
                        .unwrap_or_else(|| {
                            HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "frontend worker completion mismatch",
                            )
                        });
                    slot.pending_completed = Some((completion, exit));
                    return Err(FrontendWorkerStartError::CompletedFailurePending {
                        frontend_id,
                        kind,
                        generation,
                        exit,
                        error,
                    });
                }
                None => {
                    return Err(FrontendWorkerStartError::AlreadyRunning {
                        frontend_id,
                        kind,
                        generation: slot.generation,
                    });
                }
            }
        }
        if remove_finished_success {
            self.slots.remove(&key);
        }

        self.start_after_cleanup_gate(frontend_id, kind, generation, job, |_| {})
    }

    pub fn start_with_prepared_submit<F, R, G>(
        &mut self,
        ticket: FrontendWorkerPreparedSubmitTicket,
        job: F,
        finish: G,
    ) -> Result<(), FrontendWorkerStartError>
    where
        F: FnOnce(FrontendWorkerContext, FrontendWorkerPreparedSubmitTicket) -> R + Send + 'static,
        R: Into<FrontendWorkerCompletion>,
        G: FnOnce(&mut FrontendWorkerTerminal<'_>) + Send + 'static,
    {
        let frontend_id = ticket.frontend_id;
        let kind = ticket.kind;
        let generation = ticket.generation;
        let authority = &ticket.authority;
        let key = FrontendWorkerKey { frontend_id, kind };

        self.cleanup.retain(|(_, _, owner)| owner.is_pending());
        let mut owns_prepared_obligation = false;
        for (pending, pending_generation, owner) in &self.cleanup {
            if *pending != key {
                continue;
            }
            if *pending_generation == generation {
                match owner.owns_current_authority(authority) {
                    Ok(true) => {
                        owns_prepared_obligation = true;
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        return Err(FrontendWorkerStartError::SpawnFailed { error });
                    }
                }
            }
            return Err(FrontendWorkerStartError::AlreadyRunning {
                frontend_id,
                kind,
                generation: *pending_generation,
            });
        }
        if !owns_prepared_obligation {
            return Err(FrontendWorkerStartError::AlreadyRunning {
                frontend_id,
                kind,
                generation,
            });
        }

        self.start_after_cleanup_gate(
            frontend_id,
            kind,
            generation,
            move |ctx| job(ctx, ticket),
            finish,
        )
    }

    pub fn request_stop_for_join(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        reason: FrontendWorkerCancelReason,
    ) -> FrontendWorkerStopTicket {
        let key = FrontendWorkerKey { frontend_id, kind };
        self.cleanup.retain(|(_, _, owner)| owner.is_pending());
        let Some(slot) = self.slots.remove(&key) else {
            if let Some((_, generation, owner)) =
                self.cleanup.iter().find(|(pending, _, _)| *pending == key)
            {
                return self.issue_cleanup(key, *generation, reason, owner);
            }
            return FrontendWorkerStopTicket::immediate(FrontendWorkerStopOutcome::NotRunning);
        };

        let generation = slot.generation;
        if slot.is_running() {
            let cancel_reason = Arc::clone(&slot.cancel_reason);
            let mut guard = match cancel_reason.lock() {
                Ok(guard) => guard,
                Err(poison) => {
                    self.slots.insert(key, slot);
                    return FrontendWorkerStopTicket::immediate(
                        FrontendWorkerStopOutcome::StopRequestFailed {
                            frontend_id,
                            kind,
                            generation,
                            reason,
                            error: HalError::LockPoisoned(poison),
                        },
                    );
                }
            };
            *guard = Some(reason);
            drop(guard);
            if let Err(error) = slot.request_stop_and_wake() {
                self.slots.insert(key, slot);
                return FrontendWorkerStopTicket::immediate(
                    FrontendWorkerStopOutcome::StopRequestFailed {
                        frontend_id,
                        kind,
                        generation,
                        reason,
                        error,
                    },
                );
            }
        }
        let owner = WorkerRuntime::retain_cleanup(FrontendWorkerCleanup::Join(
            FrontendWorkerDetachedJoin {
                frontend_id,
                kind,
                generation,
                slot,
            },
        ));
        let ticket = self.issue_cleanup(key, generation, reason, &owner);
        self.cleanup.push((key, generation, owner));
        ticket
    }

    #[cfg(test)]
    pub fn take_completed(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
    ) -> Option<FrontendWorkerStopOutcome> {
        let key = FrontendWorkerKey { frontend_id, kind };
        let slot = self.slots.get_mut(&key)?;
        let (completion, exit) = slot.completed_result(None).expect("test worker poll")?;
        let generation = slot.generation;
        let retained =
            completion.cleanup_result.is_err() || slot.quarantined_live_pump.get().is_some();
        let mut slot = self.slots.remove(&key)?;
        let outcome = FrontendWorkerStopOutcome::Completed {
            frontend_id,
            kind,
            generation,
            exit,
            result: completion.result.clone(),
            cleanup_result: completion.cleanup_result.clone(),
        };
        if retained {
            slot.pending_completed = Some((completion, exit));
            let owner = WorkerRuntime::retain_cleanup(FrontendWorkerCleanup::Join(
                FrontendWorkerDetachedJoin {
                    frontend_id,
                    kind,
                    generation,
                    slot,
                },
            ));
            self.cleanup.push((key, generation, owner));
        }
        Some(outcome)
    }

    pub fn running_generation(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
    ) -> Option<u64> {
        let key = FrontendWorkerKey { frontend_id, kind };
        let slot = self.slots.get(&key)?;
        slot.is_running().then_some(slot.generation)
    }

    #[cfg(test)]
    pub fn clear_finished(&mut self) {
        let keys: Vec<_> = self
            .slots
            .iter_mut()
            .filter_map(|(key, slot)| {
                match slot.completed_result(None).expect("test worker poll") {
                    Some((
                        FrontendWorkerCompletion {
                            result: Ok(()),
                            cleanup_result: Ok(()),
                            ..
                        },
                        _exit,
                    )) => Some(*key),
                    Some(completed) => {
                        slot.pending_completed = Some(completed);
                        None
                    }
                    None => None,
                }
            })
            .collect();
        for key in keys {
            self.slots.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_generation_does_not_join_thread_local_teardown() {
        struct Teardown(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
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
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                2,
                move |_| {
                    TEARDOWN
                        .with(|slot| *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx)));
                    Ok(())
                },
            )
            .unwrap();
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let query = std::thread::spawn(move || {
            let result =
                registry.running_generation(FrontendRuntimeId(1), FrontendWorkerKind::Tune);
            result_tx.send(result).unwrap();
            registry
        });
        let result = result_rx.recv_timeout(std::time::Duration::from_millis(300));
        release_tx.send(()).unwrap();
        let mut registry = query.join().unwrap();
        assert_eq!(result.unwrap(), None);
        assert!(matches!(
            registry
                .request_stop_for_join(
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested
                )
                .complete(),
            FrontendWorkerStopOutcome::Completed {
                cleanup_result: Ok(()),
                ..
            }
        ));
    }

    #[test]
    fn worker_operation_failure_does_not_retain_completed_cleanup() {
        for collect in [false, true] {
            let mut registry = FrontendWorkerRegistry::default();
            let primary = HalError::Unsupported("worker body failure");
            let error = primary.clone();
            registry
                .start(
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    1,
                    move |_| FrontendWorkerCompletion {
                        result: Err(error),
                        cleanup_result: Ok(()),
                    },
                )
                .unwrap();
            let outcome = if collect {
                let deadline = std::time::Instant::now() + Duration::from_secs(1);
                loop {
                    if let Some(outcome) =
                        registry.take_completed(FrontendRuntimeId(1), FrontendWorkerKind::Tune)
                    {
                        break outcome;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
            } else {
                registry
                    .request_stop_for_join(
                        FrontendRuntimeId(1),
                        FrontendWorkerKind::Tune,
                        FrontendWorkerCancelReason::FrontendClosing,
                    )
                    .complete()
            };
            assert!(
                matches!(outcome, FrontendWorkerStopOutcome::Completed { result: Err(error), cleanup_result: Ok(()), .. } if error == primary)
            );
            assert!(!registry.has_cleanup_obligations());
            assert!(registry
                .start(
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    2,
                    |_| Ok(())
                )
                .is_ok());
        }
    }

    #[test]
    fn collected_unknown_cleanup_retains_obligation() {
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                1,
                |_| -> Result<(), HalError> { panic!("join result unknown") },
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(outcome) =
                registry.take_completed(FrontendRuntimeId(1), FrontendWorkerKind::Tune)
            {
                assert!(matches!(
                    outcome,
                    FrontendWorkerStopOutcome::Completed {
                        cleanup_result: Err(_),
                        exit: WorkerExit::PanicOrJoinFailure,
                        ..
                    }
                ));
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(registry.has_cleanup_obligations());
        assert!(registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                2,
                |_| Ok(())
            )
            .is_err());
    }

    #[test]
    fn cancel_reason_poison_survives_stop_and_worker_completion() {
        let mut registry = FrontendWorkerRegistry::default();
        let (done, wait) = std::sync::mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                3,
                move |context| {
                    wait.recv().unwrap();
                    context.cancel_reason()?;
                    Ok(())
                },
            )
            .unwrap();
        let key = FrontendWorkerKey {
            frontend_id: FrontendRuntimeId(7),
            kind: FrontendWorkerKind::Tune,
        };
        let reason = Arc::clone(&registry.slots.get(&key).unwrap().cancel_reason);
        let _ = std::panic::catch_unwind(|| {
            let _guard = reason.lock().unwrap();
            panic!("汚染を注入");
        });
        for _ in 0..2 {
            let outcome = registry
                .request_stop_for_join(
                    FrontendRuntimeId(7),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested,
                )
                .complete();
            assert!(
                matches!(outcome, FrontendWorkerStopOutcome::StopRequestFailed { error: HalError::LockPoisoned(p), .. } if p.lock == RuntimeLockKind::FrontendCancelReason)
            );
        }
        done.send(()).unwrap();
        let (completion, exit) = registry
            .slots
            .remove(&key)
            .unwrap()
            .join_after_cancel(|error| panic!("unexpected join wait failure: {error:?}"));
        let result = completion.result;
        assert!(
            matches!(result, Err(HalError::LockPoisoned(p)) if p.lock == RuntimeLockKind::FrontendCancelReason)
        );
        assert_eq!(
            exit,
            WorkerExit::RuntimeFailure(WorkerFailureDomain::Signal.runtime_failure_kind())
        );
    }

    use super::*;
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    fn submit_plan() -> FrontendBackendTunePlan {
        submit_plan_generation(1)
    }

    fn submit_plan_generation(generation: u64) -> FrontendBackendTunePlan {
        use maleicacid_tuner_hal2_common::{
            FrontendBackendKind, FrontendDevicePath, FrontendIsdbtPartialReceptionRequirement,
            FrontendSystem,
        };
        FrontendBackendTunePlan::new(
            FrontendRuntimeId(7),
            generation,
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/unused-submit-test"),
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
    }

    #[test]
    fn worker_owned_submit_completes_without_a_caller_deadline() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        let result = ticket.submit().unwrap();
        assert!(matches!(
            result,
            Err(FrontendBackendSubmitFailure {
                rollback_succeeded: true,
                ..
            })
        ));
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn abandoned_prepared_submit_keeps_obligation_and_can_be_cancelled() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        std::mem::forget(ticket);
        assert!(registry.has_cleanup_obligations());
        assert!(registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .is_err());
        let cancellation = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(
            cancellation.complete(),
            FrontendWorkerStopOutcome::NotRunning
        );
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn matching_prepared_submit_authorizes_its_worker_start() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        registry
            .start_with_prepared_submit(
                ticket,
                move |ctx, ticket| {
                    started_tx.send(ctx.generation()).unwrap();
                    assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(started_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 1);
        for _ in 0..100 {
            if let Some(outcome) =
                registry.take_completed(FrontendRuntimeId(7), FrontendWorkerKind::Tune)
            {
                assert!(matches!(
                    outcome,
                    FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
                ));
                assert!(!registry.has_cleanup_obligations());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("準備済み投入を引き継いだワーカーが完了しませんでした");
    }

    #[test]
    fn stale_prepared_submit_authority_does_not_authorize_worker_start() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        let key = FrontendWorkerKey {
            frontend_id: FrontendRuntimeId(7),
            kind: FrontendWorkerKind::Tune,
        };
        let (_, generation, owner) = registry
            .cleanup
            .iter()
            .find(|(pending, _, _)| *pending == key)
            .unwrap();
        let newer_authority = owner.issue().unwrap();
        assert_eq!(*generation, 1);

        assert!(matches!(
            registry.start_with_prepared_submit(ticket, |_, _| Ok(()), |_| {}),
            Err(FrontendWorkerStartError::AlreadyRunning { generation: 1, .. })
        ));

        let newer = FrontendWorkerStopTicket {
            diagnostic_writer: None,
            kind: FrontendWorkerStopTicketKind::Retained {
                frontend_id: FrontendRuntimeId(7),
                kind: FrontendWorkerKind::Tune,
                generation: 1,
                reason: FrontendWorkerCancelReason::StopRequested,
                authority: newer_authority,
            },
        };
        assert_eq!(newer.complete(), FrontendWorkerStopOutcome::NotRunning);
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn pending_stop_polls_preserve_the_actual_cleanup_diagnostic_destination() {
        use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
        use std::sync::atomic::AtomicUsize;

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for interrupted in [false, true] {
                for immediate in [false, true] {
                    for checks in [0, 1, 3] {
                        for final_poll in [false, true] {
                            let attempts = Arc::new(AtomicUsize::new(0));
                            let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
                            let writer_attempts = Arc::clone(&attempts);
                            let writer_records = Arc::clone(&recorded);
                            let mut registry = FrontendWorkerRegistry::with_diagnostic_writer(
                                move |frontend_id, worker_kind, generation, diagnostic| {
                                    if interrupted
                                        && writer_attempts.fetch_add(1, Ordering::Relaxed) == 0
                                    {
                                        // Join結果の記録処理中の実回収を中断する。
                                        panic!("回収処理中断 (診断先の試験障害)");
                                    }
                                    writer_records.lock().unwrap().push((
                                        frontend_id,
                                        worker_kind,
                                        generation,
                                        diagnostic,
                                    ));
                                    Ok(())
                                },
                            );
                            let (started_tx, started_rx) = mpsc::channel();
                            let (release_tx, release_rx) = mpsc::channel();
                            registry
                                .start(FrontendRuntimeId(7), kind, 12, move |_| {
                                    started_tx.send(()).unwrap();
                                    release_rx.recv().unwrap();
                                    assert!(!interrupted, "実worker panic");
                                    Ok(())
                                })
                                .unwrap();
                            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let mut ticket = registry.request_stop_for_join(
                                FrontendRuntimeId(7),
                                kind,
                                FrontendWorkerCancelReason::StopRequested,
                            );
                            let expected_writer = &registry.diagnostic_writer.as_ref().unwrap().0;
                            for _ in 0..checks {
                                assert!(Arc::ptr_eq(
                                    &ticket.diagnostic_writer.as_ref().unwrap().0,
                                    expected_writer,
                                ));
                                let poll = if immediate {
                                    ticket.try_complete_immediate()
                                } else {
                                    ticket.try_complete()
                                };
                                let FrontendWorkerStopPoll::Pending(pending) = poll else {
                                    panic!("worker解放前の回収は保留される");
                                };
                                ticket = pending;
                                assert!(registry.has_cleanup_obligations());
                                assert!(recorded.lock().unwrap().is_empty());
                            }
                            assert!(Arc::ptr_eq(
                                &ticket.diagnostic_writer.as_ref().unwrap().0,
                                expected_writer,
                            ));
                            release_tx.send(()).unwrap();
                            let outcome = if final_poll {
                                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                                loop {
                                    match ticket.try_complete() {
                                        FrontendWorkerStopPoll::Completed(outcome) => {
                                            break outcome
                                        }
                                        FrontendWorkerStopPoll::Pending(pending) => {
                                            assert!(std::time::Instant::now() < deadline);
                                            assert!(Arc::ptr_eq(
                                                &pending.diagnostic_writer.as_ref().unwrap().0,
                                                expected_writer,
                                            ));
                                            ticket = pending;
                                            std::thread::yield_now();
                                        }
                                        FrontendWorkerStopPoll::PendingFailure {
                                            error, ..
                                        } => {
                                            panic!("unexpected wait failure: {error:?}");
                                        }
                                    }
                                }
                            } else {
                                ticket.complete()
                            };

                            if interrupted {
                                let error = HalError::WorkerCleanupFailed {
                                    kind: WorkerCleanupFailureKind::Interrupted,
                                };
                                assert!(matches!(outcome, FrontendWorkerStopOutcome::Completed {
                                    frontend_id: FrontendRuntimeId(7), kind: returned_kind, generation: 12,
                                    exit: WorkerExit::PanicOrJoinFailure,
                                    result: Err(ref primary), cleanup_result: Err(ref cleanup),
                                } if returned_kind == kind && primary == &error && cleanup == &error));
                                assert!(registry.has_cleanup_obligations());
                                assert!(matches!(
                                    registry
                                        .request_stop_for_join(
                                            FrontendRuntimeId(7),
                                            kind,
                                            FrontendWorkerCancelReason::FrontendClosing
                                        )
                                        .complete(),
                                    FrontendWorkerStopOutcome::StopRequestFailed {
                                        error: HalError::WorkerCleanupFailed {
                                            kind: WorkerCleanupFailureKind::Quarantined
                                        },
                                        ..
                                    }
                                ));
                                assert_eq!(attempts.load(Ordering::Relaxed), 2);
                                assert!(matches!(
                                    recorded.lock().unwrap().as_slice(),
                                    [(FrontendRuntimeId(7), actual_kind, 12, FrontendWorkerDiagnostic::PanicOrJoinFailure)]
                                    if *actual_kind == kind
                                ));
                            } else {
                                assert!(matches!(outcome, FrontendWorkerStopOutcome::Completed {
                                    frontend_id: FrontendRuntimeId(7), kind: returned_kind, generation: 12,
                                    result: Ok(()), cleanup_result: Ok(()), ..
                                } if returned_kind == kind));
                                assert!(!registry.has_cleanup_obligations());
                                assert!(recorded.lock().unwrap().is_empty());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cleanup_issue_refusals_follow_real_owner_phase_without_running_callback() {
        use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for cleanup_failed in [false, true] {
                let mut registry = FrontendWorkerRegistry::default();
                let (started, starting) = mpsc::channel();
                let (release_worker, wait_worker) = mpsc::channel();
                registry
                    .start(FrontendRuntimeId(7), kind, 12, move |_| {
                        started.send(()).unwrap();
                        wait_worker.recv().unwrap();
                        FrontendWorkerCompletion::new(
                            Ok(()),
                            if cleanup_failed {
                                Err(HalError::Unsupported("実worker後片付け失敗"))
                            } else {
                                Ok(())
                            },
                        )
                    })
                    .unwrap();
                starting.recv_timeout(Duration::from_secs(2)).unwrap();
                let current = registry.request_stop_for_join(
                    FrontendRuntimeId(7),
                    kind,
                    FrontendWorkerCancelReason::StopRequested,
                );
                let FrontendWorkerStopTicketKind::Retained { authority, .. } = current.kind else {
                    panic!("現行回収権限が必要");
                };
                let (executing, executing_rx) = mpsc::channel();
                let (release_cleanup, wait_cleanup) = mpsc::channel();
                let runner = std::thread::spawn(move || {
                    authority.execute(|cleanup| {
                        // 自動的にExecutingに遷移した時点で実回収処理だけを一時停止する。
                        executing.send(()).unwrap();
                        wait_cleanup.recv().unwrap();
                        cleanup.complete(|error| panic!("unexpected join wait failure: {error:?}"))
                    })
                });
                executing_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let executing_outcome = registry
                    .request_stop_for_join(
                        FrontendRuntimeId(7),
                        kind,
                        FrontendWorkerCancelReason::FrontendClosing,
                    )
                    .complete();
                assert!(matches!(
                    executing_outcome,
                    FrontendWorkerStopOutcome::StopRequestFailed {
                        frontend_id: FrontendRuntimeId(7),
                        generation: 12,
                        reason: FrontendWorkerCancelReason::FrontendClosing,
                        error: HalError::WorkerCleanupFailed {
                            kind: WorkerCleanupFailureKind::Executing
                        },
                        ..
                    }
                ));
                // request_stop_for_joinのretain相当。この直後に現行権限が完了する競合を固定する。
                assert!(registry.cleanup[0].2.is_pending());
                release_worker.send(()).unwrap();
                release_cleanup.send(()).unwrap();
                let WorkerCleanupRun::Completed(outcome) = runner.join().unwrap().unwrap() else {
                    panic!("現行回収処理の完了が必要");
                };
                assert!(
                    matches!(&outcome, FrontendWorkerStopOutcome::Completed { result: Ok(()), cleanup_result, .. } if cleanup_result.is_err() == cleanup_failed)
                );
                let expected = if cleanup_failed {
                    WorkerCleanupFailureKind::Quarantined
                } else {
                    WorkerCleanupFailureKind::Completed
                };
                let refusal = if cleanup_failed {
                    registry
                        .request_stop_for_join(
                            FrontendRuntimeId(7),
                            kind,
                            FrontendWorkerCancelReason::FrontendClosing,
                        )
                        .complete()
                } else {
                    // retain時のpending観測からissueまでに現行回収が成功した場合の実発行入口。
                    let (key, generation, owner) = &registry.cleanup[0];
                    registry
                        .issue_cleanup(
                            *key,
                            *generation,
                            FrontendWorkerCancelReason::FrontendClosing,
                            owner,
                        )
                        .complete()
                };
                assert!(
                    matches!(refusal, FrontendWorkerStopOutcome::StopRequestFailed {
                    frontend_id: FrontendRuntimeId(7), generation: 12, reason: FrontendWorkerCancelReason::FrontendClosing,
                    error: HalError::WorkerCleanupFailed { kind }, ..
                } if kind == expected)
                );
                assert_eq!(registry.has_cleanup_obligations(), cleanup_failed);
            }
        }
    }

    #[test]
    fn prepared_submit_still_blocks_unrelated_regular_start() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        assert!(matches!(
            registry.start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                1,
                |_| Ok(())
            ),
            Err(FrontendWorkerStartError::AlreadyRunning { generation: 1, .. })
        ));
        std::mem::forget(ticket);
        let cleanup = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(cleanup.complete(), FrontendWorkerStopOutcome::NotRunning);
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn different_generation_prepared_submit_cannot_authorize_running_worker_replacement() {
        let mut registry = FrontendWorkerRegistry::default();
        let (started_tx, started_rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                1,
                move |ctx| {
                    started_tx.send(()).unwrap();
                    while !ctx.cancel_requested() {
                        ctx.wait_until(Some(std::time::Instant::now() + Duration::from_millis(10)));
                    }
                    Ok(())
                },
            )
            .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan_generation(2), None)
            .unwrap();
        assert!(matches!(
            registry.start_with_prepared_submit(ticket, |_, _| Ok(()), |_| {}),
            Err(FrontendWorkerStartError::AlreadyRunning { generation: 1, .. })
        ));

        let cleanup = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert!(cleanup
            .wait_until_finished(Some(std::time::Instant::now() + Duration::from_secs(1)))
            .unwrap());
        assert!(matches!(
            cleanup.complete(),
            FrontendWorkerStopOutcome::Completed {
                generation: 1,
                result: Ok(()),
                ..
            }
        ));
        let prepared_cleanup = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(
            prepared_cleanup.complete(),
            FrontendWorkerStopOutcome::NotRunning
        );
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn superseded_submit_authority_does_not_start_external_work() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        let cancellation = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert!(ticket
            .submit_with(
                Some(std::time::Instant::now()),
                |_, _| panic!("開始してはいけません"),
                FrontendBackendSubmitTicket::wait_until,
            )
            .is_err());
        assert_eq!(
            cancellation.complete(),
            FrontendWorkerStopOutcome::NotRunning
        );
    }

    #[test]
    fn interrupted_submit_retains_indeterminate_obligation_and_blocks_reuse() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        assert!(matches!(
            ticket.submit_with(
                Some(std::time::Instant::now()),
                |_, _| panic!("中断を注入"),
                FrontendBackendSubmitTicket::wait_until,
            ),
            Err(HalError::WorkerCleanupFailed {
                kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Interrupted
            })
        ));
        assert!(registry.has_cleanup_obligations());
        assert!(registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .is_err());
        assert!(matches!(
            registry
                .request_stop_for_join(
                    FrontendRuntimeId(7),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested
                )
                .complete(),
            FrontendWorkerStopOutcome::StopRequestFailed {
                error: HalError::WorkerCleanupFailed {
                    kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined
                },
                ..
            }
        ));
    }

    #[test]
    fn submit_spawn_failure_completes_the_unstarted_obligation() {
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        let result = ticket
            .submit_with(
                Some(std::time::Instant::now()),
                |_, _| {
                    Err(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "生成失敗",
                    ))
                },
                FrontendBackendSubmitTicket::wait_until,
            )
            .unwrap();
        assert!(matches!(
            result,
            FrontendWorkerSubmitWait::Completed(Err(FrontendBackendSubmitFailure {
                rollback_succeeded: true,
                ..
            }))
        ));
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn submit_obligation_does_not_hide_the_running_worker_from_stop() {
        let mut registry = FrontendWorkerRegistry::default();
        let (ready_tx, ready_rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                1,
                move |ctx| {
                    ready_tx.send(()).unwrap();
                    while !ctx.cancel_requested() {
                        ctx.wait_until(None);
                    }
                    Ok(())
                },
            )
            .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let submit = registry
            .prepare_backend_submit(FrontendWorkerKind::Tune, submit_plan(), None)
            .unwrap();
        drop(submit);
        let stop = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert!(stop
            .wait_until_finished(Some(std::time::Instant::now() + Duration::from_secs(1)))
            .unwrap());
        assert!(matches!(
            stop.complete(),
            FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
        ));
        assert!(registry.has_cleanup_obligations());
        let submit_stop = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(
            submit_stop.complete(),
            FrontendWorkerStopOutcome::NotRunning
        );
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn stop_phase_distinguishes_blocked_backend_from_pending_terminal_without_releasing_owner() {
        for fail in [false, true] {
            let mut registry = FrontendWorkerRegistry::default();
            let (ctx_tx, ctx_rx) = mpsc::channel();
            let (stop_tx, stop_rx) = mpsc::channel();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (return_tx, return_rx) = mpsc::channel();
            let (terminal_tx, terminal_rx) = mpsc::channel();
            registry
                .start(
                    FrontendRuntimeId(7),
                    FrontendWorkerKind::Tune,
                    42,
                    move |ctx| {
                        ctx_tx.send(ctx.clone()).unwrap();
                        while !ctx.cancel_requested() {
                            ctx.wait_until(None);
                        }
                        let result = ctx.observe_backend_stop(|| {
                            entered_tx.send(()).unwrap();
                            stop_rx.recv().unwrap();
                            if fail {
                                Err(HalError::cleanup_failed("backend停止", "注入失敗"))
                            } else {
                                Ok(())
                            }
                        });
                        return_tx.send(()).unwrap();
                        terminal_rx.recv().unwrap();
                        result
                    },
                )
                .unwrap();
            let ctx = ctx_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let ticket = registry.request_stop_for_join(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(!ticket
                .wait_until_finished(Some(std::time::Instant::now() + Duration::from_millis(50)))
                .unwrap());
            assert_eq!(
                ctx.stop_phase.load(Ordering::Acquire),
                FrontendStopPhase::BackendStopStarted as u8
            );
            assert!(registry.has_cleanup_obligations());
            assert!(matches!(
                registry.start(FrontendRuntimeId(7), FrontendWorkerKind::Tune, 43, |_| Ok(
                    ()
                )),
                Err(FrontendWorkerStartError::AlreadyRunning { .. })
            ));
            stop_tx.send(()).unwrap();
            return_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(!ticket
                .wait_until_finished(Some(std::time::Instant::now() + Duration::from_millis(50)))
                .unwrap());
            assert_eq!(
                ctx.stop_phase.load(Ordering::Acquire),
                FrontendStopPhase::BackendStopReturned as u8
            );
            assert!(registry.has_cleanup_obligations());
            terminal_tx.send(()).unwrap();
            let outcome = ticket.complete();
            assert!(
                matches!(outcome, FrontendWorkerStopOutcome::Completed { result, .. } if result.is_err() == fail)
            );
            assert_eq!(registry.has_cleanup_obligations(), fail);
        }
    }

    #[test]
    fn duplicate_running_worker_is_rejected() {
        let mut registry = FrontendWorkerRegistry::default();
        let (tx, rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                1,
                move |ctx| {
                    tx.send(ctx.generation()).unwrap();
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), 1);
        assert!(matches!(
            registry.start(
                FrontendRuntimeId(7),
                FrontendWorkerKind::Tune,
                2,
                |_| Ok(())
            ),
            Err(FrontendWorkerStartError::AlreadyRunning { generation: 1, .. })
        ));
        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(7),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(ticket.worker_generation(), Some(1));
        assert!(matches!(
            ticket.complete(),
            FrontendWorkerStopOutcome::Completed {
                generation: 1,
                result: Ok(()),
                exit: WorkerExit::StopRequested(_),
                ..
            }
        ));
    }

    #[test]
    fn cancellation_reason_is_visible_to_worker() {
        let mut registry = FrontendWorkerRegistry::default();
        let (started_tx, started_rx) = mpsc::channel();
        let (reason_tx, reason_rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(10),
                FrontendWorkerKind::Scan,
                5,
                move |ctx| {
                    started_tx.send(()).unwrap();
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    reason_tx.send(ctx.cancel_reason().unwrap()).unwrap();
                    Ok(())
                },
            )
            .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(10),
            FrontendWorkerKind::Scan,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        );
        assert_eq!(ticket.worker_generation(), Some(5));
        assert_eq!(
            reason_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Some(FrontendWorkerCancelReason::SupersededByNewRequest)
        );
        assert!(matches!(
            ticket.complete(),
            FrontendWorkerStopOutcome::Completed {
                generation: 5,
                result: Ok(()),
                exit: WorkerExit::StopRequested(_),
                ..
            }
        ));
    }

    #[test]
    fn completed_worker_result_is_reported_and_slot_removed() {
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(8),
                FrontendWorkerKind::Scan,
                3,
                |_| Ok(()),
            )
            .unwrap();
        for _ in 0..100 {
            if registry
                .take_completed(FrontendRuntimeId(8), FrontendWorkerKind::Scan)
                .is_some()
            {
                assert!(registry
                    .running_generation(FrontendRuntimeId(8), FrontendWorkerKind::Scan)
                    .is_none());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("ワーカーが完了しませんでした");
    }
    #[test]
    fn failed_worker_is_reported_as_error_and_slot_removed() {
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(9),
                FrontendWorkerKind::Tune,
                4,
                |_| -> Result<(), HalError> {
                    Err(HalError::cleanup_failed(
                        "フロントエンドワーカー試験",
                        "強制失敗",
                    ))
                },
            )
            .unwrap();
        for _ in 0..100 {
            if let Some(FrontendWorkerStopOutcome::Completed { result, .. }) =
                registry.take_completed(FrontendRuntimeId(9), FrontendWorkerKind::Tune)
            {
                assert!(result.is_err());
                assert!(registry
                    .running_generation(FrontendRuntimeId(9), FrontendWorkerKind::Tune)
                    .is_none());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("panicしたワーカーが報告されませんでした");
    }

    #[test]
    fn stop_and_join_removes_running_worker_and_allows_replacement() {
        let mut registry = FrontendWorkerRegistry::default();
        let (started_tx, started_rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(12),
                FrontendWorkerKind::Scan,
                8,
                move |ctx| {
                    started_tx.send(()).unwrap();
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    assert_eq!(
                        ctx.cancel_reason().unwrap(),
                        Some(FrontendWorkerCancelReason::SupersededByNewRequest)
                    );
                    Ok(())
                },
            )
            .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            registry
                .request_stop_for_join(
                    FrontendRuntimeId(12),
                    FrontendWorkerKind::Scan,
                    FrontendWorkerCancelReason::SupersededByNewRequest
                )
                .complete(),
            FrontendWorkerStopOutcome::Completed {
                generation: 8,
                result: Ok(()),
                ..
            }
        ));
        assert!(matches!(
            registry.start(FrontendRuntimeId(12), FrontendWorkerKind::Scan, 9, |_| Ok(
                ()
            )),
            Ok(())
        ));
    }

    #[test]
    fn worker_finish_can_only_add_failures_to_owned_completion() {
        let frontend_id = FrontendRuntimeId(7);
        let generation = 1;
        let primary = HalError::Unsupported("worker body failed");
        let acceptance_error = HalError::Unsupported("terminal acceptance failed");
        let off_error = HalError::Unsupported("fixed power off failed");
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for cleanup_succeeded in [false, true] {
                for (accept_first, acceptance_failed, off_failed) in [
                    (false, false, false),
                    (true, false, true),
                    (false, true, false),
                    (true, true, false),
                ] {
                    let mut registry = FrontendWorkerRegistry::default();
                    let original = FrontendWorkerCompletion::from(if cleanup_succeeded {
                        Ok(())
                    } else {
                        Err(primary.clone())
                    });
                    let acceptance_error_in_worker = acceptance_error.clone();
                    let off_error_in_worker = off_error.clone();
                    let (finished_tx, finished_rx) = mpsc::channel();
                    let (resume_tx, resume_rx) = mpsc::channel();
                    let ticket = registry
                        .prepare_backend_submit(kind, submit_plan_generation(generation), None)
                        .unwrap();
                    registry
                        .start_with_prepared_submit(
                            ticket,
                            move |_, ticket| {
                                assert_eq!(
                                    ticket.complete(),
                                    FrontendWorkerStopOutcome::NotRunning
                                );
                                original
                            },
                            move |terminal| {
                                if accept_first {
                                    terminal.accept_physical_cleanup();
                                }
                                if acceptance_failed {
                                    terminal.record_terminal_acceptance_failure(
                                        acceptance_error_in_worker,
                                    );
                                }
                                if off_failed {
                                    terminal
                                        .record_fixed_power_release_failure(off_error_in_worker);
                                }
                                if !accept_first {
                                    terminal.accept_physical_cleanup();
                                }
                                finished_tx.send(()).unwrap();
                                resume_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            },
                        )
                        .unwrap();
                    finished_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let expected_cleanup =
                        cleanup_succeeded && (accept_first || !acceptance_failed);
                    assert_eq!(
                        registry.has_frontend_cleanup_obligations(frontend_id, None),
                        !expected_cleanup
                    );
                    let ticket = registry.request_stop_for_join(
                        frontend_id,
                        kind,
                        FrontendWorkerCancelReason::FrontendClosing,
                    );
                    resume_tx.send(()).unwrap();
                    let FrontendWorkerStopOutcome::Completed {
                        result,
                        cleanup_result,
                        ..
                    } = ticket.complete()
                    else {
                        panic!("worker must return actual completed result");
                    };
                    assert_eq!(cleanup_result.is_ok(), expected_cleanup);
                    assert_eq!(
                        result.is_ok(),
                        cleanup_succeeded && !acceptance_failed && !off_failed
                    );
                    if !cleanup_succeeded {
                        assert_eq!(result.as_ref().unwrap_err().primary_error(), &primary);
                        assert_eq!(
                            cleanup_result.as_ref().unwrap_err().primary_error(),
                            &primary
                        );
                    }
                    if acceptance_failed || off_failed {
                        let expected_error = if acceptance_failed {
                            &acceptance_error
                        } else {
                            &off_error
                        };
                        let error = result.as_ref().unwrap_err();
                        if cleanup_succeeded {
                            assert_eq!(error, expected_error);
                        } else {
                            assert_eq!(
                                error,
                                &HalError::composed_failure(
                                    if acceptance_failed {
                                        "frontend worker failure and terminal acceptance both failed"
                                    } else {
                                        "frontend worker failure and fixed power release both failed"
                                    },
                                    primary.clone(),
                                    expected_error.clone(),
                                )
                            );
                        }
                    }
                    assert_eq!(
                        registry.has_frontend_cleanup_obligations(frontend_id, None),
                        !expected_cleanup
                    );
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stop_phase_and_physical_cleanup_survive_stderr_failure() {
        // 実際の診断出力失敗で、停止観測・終端・回収を成功/失敗ともに検査する。
        let module = module_path!().split_once("::").unwrap().1;
        for test in [
            "stop_phase_distinguishes_blocked_backend_from_pending_terminal_without_releasing_owner",
            "physical_cleanup_evidence_is_only_published_from_completed_worker",
        ] {
            let test_name = format!("{module}::{test}");
            let full = std::fs::File::options()
                .write(true)
                .open("/dev/full")
                .unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test_name, "--nocapture"])
                .stderr(std::process::Stdio::from(full))
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{test_name}: {stdout}");
            assert!(stdout.contains("1 passed"), "{test_name}: {stdout}");
        }
    }

    #[test]
    fn physical_cleanup_evidence_is_only_published_from_completed_worker() {
        use std::sync::mpsc;
        use std::time::Duration;
        // 実worker本体の完了後、TLS破棄を保留してslotがまだ稼働中の状態を確保する。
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
                for cleanup_succeeded in [false, true] {
                    let mut registry = FrontendWorkerRegistry::default();
                    let id = FrontendRuntimeId(1);
                    let (context_tx, context_rx) = mpsc::channel();
                    let (finish_tx, finish_rx) = mpsc::channel();
                    let (entered_tx, entered_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    let failure = HalError::Unsupported("injected physical cleanup failure");
                    let worker_failure = failure.clone();
                    registry
                        .start_after_cleanup_gate(
                            id,
                            kind,
                            1,
                            move |context| {
                                context_tx.send(context.clone()).unwrap();
                                finish_rx.recv().unwrap();
                                TEARDOWN.with(|slot| {
                                    *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx))
                                });
                                FrontendWorkerCompletion::from(if cleanup_succeeded {
                                    Ok(())
                                } else {
                                    Err(worker_failure)
                                })
                            },
                            move |terminal| {
                                if accepted {
                                    terminal.accept_physical_cleanup();
                                }
                            },
                        )
                        .unwrap();
                    let context = context_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert!(registry.owns_frontend_worker_context(&context));
                    assert!(registry.has_frontend_cleanup_obligations(id, None));
                    let mut foreign = FrontendWorkerRegistry::default();
                    foreign.start(id, kind, 1, |_| Ok(())).unwrap();
                    assert!(!foreign.owns_frontend_worker_context(&context));
                    assert!(foreign.has_frontend_cleanup_obligations(id, None));
                    assert!(matches!(
                        foreign
                            .request_stop_for_join(
                                id,
                                kind,
                                FrontendWorkerCancelReason::FrontendClosing
                            )
                            .complete(),
                        FrontendWorkerStopOutcome::Completed {
                            cleanup_result: Ok(()),
                            ..
                        }
                    ));
                    finish_tx.send(()).unwrap();
                    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert_eq!(
                        registry.has_frontend_cleanup_obligations(id, None),
                        !(accepted && cleanup_succeeded)
                    );
                    assert!(registry.has_uncollected_frontend_cleanup(id, None));
                    let ticket = registry.request_stop_for_join(
                        id,
                        kind,
                        FrontendWorkerCancelReason::FrontendClosing,
                    );
                    assert!(!registry.owns_frontend_worker_context(&context));
                    assert!(registry.has_frontend_cleanup_obligations(id, Some(1)));
                    release_tx.send(()).unwrap();
                    let expected = if cleanup_succeeded {
                        Ok(())
                    } else {
                        Err(failure)
                    };
                    assert!(
                        matches!(ticket.complete(), FrontendWorkerStopOutcome::Completed { cleanup_result, .. } if cleanup_result == expected)
                    );
                    // 失敗義務は旧世代の証跡で上書きしない。成功なら後続slotへも継承しない。
                    assert_eq!(
                        registry.has_frontend_cleanup_obligations(id, None),
                        !cleanup_succeeded
                    );
                    if cleanup_succeeded {
                        registry.start(id, kind, 2, |_| Ok(())).unwrap();
                        assert!(!registry.owns_frontend_worker_context(&context));
                        assert!(registry.has_frontend_cleanup_obligations(id, Some(1)));
                        assert!(registry.has_frontend_cleanup_obligations(id, None));
                        assert!(matches!(
                            registry
                                .request_stop_for_join(
                                    id,
                                    kind,
                                    FrontendWorkerCancelReason::FrontendClosing
                                )
                                .complete(),
                            FrontendWorkerStopOutcome::Completed {
                                cleanup_result: Ok(()),
                                ..
                            }
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn clear_finished_keeps_failed_worker_for_reporting() {
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(13),
                FrontendWorkerKind::Tune,
                9,
                |_| -> Result<(), HalError> {
                    Err(HalError::cleanup_failed(
                        "フロントエンドワーカー試験",
                        "強制失敗",
                    ))
                },
            )
            .unwrap();
        for _ in 0..100 {
            registry.clear_finished();
            if let Some(FrontendWorkerStopOutcome::Completed { result, .. }) =
                registry.take_completed(FrontendRuntimeId(13), FrontendWorkerKind::Tune)
            {
                assert!(result.is_err());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("失敗したワーカーが除去されたか、失敗が報告されませんでした");
    }

    #[test]
    fn missing_worker_result_is_not_converted_to_success() {
        let mut registry = FrontendWorkerRegistry::default();
        let key = FrontendWorkerKey {
            frontend_id: FrontendRuntimeId(14),
            kind: FrontendWorkerKind::Tune,
        };
        registry.slots.insert(
            key,
            FrontendWorkerSlot {
                generation: 10,
                diagnostic_destination: None,
                physical_cleanup_accepted: Arc::default(),
                cancel_reason: Arc::new(PoisonTrackedMutex::new(
                    None,
                    RuntimeLockKind::FrontendCancelReason,
                )),
                stop_phase: Arc::new(AtomicU8::new(FrontendStopPhase::Running as u8)),
                quarantined_live_pump: Arc::default(),
                thread_result: Some(
                    ThreadResultOwner::start(
                        "frontend-worker-owner-failure-test",
                        || -> Result<(FrontendWorkerCompletion, WorkerExit), HalError> {
                            panic!("forced worker owner failure")
                        },
                    )
                    .unwrap(),
                ),
                pending_completed: None,
            },
        );

        match registry
            .request_stop_for_join(
                FrontendRuntimeId(14),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            )
            .complete()
        {
            FrontendWorkerStopOutcome::Completed { result, exit, .. } => {
                assert!(result.is_err());
                assert_eq!(exit, WorkerExit::PanicOrJoinFailure);
            }
            other => panic!("予期しない停止結果です: {other:?}"),
        }
    }

    #[test]
    fn start_does_not_overwrite_unreported_worker_failure() {
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(16),
                FrontendWorkerKind::Tune,
                12,
                |_| -> Result<(), HalError> {
                    Err(HalError::cleanup_failed(
                        "フロントエンドワーカー試験",
                        "保留中の失敗",
                    ))
                },
            )
            .unwrap();
        for _ in 0..100 {
            if matches!(
                registry.start(FrontendRuntimeId(16), FrontendWorkerKind::Tune, 13, |_| Ok(
                    ()
                )),
                Err(FrontendWorkerStartError::CompletedFailurePending { generation: 12, .. })
            ) {
                match registry.take_completed(FrontendRuntimeId(16), FrontendWorkerKind::Tune) {
                    Some(FrontendWorkerStopOutcome::Completed { result, .. }) => {
                        assert!(result.is_err());
                        return;
                    }
                    other => panic!("保留中の失敗 was not preserved: {other:?}"),
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("保留中のワーカー失敗を観測できませんでした");
    }

    #[test]
    fn replacement_keeps_pending_failure_and_exit_typed() {
        let mut registry = FrontendWorkerRegistry::default();
        let error = HalError::WorkerLockPoisoned {
            owner: "frontend",
            lock: maleicacid_tuner_hal2_common::WorkerLockKind::Completion,
        };
        let exit = owner_failure_exit(&error);
        registry.slots.insert(
            FrontendWorkerKey {
                frontend_id: FrontendRuntimeId(16),
                kind: FrontendWorkerKind::Tune,
            },
            FrontendWorkerSlot {
                generation: 12,
                diagnostic_destination: None,
                physical_cleanup_accepted: Arc::default(),
                cancel_reason: Arc::new(PoisonTrackedMutex::new(
                    None,
                    RuntimeLockKind::FrontendCancelReason,
                )),
                stop_phase: Arc::new(AtomicU8::new(FrontendStopPhase::Running as u8)),
                quarantined_live_pump: Arc::default(),
                thread_result: None,
                pending_completed: Some((Err(error.clone()).into(), exit)),
            },
        );
        assert_eq!(
            registry.start(FrontendRuntimeId(16), FrontendWorkerKind::Tune, 13, |_| Ok(
                ()
            )),
            Err(FrontendWorkerStartError::CompletedFailurePending {
                frontend_id: FrontendRuntimeId(16),
                kind: FrontendWorkerKind::Tune,
                generation: 12,
                exit,
                error: error.clone(),
            })
        );
        assert_eq!(
            registry.take_completed(FrontendRuntimeId(16), FrontendWorkerKind::Tune),
            Some(FrontendWorkerStopOutcome::Completed {
                frontend_id: FrontendRuntimeId(16),
                kind: FrontendWorkerKind::Tune,
                generation: 12,
                exit,
                result: Err(error.clone()),
                cleanup_result: Err(error),
            })
        );
    }

    #[test]
    fn failed_join_keeps_the_obligation_and_blocks_replacement() {
        for poll in [false, true] {
            let mut registry = FrontendWorkerRegistry::default();
            let key = FrontendWorkerKey {
                frontend_id: FrontendRuntimeId(16),
                kind: FrontendWorkerKind::Tune,
            };
            let error = HalError::cleanup_failed("backend停止", "deviceがまだ動作中です");
            registry.slots.insert(
                key,
                FrontendWorkerSlot {
                    generation: 12,
                    diagnostic_destination: None,
                    physical_cleanup_accepted: Arc::default(),
                    cancel_reason: Arc::new(PoisonTrackedMutex::new(
                        None,
                        RuntimeLockKind::FrontendCancelReason,
                    )),
                    stop_phase: Arc::new(AtomicU8::new(FrontendStopPhase::Running as u8)),
                    quarantined_live_pump: Arc::default(),
                    thread_result: None,
                    pending_completed: Some((Err(error.clone()).into(), WorkerExit::Normal)),
                },
            );
            let ticket = registry.request_stop_for_join(
                FrontendRuntimeId(16),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            let outcome = if poll {
                match ticket.try_complete() {
                    FrontendWorkerStopPoll::Completed(outcome) => outcome,
                    _ => panic!("完了済みワーカーが保留のままです"),
                }
            } else {
                ticket.complete()
            };
            assert!(
                matches!(outcome, FrontendWorkerStopOutcome::Completed { result: Err(ref recorded), .. } if recorded == &error)
            );
            assert!(registry.has_cleanup_obligations());
            assert!(matches!(
                registry.start(FrontendRuntimeId(16), FrontendWorkerKind::Tune, 13, |_| Ok(
                    ()
                )),
                Err(FrontendWorkerStartError::AlreadyRunning { generation: 12, .. })
            ));
            assert!(matches!(
                registry
                    .request_stop_for_join(
                        FrontendRuntimeId(16),
                        FrontendWorkerKind::Tune,
                        FrontendWorkerCancelReason::StopRequested
                    )
                    .complete(),
                FrontendWorkerStopOutcome::StopRequestFailed {
                    error: HalError::WorkerCleanupFailed {
                        kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined
                    },
                    ..
                }
            ));
        }
    }

    #[test]
    fn lost_stop_ticket_can_be_reissued_and_joined_without_replacing_the_worker() {
        for forget in [false, true] {
            let mut registry = FrontendWorkerRegistry::default();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            registry
                .start(
                    FrontendRuntimeId(21),
                    FrontendWorkerKind::Tune,
                    5,
                    move |_| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok(())
                    },
                )
                .unwrap();
            started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let first = registry.request_stop_for_join(
                FrontendRuntimeId(21),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            if forget {
                std::mem::forget(first);
            } else {
                drop(first);
            }
            assert!(registry.has_cleanup_obligations());
            assert!(matches!(
                registry.start(FrontendRuntimeId(21), FrontendWorkerKind::Tune, 6, |_| Ok(
                    ()
                )),
                Err(FrontendWorkerStartError::AlreadyRunning { generation: 5, .. })
            ));
            let next = registry.request_stop_for_join(
                FrontendRuntimeId(21),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            );
            release_tx.send(()).unwrap();
            assert!(matches!(
                next.complete(),
                FrontendWorkerStopOutcome::Completed {
                    generation: 5,
                    result: Ok(()),
                    exit: WorkerExit::StopRequested(WorkerStopReason::ExplicitClose),
                    ..
                }
            ));
            assert!(!registry.has_cleanup_obligations());
        }
    }
}
