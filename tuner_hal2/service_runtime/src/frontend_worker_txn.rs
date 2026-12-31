use std::io::Write;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::boot::{
    prepare_frontend_demux_live_pump_from_reader, BoundDemuxGeneration, RuntimeObjectPublicEntry,
};
use crate::cleanup_execution::{
    CleanupExecutionDiagnosticSnapshot, CleanupExecutionReport, CleanupExecutionStepOutcome,
    SharedCleanupDiagnostics,
};
use crate::diagnostics::WorkerFailureCategory;
use crate::worker_failure_classifier::WorkerFailureClassifier;
use crate::worker_runtime::{
    WorkerRuntime, WorkerRuntimeReaperGroupUpdate, WorkerRuntimeReaperQueue,
    WorkerRuntimeReaperReservation,
};
use crate::{
    frontend_ops::{
        FrontendFixedPowerPreparation, FrontendOperationEvent, FrontendTuneScanTxn,
        FrontendWorkerTerminalEvent, FrontendWorkerTerminalEventAcceptance,
    },
    object_lifecycle::aidl_frontend_public_runtime_id_for_domain_cleanup,
    object_method_use_case::ObjectMethodExecutionToken,
    start_frontend_demux_live_pump_from_reader, ObjectDomainCleanupCommand, TunerServiceRuntime,
};
#[cfg(test)]
use maleicacid_tuner_hal2_common::FrontendScanMode;
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, fail_after_cleanup, FirstErrorCollector, FrontendBackendKind,
    FrontendDevicePath, FrontendIsdbtPartialReceptionRequirement, FrontendRuntimeId,
    FrontendScanRequest, FrontendSystem, FrontendTuneRequest, HalError, HalInternalKind,
    HalInvalidStateKind, LnbRuntimeId,
};
use maleicacid_tuner_hal2_device::{
    FrontendBackendSession, FrontendBackendSubmitFailure, FrontendBackendTunePlan,
    FrontendLivePumpJoinOutcome, FrontendLivePumpOwner, FrontendLivePumpPrepareFailure,
    FrontendLivePumpProgress, FrontendLivePumpReport, FrontendLiveReaderDescriptor,
    FrontendRuntimeState, FrontendScanPhase, FrontendSignalState,
    FrontendTmccPartialReceptionObservation, FrontendTmccTsidListObservation,
    FrontendWorkerCancelReason, FrontendWorkerCompletion, FrontendWorkerContext,
    FrontendWorkerDiagnostic, FrontendWorkerKind, FrontendWorkerPreparedSubmitTicket,
    FrontendWorkerStartError, FrontendWorkerStopOutcome, FrontendWorkerStopPoll,
    FrontendWorkerStopTicket, FrontendWorkerTerminal, PreparedFrontendLivePump,
};
use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrontendScanNotification {
    InputStreamIds(Vec<i32>),
    Locked,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendTuneNotification {
    Locked,
    LostLock,
    NoSignal,
}

pub type FrontendTuneNotifier =
    Arc<dyn Fn(i32, u64, FrontendTuneNotification) -> Result<(), HalError> + Send + Sync + 'static>;

pub type FrontendScanNotifier =
    Arc<dyn Fn(i32, u64, FrontendScanNotification) -> Result<(), HalError> + Send + Sync + 'static>;

const SCAN_STREAM_ID_OBSERVATION_ATTEMPTS: usize = 6;
const SCAN_STREAM_ID_RETRY_INTERVAL_MS: u64 = 20;

fn deliver_committed_tune_notification(
    runtime: &SharedRuntime,
    notifier: &FrontendTuneNotifier,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    notification: FrontendTuneNotification,
) -> Result<(), HalError> {
    match FrontendTuneScanTxn::accept_operation_event(
        runtime,
        frontend_id,
        generation,
        FrontendOperationEvent::Tune {
            notifier: Arc::clone(notifier),
            notification,
        },
    )? {
        crate::frontend_ops::FrontendOperationEventAcceptance::Accepted
        | crate::frontend_ops::FrontendOperationEventAcceptance::AcceptedCallbackFailure
        | crate::frontend_ops::FrontendOperationEventAcceptance::DiscardedStale => Ok(()),
    }
}

fn deliver_committed_scan_notification(
    runtime: &SharedRuntime,
    notifier: &FrontendScanNotifier,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    notification: FrontendScanNotification,
) -> Result<(), HalError> {
    match FrontendTuneScanTxn::accept_operation_event(
        runtime,
        frontend_id,
        generation,
        FrontendOperationEvent::Scan {
            notifier: Arc::clone(notifier),
            notification,
        },
    )? {
        crate::frontend_ops::FrontendOperationEventAcceptance::Accepted
        | crate::frontend_ops::FrontendOperationEventAcceptance::AcceptedCallbackFailure
        | crate::frontend_ops::FrontendOperationEventAcceptance::DiscardedStale => Ok(()),
    }
}

fn commit_and_deliver_frontend_scan_lock(
    runtime: &SharedRuntime,
    notifier: &FrontendScanNotifier,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    stream_ids: Option<Vec<i32>>,
) -> Result<(), HalError> {
    if let Some(stream_ids) = stream_ids {
        deliver_committed_scan_notification(
            runtime,
            notifier,
            frontend_id,
            generation,
            FrontendScanNotification::InputStreamIds(stream_ids),
        )?;
    }
    {
        let mut guard = lock_runtime(
            runtime,
            "service runtime lock poisoned while committing scan lock",
        )?;
        guard
            .frontend_txn()
            .mark_frontend_scan_session_locked_reported(frontend_id, generation)?;
    }
    deliver_committed_scan_notification(
        runtime,
        notifier,
        frontend_id,
        generation,
        FrontendScanNotification::Locked,
    )
}

fn frontend_worker_execution_result(
    result: Result<(), HalError>,
    cleanup_proof: Option<Result<(), HalError>>,
) -> FrontendWorkerCompletion {
    let cleanup_result = cleanup_proof.unwrap_or_else(|| result.clone());
    FrontendWorkerCompletion::new(result, cleanup_result)
}

fn finish_frontend_worker_execution(
    runtime: &SharedRuntime,
    terminal: &mut FrontendWorkerTerminal<'_>,
) {
    match FrontendTuneScanTxn::accept_worker_terminal_from_worker(runtime, terminal) {
        Err(error) => terminal.record_terminal_acceptance_failure(error),
        Ok(FrontendWorkerTerminalEventAcceptance::AcceptedFixedPowerFailure(error)) => {
            terminal.record_fixed_power_release_failure(error)
        }
        Ok(_) => {}
    }
}

type SharedRuntime = Arc<Mutex<TunerServiceRuntime>>;

enum FrontendWorkerActivation {
    Run,
    Abort,
}

type FrontendWorkerReaperDeadlineAction = Box<
    dyn FnOnce(&SharedRuntime, &FrontendWorkerReaperTicketGroup, Option<HalError>) + Send + 'static,
>;
type FrontendWorkerReaperCompletionAction = Box<
    dyn FnOnce(
            &SharedRuntime,
            Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
            Result<(), HalError>,
        ) + Send
        + 'static,
>;

struct FrontendWorkerReaperTicketGroup {
    pending: Vec<(FrontendWorkerKind, FrontendWorkerStopTicket)>,
    completed: Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
    #[cfg(test)]
    before_wait_hook: Option<Box<dyn FnOnce() + Send>>,
}

impl FrontendWorkerReaperTicketGroup {
    fn new(tickets: Vec<(FrontendWorkerKind, FrontendWorkerStopTicket)>) -> Self {
        let capacity = tickets.len();
        Self {
            pending: tickets,
            completed: Vec::with_capacity(capacity),
            #[cfg(test)]
            before_wait_hook: None,
        }
    }

    fn try_complete_by(
        self,
        deadline: Instant,
    ) -> Result<Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>, Self> {
        self.poll_with(|ticket| ticket.try_complete_by(Some(deadline)))
    }

    fn try_complete_immediate(
        self,
    ) -> Result<Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>, Self> {
        self.poll_with(FrontendWorkerStopTicket::try_complete_immediate)
    }

    fn poll_with(
        mut self,
        poll: impl Fn(FrontendWorkerStopTicket) -> FrontendWorkerStopPoll,
    ) -> Result<Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>, Self> {
        let mut still_pending = Vec::new();
        for (kind, ticket) in self.pending {
            match poll(ticket) {
                FrontendWorkerStopPoll::Completed(outcome) => self.completed.push((kind, outcome)),
                FrontendWorkerStopPoll::Pending(ticket)
                | FrontendWorkerStopPoll::PendingFailure { ticket, error: _ } => {
                    // 後者の型付き失敗は同じ票の既存診断先へ記録済み。回収義務を維持する。
                    still_pending.push((kind, ticket));
                }
            }
        }
        if still_pending.is_empty() {
            Ok(self.completed)
        } else {
            self.pending = still_pending;
            Err(self)
        }
    }

    fn wait_for_progress(&mut self, deadline: Option<Instant>) -> Result<Option<usize>, HalError> {
        // 最初の非ブロッキング検査が済み、先頭の期限待機に入る直前の試験同期点。
        #[cfg(test)]
        if let Some(hook) = self.before_wait_hook.take() {
            hook();
        }
        if self.pending.is_empty() {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend worker reaper waited without a pending ticket",
            ));
        }
        loop {
            for (index, (_, ticket)) in self.pending.iter().enumerate() {
                if ticket.wait_until_finished(deadline)? {
                    return Ok(Some(index));
                }
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    return Ok(None);
                }
            }
            // 回復可能なjoin監視失敗では期限前に未完が返る。同じ期限と全票を保持し、再観測する。
            let poll = Duration::from_millis(
                maleicacid_tuner_hal2_control_core::WORKER_REAPER_WAIT_POLL_MS,
            );
            std::thread::sleep(deadline.map_or(poll, |deadline| {
                poll.min(deadline.saturating_duration_since(Instant::now()))
            }));
        }
    }

    fn complete_signalled(&mut self, index: usize) -> Result<(), HalError> {
        if index >= self.pending.len() {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend worker completion signal index is out of range",
            ));
        }
        let (kind, ticket) = self.pending.remove(index);
        self.completed.push((kind, ticket.complete()));
        Ok(())
    }

    fn wait_until_deadline(mut self, deadline: Instant) -> FrontendWorkerStopWaitOutcome {
        loop {
            self = match self.try_complete_by(deadline) {
                Ok(outcomes) => return FrontendWorkerStopWaitOutcome::Completed(outcomes),
                Err(tickets) => tickets,
            };
            match self.wait_for_progress(Some(deadline)) {
                Ok(Some(index)) => {
                    if let Err(error) = self.complete_signalled(index) {
                        return FrontendWorkerStopWaitOutcome::Failed {
                            tickets: self,
                            error,
                        };
                    }
                }
                Ok(None) => {
                    return match self.try_complete_by(deadline) {
                        Ok(outcomes) => FrontendWorkerStopWaitOutcome::Completed(outcomes),
                        Err(tickets) => FrontendWorkerStopWaitOutcome::TimedOut(tickets),
                    };
                }
                Err(error) => {
                    return FrontendWorkerStopWaitOutcome::Failed {
                        tickets: self,
                        error,
                    }
                }
            }
        }
    }
}

enum FrontendWorkerStopWaitOutcome {
    Completed(Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>),
    TimedOut(FrontendWorkerReaperTicketGroup),
    Failed {
        tickets: FrontendWorkerReaperTicketGroup,
        error: HalError,
    },
}

type FrontendWorkerReaperHandoff = (
    FrontendWorkerStopWaitOutcome,
    FrontendWorkerReplacementReservation,
);

struct FrontendWorkerReaperCaller {
    deadline: Instant,
    result: mpsc::SyncSender<FrontendWorkerReaperHandoff>,
    late_job: Option<mpsc::Receiver<FrontendWorkerReaperJob>>,
}

struct FrontendWorkerReaperJob {
    caller: Option<FrontendWorkerReaperCaller>,
    keys: Vec<(FrontendRuntimeId, FrontendWorkerKind)>,
    tickets: FrontendWorkerReaperTicketGroup,
    accepted_completed: usize,
    acceptance_failure: Option<HalError>,
    transferred_at: Instant,
    deadline_action: Option<FrontendWorkerReaperDeadlineAction>,
    completion_action: FrontendWorkerReaperCompletionAction,
}

enum FrontendWorkerReaperFailure {
    Deadline,
    Failed(HalError),
}

impl FrontendWorkerReaperJob {
    fn caller_wait(
        keys: Vec<(FrontendRuntimeId, FrontendWorkerKind)>,
        tickets: FrontendWorkerReaperTicketGroup,
        started_at: Instant,
        caller: FrontendWorkerReaperCaller,
    ) -> Self {
        Self {
            caller: Some(caller),
            keys,
            tickets,
            accepted_completed: 0,
            acceptance_failure: None,
            transferred_at: started_at,
            deadline_action: None,
            // closeの再試行または開始失敗時に返された正規jobへ状態変更を委ねる。
            completion_action: Box::new(|_, _, _| {}),
        }
    }

    /// 各ticketの終端は一度だけ正規入口へ渡す。期限後の再投入でも既受理分を再送しない。
    fn accept_new_completed(&mut self, runtime: &SharedRuntime) -> Result<(), HalError> {
        let result = accept_frontend_worker_terminal_outcomes(
            runtime,
            &self.tickets.completed[self.accepted_completed..],
        );
        self.accepted_completed = self.tickets.completed.len();
        result
    }

    fn retain_acceptance_failure(&mut self, result: Result<(), HalError>) {
        if let Err(error) = result {
            self.acceptance_failure = Some(match self.acceptance_failure.take() {
                Some(previous) => compose_primary_cleanup_failure(
                    "frontend worker terminal acceptance failures",
                    previous,
                    error,
                ),
                None => error,
            });
        }
    }

    fn run_with_reservation(
        mut self,
        runtime: &Weak<Mutex<TunerServiceRuntime>>,
        deadline: Duration,
        diagnostics: &SharedFrontendWorkerCleanupDiagnostics,
        reservation: FrontendWorkerReplacementReservation,
    ) -> Option<(Self, FrontendWorkerReplacementReservation)> {
        if let Some(caller) = self.caller.take() {
            let tickets = std::mem::replace(
                &mut self.tickets,
                FrontendWorkerReaperTicketGroup::new(Vec::new()),
            );
            let outcome = tickets.wait_until_deadline(caller.deadline);
            let (outcome, reservation) = match caller.result.send((outcome, reservation)) {
                Ok(()) => return None,
                Err(mpsc::SendError(handoff)) => handoff,
            };
            // 呼出元が期限失敗を確定済み。同じ予約と回収票を維持し、確定済みの失敗処理へ渡す。
            if let Some(late_job) = caller.late_job {
                match late_job.try_recv() {
                    Ok(job) => self = job,
                    Err(_) => {
                        if let Some(runtime) = runtime.upgrade() {
                            TunerServiceRuntime::mark_shared_service_critical(&runtime);
                        }
                    }
                }
            }
            self.tickets = match outcome {
                FrontendWorkerStopWaitOutcome::Completed(outcomes) => {
                    let mut group = FrontendWorkerReaperTicketGroup::new(Vec::new());
                    group.completed = outcomes;
                    group
                }
                FrontendWorkerStopWaitOutcome::TimedOut(tickets) => tickets,
                FrontendWorkerStopWaitOutcome::Failed { tickets, error } => {
                    self.retain_acceptance_failure(Err(error));
                    tickets
                }
            };
            self.transferred_at = Instant::now();
            return self
                .run(runtime, deadline, diagnostics)
                .map(|job| (job, reservation));
        }
        self.run(runtime, deadline, diagnostics)
            .map(|job| (job, reservation))
    }

    fn run(
        self,
        runtime: &Weak<Mutex<TunerServiceRuntime>>,
        deadline: Duration,
        diagnostics: &SharedFrontendWorkerCleanupDiagnostics,
    ) -> Option<Self> {
        if let Err(failure) = self.run_until_terminal(runtime, deadline) {
            let (mut job, failure) = *failure;
            let runtime = runtime.upgrade();
            // 期限時はlaneを返し、同じpending group・同じreaperへ再投入する。
            // 先に終了したworkerは残りのworkerの期限を待たずに受理する。
            let terminal_error = runtime.as_ref().and_then(|runtime| {
                let result = job.accept_new_completed(runtime);
                let error = result.as_ref().err().cloned();
                job.retain_acceptance_failure(result);
                error
            });
            if matches!(&failure, FrontendWorkerReaperFailure::Deadline) {
                if let Some(runtime) = &runtime {
                    if let Some(action) = job.deadline_action.take() {
                        action(runtime, &job.tickets, terminal_error);
                    }
                    job.transferred_at = Instant::now();
                    return Some(job);
                }
            }
            let mut error = match failure {
                FrontendWorkerReaperFailure::Deadline => HalError::cleanup_failed(
                    "frontend reaper",
                    "worker did not exit before the bounded reaper deadline",
                ),
                FrontendWorkerReaperFailure::Failed(error) => error,
            };
            // 過去の継続試行で保存した受理失敗も、異常終端の最終診断へ合成する。
            // 今回の受理失敗は retain_acceptance_failure() 済みなので二重合成しない。
            if let Some(terminal_error) = job.acceptance_failure.take() {
                error = compose_primary_cleanup_failure(
                    "frontend reaper completed outcome recording",
                    error,
                    terminal_error,
                );
            }
            for (frontend_id, kind) in &job.keys {
                let target = FrontendWorkerCleanupTarget::frontend(*frontend_id);
                let mut report = FrontendWorkerCleanupExecutionReport::new();
                for (completed_kind, outcome) in &job.tickets.completed {
                    if completed_kind == kind {
                        report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
                            target,
                            *kind,
                            frontend_worker_stop_outcome_generation(outcome),
                            frontend_worker_stop_result_from_outcome(outcome),
                        ));
                    }
                }
                let generation = job
                    .tickets
                    .pending
                    .iter()
                    .find(|(pending_kind, _)| pending_kind == kind)
                    .and_then(|(_, ticket)| ticket.worker_generation());
                let mut local_error = error.clone();
                if let Some(runtime) = &runtime {
                    if let Err(quarantine_error) =
                        quarantine_frontend_reaper_failure(runtime, *frontend_id, &error)
                    {
                        local_error = compose_primary_cleanup_failure(
                            "frontend reaper failure and local quarantine",
                            local_error,
                            quarantine_error,
                        );
                    }
                }
                report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
                    target,
                    *kind,
                    generation,
                    Err(local_error.clone()),
                ));
                if let Err(record_error) =
                    diagnostics.record(FrontendWorkerCleanupDiagnosticRecord::new(
                        FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion,
                        target,
                        report,
                        Some(local_error),
                    ))
                {
                    // 記録失敗も既存storeのrecord_failure_countに残る。
                    let _diagnostic_result = writeln!(
                        std::io::stderr(),
                        "frontend reaper diagnostic record failed: {record_error}"
                    );
                }
            }
            // jobは実行権限だけを持つ。失敗時もregistryの未完義務は保持される。
        }
        None
    }

    fn run_until_terminal(
        mut self,
        runtime: &Weak<Mutex<TunerServiceRuntime>>,
        deadline: Duration,
    ) -> Result<(), Box<(Self, FrontendWorkerReaperFailure)>> {
        let terminal_deadline = match self.transferred_at.checked_add(deadline) {
            Some(deadline) => deadline,
            None => {
                return Err(Box::new((
                    self,
                    FrontendWorkerReaperFailure::Failed(HalError::cleanup_failed(
                        "frontend reaper",
                        "deadline overflow",
                    )),
                )))
            }
        };
        let outcomes = loop {
            match self.tickets.try_complete_by(terminal_deadline) {
                Ok(outcomes) => break outcomes,
                Err(tickets) => self.tickets = tickets,
            }
            match self.tickets.wait_for_progress(Some(terminal_deadline)) {
                Ok(Some(index)) => {
                    if let Err(error) = self.tickets.complete_signalled(index) {
                        return Err(Box::new((self, FrontendWorkerReaperFailure::Failed(error))));
                    }
                }
                Ok(None) => {
                    // 先頭ticketの期限待機中に後続ticketが終了する場合がある。
                    // 期限を確定する直前に全未完を非ブロッキング再観測する。
                    match self.tickets.try_complete_by(terminal_deadline) {
                        Ok(outcomes) => break outcomes,
                        Err(tickets) => self.tickets = tickets,
                    }
                    // 未完義務は既存WorkerRuntimeCleanupに残し、無期限joinへ移行しない。
                    return Err(Box::new((self, FrontendWorkerReaperFailure::Deadline)));
                }
                Err(error) => {
                    return Err(Box::new((self, FrontendWorkerReaperFailure::Failed(error))));
                }
            }
        };
        if let Some(runtime) = runtime.upgrade() {
            let new_result = accept_frontend_worker_terminal_outcomes(
                &runtime,
                &outcomes[self.accepted_completed..],
            );
            let acceptance = match (self.acceptance_failure.take(), new_result) {
                (None, result) => result,
                (Some(previous), Ok(())) => Err(previous),
                (Some(previous), Err(error)) => Err(compose_primary_cleanup_failure(
                    "frontend worker terminal acceptance failures",
                    previous,
                    error,
                )),
            };
            (self.completion_action)(&runtime, outcomes, acceptance);
        }
        Ok(())
    }
}

fn quarantine_frontend_reaper_failure(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    error: &HalError,
) -> Result<(), HalError> {
    use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
    // 古い実行権限の拒否は、現在の正規試行の状態を変更しない。
    if matches!(
        error.primary_error(),
        HalError::WorkerCleanupFailed {
            kind: WorkerCleanupFailureKind::Superseded | WorkerCleanupFailureKind::Executing,
        }
    ) {
        return Ok(());
    }
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned during local reaper quarantine",
    )?;
    let mut failures = FirstErrorCollector::new();
    let generation = guard.query().frontend_runtime_generation(frontend_id)?;
    failures.push_result(
        guard
            .frontend_txn()
            .mark_frontend_worker_stop_pending_failure(frontend_id, generation, error.clone()),
    );
    if let Some(entry) = guard.object_table().live_entry_for_runtime(
        AidlObjectKind::Frontend,
        maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(frontend_id.0)),
    ) {
        failures.push_result(
            crate::object_close_txn::quarantine_object_cascade(
                &mut guard,
                entry.object_id(),
                entry.generation(),
            )
            .map(|_| ()),
        );
    }
    // 未完義務はregistryに残るため、失敗した資源を新しいworkerへ再利用しない。
    failures.into_result()
}

type FrontendWorkerReplacementReservation = WorkerRuntimeReaperReservation<
    (FrontendRuntimeId, FrontendWorkerKind),
    FrontendWorkerReaperPendingState,
>;
type FrontendWorkerReplacementUpdate = WorkerRuntimeReaperGroupUpdate<
    (FrontendRuntimeId, FrontendWorkerKind),
    FrontendWorkerReaperPendingState,
>;

pub(crate) type FrontendReaperReleaseWait =
    maleicacid_tuner_hal2_control_core::WorkerReaperReleaseWait<
        (FrontendRuntimeId, FrontendWorkerKind),
        FrontendWorkerReaperPendingState,
        2,
    >;

#[derive(Clone)]
pub(crate) struct FrontendWorkerReaperHandle {
    runtime: WorkerRuntimeReaperQueue<
        (FrontendRuntimeId, FrontendWorkerKind),
        FrontendWorkerReaperPendingState,
        FrontendWorkerReaperJob,
    >,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrontendWorkerReaperPendingState {
    NotPending,
    CleanupOnly,
    Replacement(FrontendWorkerKind, u64),
}

impl core::fmt::Debug for FrontendWorkerReaperHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FrontendWorkerReaperHandle").finish()
    }
}

impl FrontendWorkerReaperHandle {
    fn start(
        runtime: Weak<Mutex<TunerServiceRuntime>>,
        capacity: usize,
        deadline: Duration,
        diagnostics: SharedFrontendWorkerCleanupDiagnostics,
    ) -> Result<Self, HalError> {
        let runner = Arc::new(
            move |job: FrontendWorkerReaperJob,
                  _worker: crate::worker_runtime::WorkerContext,
                  reservation: FrontendWorkerReplacementReservation| {
                Ok(job.run_with_reservation(&runtime, deadline, &diagnostics, reservation))
            },
        );
        Ok(Self {
            runtime: WorkerRuntime::start_reaper_queue_with_reservation(
                capacity,
                "maleicacid-frontend-reaper",
                runner,
            )?,
        })
    }

    #[cfg(test)]
    fn enqueue(&self, job: FrontendWorkerReaperJob) -> Result<(), HalError> {
        let reservations = job
            .keys
            .iter()
            .copied()
            .map(|key| (key, FrontendWorkerReaperPendingState::CleanupOnly))
            .collect::<Vec<_>>();
        self.runtime.enqueue_reserved(job, reservations)
    }

    fn reserve_replacement(
        &self,
        frontend_id: FrontendRuntimeId,
        replacement_kind: FrontendWorkerKind,
        generation: u64,
    ) -> Result<FrontendWorkerReplacementReservation, HalError> {
        self.runtime.reserve_pending([
            (
                (frontend_id, FrontendWorkerKind::Tune),
                FrontendWorkerReaperPendingState::Replacement(replacement_kind, generation),
            ),
            (
                (frontend_id, FrontendWorkerKind::Scan),
                FrontendWorkerReaperPendingState::Replacement(replacement_kind, generation),
            ),
        ])
    }

    fn release_replacement_reservation(
        &self,
        reservation: FrontendWorkerReplacementReservation,
    ) -> Result<(), HalError> {
        self.runtime.release_reservation(reservation)
    }

    fn enqueue_with_replacement_reservation(
        &self,
        job: FrontendWorkerReaperJob,
        reservation: FrontendWorkerReplacementReservation,
    ) -> Result<FrontendWorkerReplacementUpdate, HalError> {
        self.runtime.enqueue_with_reservation(job, reservation)
    }

    // 試験で予約保持を同期確認する場合に限り、確定状態まで待つ。
    #[cfg(test)]
    pub(crate) fn has_pending_frontend(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<bool, HalError> {
        let tune = (frontend_id, FrontendWorkerKind::Tune);
        let scan = (frontend_id, FrontendWorkerKind::Scan);
        self.runtime.any_pending([&tune, &scan])
    }

    pub(crate) fn try_has_pending_frontend(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Option<bool>, HalError> {
        let tune = (frontend_id, FrontendWorkerKind::Tune);
        let scan = (frontend_id, FrontendWorkerKind::Scan);
        self.runtime.try_any_pending([&tune, &scan])
    }

    pub(crate) fn begin_release_wait(
        &self,
        frontend_id: FrontendRuntimeId,
        budget_ms: u64,
    ) -> Result<Option<(FrontendReaperReleaseWait, Instant)>, HalError> {
        let tune = (frontend_id, FrontendWorkerKind::Tune);
        let scan = (frontend_id, FrontendWorkerKind::Scan);
        let wait = self.runtime.begin_release_wait([&tune, &scan])?;
        if wait.is_released() {
            return Ok(None);
        }
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(budget_ms))
            .ok_or_else(|| {
                HalError::cleanup_failed("ワーカー回収の受付待機", "回収期限を算出できません")
            })?;
        Ok(Some((wait, deadline)))
    }

    pub(crate) fn revalidate_release<'a>(
        &self,
        runtime: &'a SharedRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        frontend_id: FrontendRuntimeId,
        deadline: Instant,
    ) -> Result<MutexGuard<'a, TunerServiceRuntime>, HalError> {
        let mut acquired = None;
        let mut observe = || {
            let Some(guard) = TunerServiceRuntime::try_lock_shared(
                runtime,
                "frontend reaper受付待機後にservice runtime lockが汚染されています",
            )?
            else {
                return Ok(crate::WorkerReaperRelease::Contended);
            };
            if resolve_frontend_object_for_method(&guard, object_id, object_generation)?
                != frontend_id
            {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "worker reaper完了待機中にfrontend endpointが変更されました",
                ));
            }
            match self.try_has_pending_frontend(frontend_id)? {
                None => Ok(crate::WorkerReaperRelease::Contended),
                Some(true) => Err(HalError::cleanup_failed(
                    "frontend worker reaperの受付",
                    "runtime再取得中に新しいfrontend reaper ownershipが開始されました",
                )),
                Some(false) => {
                    acquired = Some(guard);
                    Ok(crate::WorkerReaperRelease::Released(Some(Instant::now())))
                }
            }
        };
        // 期限後でも即時に両状態を検証できる場合だけ先へ進める。
        // 競合時はruntime lockを手放した上で既存期限内に再検証する。
        if !matches!(observe()?, crate::WorkerReaperRelease::Released(_))
            && !WorkerRuntime::wait_for_reaper_release(deadline, observe)?
        {
            return Err(HalError::cleanup_failed(
                "frontend worker reaperの受付",
                "runtimeまたは回収予約を期限内に再検証できませんでした",
            ));
        }
        acquired.ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend reaper再検証のguardがありません",
            )
        })
    }

    fn wait_until_frontend_released(
        &self,
        frontend_id: FrontendRuntimeId,
        deadline: Instant,
    ) -> Result<(), HalError> {
        let tune = (frontend_id, FrontendWorkerKind::Tune);
        let scan = (frontend_id, FrontendWorkerKind::Scan);
        self.runtime.wait_until_released([&tune, &scan], deadline)
    }

    fn pending_state(
        &self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
    ) -> Result<FrontendWorkerReaperPendingState, HalError> {
        self.runtime
            .pending_value(&(frontend_id, kind))
            .map(|pending| pending.unwrap_or(FrontendWorkerReaperPendingState::NotPending))
    }
}

fn ensure_frontend_worker_reaper(
    runtime: &SharedRuntime,
) -> Result<FrontendWorkerReaperHandle, HalError> {
    let (capacity, deadline, diagnostics) = {
        let guard = lock_runtime(
            runtime,
            "service runtime lock poisoned while finding reaper",
        )?;
        if let Some(handle) = guard.frontend_worker_reaper_handle() {
            return Ok(handle);
        }
        (
            guard.frontend_worker_reaper_capacity(),
            Duration::from_millis(guard.capability_snapshot().worker_reaper_deadline_ms),
            guard.frontend_worker_cleanup_diagnostic_sink(),
        )
    };
    let candidate = FrontendWorkerReaperHandle::start(
        Arc::downgrade(runtime),
        capacity,
        deadline,
        diagnostics,
    )?;
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned while installing reaper",
    )?;
    if let Some(handle) = guard.frontend_worker_reaper_handle() {
        return Ok(handle);
    }
    guard.install_frontend_worker_reaper_handle(candidate.clone());
    Ok(candidate)
}

fn finish_replacement_with_reservation<T>(
    runtime: &SharedRuntime,
    reaper: &FrontendWorkerReaperHandle,
    reservation: Option<FrontendWorkerReplacementReservation>,
    result: Result<T, HalError>,
) -> Result<T, HalError> {
    #[cfg(test)]
    if let Some((ready, proceed)) =
        REPLACEMENT_BEFORE_FALLBACK_RELEASE.with(|barrier| barrier.borrow_mut().take())
    {
        ready.send(()).unwrap();
        proceed.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    // 起動成功時は公開確定と同じ状態ロック内で予約を消費済み。
    // 失敗等で残った予約もstopの種別照合と取消世代確定に対して直列化する。
    let release_result = reservation.map_or(Ok(()), |reservation| {
        let _guard = lock_runtime(runtime, "frontend replacement reservation release")?;
        reaper.release_replacement_reservation(reservation)
    });
    match (result, release_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(release_error)) => {
            TunerServiceRuntime::mark_shared_service_critical(runtime);
            Err(release_error)
        }
        (Err(error), Err(release_error)) => {
            TunerServiceRuntime::mark_shared_service_critical(runtime);
            Err(compose_primary_cleanup_failure(
                "frontend replacement failed and pending reservation release failed",
                error,
                release_error,
            ))
        }
    }
}

struct FrontendReplacementFailure {
    replacement_generation: u64,
    cleanup_generation: u64,
    public_error: HalError,
}

fn mark_frontend_replacement_wait_failure(
    runtime: &SharedRuntime,
    target: FrontendWorkerCleanupTarget,
    generation: u64,
    mut public_error: HalError,
    update_reservation: impl FnOnce() -> Result<(), HalError>,
) -> FrontendReplacementFailure {
    let mut cleanup_generation = generation;
    match lock_runtime(
        runtime,
        "service runtime lock poisoned while recording frontend replacement wait failure",
    ) {
        Ok(mut guard) => {
            // 開始失敗の確定と同じ状態ロックで回収専用に切り替える。
            // stopはもはや置換先を取り消す必要がなく、旧fence世代を維持する。
            if let Err(error) = update_reservation() {
                guard.mark_service_critical();
                public_error = compose_primary_cleanup_failure(
                    "frontend replacement cleanup reservation update failed",
                    public_error,
                    error,
                );
            }
            // 予約所有者が保持する開始世代と正規stopで確定したFrontend世代を照合する。
            // 予約は開始・closeを遮断しているため、次のfenceだけが一致する取消世代。
            let frontend_id = target.frontend_id();
            let mark = guard
                .query()
                .frontend_runtime(frontend_id)
                .map(|frontend| {
                    (
                        frontend.generation(),
                        frontend.live_reader_descriptor().is_some(),
                    )
                })
                .and_then(|(current_generation, has_reader)| {
                    if current_generation == generation {
                        guard
                            .frontend_txn()
                            .mark_frontend_worker_stop_pending_failure(
                                frontend_id,
                                generation,
                                public_error.clone(),
                            )
                    } else if generation.checked_add(1) == Some(current_generation) && !has_reader {
                        cleanup_generation = current_generation;
                        Ok(())
                    } else {
                        Err(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "cancelled frontend replacement fence changed before transfer",
                        ))
                    }
                });
            if let Err(mark_error) = mark {
                guard.mark_service_critical();
                public_error = compose_primary_cleanup_failure(
                    "frontend replacement wait failure state commit failed",
                    public_error,
                    mark_error,
                );
            }
        }
        Err(mark_error) => {
            TunerServiceRuntime::mark_shared_service_critical(runtime);
            public_error = compose_primary_cleanup_failure(
                "frontend replacement wait failure state lock failed",
                public_error,
                mark_error,
            );
        }
    }

    FrontendReplacementFailure {
        replacement_generation: generation,
        cleanup_generation,
        public_error,
    }
}

fn frontend_replacement_failure_job(
    target: FrontendWorkerCleanupTarget,
    kind: FrontendWorkerKind,
    failure: FrontendReplacementFailure,
    fenced_demux_generations: BoundDemuxGenerationSnapshot,
    tickets: FrontendWorkerReaperTicketGroup,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
    transferred_at: Instant,
) -> FrontendWorkerReaperJob {
    let FrontendReplacementFailure {
        replacement_generation,
        cleanup_generation,
        public_error,
    } = failure;
    let deadline_diagnostic_sink = cleanup_diagnostic_sink.clone();
    FrontendWorkerReaperJob {
        caller: None,
        keys: vec![
            (target.frontend_id(), FrontendWorkerKind::Tune),
            (target.frontend_id(), FrontendWorkerKind::Scan),
        ],

        tickets,
        accepted_completed: 0,
        acceptance_failure: None,
        transferred_at,
        deadline_action: Some(Box::new(move |runtime, tickets, terminal_error| {
            let stopped_generation =
                first_reaped_worker_generation(&tickets.completed).or_else(|| {
                    tickets
                        .pending
                        .iter()
                        .find_map(|(_, ticket)| ticket.worker_generation())
                });
            handle_frontend_worker_reaper_deadline(
                runtime,
                target,
                cleanup_generation,
                fenced_demux_generations,
                deadline_diagnostic_sink,
                terminal_error,
                |error| {
                    FrontendWorkerCleanupStepOutcome::complete_replacement(
                        target,
                        kind,
                        stopped_generation,
                        replacement_generation,
                        Err(error),
                    )
                },
            );
        })),
        completion_action: Box::new(move |runtime, outcomes, terminal_acceptance| {
            // 公開開始要求は既に失敗済みでも、旧workerの物理回収成功後は
            // fenceした世代の固定給電だけを解放する。新しい操作・公開電圧は既存判定が保護する。
            let release_result = (terminal_acceptance.is_ok()
                && outcomes
                    .iter()
                    .all(|(_, outcome)| frontend_worker_stop_failure(outcome).is_none()))
            .then(|| {
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    runtime,
                    target.frontend_id(),
                    cleanup_generation,
                )
            });
            if let Err(error) = record_aborted_frontend_replacement_after_reap(
                cleanup_diagnostic_sink,
                target,
                kind,
                replacement_generation,
                &outcomes,
                terminal_acceptance,
                release_result.and_then(|result| {
                    result
                        .diagnostic_result()
                        .cloned()
                        .map(|outcome| (cleanup_generation, outcome))
                }),
                public_error,
            ) {
                // 診断ストアが保持する失敗counterとは独立に、errorも観測可能に残す。
                let _diagnostic_result = writeln!(
                    std::io::stderr(),
                    "frontend reaper終了診断の記録に失敗しました: {error:?}"
                );
            }
        }),
    }
}

fn transfer_frontend_replacement_wait_failure(
    runtime: &SharedRuntime,
    reaper: &FrontendWorkerReaperHandle,
    mut reservation: FrontendWorkerReplacementReservation,
    target: FrontendWorkerCleanupTarget,
    kind: FrontendWorkerKind,
    generation: u64,
    fenced_demux_generations: BoundDemuxGenerationSnapshot,
    tickets: FrontendWorkerReaperTicketGroup,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
    transferred_at: Instant,
    public_error: HalError,
) -> HalError {
    let failure =
        mark_frontend_replacement_wait_failure(runtime, target, generation, public_error, || {
            reservation.update_group_value(FrontendWorkerReaperPendingState::CleanupOnly)
        });
    let public_error = failure.public_error.clone();
    let job = frontend_replacement_failure_job(
        target,
        kind,
        failure,
        fenced_demux_generations,
        tickets,
        cleanup_diagnostic_sink,
        transferred_at,
    );
    if let Err(transfer_error) = reaper.enqueue_with_replacement_reservation(job, reservation) {
        TunerServiceRuntime::mark_shared_service_critical(runtime);
        return compose_primary_cleanup_failure(
            "frontend replacement wait failure reaper transfer failed",
            public_error,
            transfer_error,
        );
    }
    public_error
}

fn wait_for_replacement_on_reaper(
    runtime: &SharedRuntime,
    reaper: &FrontendWorkerReaperHandle,
    reservation: FrontendWorkerReplacementReservation,
    target: FrontendWorkerCleanupTarget,
    kind: FrontendWorkerKind,
    generation: u64,
    fenced_demux_generations: &mut BoundDemuxGenerationSnapshot,
    tickets: FrontendWorkerReaperTicketGroup,
    cleanup_diagnostic_sink: &SharedFrontendWorkerCleanupDiagnostics,
    started_at: Instant,
    deadline: Instant,
    timeout: HalError,
) -> Result<FrontendWorkerReaperHandoff, HalError> {
    let (sender, receiver) = mpsc::sync_channel(0);
    let (late_sender, late_receiver) = mpsc::sync_channel(1);
    let job = FrontendWorkerReaperJob::caller_wait(
        vec![
            (target.frontend_id(), FrontendWorkerKind::Tune),
            (target.frontend_id(), FrontendWorkerKind::Scan),
        ],
        tickets,
        started_at,
        FrontendWorkerReaperCaller {
            deadline,
            result: sender,
            late_job: Some(late_receiver),
        },
    );
    let reservation_update = match reaper.enqueue_with_replacement_reservation(job, reservation) {
        Ok(update) => update,
        Err(error) => {
            TunerServiceRuntime::mark_shared_service_critical(runtime);
            return Err(error);
        }
    };
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok((FrontendWorkerStopWaitOutcome::Completed(outcomes), reservation))
            if Instant::now() >= deadline =>
        {
            let mut tickets = FrontendWorkerReaperTicketGroup::new(Vec::new());
            tickets.completed = outcomes;
            Ok((
                FrontendWorkerStopWaitOutcome::TimedOut(tickets),
                reservation,
            ))
        }
        Ok(handoff) => Ok(handoff),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // receiverを保持したまま失敗状態へ移る。laneは同じ予約をまだ解放できない。
            let failure = mark_frontend_replacement_wait_failure(
                runtime,
                target,
                generation,
                timeout,
                || reservation_update.update(FrontendWorkerReaperPendingState::CleanupOnly),
            );
            let error = failure.public_error.clone();
            let late_job = frontend_replacement_failure_job(
                target,
                kind,
                failure,
                std::mem::take(fenced_demux_generations),
                FrontendWorkerReaperTicketGroup::new(Vec::new()),
                cleanup_diagnostic_sink.clone(),
                Instant::now(),
            );
            if late_sender.send(late_job).is_err() {
                TunerServiceRuntime::mark_shared_service_critical(runtime);
            }
            drop(receiver);
            Err(error)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            TunerServiceRuntime::mark_shared_service_critical(runtime);
            Err(HalError::WorkerReaperUnavailable)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendWorkerCleanupDiagnosticKind {
    WorkerTerminal,
    JoinObserverFailure,
    StopTuneObject,
    StopScanObject,
    ScanSubmitFailureRecord,
    WorkerReaperDeadline,
    WorkerReaperCompletion,
    DeferredFixedPowerRelease,
    FrontendClose,
    FrontendCloseOwnerLoss,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendWorkerCleanupTarget {
    Object {
        frontend_id: FrontendRuntimeId,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
    },
    Frontend {
        frontend_id: FrontendRuntimeId,
    },
}

impl FrontendWorkerCleanupTarget {
    pub const fn object(
        frontend_id: FrontendRuntimeId,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
    ) -> Self {
        Self::Object {
            frontend_id,
            object_id,
            object_generation,
        }
    }

    pub const fn frontend(frontend_id: FrontendRuntimeId) -> Self {
        Self::Frontend { frontend_id }
    }

    pub fn frontend_id(&self) -> FrontendRuntimeId {
        match *self {
            Self::Object { frontend_id, .. } | Self::Frontend { frontend_id } => frontend_id,
        }
    }

    pub fn object_id(&self) -> Option<AidlObjectId> {
        match *self {
            Self::Object { object_id, .. } => Some(object_id),
            Self::Frontend { .. } => None,
        }
    }

    pub fn object_generation(&self) -> Option<AidlObjectGeneration> {
        match *self {
            Self::Object {
                object_generation, ..
            } => Some(object_generation),
            Self::Frontend { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendWorkerCleanupWorkerGeneration {
    Known(u64),
    NotAvailable,
}

impl FrontendWorkerCleanupWorkerGeneration {
    pub const fn from_option(generation: Option<u64>) -> Self {
        match generation {
            Some(generation) => Self::Known(generation),
            None => Self::NotAvailable,
        }
    }

    pub const fn as_option(self) -> Option<u64> {
        match self {
            Self::Known(generation) => Some(generation),
            Self::NotAvailable => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendWorkerCleanupStep {
    WorkerTerminal(FrontendWorkerKind),
    JoinObserver(FrontendWorkerKind),
    StopWorker(FrontendWorkerKind),
    RecordScanCancelled,
    ClearLiveReaderDescriptor,
    StopLiveDataAndUnbind,
    CloseLiveDataAndUnbind,
    RecordScanSubmitFailure,
    CompleteReplacement(FrontendWorkerKind),
    CompleteStopObject(FrontendWorkerKind),
    ReleaseFixedPower,
    EnumerateOwnedLnbs,
    CloseOwnedLnb(i32),
    ReleaseFrontendLnbAssignment,
    CloseFrontendWorkersAndLiveData,
}

#[derive(Clone, Debug)]
pub enum FrontendWorkerCleanupStepOutcome {
    WorkerTerminal {
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration,
        category: WorkerFailureCategory,
        result: Result<(), HalError>,
    },
    JoinObserver {
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration,
        result: Result<(), HalError>,
    },
    StopWorker {
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration,
        result: Result<(), HalError>,
    },
    RecordScanCancelled {
        target: FrontendWorkerCleanupTarget,
        worker_generation: FrontendWorkerCleanupWorkerGeneration,
        result: Result<(), HalError>,
    },
    ClearLiveReaderDescriptor {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    StopLiveDataAndUnbind {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    CloseLiveDataAndUnbind {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    RecordScanSubmitFailure {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    CompleteReplacement {
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        stopped_worker_generation: FrontendWorkerCleanupWorkerGeneration,
        new_worker_generation: u64,
        result: Result<(), HalError>,
    },
    CompleteStopObject {
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration,
        result: Result<(), HalError>,
    },
    ReleaseFixedPower {
        target: FrontendWorkerCleanupTarget,
        operation_generation: u64,
        result: Result<(), HalError>,
    },
    EnumerateOwnedLnbs {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    CloseOwnedLnb {
        target: FrontendWorkerCleanupTarget,
        lnb_id: i32,
        result: Result<(), HalError>,
    },
    ReleaseFrontendLnbAssignment {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
    CloseFrontendWorkersAndLiveData {
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    },
}

impl FrontendWorkerCleanupStepOutcome {
    fn stop_worker(
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: Option<u64>,
        result: Result<(), HalError>,
    ) -> Self {
        Self::StopWorker {
            target,
            worker_kind,
            worker_generation: FrontendWorkerCleanupWorkerGeneration::from_option(
                worker_generation,
            ),
            result,
        }
    }

    fn record_scan_cancelled(
        target: FrontendWorkerCleanupTarget,
        worker_generation: Option<u64>,
        result: Result<(), HalError>,
    ) -> Self {
        Self::RecordScanCancelled {
            target,
            worker_generation: FrontendWorkerCleanupWorkerGeneration::from_option(
                worker_generation,
            ),
            result,
        }
    }

    fn clear_live_reader_descriptor(
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    ) -> Self {
        Self::ClearLiveReaderDescriptor { target, result }
    }

    fn stop_live_data_and_unbind(
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    ) -> Self {
        Self::StopLiveDataAndUnbind { target, result }
    }

    fn close_live_data_and_unbind(
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    ) -> Self {
        Self::CloseLiveDataAndUnbind { target, result }
    }

    fn record_scan_submit_failure(
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    ) -> Self {
        Self::RecordScanSubmitFailure { target, result }
    }

    fn complete_replacement(
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        stopped_worker_generation: Option<u64>,
        new_worker_generation: u64,
        result: Result<(), HalError>,
    ) -> Self {
        Self::CompleteReplacement {
            target,
            worker_kind,
            stopped_worker_generation: FrontendWorkerCleanupWorkerGeneration::from_option(
                stopped_worker_generation,
            ),
            new_worker_generation,
            result,
        }
    }

    fn complete_stop_object(
        target: FrontendWorkerCleanupTarget,
        worker_kind: FrontendWorkerKind,
        worker_generation: Option<u64>,
        result: Result<(), HalError>,
    ) -> Self {
        Self::CompleteStopObject {
            target,
            worker_kind,
            worker_generation: FrontendWorkerCleanupWorkerGeneration::from_option(
                worker_generation,
            ),
            result,
        }
    }

    fn close_owned_lnb(
        target: FrontendWorkerCleanupTarget,
        lnb_id: LnbRuntimeId,
        result: Result<(), HalError>,
    ) -> Self {
        Self::CloseOwnedLnb {
            target,
            lnb_id: lnb_id.0,
            result,
        }
    }

    fn close_frontend_workers_and_live_data(
        target: FrontendWorkerCleanupTarget,
        result: Result<(), HalError>,
    ) -> Self {
        Self::CloseFrontendWorkersAndLiveData { target, result }
    }

    pub fn target(&self) -> FrontendWorkerCleanupTarget {
        match self {
            Self::WorkerTerminal { target, .. }
            | Self::JoinObserver { target, .. }
            | Self::StopWorker { target, .. }
            | Self::RecordScanCancelled { target, .. }
            | Self::ClearLiveReaderDescriptor { target, .. }
            | Self::StopLiveDataAndUnbind { target, .. }
            | Self::CloseLiveDataAndUnbind { target, .. }
            | Self::RecordScanSubmitFailure { target, .. }
            | Self::CompleteReplacement { target, .. }
            | Self::CompleteStopObject { target, .. }
            | Self::ReleaseFixedPower { target, .. }
            | Self::EnumerateOwnedLnbs { target, .. }
            | Self::CloseOwnedLnb { target, .. }
            | Self::ReleaseFrontendLnbAssignment { target, .. }
            | Self::CloseFrontendWorkersAndLiveData { target, .. } => *target,
        }
    }

    pub fn frontend_id(&self) -> i32 {
        self.target().frontend_id().0
    }

    pub fn object_id(&self) -> Option<AidlObjectId> {
        self.target().object_id()
    }

    pub fn object_generation(&self) -> Option<AidlObjectGeneration> {
        self.target().object_generation()
    }

    pub fn worker_kind(&self) -> Option<FrontendWorkerKind> {
        match self {
            Self::WorkerTerminal { worker_kind, .. }
            | Self::JoinObserver { worker_kind, .. }
            | Self::StopWorker { worker_kind, .. }
            | Self::CompleteReplacement { worker_kind, .. }
            | Self::CompleteStopObject { worker_kind, .. } => Some(*worker_kind),
            Self::RecordScanCancelled { .. }
            | Self::ClearLiveReaderDescriptor { .. }
            | Self::StopLiveDataAndUnbind { .. }
            | Self::CloseLiveDataAndUnbind { .. }
            | Self::RecordScanSubmitFailure { .. }
            | Self::ReleaseFixedPower { .. }
            | Self::EnumerateOwnedLnbs { .. }
            | Self::CloseOwnedLnb { .. }
            | Self::ReleaseFrontendLnbAssignment { .. }
            | Self::CloseFrontendWorkersAndLiveData { .. } => None,
        }
    }

    pub fn worker_generation(&self) -> Option<u64> {
        match self {
            Self::WorkerTerminal {
                worker_generation, ..
            }
            | Self::JoinObserver {
                worker_generation, ..
            }
            | Self::StopWorker {
                worker_generation, ..
            }
            | Self::RecordScanCancelled {
                worker_generation, ..
            } => worker_generation.as_option(),
            Self::CompleteReplacement {
                stopped_worker_generation,
                ..
            } => stopped_worker_generation.as_option(),
            Self::CompleteStopObject {
                worker_generation, ..
            } => worker_generation.as_option(),
            Self::ClearLiveReaderDescriptor { .. }
            | Self::StopLiveDataAndUnbind { .. }
            | Self::CloseLiveDataAndUnbind { .. }
            | Self::RecordScanSubmitFailure { .. }
            | Self::ReleaseFixedPower { .. }
            | Self::EnumerateOwnedLnbs { .. }
            | Self::CloseOwnedLnb { .. }
            | Self::ReleaseFrontendLnbAssignment { .. }
            | Self::CloseFrontendWorkersAndLiveData { .. } => None,
        }
    }

    pub fn step(&self) -> FrontendWorkerCleanupStep {
        match self {
            Self::WorkerTerminal { worker_kind, .. } => {
                FrontendWorkerCleanupStep::WorkerTerminal(*worker_kind)
            }
            Self::JoinObserver { worker_kind, .. } => {
                FrontendWorkerCleanupStep::JoinObserver(*worker_kind)
            }
            Self::StopWorker { worker_kind, .. } => {
                FrontendWorkerCleanupStep::StopWorker(*worker_kind)
            }
            Self::RecordScanCancelled { .. } => FrontendWorkerCleanupStep::RecordScanCancelled,
            Self::ClearLiveReaderDescriptor { .. } => {
                FrontendWorkerCleanupStep::ClearLiveReaderDescriptor
            }
            Self::StopLiveDataAndUnbind { .. } => FrontendWorkerCleanupStep::StopLiveDataAndUnbind,
            Self::CloseLiveDataAndUnbind { .. } => {
                FrontendWorkerCleanupStep::CloseLiveDataAndUnbind
            }
            Self::RecordScanSubmitFailure { .. } => {
                FrontendWorkerCleanupStep::RecordScanSubmitFailure
            }
            Self::CompleteReplacement { worker_kind, .. } => {
                FrontendWorkerCleanupStep::CompleteReplacement(*worker_kind)
            }
            Self::CompleteStopObject { worker_kind, .. } => {
                FrontendWorkerCleanupStep::CompleteStopObject(*worker_kind)
            }
            Self::ReleaseFixedPower { .. } => FrontendWorkerCleanupStep::ReleaseFixedPower,
            Self::EnumerateOwnedLnbs { .. } => FrontendWorkerCleanupStep::EnumerateOwnedLnbs,
            Self::CloseOwnedLnb { lnb_id, .. } => FrontendWorkerCleanupStep::CloseOwnedLnb(*lnb_id),
            Self::ReleaseFrontendLnbAssignment { .. } => {
                FrontendWorkerCleanupStep::ReleaseFrontendLnbAssignment
            }
            Self::CloseFrontendWorkersAndLiveData { .. } => {
                FrontendWorkerCleanupStep::CloseFrontendWorkersAndLiveData
            }
        }
    }

    pub fn result(&self) -> Result<(), HalError> {
        match self {
            Self::WorkerTerminal { result, .. }
            | Self::JoinObserver { result, .. }
            | Self::StopWorker { result, .. }
            | Self::RecordScanCancelled { result, .. }
            | Self::ClearLiveReaderDescriptor { result, .. }
            | Self::StopLiveDataAndUnbind { result, .. }
            | Self::CloseLiveDataAndUnbind { result, .. }
            | Self::RecordScanSubmitFailure { result, .. }
            | Self::CompleteReplacement { result, .. }
            | Self::CompleteStopObject { result, .. }
            | Self::ReleaseFixedPower { result, .. }
            | Self::EnumerateOwnedLnbs { result, .. }
            | Self::CloseOwnedLnb { result, .. }
            | Self::ReleaseFrontendLnbAssignment { result, .. }
            | Self::CloseFrontendWorkersAndLiveData { result, .. } => result.clone(),
        }
    }

    pub fn into_result(self) -> Result<(), HalError> {
        match self {
            Self::WorkerTerminal { result, .. }
            | Self::JoinObserver { result, .. }
            | Self::StopWorker { result, .. }
            | Self::RecordScanCancelled { result, .. }
            | Self::ClearLiveReaderDescriptor { result, .. }
            | Self::StopLiveDataAndUnbind { result, .. }
            | Self::CloseLiveDataAndUnbind { result, .. }
            | Self::RecordScanSubmitFailure { result, .. }
            | Self::CompleteReplacement { result, .. }
            | Self::CompleteStopObject { result, .. }
            | Self::ReleaseFixedPower { result, .. }
            | Self::EnumerateOwnedLnbs { result, .. }
            | Self::CloseOwnedLnb { result, .. }
            | Self::ReleaseFrontendLnbAssignment { result, .. }
            | Self::CloseFrontendWorkersAndLiveData { result, .. } => result,
        }
    }
}

impl CleanupExecutionStepOutcome for FrontendWorkerCleanupStepOutcome {
    type Failure = HalError;

    fn result(&self) -> Result<(), Self::Failure> {
        FrontendWorkerCleanupStepOutcome::result(self)
    }

    fn into_result(self) -> Result<(), Self::Failure> {
        FrontendWorkerCleanupStepOutcome::into_result(self)
    }
}

pub type FrontendWorkerCleanupExecutionReport =
    CleanupExecutionReport<FrontendWorkerCleanupStepOutcome, HalError>;

#[derive(Clone, Debug)]
pub struct FrontendWorkerCleanupDiagnosticRecord {
    kind: FrontendWorkerCleanupDiagnosticKind,
    target: FrontendWorkerCleanupTarget,
    report: FrontendWorkerCleanupExecutionReport,
    public_error: Option<HalError>,
}

impl FrontendWorkerCleanupDiagnosticRecord {
    pub fn new(
        kind: FrontendWorkerCleanupDiagnosticKind,
        target: FrontendWorkerCleanupTarget,
        report: FrontendWorkerCleanupExecutionReport,
        public_error: Option<HalError>,
    ) -> Self {
        Self {
            kind,
            target,
            report,
            public_error,
        }
    }

    pub fn kind(&self) -> FrontendWorkerCleanupDiagnosticKind {
        self.kind
    }

    pub fn target(&self) -> FrontendWorkerCleanupTarget {
        self.target
    }

    pub fn frontend_id(&self) -> i32 {
        self.target.frontend_id().0
    }

    pub fn object_id(&self) -> Option<AidlObjectId> {
        self.target.object_id()
    }

    pub fn object_generation(&self) -> Option<AidlObjectGeneration> {
        self.target.object_generation()
    }

    pub fn report(&self) -> &FrontendWorkerCleanupExecutionReport {
        &self.report
    }

    pub fn public_error(&self) -> Option<&HalError> {
        self.public_error.as_ref()
    }
}

pub type FrontendWorkerCleanupDiagnosticSnapshot =
    CleanupExecutionDiagnosticSnapshot<FrontendWorkerCleanupDiagnosticRecord>;
pub type SharedFrontendWorkerCleanupDiagnostics =
    SharedCleanupDiagnostics<FrontendWorkerCleanupDiagnosticRecord>;

pub(crate) fn record_frontend_worker_terminal_failure(
    sink: &SharedFrontendWorkerCleanupDiagnostics,
    frontend_id: FrontendRuntimeId,
    worker_kind: FrontendWorkerKind,
    generation: u64,
    category: WorkerFailureCategory,
    error: HalError,
) -> Result<(), HalError> {
    let target = FrontendWorkerCleanupTarget::frontend(frontend_id);
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::WorkerTerminal {
        target,
        worker_kind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(generation),
        category,
        result: Err(error.clone()),
    });
    sink.record(FrontendWorkerCleanupDiagnosticRecord::new(
        FrontendWorkerCleanupDiagnosticKind::WorkerTerminal,
        target,
        report,
        Some(error),
    ))
}

// 回収監視の失敗はworker終端や物理後片付け失敗とは別事実。既存診断storeに記録する。
pub(crate) fn record_frontend_join_observer_failure(
    sink: &SharedFrontendWorkerCleanupDiagnostics,
    frontend_id: FrontendRuntimeId,
    worker_kind: FrontendWorkerKind,
    generation: u64,
    error: HalError,
) -> Result<(), HalError> {
    let target = FrontendWorkerCleanupTarget::frontend(frontend_id);
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::JoinObserver {
        target,
        worker_kind,
        worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(generation),
        result: Err(error.clone()),
    });
    record_frontend_cleanup_diagnostic(
        sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::JoinObserverFailure,
            target,
            report,
            Some(error),
        ),
    )
}

#[cfg(any(target_os = "android", test))]
fn frontend_cleanup_diagnostic_is_error(record: &FrontendWorkerCleanupDiagnosticRecord) -> bool {
    let intrinsically_failed = match record.kind() {
        FrontendWorkerCleanupDiagnosticKind::StopTuneObject
        | FrontendWorkerCleanupDiagnosticKind::StopScanObject
        | FrontendWorkerCleanupDiagnosticKind::FrontendClose
        | FrontendWorkerCleanupDiagnosticKind::FrontendCloseOwnerLoss
        | FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
        | FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease => false,
        FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
        | FrontendWorkerCleanupDiagnosticKind::JoinObserverFailure
        | FrontendWorkerCleanupDiagnosticKind::ScanSubmitFailureRecord
        | FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline => true,
    };
    intrinsically_failed
        || record.public_error().is_some()
        || record.report().first_error().is_some()
}

fn record_frontend_cleanup_diagnostic(
    sink: &SharedFrontendWorkerCleanupDiagnostics,
    record: FrontendWorkerCleanupDiagnosticRecord,
) -> Result<(), HalError> {
    #[cfg(target_os = "android")]
    let projection = record.clone();
    sink.record(record)?;
    #[cfg(target_os = "android")]
    {
        if !frontend_cleanup_diagnostic_is_error(&projection) {
            log::debug!(
                "frontend worker cleanup diagnostic: kind={:?} frontend_id={} object_id={:?} object_generation={:?} public_error={:?} report={:?}",
                projection.kind(),
                projection.frontend_id(),
                projection.object_id(),
                projection.object_generation(),
                projection.public_error(),
                projection.report()
            );
        } else {
            log::error!(
                "frontend worker cleanup diagnostic: kind={:?} frontend_id={} object_id={:?} object_generation={:?} public_error={:?} report={:?}",
                projection.kind(),
                projection.frontend_id(),
                projection.object_id(),
                projection.object_generation(),
                projection.public_error(),
                projection.report()
            );
        }
    }
    Ok(())
}

fn record_frontend_cleanup_diagnostic_preserving_result(
    sink: &SharedFrontendWorkerCleanupDiagnostics,
    record: FrontendWorkerCleanupDiagnosticRecord,
) {
    if record_frontend_cleanup_diagnostic(sink, record).is_err() {
        // 記録失敗はsinkの専用counterに残す。確定済みの操作結果や未完回収義務を変えない。
    }
}

pub(crate) fn record_deferred_fixed_power_release(
    sink: &SharedFrontendWorkerCleanupDiagnostics,
    frontend_id: FrontendRuntimeId,
    operation_generation: u64,
    result: Result<(), HalError>,
) {
    let target = FrontendWorkerCleanupTarget::frontend(frontend_id);
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
        target,
        operation_generation,
        result,
    });
    record_frontend_cleanup_diagnostic_preserving_result(
        sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease,
            target,
            report,
            None,
        ),
    );
}

// Registry発行時にサービス自身の診断先を接続する。終端受付では変更できない。
pub(crate) fn frontend_worker_registry_with_diagnostics(
    sink: SharedFrontendWorkerCleanupDiagnostics,
) -> maleicacid_tuner_hal2_device::FrontendWorkerRegistry {
    maleicacid_tuner_hal2_device::FrontendWorkerRegistry::with_diagnostic_writer(
        move |frontend_id, kind, generation, diagnostic| {
            let terminal = match diagnostic {
                FrontendWorkerDiagnostic::JoinObserverFailure(error) => {
                    return record_frontend_join_observer_failure(
                        &sink,
                        frontend_id,
                        kind,
                        generation,
                        error,
                    );
                }
                FrontendWorkerDiagnostic::OperationFailure(error) => {
                    crate::worker_runtime::WorkerTerminalResult::<()>::RuntimeFailure(error)
                }
                FrontendWorkerDiagnostic::PanicOrJoinFailure => {
                    crate::worker_runtime::WorkerTerminalResult::PanicOrJoinFailure
                }
            };
            let Some((category, error)) = WorkerFailureClassifier::classify_terminal(
                terminal,
                "frontend worker panicked or could not be joined",
            )
            .into_failure() else {
                return Ok(());
            };
            record_frontend_worker_terminal_failure(
                &sink,
                frontend_id,
                kind,
                generation,
                category,
                error,
            )
        },
    )
}

type BoundDemuxGenerationSnapshot = Vec<BoundDemuxGeneration>;

#[derive(Clone, Debug, Eq, PartialEq)]
struct PreparedFrontendConsumerSnapshot {
    demux_generations: BoundDemuxGenerationSnapshot,
}

fn ensure_frontend_ticket_still_targets_object(
    guard: &TunerServiceRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    frontend_id: FrontendRuntimeId,
) -> Result<(), HalError> {
    let resolved_frontend_id =
        resolve_frontend_object_for_method(guard, object_id, object_generation)?;
    if resolved_frontend_id != frontend_id {
        return Err(HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "frontend worker ticket target changed after external join",
        ));
    }
    Ok(())
}

// 呼出し側がruntime lockを保持したまま、後続stopによる取消と不整合を区別する。
fn cancelled_replacement_generation(
    guard: &TunerServiceRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    mismatch: &'static str,
) -> Result<Option<u64>, HalError> {
    ensure_frontend_ticket_still_targets_object(guard, object_id, object_generation, frontend_id)?;
    let query = guard.query();
    let frontend = query.frontend_runtime(frontend_id)?;
    let current_generation = frontend.generation();
    let has_reader = frontend.live_reader_descriptor().is_some();
    if current_generation > generation && !has_reader {
        return Ok(Some(current_generation));
    }
    if current_generation != generation || has_reader {
        return Err(HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            mismatch,
        ));
    }
    Ok(None)
}

fn frontend_worker_stop_outcome_generation(outcome: &FrontendWorkerStopOutcome) -> Option<u64> {
    match outcome {
        FrontendWorkerStopOutcome::NotRunning => None,
        FrontendWorkerStopOutcome::Completed { generation, .. }
        | FrontendWorkerStopOutcome::BackendSubmitFailed { generation, .. }
        | FrontendWorkerStopOutcome::StopRequestFailed { generation, .. } => Some(*generation),
    }
}

fn bound_demux_has_unfenced_generation(
    guard: &TunerServiceRuntime,
    frontend_id: FrontendRuntimeId,
    expected: &[BoundDemuxGeneration],
    lookup_failures: &mut FirstErrorCollector<HalError>,
) -> bool {
    // 閉じた個体は既に遮断済み。照合不能な個体があっても別個体の遮断不成立を見逃さない。
    let mut unfenced = false;
    for current in guard
        .query()
        .iter_bound_demux_runtime_generations(frontend_id)
    {
        match current {
            Ok(current) => {
                unfenced |= expected.iter().any(|prior| {
                    current.same_lifetime(*prior)
                        && current.stream_generation < prior.stream_generation
                });
            }
            Err(error) => lookup_failures.push_error(error),
        }
    }
    unfenced
}

fn bound_demux_snapshot_matches(
    guard: &TunerServiceRuntime,
    frontend_id: FrontendRuntimeId,
    expected: &[BoundDemuxGeneration],
) -> Result<bool, HalError> {
    let mut expected = expected.iter();
    // BTreeMap順の借用走査で全件検査する。不一致の後も欠落runtimeを見逃さない。
    let matches = guard
        .query()
        .iter_bound_demux_runtime_generations(frontend_id)
        .try_fold(true, |matches, current| {
            let same = expected.next() == Some(&current?);
            Ok::<_, HalError>(matches && same)
        })?;
    Ok(matches && expected.next().is_none())
}

#[derive(Debug)]
pub struct FrontendCloseCleanupReport {
    pub frontend_id: i32,
    pub closed_lnb_ids: Vec<i32>,
    pub cleanup_result: Result<(), HalError>,
}

fn lock_runtime<'a>(
    runtime: &'a SharedRuntime,
    context: &'static str,
) -> Result<std::sync::MutexGuard<'a, TunerServiceRuntime>, HalError> {
    TunerServiceRuntime::lock_shared(runtime, context)
}

fn map_frontend_worker_start_error(error: FrontendWorkerStartError) -> HalError {
    match error {
        FrontendWorkerStartError::AlreadyRunning { .. } => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "frontend worker is already running",
        ),
        FrontendWorkerStartError::SpawnFailed { error } => error,
    }
}

fn complete_prepared_submit_cleanup(
    ticket: FrontendWorkerPreparedSubmitTicket,
) -> Result<(), HalError> {
    frontend_worker_stop_result_from_outcome(&ticket.complete())
}

fn finish_scan_submit_record_lock_failure(
    sink: SharedFrontendWorkerCleanupDiagnostics,
    primary: HalError,
    lock_error: HalError,
    context: &'static str,
    target: FrontendWorkerCleanupTarget,
    stopped_worker_generation: Option<u64>,
    new_worker_generation: u64,
) -> HalError {
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::complete_replacement(
        target,
        FrontendWorkerKind::Scan,
        stopped_worker_generation,
        new_worker_generation,
        Ok(()),
    ));
    report.push(
        FrontendWorkerCleanupStepOutcome::record_scan_submit_failure(
            target,
            Err(lock_error.clone()),
        ),
    );
    let public_error = compose_primary_cleanup_failure(context, primary, lock_error);
    record_frontend_cleanup_diagnostic_preserving_result(
        &sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::ScanSubmitFailureRecord,
            target,
            report,
            Some(public_error.clone()),
        ),
    );
    public_error
}

fn finish_backend_session_after_worker_body(
    ctx: &FrontendWorkerContext,
    session: FrontendBackendSession,
    mut body_result: Result<(), HalError>,
    cancel_reason: Result<Option<FrontendWorkerCancelReason>, HalError>,
    mut pump_cleanup_failure: Option<HalError>,
    cleanup_proof: &mut Option<Result<(), HalError>>,
) -> Result<(), HalError> {
    let explicit_stop = matches!(
        cancel_reason,
        Ok(Some(FrontendWorkerCancelReason::StopRequested))
    );
    if let Err(reason_error) = cancel_reason {
        pump_cleanup_failure.get_or_insert_with(|| reason_error.clone());
        body_result = match body_result {
            Ok(()) => Err(reason_error),
            Err(primary) => Err(compose_primary_cleanup_failure(
                "frontend cancellation reason lookup failed",
                primary,
                reason_error,
            )),
        };
    }
    let stop_result = ctx.observe_backend_stop(|| {
        if explicit_stop {
            session.stop()
        } else {
            session.close()
        }
    });
    let (result, cleanup) =
        frontend_worker_body_completion(body_result, pump_cleanup_failure, stop_result);
    *cleanup_proof = Some(cleanup);
    result
}

fn frontend_worker_body_completion(
    body_result: Result<(), HalError>,
    pump_cleanup_failure: Option<HalError>,
    stop_result: Result<(), HalError>,
) -> (Result<(), HalError>, Result<(), HalError>) {
    let cleanup_result = match (pump_cleanup_failure, &stop_result) {
        (None, result) => result.clone(),
        (Some(error), Ok(())) => Err(error),
        (Some(primary), Err(cleanup)) => Err(compose_primary_cleanup_failure(
            "frontend pump cleanup and backend stop both failed",
            primary,
            cleanup.clone(),
        )),
    };
    let result = match (body_result, stop_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(stop_error)) => Err(stop_error),
        (Err(primary), Ok(())) => Err(primary),
        (Err(primary), Err(stop_error)) => Err(compose_primary_cleanup_failure(
            "frontend backend session stop failed after worker body error",
            primary,
            stop_error,
        )),
    };
    let result = match (&cleanup_result, result) {
        (Err(error), Ok(())) => Err(error.clone()),
        (_, result) => result,
    };
    (result, cleanup_result)
}

#[cfg(test)]
mod frontend_worker_body_completion_tests {
    use super::*;

    #[test]
    fn operation_failure_does_not_override_physical_cleanup_proof() {
        let primary = HalError::Unsupported("pump body failed");
        let completion = frontend_worker_body_completion(Err(primary.clone()), None, Ok(()));
        assert_eq!(completion.0, Err(primary.clone()));
        assert_eq!(completion.1, Ok(()));
        let stop = HalError::Unsupported("backend stop failed");
        let completion = frontend_worker_body_completion(Ok(()), None, Err(stop.clone()));
        assert_eq!(completion.0, Err(stop.clone()));
        assert_eq!(completion.1, Err(stop.clone()));
        let completion =
            frontend_worker_body_completion(Err(primary.clone()), None, Err(stop.clone()));
        assert!(completion.0.is_err());
        assert_eq!(completion.1, Err(stop));
        let join = HalError::Unsupported("pump join unconfirmed");
        let completion = frontend_worker_body_completion(Err(primary), Some(join.clone()), Ok(()));
        assert_eq!(completion.1, Err(join));
    }
}

fn finish_live_pump_after_worker_body(
    live_pump: &mut Option<FrontendLivePumpOwner>,
    body_result: &mut Result<(), HalError>,
    pump_cleanup_failure: &mut Option<HalError>,
    mut stop_streaming: impl FnMut() -> Result<(), HalError>,
    record_report: impl FnOnce(FrontendLivePumpReport) -> Result<(), HalError>,
) {
    if body_result.is_ok() {
        *body_result =
            stop_stream_then_join_live_pump(live_pump, pump_cleanup_failure, &mut stop_streaming)
                .and_then(|report| report.map_or(Ok(()), record_report));
    }
    if body_result.is_ok() {
        return;
    }
    if let Err(stop_error) =
        stop_stream_then_join_live_pump(live_pump, pump_cleanup_failure, stop_streaming)
    {
        let primary = match std::mem::replace(body_result, Ok(())) {
            Err(error) => error,
            Ok(()) => return,
        };
        *body_result = Err(compose_primary_cleanup_failure(
            "frontend live pump completion failed after worker body error",
            primary,
            stop_error,
        ));
    }
}

fn frontend_worker_stop_failure(outcome: &FrontendWorkerStopOutcome) -> Option<HalError> {
    match outcome {
        FrontendWorkerStopOutcome::BackendSubmitFailed { failure, .. } => {
            failure.cleanup_result().err()
        }
        FrontendWorkerStopOutcome::StopRequestFailed { error, .. }
        | FrontendWorkerStopOutcome::Completed {
            cleanup_result: Err(error),
            ..
        } => Some(error.clone()),
        _ => None,
    }
}

fn frontend_worker_stop_result_from_outcome(
    outcome: &FrontendWorkerStopOutcome,
) -> Result<(), HalError> {
    frontend_worker_stop_failure(outcome).map_or(Ok(()), Err)
}

fn resolve_frontend_object_for_method(
    runtime: &TunerServiceRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
) -> Result<FrontendRuntimeId, HalError> {
    let entry = runtime
        .object_table()
        .entry_for_kind(object_id, generation, AidlObjectKind::Frontend)
        .map_err(crate::error_mapping::object_table_error_to_hal)?;
    let public_entry = RuntimeObjectPublicEntry::from_checked_entry(entry)
        .map_err(|error| error.into_hal_for_object_method())?;
    let frontend = runtime
        .query()
        .frontend_entry_for_public_id(FrontendRuntimeId(public_entry.public_id()))?;
    Ok(frontend.id)
}

#[cfg(test)]
pub(crate) fn request_tune_worker_replacement_stop(
    runtime: &mut TunerServiceRuntime,
    frontend_id: FrontendRuntimeId,
) -> FrontendWorkerStopTicket {
    runtime.frontend_txn().request_worker_stop_for_join(
        frontend_id,
        FrontendWorkerKind::Tune,
        FrontendWorkerCancelReason::SupersededByNewRequest,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontendLockQualification {
    Locked,
    Unlocked,
    TmccPending,
    TmccMismatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontendLockWaitOutcome {
    Locked,
    NoSignal,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontendLockTransition {
    None,
    Locked,
    LostLock,
    NoSignal,
}

fn frontend_terminal_deadline(backend: FrontendBackendKind) -> Duration {
    match backend {
        FrontendBackendKind::LinuxDvb => Duration::from_millis(4_000),
        FrontendBackendKind::Px4CharDevice => Duration::from_millis(7_000),
    }
}

fn frontend_terminal_deadline_at(
    started_at: Instant,
    backend: FrontendBackendKind,
) -> Result<Instant, HalError> {
    started_at
        .checked_add(frontend_terminal_deadline(backend))
        .ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend terminal deadline overflow",
            )
        })
}

fn classify_frontend_lock_qualification(
    signal_state: FrontendSignalState,
    requirement: FrontendIsdbtPartialReceptionRequirement,
    tmcc_observation: Option<FrontendTmccPartialReceptionObservation>,
) -> Result<FrontendLockQualification, HalError> {
    if signal_state != FrontendSignalState::Locked {
        return Ok(FrontendLockQualification::Unlocked);
    }
    let FrontendIsdbtPartialReceptionRequirement::Required(expected) = requirement else {
        return Ok(FrontendLockQualification::Locked);
    };
    match tmcc_observation {
        Some(FrontendTmccPartialReceptionObservation::Available(observed))
            if observed == expected =>
        {
            Ok(FrontendLockQualification::Locked)
        }
        Some(FrontendTmccPartialReceptionObservation::Available(_)) => {
            Ok(FrontendLockQualification::TmccMismatch)
        }
        Some(FrontendTmccPartialReceptionObservation::Pending) => {
            Ok(FrontendLockQualification::TmccPending)
        }
        None => Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "locked explicit partial reception request lacks a TMCC observation",
        )),
    }
}

fn frontend_lock_transition(
    lock_announced: bool,
    signal_state: FrontendSignalState,
    qualification: FrontendLockQualification,
) -> FrontendLockTransition {
    if lock_announced {
        return if matches!(
            signal_state,
            FrontendSignalState::NoSignal | FrontendSignalState::SignalDetected
        ) {
            FrontendLockTransition::LostLock
        } else {
            FrontendLockTransition::None
        };
    }
    match qualification {
        FrontendLockQualification::Locked => FrontendLockTransition::Locked,
        FrontendLockQualification::TmccMismatch => FrontendLockTransition::NoSignal,
        FrontendLockQualification::Unlocked | FrontendLockQualification::TmccPending => {
            FrontendLockTransition::None
        }
    }
}

fn observe_frontend_lock_qualification(
    session: &FrontendBackendSession,
) -> Result<(FrontendSignalState, FrontendLockQualification), HalError> {
    let signal_state = session.observe_signal_state()?;
    let requirement = session.partial_reception_requirement();
    let tmcc_observation = if signal_state == FrontendSignalState::Locked
        && matches!(
            requirement,
            FrontendIsdbtPartialReceptionRequirement::Required(_)
        ) {
        Some(session.observe_tmcc_partial_reception()?)
    } else {
        None
    };
    let qualification =
        classify_frontend_lock_qualification(signal_state, requirement, tmcc_observation)?;
    Ok((signal_state, qualification))
}

fn record_frontend_signal_observation(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    signal_state: FrontendSignalState,
) -> Result<(), HalError> {
    #[cfg(test)]
    if let Some(ready) = SIGNAL_BEFORE_LOCK.take() {
        ready.send(()).unwrap();
        while !ctx.cancel_pending() {
            ctx.wait_until(None);
        }
    }
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned while recording frontend signal state",
    )?;
    // ロック待ちの間にcloseや再選局が世代を進め、旧workerに停止を要求し得る。
    if ctx.cancel_pending() {
        drop(guard);
        ctx.cancel_requested();
        return Ok(());
    }
    guard
        .frontend_txn()
        .record_frontend_signal_state(frontend_id, generation, signal_state)
}

fn record_frontend_tune_lock_qualification(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    frontend_id: FrontendRuntimeId,
    generation: u64,
) -> Result<bool, HalError> {
    if ctx.cancel_requested() {
        return Ok(false);
    }
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned while recording qualified frontend tune lock",
    )?;
    if ctx.cancel_requested() {
        return Ok(false);
    }
    guard
        .frontend_txn()
        .record_frontend_tune_lock_qualified(frontend_id, generation)?;
    Ok(true)
}

fn observe_stream_id_list_with_retry<Observe, Wait, Cancelled>(
    attempts: usize,
    mut observe: Observe,
    mut wait: Wait,
    cancelled: Cancelled,
) -> Result<Option<Vec<u16>>, HalError>
where
    Observe: FnMut() -> Result<FrontendTmccTsidListObservation, HalError>,
    Wait: FnMut() -> Result<(), HalError>,
    Cancelled: Fn() -> bool,
{
    if attempts == 0 {
        return Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "stream-ID observation requires at least one attempt",
        ));
    }
    for attempt in 0..attempts {
        if cancelled() {
            return Ok(None);
        }
        match observe()? {
            FrontendTmccTsidListObservation::Available(stream_ids) => {
                return Ok(Some(stream_ids));
            }
            FrontendTmccTsidListObservation::Pending if attempt + 1 < attempts => wait()?,
            FrontendTmccTsidListObservation::Pending => return Ok(None),
        }
    }
    Err(HalError::internal(
        HalInternalKind::InvariantViolation,
        "stream-ID observation exhausted without a terminal decision",
    ))
}

fn commit_observed_frontend_stream_id_list(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    stream_ids: Vec<u16>,
) -> Result<Option<Vec<i32>>, HalError> {
    if ctx.cancel_requested() {
        return Ok(None);
    }
    let stream_ids = stream_ids.into_iter().map(i32::from).collect::<Vec<_>>();
    match FrontendTuneScanTxn::accept_operation_event(
        runtime,
        frontend_id,
        generation,
        FrontendOperationEvent::StreamIdList {
            stream_ids: stream_ids.clone(),
        },
    )? {
        crate::frontend_ops::FrontendOperationEventAcceptance::Accepted => Ok(Some(stream_ids)),
        crate::frontend_ops::FrontendOperationEventAcceptance::DiscardedStale => Ok(None),
        crate::frontend_ops::FrontendOperationEventAcceptance::AcceptedCallbackFailure => {
            Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "state-only TMCC stream-ID event reported callback failure",
            ))
        }
    }
}

fn stream_id_list_observation_needed(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    frontend_id: FrontendRuntimeId,
) -> Result<bool, HalError> {
    if ctx.cancel_requested() {
        return Ok(false);
    }
    let needed = {
        let guard = lock_runtime(
            runtime,
            "service runtime lock poisoned while checking TMCC stream-id support",
        )?;
        let query = guard.query();
        let entry = query.frontend_entry(frontend_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend registry entry is missing while checking TMCC stream-id support",
            )
        })?;
        entry.backend == FrontendBackendKind::Px4CharDevice
            && entry.system == FrontendSystem::IsdbS
            && query
                .frontend_runtime(frontend_id)?
                .stream_id_list()
                .is_none()
    };
    Ok(needed && !ctx.cancel_requested())
}

fn observe_and_record_frontend_stream_id_list(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: &FrontendBackendSession,
    frontend_id: FrontendRuntimeId,
    generation: u64,
) -> Result<Option<Vec<i32>>, HalError> {
    if !stream_id_list_observation_needed(runtime, ctx, frontend_id)? {
        return Ok(None);
    }
    let FrontendTmccTsidListObservation::Available(stream_ids) =
        session.observe_tmcc_tsid_list()?
    else {
        return Ok(None);
    };
    commit_observed_frontend_stream_id_list(runtime, ctx, frontend_id, generation, stream_ids)
}

fn observe_and_record_frontend_stream_id_list_for_scan(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: &FrontendBackendSession,
    frontend_id: FrontendRuntimeId,
    generation: u64,
) -> Result<Option<Vec<i32>>, HalError> {
    if !stream_id_list_observation_needed(runtime, ctx, frontend_id)? {
        return Ok(None);
    }
    let Some(stream_ids) = observe_stream_id_list_with_retry(
        SCAN_STREAM_ID_OBSERVATION_ATTEMPTS,
        || session.observe_tmcc_tsid_list(),
        || {
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(SCAN_STREAM_ID_RETRY_INTERVAL_MS))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "stream-ID retry deadline overflowed",
                    )
                })?;
            ctx.wait_until(Some(deadline));
            Ok(())
        },
        || ctx.cancel_requested(),
    )?
    else {
        return Ok(None);
    };
    commit_observed_frontend_stream_id_list(runtime, ctx, frontend_id, generation, stream_ids)
}

fn frontend_lock_terminal_outcome(
    qualification: FrontendLockQualification,
    terminal_deadline_reached: bool,
) -> Option<FrontendLockWaitOutcome> {
    match qualification {
        FrontendLockQualification::Locked => Some(FrontendLockWaitOutcome::Locked),
        FrontendLockQualification::TmccMismatch => Some(FrontendLockWaitOutcome::NoSignal),
        FrontendLockQualification::Unlocked | FrontendLockQualification::TmccPending
            if terminal_deadline_reached =>
        {
            Some(FrontendLockWaitOutcome::NoSignal)
        }
        FrontendLockQualification::Unlocked | FrontendLockQualification::TmccPending => None,
    }
}

fn live_reader_descriptor_with_bound_demux_snapshot(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    context: &'static str,
) -> Result<
    Option<(
        FrontendLiveReaderDescriptor,
        PreparedFrontendConsumerSnapshot,
    )>,
    HalError,
> {
    let guard = lock_runtime(runtime, context)?;
    let descriptor = guard
        .query()
        .frontend_live_reader_descriptor_for_live_pump(frontend_id)?;
    let Some(descriptor) = descriptor else {
        return Ok(None);
    };
    let demux_generations = guard.query().bound_demux_runtime_generations(frontend_id)?;
    if demux_generations.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        descriptor,
        PreparedFrontendConsumerSnapshot { demux_generations },
    )))
}

fn try_begin_frontend_demux_streaming_start(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    expected: &PreparedFrontendConsumerSnapshot,
) -> Result<Option<crate::registry::FrontendDemuxStartGuard>, HalError> {
    let mut guard = lock_runtime(
        runtime,
        "フロントエンドlive pump開始権限確認中にservice_runtimeのロックが汚染されました",
    )?;
    if !bound_demux_snapshot_matches(&guard, frontend_id, &expected.demux_generations)? {
        return Ok(None);
    }
    guard.try_begin_frontend_demux_start(frontend_id)
}

fn record_current_live_pump_progress(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    progress: Arc<FrontendLivePumpProgress>,
) -> Result<(), HalError> {
    let mut guard = lock_runtime(
        runtime,
        "稼働中live pump診断の登録時にservice runtime lockが汚染されました",
    )?;
    guard
        .frontend_txn()
        .record_live_pump_progress(frontend_id, generation, progress)
}

fn record_live_pump_prepare_failure(
    failure: FrontendLivePumpPrepareFailure,
    pump_cleanup_failure: &mut Option<HalError>,
) -> HalError {
    if let FrontendLivePumpPrepareFailure::CleanupUnconfirmed(error) = &failure {
        pump_cleanup_failure.get_or_insert_with(|| error.clone());
    }
    failure.into_error()
}

fn record_live_pump_join_result(
    joined: Result<Result<FrontendLivePumpReport, HalError>, HalError>,
    pump_cleanup_failure: &mut Option<HalError>,
) -> Result<FrontendLivePumpReport, HalError> {
    match joined {
        Ok(body) => body,
        Err(error) => {
            pump_cleanup_failure.get_or_insert_with(|| error.clone());
            Err(error)
        }
    }
}

// 診断登録に失敗しても、準備済みworkerの停止・物理join責務を失わない。
fn register_prepared_px4_live_pump_progress(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    prepared: PreparedFrontendLivePump,
    pump_cleanup_failure: &mut Option<HalError>,
) -> Result<PreparedFrontendLivePump, HalError> {
    if let Err(primary) =
        record_current_live_pump_progress(runtime, frontend_id, generation, prepared.progress())
    {
        return match record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)
        {
            Ok(_) => Err(primary),
            Err(cleanup) => Err(compose_primary_cleanup_failure(
                "準備済みPX4 live pump診断登録失敗後の停止に失敗しました",
                primary,
                cleanup,
            )),
        };
    }
    Ok(prepared)
}

fn start_px4_live_pump_for_current_consumer(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: &FrontendBackendSession,
    backend: FrontendBackendKind,
    signal_state: FrontendSignalState,
    frontend_id: FrontendRuntimeId,
    live_pump: &mut Option<FrontendLivePumpOwner>,
    pump_cleanup_failure: &mut Option<HalError>,
) -> Result<Option<FrontendLockWaitOutcome>, HalError> {
    if backend != FrontendBackendKind::Px4CharDevice
        || session.streaming_started()
        || live_pump.is_some()
    {
        return Ok(None);
    }
    if signal_state != FrontendSignalState::Locked {
        return Ok(Some(FrontendLockWaitOutcome::NoSignal));
    }

    let prepared = live_reader_descriptor_with_bound_demux_snapshot(
        runtime,
        frontend_id,
        "フロントエンドlive pump準備中にservice_runtimeのロックが汚染されました",
    )?;
    let Some((descriptor, snapshot)) = prepared else {
        return Ok(Some(FrontendLockWaitOutcome::Locked));
    };
    let reader = session.open_live_reader(&descriptor)?;
    let prepared = prepare_frontend_demux_live_pump_from_reader(
        Arc::clone(runtime),
        frontend_id,
        ctx,
        reader,
        descriptor,
    )
    .map_err(|failure| record_live_pump_prepare_failure(failure, pump_cleanup_failure))?;
    let Some(prepared) = prepared else {
        return Ok(Some(FrontendLockWaitOutcome::Cancelled));
    };
    // START前の準備済み状態も登録する。失敗時は既存の停止・join手順を完了する。
    let prepared = register_prepared_px4_live_pump_progress(
        runtime,
        frontend_id,
        ctx.generation(),
        prepared,
        pump_cleanup_failure,
    )?;
    if ctx.cancel_requested() {
        record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)?;
        return Ok(Some(FrontendLockWaitOutcome::Cancelled));
    }

    let start_guard =
        match try_begin_frontend_demux_streaming_start(runtime, frontend_id, &snapshot) {
            Ok(Some(start_guard)) => start_guard,
            Ok(None) => {
                record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)?;
                return Ok(Some(FrontendLockWaitOutcome::Locked));
            }
            Err(primary) => {
                return match record_live_pump_join_result(
                    prepared.join_after_stop(),
                    pump_cleanup_failure,
                ) {
                    Ok(_) => Err(primary),
                    Err(cleanup) => Err(compose_primary_cleanup_failure(
                        "取り込み開始権限取得失敗後の準備済みlive pump停止に失敗しました",
                        primary,
                        cleanup,
                    )),
                }
            }
        };

    if ctx.cancel_requested() {
        record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)?;
        start_guard.release();
        return Ok(Some(FrontendLockWaitOutcome::Cancelled));
    }

    let start_result = session.start_streaming_after_lock();
    if let Err(primary) = start_result {
        return Err(finish_failed_px4_streaming_start(
            prepared,
            start_guard,
            primary,
            pump_cleanup_failure,
        ));
    }

    let outcome =
        finish_started_px4_live_pump(ctx, prepared, start_guard, live_pump, pump_cleanup_failure)?;
    if let Some(pump) = live_pump.as_ref() {
        record_current_live_pump_progress(runtime, frontend_id, ctx.generation(), pump.progress())?;
    }
    reconcile_px4_live_pump_consumer(
        runtime,
        ctx,
        session,
        backend,
        frontend_id,
        live_pump,
        pump_cleanup_failure,
    )?;
    Ok(outcome)
}

#[cfg(test)]
thread_local! {
    static SIGNAL_BEFORE_LOCK: std::cell::Cell<Option<mpsc::Sender<()>>> =
        const { std::cell::Cell::new(None) };

    static START_AFTER_PUBLICATION: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static START_WORKER_TEST_BARRIER: std::cell::RefCell<
        Option<(mpsc::Receiver<()>, mpsc::Sender<bool>)>
    > = const { std::cell::RefCell::new(None) };

    static START_BEFORE_PUBLICATION: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static REPLACEMENT_BEFORE_FALLBACK_RELEASE: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static STOP_AFTER_PENDING_LOOKUP: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static FRONTEND_BEFORE_REAPER_WAIT: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static SCAN_BEFORE_POWER_PREPARATION: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static SCAN_AFTER_POWER_PREPARATION: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static SCAN_CONTINUATION_BEFORE_END: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static STOP_BEFORE_LOCK: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static START_ACTIVATE_TEST_BARRIER: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    #[cfg(feature = "test-px4-session")]
    static INITIAL_LOCK_TEST_BARRIER: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };

    static START_FAILURE_CLEANUP_TEST_BARRIER: std::cell::RefCell<
        Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>
    > = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn wait_before_frontend_reaper_for_test() {
    if let Some((ready, proceed)) =
        FRONTEND_BEFORE_REAPER_WAIT.with(|barrier| barrier.borrow_mut().take())
    {
        ready.send(()).unwrap();
        proceed.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}

#[cfg(test)]
fn install_start_activate_test_barrier(entered: mpsc::Sender<()>, resume: mpsc::Receiver<()>) {
    START_ACTIVATE_TEST_BARRIER.with(|slot| {
        *slot.borrow_mut() = Some((entered, resume));
    });
}

#[cfg(test)]
fn wait_at_start_activate_test_barrier() {
    START_ACTIVATE_TEST_BARRIER.with(|slot| {
        let Some((entered, resume)) = slot.borrow_mut().take() else {
            return;
        };
        entered.send(()).unwrap();
        resume.recv().unwrap();
    });
}

#[cfg(test)]
fn install_start_failure_cleanup_test_barrier(
    entered: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
) {
    START_FAILURE_CLEANUP_TEST_BARRIER.with(|slot| {
        *slot.borrow_mut() = Some((entered, resume));
    });
}

#[cfg(test)]
fn wait_at_start_failure_cleanup_test_barrier() {
    START_FAILURE_CLEANUP_TEST_BARRIER.with(|slot| {
        let Some((entered, resume)) = slot.borrow_mut().take() else {
            return;
        };
        entered.send(()).unwrap();
        resume.recv().unwrap();
    });
}

fn finish_failed_px4_streaming_start(
    prepared: PreparedFrontendLivePump,
    start_guard: crate::registry::FrontendDemuxStartGuard,
    primary: HalError,
    pump_cleanup_failure: &mut Option<HalError>,
) -> HalError {
    #[cfg(test)]
    wait_at_start_failure_cleanup_test_barrier();

    let error = match record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)
    {
        Ok(_) => primary,
        Err(cleanup) => compose_primary_cleanup_failure(
            "取り込み開始失敗後の準備済みlive pump停止に失敗しました",
            primary,
            cleanup,
        ),
    };
    start_guard.release();
    error
}

fn finish_started_px4_live_pump(
    control: &FrontendWorkerContext,
    prepared: PreparedFrontendLivePump,
    start_guard: crate::registry::FrontendDemuxStartGuard,
    live_pump: &mut Option<FrontendLivePumpOwner>,
    pump_cleanup_failure: &mut Option<HalError>,
) -> Result<Option<FrontendLockWaitOutcome>, HalError> {
    #[cfg(test)]
    wait_at_start_activate_test_barrier();

    if control.cancel_requested() {
        record_live_pump_join_result(prepared.join_after_stop(), pump_cleanup_failure)?;
        return Ok(Some(FrontendLockWaitOutcome::Cancelled));
    }

    let active_pump = prepared.activate();
    start_guard.release();
    *live_pump = Some(active_pump);
    #[cfg(target_os = "android")]
    log::info!(
        "HAL_LIVE_PUMP_ACTIVATED frontend={} generation={}",
        control.frontend_id().0,
        control.generation(),
    );
    Ok(Some(FrontendLockWaitOutcome::Locked))
}

// PX4のread()はbackend STOPがringbufferを起床させるまで戻らない場合がある。
// STOP失敗ならpump ownerを保持し、joinの前に失敗を公開する。
fn stop_stream_then_join_live_pump(
    live_pump: &mut Option<FrontendLivePumpOwner>,
    pump_cleanup_failure: &mut Option<HalError>,
    stop_streaming: impl FnOnce() -> Result<(), HalError>,
) -> Result<Option<FrontendLivePumpReport>, HalError> {
    if live_pump.is_none() {
        return Ok(None);
    }
    stop_streaming()?;
    live_pump
        .take()
        .map(|owner| record_live_pump_join_result(owner.join_after_stop(), pump_cleanup_failure))
        .transpose()
}

fn reconcile_px4_live_pump_consumer(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: &FrontendBackendSession,
    backend: FrontendBackendKind,
    frontend_id: FrontendRuntimeId,
    live_pump: &mut Option<FrontendLivePumpOwner>,
    pump_cleanup_failure: &mut Option<HalError>,
) -> Result<(), HalError> {
    if backend != FrontendBackendKind::Px4CharDevice || live_pump.is_none() {
        return Ok(());
    }
    let has_consumer = {
        let guard = lock_runtime(
            runtime,
            "live pump consumer再検証中にservice_runtimeのロックが汚染されました",
        )?;
        let mut bound = guard
            .query()
            .iter_bound_demux_runtime_generations(frontend_id);
        bound.try_fold(false, |_, current| current.map(|_| true))?
    };
    if has_consumer {
        return Ok(());
    }

    #[cfg(target_os = "android")]
    log::warn!(
        "HAL_LIVE_PUMP_STOP frontend={} generation={} reason=bound_demux_disappeared",
        frontend_id.0,
        ctx.generation(),
    );
    let report = stop_stream_then_join_live_pump(live_pump, pump_cleanup_failure, || {
        ctx.observe_backend_stop(|| session.stop())
    })?
    .ok_or_else(|| {
        HalError::internal(
            HalInternalKind::InvariantViolation,
            "consumer再検証時にlive pump所有が消失しました",
        )
    })?;
    {
        let mut guard = lock_runtime(
            runtime,
            "consumer消失後のlive pump停止結果記録中にservice_runtimeのロックが汚染されました",
        )?;
        guard.frontend_txn().record_live_pump_report(
            frontend_id,
            ctx.generation(),
            report,
            ctx.cancel_reason()?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn take_registry_completed_fixture(
    registry: &mut maleicacid_tuner_hal2_device::FrontendWorkerRegistry,
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
) -> Option<FrontendWorkerStopOutcome> {
    if registry.running_generation(frontend_id, kind).is_some() {
        return None;
    }
    match registry
        .request_stop_for_join(frontend_id, kind, FrontendWorkerCancelReason::StopRequested)
        .complete()
    {
        FrontendWorkerStopOutcome::NotRunning => None,
        outcome => Some(outcome),
    }
}

#[cfg(test)]
pub(crate) fn start_registry_worker_fixture<F, R>(
    registry: &mut maleicacid_tuner_hal2_device::FrontendWorkerRegistry,
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    generation: u64,
    job: F,
) -> Result<(), FrontendWorkerStartError>
where
    F: FnOnce(FrontendWorkerContext) -> R + Send + 'static,
    R: Into<maleicacid_tuner_hal2_device::FrontendWorkerCompletion>,
{
    start_registry_worker_terminal_fixture(registry, frontend_id, kind, generation, job, |_| {})
}

#[cfg(test)]
fn start_registry_worker_terminal_fixture<F, R, G>(
    registry: &mut maleicacid_tuner_hal2_device::FrontendWorkerRegistry,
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
    let plan = maleicacid_tuner_hal2_device::FrontendBackendTunePlan::new(
        frontend_id,
        generation,
        FrontendBackendKind::Px4CharDevice,
        FrontendDevicePath::new("/dev/null"),
        FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: None,
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        },
    );
    let ticket = registry
        .prepare_backend_submit(kind, plan, None)
        .map_err(|error| FrontendWorkerStartError::SpawnFailed { error })?;
    registry.start_with_prepared_submit(
        ticket,
        move |ctx, ticket| {
            assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
            job(ctx)
        },
        finish,
    )
}

#[cfg(test)]
mod prepared_progress_registration_failure_tests {
    use super::*;
    use maleicacid_tuner_hal2_device::FrontendLivePacketSink;
    use std::io::{self, Read};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DropObservedReader(Arc<AtomicBool>);
    impl Read for DropObservedReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }
    impl Drop for DropObservedReader {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    struct NoopSink;
    impl FrontendLivePacketSink for NoopSink {
        fn deliver_ts_packet(
            &mut self,
            _: &[u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE],
        ) -> Result<(), HalError> {
            Ok(())
        }
    }

    #[test]
    fn missing_sink_is_operation_failure_without_pump_owner() {
        let dropped = Arc::new(AtomicBool::new(false));
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let mut workers = frontend_worker_registry_with_diagnostics(Default::default());
        let (tx, rx) = mpsc::channel();
        let observed = Arc::clone(&dropped);
        start_registry_worker_fixture(
            &mut workers,
            FrontendRuntimeId(31337),
            FrontendWorkerKind::Tune,
            1,
            move |ctx| {
                let result = prepare_frontend_demux_live_pump_from_reader(
                    runtime,
                    FrontendRuntimeId(31337),
                    &ctx,
                    Box::new(DropObservedReader(observed)),
                    FrontendLiveReaderDescriptor::dvb_dvr_device(
                        31337,
                        FrontendDevicePath::new("/dev/null"),
                    ),
                );
                let failure = result.err().expect("準備が失敗する");
                assert!(matches!(
                    &failure,
                    FrontendLivePumpPrepareFailure::Operation(_)
                ));
                let mut pump_cleanup_failure = None;
                let error = record_live_pump_prepare_failure(failure, &mut pump_cleanup_failure);
                tx.send(error.clone()).unwrap();
                let (result, cleanup) =
                    frontend_worker_body_completion(Err(error), pump_cleanup_failure, Ok(()));
                frontend_worker_execution_result(result, Some(cleanup))
            },
        )
        .unwrap();
        let error = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(dropped.load(Ordering::Acquire));
        let outcome = workers
            .request_stop_for_join(
                FrontendRuntimeId(31337),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .complete();
        assert!(matches!(
            outcome,
            FrontendWorkerStopOutcome::Completed {
                result: Err(operation),
                cleanup_result: Ok(()),
                ..
            } if operation == error
        ));
        assert!(!workers.has_cleanup_obligations());

        // 同じ変換入口で、pumpの物理joinが未確定の場合だけ回収失敗を残す。
        let cleanup_error = HalError::Unsupported("pump join unconfirmed");
        let mut pump_cleanup_failure = None;
        let error = record_live_pump_prepare_failure(
            FrontendLivePumpPrepareFailure::CleanupUnconfirmed(cleanup_error.clone()),
            &mut pump_cleanup_failure,
        );
        let completion = frontend_worker_body_completion(Err(error), pump_cleanup_failure, Ok(()));
        assert_eq!(completion.0, Err(cleanup_error.clone()));
        assert_eq!(completion.1, Err(cleanup_error));
    }

    #[test]
    fn failed_registration_joins_prepared_worker_without_starting_capture() {
        let dropped = Arc::new(AtomicBool::new(false));
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let mut workers = frontend_worker_registry_with_diagnostics(Default::default());
        let (tx, rx) = mpsc::channel();
        let observed = Arc::clone(&dropped);
        let runtime_for_worker = Arc::clone(&runtime);
        start_registry_worker_fixture(
            &mut workers,
            FrontendRuntimeId(31337),
            FrontendWorkerKind::Tune,
            1,
            move |ctx| {
                let prepared = FrontendLivePumpOwner::prepare(
                    FrontendLiveReaderDescriptor::dvb_dvr_device(
                        31337,
                        FrontendDevicePath::new("/dev/null"),
                    ),
                    Box::new(DropObservedReader(observed)),
                    Box::new(NoopSink),
                    &ctx,
                    |error| panic!("予期しないjoin監視失敗: {error:?}"),
                )
                .map_err(FrontendLivePumpPrepareFailure::into_error)?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "準備済みworkerが存在しません",
                    )
                })?;
                let result = register_prepared_px4_live_pump_progress(
                    &runtime_for_worker,
                    FrontendRuntimeId(31337),
                    ctx.generation(),
                    prepared,
                    &mut None,
                );
                tx.send(result.err()).unwrap();
                Ok(())
            },
        )
        .unwrap();
        let failure = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            failure.is_some(),
            "存在しないfrontendへの診断登録は失敗しなければなりません"
        );
        assert!(
            dropped.load(Ordering::Acquire),
            "診断失敗から復帰する前にreaderをjoin回収します"
        );
        for _ in 0..100 {
            if let Some(completed) = take_registry_completed_fixture(
                &mut workers,
                FrontendRuntimeId(31337),
                FrontendWorkerKind::Tune,
            ) {
                assert!(matches!(
                    completed,
                    FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
                ));
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("試験workerが終了していません");
    }
}

#[cfg(test)]
fn open_frontend_worker_demux_for_test(
    service: &mut TunerServiceRuntime,
) -> crate::registry::DemuxRegistryEntry {
    let (_, id) = service
        .root_open_txn()
        .open_root_object(crate::RootOpenRequest::Demux)
        .unwrap();
    service
        .registry()
        .demux(crate::registry::DemuxRuntimeId(id))
        .unwrap()
        .clone()
}

#[cfg(test)]
mod px4_stop_before_join_tests {
    use super::*;
    #[cfg(feature = "test-px4-session")]
    use maleicacid_tuner_hal2_control_core::{
        WorkerExit, WorkerRuntimeFailureKind, WorkerStopReason,
    };
    use maleicacid_tuner_hal2_device::FrontendLivePacketSink;
    use std::io::{self, Read};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ReadUntilStreamingStopped {
        stopped: Arc<AtomicBool>,
        started: Option<mpsc::Sender<()>>,
    }

    impl Read for ReadUntilStreamingStopped {
        fn read(&mut self, _bytes: &mut [u8]) -> io::Result<usize> {
            if let Some(started) = self.started.take() {
                started.send(()).expect("read started");
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while !self.stopped.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "STOP not issued before join",
                    ));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(0)
        }
    }

    struct DiscardPackets;
    impl FrontendLivePacketSink for DiscardPackets {
        fn deliver_ts_packet(
            &mut self,
            _packet: &[u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE],
        ) -> Result<(), HalError> {
            Ok(())
        }
    }

    fn start_blocked_pump(frontend_id: i32, stopped: &Arc<AtomicBool>) -> FrontendLivePumpOwner {
        let (started_tx, started_rx) = mpsc::channel();
        let pump = FrontendLivePumpOwner::start(
            FrontendLiveReaderDescriptor::px4_from_control_fd(
                frontend_id,
                FrontendDevicePath::new("/dev/test-px4"),
            ),
            Box::new(ReadUntilStreamingStopped {
                stopped: Arc::clone(stopped),
                started: Some(started_tx),
            }),
            Box::new(DiscardPackets),
            |error| panic!("予期しないjoin監視失敗: {error:?}"),
        )
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        pump
    }

    #[test]
    fn worker_body_cleanup_retains_blocked_pump_when_stream_stop_fails() {
        for initial_result in [Ok(()), Err(HalError::Unsupported("worker body error"))] {
            let stopped = Arc::new(AtomicBool::new(false));
            let mut pump = Some(start_blocked_pump(1, &stopped));
            let expected_attempts = if initial_result.is_ok() { 2 } else { 1 };
            let mut result = initial_result.clone();
            let mut attempts = 0;
            finish_live_pump_after_worker_body(
                &mut pump,
                &mut result,
                &mut None,
                || {
                    attempts += 1;
                    Err(HalError::Unsupported("STOP error"))
                },
                |_| panic!("停止失敗でpump報告を確定してはなりません"),
            );
            assert_eq!(attempts, expected_attempts);
            assert_eq!(
                result.as_ref().unwrap_err().primary_error(),
                initial_result
                    .as_ref()
                    .err()
                    .unwrap_or(&HalError::Unsupported("STOP error")),
            );
            assert!(
                pump.is_some(),
                "STOP失敗後に受信ownerを取り出してjoinしてはなりません"
            );
            assert!(!pump.as_ref().unwrap().progress().snapshot().finished);
            let previous_error = result.clone();
            finish_live_pump_after_worker_body(
                &mut pump,
                &mut result,
                &mut None,
                || {
                    stopped.store(true, Ordering::Release);
                    Ok(())
                },
                |_| panic!("操作失敗を通常のpump報告に変えてはなりません"),
            );
            assert!(pump.is_none());
            assert_eq!(
                result, previous_error,
                "後片付け成功で元のworker失敗を成功へ変えません"
            );
        }
    }

    #[cfg(feature = "test-px4-session")]
    #[test]
    fn cancellation_after_pump_start_before_initial_lock_reaps_before_replacement() {
        use crate::boot::ServiceBootOutcome;
        use std::sync::atomic::AtomicUsize;

        for stop_fails in [false, true] {
            let frontend_id = 1;
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            {
                let mut service = runtime.lock().unwrap();
                assert_eq!(
                    service.boot_from_probe_results([crate::tests::available(
                        frontend_id,
                        FrontendBackendKind::Px4CharDevice,
                        FrontendSystem::IsdbT,
                        "/dev/test-px4",
                        None,
                    )]),
                    ServiceBootOutcome::Ready,
                );
                service
                    .install_filter_event_dispatcher(Arc::new(
                        crate::tests::NoopFilterEventDispatcher,
                    ))
                    .unwrap();
                let demux = open_frontend_worker_demux_for_test(&mut service);
                service
                    .set_demux_frontend_data_source(demux.id.0, frontend_id)
                    .unwrap();
            }
            let mut workers = frontend_worker_registry_with_diagnostics(Default::default());
            // STOP成功の場合は次世代も同じ本番worker入口で開始し、回収する。
            for _ in 0..if stop_fails { 1 } else { 2 } {
                let generation = {
                    let mut service = runtime.lock().unwrap();
                    crate::tests::commit_tune_for_test(
                        &mut service,
                        frontend_id,
                        FrontendTuneRequest {
                            system: FrontendSystem::IsdbT,
                            frequency: 473_142_857,
                            end_frequency: None,
                            stream_id: None,
                            stream_id_kind: None,
                            bandwidth_hz: Some(6_000_000),
                            symbol_rate: None,
                            isdbt_layer_settings: Vec::new(),
                            partial_reception:
                                FrontendIsdbtPartialReceptionRequirement::Unspecified,
                        },
                    )
                };
                let stopped = Arc::new(AtomicBool::new(false));
                let stop_count = Arc::new(AtomicUsize::new(0));
                let (ready_tx, ready_rx) = mpsc::channel();
                let (resume_tx, resume_rx) = mpsc::channel();
                let (read_tx, read_rx) = mpsc::channel();
                let (notify_tx, notify_rx) = mpsc::channel();
                let stop_flag = Arc::clone(&stopped);
                let reader_stop = Arc::clone(&stopped);
                let attempts = Arc::clone(&stop_count);
                let session = FrontendBackendSession::new_test_px4(
                    std::fs::File::open("/dev/null").unwrap(),
                    move || {
                        Box::new(ReadUntilStreamingStopped {
                            stopped: Arc::clone(&reader_stop),
                            started: Some(read_tx.clone()),
                        })
                    },
                    move || {
                        attempts.fetch_add(1, Ordering::AcqRel);
                        if stop_fails {
                            Err(HalError::Unsupported("STOP error"))
                        } else {
                            stop_flag.store(true, Ordering::Release);
                            Ok(())
                        }
                    },
                );
                let worker_runtime = Arc::clone(&runtime);
                let terminal_runtime = runtime.clone();
                start_registry_worker_terminal_fixture(
                    &mut workers,
                    FrontendRuntimeId(frontend_id),
                    FrontendWorkerKind::Tune,
                    generation,
                    move |ctx| {
                        INITIAL_LOCK_TEST_BARRIER.with(|slot| {
                            *slot.borrow_mut() = Some((ready_tx, resume_rx));
                        });
                        let notifier: FrontendTuneNotifier = Arc::new(move |_, _, notification| {
                            notify_tx.send(notification).unwrap();
                            Ok(())
                        });
                        let mut cleanup_proof = None;
                        let result = run_frontend_backend_tune_session_worker(
                            Arc::clone(&worker_runtime),
                            &ctx,
                            session,
                            FrontendBackendKind::Px4CharDevice,
                            Instant::now() + Duration::from_secs(2),
                            FrontendRuntimeId(frontend_id),
                            generation,
                            notifier,
                            &mut cleanup_proof,
                        );
                        frontend_worker_execution_result(result, cleanup_proof)
                    },
                    move |terminal| finish_frontend_worker_execution(&terminal_runtime, terminal),
                )
                .unwrap();

                ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                read_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let before = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap();
                assert!(!before.tune_lock_qualified);
                let progress = before.active_live_pump_progress.unwrap();
                assert!(progress.started && !progress.finished);
                let ticket = workers.request_stop_for_join(
                    FrontendRuntimeId(frontend_id),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested,
                );
                resume_tx.send(()).unwrap();
                let outcome = ticket.complete();
                let actual_stops = stop_count.load(Ordering::Acquire);
                let released_by_stop = stopped.swap(true, Ordering::AcqRel);
                // 試験異常・STOP失敗でも模擬readerを解放して試験間に持ち越さない。
                assert!(notify_rx.try_recv().is_err(), "取消し後のLOCKED通知は禁止");
                let expected_failure = HalError::composed_failure(
                    "frontend live pump completion failed after worker body error",
                    HalError::Unsupported("STOP error"),
                    HalError::Unsupported("STOP error"),
                );
                assert!(
                    matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                        frontend_id: completed_id, kind: FrontendWorkerKind::Tune,
                        generation: completed_generation, exit, result, cleanup_result, ..
                    } if *completed_id == FrontendRuntimeId(frontend_id) && *completed_generation == generation
                        && *exit == if stop_fails {
                            WorkerExit::RuntimeFailure(WorkerRuntimeFailureKind::BackendFailed)
                        } else {
                            WorkerExit::StopRequested(WorkerStopReason::ExplicitClose)
                        }
                        && *result == if stop_fails { Err(expected_failure.clone()) } else { Ok(()) }
                        && *cleanup_result == if stop_fails { Err(expected_failure) } else { Ok(()) }),
                    "{outcome:?}"
                );
                if stop_fails {
                    assert_eq!(actual_stops, 2);
                    assert!(!released_by_stop);
                    assert!(workers.has_cleanup_obligations());
                    assert!(start_registry_worker_fixture(
                        &mut workers,
                        FrontendRuntimeId(frontend_id),
                        FrontendWorkerKind::Tune,
                        generation + 1,
                        |_| Ok(())
                    )
                    .is_err());
                } else {
                    assert_eq!(actual_stops, 1);
                    assert!(released_by_stop);
                    assert!(!workers.has_cleanup_obligations());
                    let after = runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap();
                    assert!(after
                        .live_pump_reports
                        .iter()
                        .any(|record| record.generation == generation));
                }
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    #[test]
    fn uncancelled_live_eof_retires_current_lock_only_after_successful_stop() {
        use crate::{
            ObjectFrontendStatusReadinessValue, ObjectFrontendStatusType,
            ObjectFrontendStatusValue, ObjectMethodUseCase, ObjectQueryRequest,
            ObjectQueryResponse,
        };

        struct ReadUntilEof(Arc<AtomicBool>);
        impl Read for ReadUntilEof {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if self.0.load(Ordering::Acquire) {
                    Ok(0)
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            }
        }
        for (stop_fails, stale) in [(false, false), (true, false), (false, true)] {
            let frontend_id = 1;
            let mut service = TunerServiceRuntime::new();
            service.boot_from_probe_results([crate::tests::available(
                frontend_id,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/test-px4",
                None,
            )]);
            service
                .install_filter_event_dispatcher(Arc::new(crate::tests::NoopFilterEventDispatcher))
                .unwrap();
            let object = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry)
                .unwrap();
            let demux = open_frontend_worker_demux_for_test(&mut service);
            service
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();
            let request = FrontendTuneRequest {
                system: FrontendSystem::IsdbT,
                frequency: 473_142_857,
                end_frequency: None,
                stream_id: None,
                stream_id_kind: None,
                bandwidth_hz: Some(6_000_000),
                symbol_rate: None,
                isdbt_layer_settings: Vec::new(),
                partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            };
            let generation =
                crate::tests::commit_tune_for_test(&mut service, frontend_id, request.clone());
            let runtime = Arc::new(Mutex::new(service));
            let eof = Arc::new(AtomicBool::new(false));
            let read_eof = eof.clone();
            let (stop_tx, stop_rx) = mpsc::channel();
            let (resume_tx, resume_rx) = mpsc::channel();
            let resume_rx = Mutex::new(resume_rx);
            let (notify_tx, notify_rx) = mpsc::channel();
            let session = FrontendBackendSession::new_test_px4(
                std::fs::File::open("/dev/null").unwrap(),
                move || Box::new(ReadUntilEof(read_eof.clone())),
                move || {
                    stop_tx.send(()).unwrap();
                    resume_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                    if stop_fails {
                        Err(HalError::Unsupported("STOP error"))
                    } else {
                        Ok(())
                    }
                },
            );
            let worker_runtime = runtime.clone();
            let terminal_runtime = runtime.clone();
            crate::tests::start_frontend_worker_terminal_fixture(
                &mut runtime.lock().unwrap(),
                frontend_id,
                FrontendWorkerKind::Tune,
                generation,
                move |ctx| {
                    let notifier: FrontendTuneNotifier = Arc::new(move |_, _, event| {
                        notify_tx.send(event).unwrap();
                        Ok(())
                    });
                    let mut cleanup_proof = None;
                    let result = run_frontend_backend_tune_session_worker(
                        worker_runtime.clone(),
                        &ctx,
                        session,
                        FrontendBackendKind::Px4CharDevice,
                        Instant::now() + Duration::from_secs(2),
                        FrontendRuntimeId(frontend_id),
                        generation,
                        notifier,
                        &mut cleanup_proof,
                    );
                    frontend_worker_execution_result(result, cleanup_proof)
                },
                move |terminal| finish_frontend_worker_execution(&terminal_runtime, terminal),
            )
            .unwrap();
            assert_eq!(
                notify_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                FrontendTuneNotification::Locked
            );
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let snapshot = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap();
                assert!(snapshot.tune_lock_qualified);
                if snapshot
                    .active_live_pump_progress
                    .is_some_and(|p| p.would_block_retries > 0)
                {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let status = || {
                ObjectMethodUseCase::execute_query_after_live(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Frontend,
                    ObjectQueryRequest::FrontendGetStatus {
                        status_types: vec![ObjectFrontendStatusType::DemodLock],
                    },
                )
            };
            let readiness = || {
                ObjectMethodUseCase::execute_query_after_live(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Frontend,
                    ObjectQueryRequest::FrontendGetFrontendStatusReadiness {
                        status_types: vec![ObjectFrontendStatusType::DemodLock],
                    },
                )
            };
            assert!(
                matches!(status().unwrap(), ObjectQueryResponse::FrontendStatus(v) if v == vec![ObjectFrontendStatusValue::DemodLocked(true)])
            );
            assert!(
                matches!(readiness().unwrap(), ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![ObjectFrontendStatusReadinessValue::Stable])
            );
            // WouldBlockは再試行。EOFを投入したときだけ正常終端が発生する。
            eof.store(true, Ordering::Release);
            stop_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if stale {
                let mut guard = runtime.lock().unwrap();
                let mut txn = guard.frontend_txn();
                txn.fence_frontend_worker_replacement_generation(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                )
                .unwrap();
                txn.commit_frontend_tune_after_fence(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                    request.clone(),
                )
                .unwrap();
                txn.record_frontend_signal_state(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                    FrontendSignalState::Locked,
                )
                .unwrap();
                txn.record_frontend_tune_lock_qualified(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                )
                .unwrap();
            }
            resume_tx.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            // runtimeの正規slotが終端を受付けた後に回収する。別Registryでは所有者照合に失敗する。
            while runtime
                .lock()
                .unwrap()
                .frontend_txn()
                .is_frontend_worker_running_for_generation(
                    FrontendRuntimeId(frontend_id),
                    FrontendWorkerKind::Tune,
                    generation,
                )
            {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let ticket = runtime
                .lock()
                .unwrap()
                .frontend_txn()
                .request_worker_stop_for_join(
                    FrontendRuntimeId(frontend_id),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested,
                );
            let outcome = ticket.complete();
            assert!(stop_rx.try_recv().is_err(), "EOFに対するSTOPは1回");
            assert!(
                notify_rx.try_recv().is_err(),
                "EOFからRF喪失/NO_SIGNALを推定しない"
            );
            let after = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert!(after.active_live_pump_progress.is_none());
            assert!(after
                .live_pump_reports
                .iter()
                .any(|report| report.generation == generation
                    && report.reached_eof
                    && report.cancel_reason.is_none()));
            let expected_result = if stop_fails {
                Err(HalError::Unsupported("STOP error"))
            } else {
                Ok(())
            };
            assert!(
                matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                    frontend_id: completed_id, kind: FrontendWorkerKind::Tune,
                    generation: completed_generation, exit, result, cleanup_result, ..
                } if *completed_id == FrontendRuntimeId(frontend_id) && *completed_generation == generation
                    && *exit == if stop_fails {
                        WorkerExit::RuntimeFailure(WorkerRuntimeFailureKind::BackendFailed)
                    } else {
                        WorkerExit::Normal
                    }
                    && *result == expected_result && *cleanup_result == expected_result),
                "{outcome:?}"
            );
            if stop_fails {
                assert_eq!(after.state, FrontendRuntimeState::Failed);
                assert!(runtime
                    .lock()
                    .unwrap()
                    .has_frontend_cleanup_obligations(FrontendRuntimeId(frontend_id), None));
                assert!(status().is_err());
                assert!(
                    matches!(readiness().unwrap(), ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![ObjectFrontendStatusReadinessValue::Unavailable])
                );
            } else {
                assert!(!runtime
                    .lock()
                    .unwrap()
                    .has_frontend_cleanup_obligations(FrontendRuntimeId(frontend_id), None));
                if stale {
                    assert_eq!(
                        after.state,
                        FrontendRuntimeState::Tuning {
                            generation: generation + 1
                        }
                    );
                    assert!(after.tune_lock_qualified);
                    assert!(
                        matches!(status().unwrap(), ObjectQueryResponse::FrontendStatus(v) if v == vec![ObjectFrontendStatusValue::DemodLocked(true)])
                    );
                } else {
                    assert_eq!(after.state, FrontendRuntimeState::Idle);
                    assert_eq!(after.signal_state, FrontendSignalState::Unknown);
                    assert!(!after.tune_lock_qualified);
                    assert!(after.active_tune_request.is_none());
                    assert!(after.live_reader_descriptor.is_none());
                    assert!(
                        matches!(status().unwrap(), ObjectQueryResponse::FrontendStatus(v) if v == vec![ObjectFrontendStatusValue::DemodLocked(false)])
                    );
                    assert!(
                        matches!(readiness().unwrap(), ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![ObjectFrontendStatusReadinessValue::Unstable])
                    );
                }
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    #[test]
    fn live_eof_fixed_lnb_off_failure_does_not_retain_worker_cleanup() {
        for (public_voltage, peer_reader) in [(true, false), (false, true), (false, false)] {
            for operation_failed in [false, true] {
                check_live_eof_fixed_lnb_release(public_voltage, peer_reader, operation_failed);
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    fn check_live_eof_fixed_lnb_release(
        public_voltage: bool,
        peer_reader: bool,
        operation_failed: bool,
    ) {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::{
            power_profile_pair_runtime_on_device, retain_reader_after_session_close,
        };
        use crate::registry::{FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbElectricalState, LnbRuntimeState, LnbVoltage,
        };
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let mut service = power_profile_pair_runtime_on_device(
            LnbRegistryProfile::Px4Device15VOnly,
            "/dev/null",
            "/dev/zero",
            true,
        );
        let registry = service.registry_mut_for_test();
        assert!(registry
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let original = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let prepared = registry.prepare_lnb_state_apply(lnb_id, original).unwrap();
        registry
            .finish_lnb_state_apply(lnb_id, prepared, LnbBackendApplyOutcome::Applied)
            .unwrap();
        if public_voltage {
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                lnb_id.0,
                LnbVoltageRequest::Voltage15V,
            );
        }
        // 別のnode/readerが回収されていない場合は物理OFF準備だけが拒否される。
        let _peer_reader = peer_reader.then(|| retain_reader_after_session_close(&service, 2));
        service
            .install_filter_event_dispatcher(Arc::new(crate::tests::NoopFilterEventDispatcher))
            .unwrap();
        let demux = open_frontend_worker_demux_for_test(&mut service);
        service
            .set_demux_frontend_data_source(demux.id.0, frontend_id.0)
            .unwrap();
        let generation = crate::tests::commit_tune_for_test(
            &mut service,
            frontend_id.0,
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
            },
        );
        let mut txn = service.frontend_txn();
        // TMCC読出しの物理ioctlはこのホストfixtureの対象外。既受理の事実を設定する。
        txn.record_frontend_signal_state(frontend_id, generation, FrontendSignalState::Locked)
            .unwrap();
        txn.record_frontend_stream_id_list(frontend_id, generation, vec![0x4010])
            .unwrap();
        let runtime = Arc::new(Mutex::new(service));
        let worker_runtime = runtime.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let session = FrontendBackendSession::new_test_px4(
            std::fs::File::open("/dev/null").unwrap(),
            || Box::new(std::io::empty()),
            || Ok(()),
        );
        let terminal_runtime = runtime.clone();
        crate::tests::start_frontend_worker_terminal_fixture(
            &mut runtime.lock().unwrap(),
            frontend_id.0,
            FrontendWorkerKind::Tune,
            generation,
            move |ctx| {
                let notifier: FrontendTuneNotifier = Arc::new(|_, _, _| Ok(()));
                let mut cleanup_proof = None;
                let result = run_frontend_backend_tune_session_worker(
                    worker_runtime.clone(),
                    &ctx,
                    session,
                    FrontendBackendKind::Px4CharDevice,
                    Instant::now() + Duration::from_secs(2),
                    frontend_id,
                    generation,
                    notifier,
                    &mut cleanup_proof,
                );
                assert_eq!(result, Ok(()));
                assert_eq!(cleanup_proof, Some(Ok(())));
                frontend_worker_execution_result(
                    if operation_failed {
                        Err(HalError::Unsupported("injected operation failure"))
                    } else {
                        result
                    },
                    cleanup_proof,
                )
            },
            move |terminal| {
                finish_frontend_worker_execution(&terminal_runtime, terminal);
                let completion = terminal.completion();
                done_tx
                    .send((completion.result.clone(), completion.cleanup_result.clone()))
                    .unwrap();
            },
        )
        .unwrap();
        let (result, cleanup) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(result.is_err(), !public_voltage || operation_failed);
        assert_eq!(cleanup, Ok(()));
        if operation_failed {
            assert_eq!(
                result.as_ref().unwrap_err().primary_error(),
                &HalError::Unsupported("injected operation failure")
            );
        }
        let off_failure = if public_voltage {
            assert_eq!(
                result,
                if operation_failed {
                    Err(HalError::Unsupported("injected operation failure"))
                } else {
                    Ok(())
                }
            );
            None
        } else {
            let error = result.as_ref().unwrap_err();
            Some(if operation_failed {
                let cleanup = error.cleanup_error().unwrap();
                assert_eq!(
                    error,
                    &HalError::composed_failure(
                        "frontend worker failure and fixed power release both failed",
                        HalError::Unsupported("injected operation failure"),
                        cleanup.clone(),
                    )
                );
                cleanup
            } else {
                error
            })
        };
        let check_diagnostics = |guard: &TunerServiceRuntime| {
            let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
            let failures = diagnostics
                .records()
                .iter()
                .filter(|record| {
                    record.kind() == FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease
                })
                .flat_map(|record| {
                    record.report().outcomes().iter().filter_map(move |step| {
                        if let FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                            target,
                            operation_generation,
                            result,
                        } = step
                        {
                            assert_eq!(
                                record.kind(),
                                FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease
                            );
                            assert_eq!(target.frontend_id(), frontend_id);
                            assert_eq!(*operation_generation, generation);
                            result.as_ref().err()
                        } else {
                            None
                        }
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(failures, off_failure.into_iter().collect::<Vec<_>>());
            // 既受理の操作失敗は一度だけ、OFFは別stepとして記録する。
            let terminal_count = diagnostics
                .records()
                .iter()
                .filter(|record| {
                    record.kind() == FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
                })
                .count();
            assert_eq!(terminal_count, usize::from(operation_failed));
        };
        // 終端受付の通知はworkerの最終returnより先に届く。回収票を取得せず、
        // 実終端の診断が発行元で完了したことを待ってから回収前の記録を検査する。
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut guard = runtime.lock().unwrap();
            if !guard
                .frontend_txn()
                .is_frontend_worker_running_for_generation(
                    frontend_id,
                    FrontendWorkerKind::Tune,
                    generation,
                )
            {
                break;
            }
            drop(guard);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        {
            let guard = runtime.lock().unwrap();
            let after = guard
                .query()
                .frontend_runtime_snapshot(frontend_id.0)
                .unwrap();
            assert_eq!(
                after.state,
                if operation_failed {
                    FrontendRuntimeState::Failed
                } else {
                    FrontendRuntimeState::Idle
                }
            );
            assert_eq!(after.signal_state, FrontendSignalState::Unknown);
            assert!(!after.tune_lock_qualified);
            assert!(after
                .live_pump_reports
                .iter()
                .any(|report| report.reached_eof));
            check_diagnostics(&guard);
            let lnb_failures = guard.startup_diagnostic_snapshot().records().iter().filter(|record| {
        matches!(record, crate::StartupDiagnosticRecord::LnbBackendFailure { record } if record.lnb_id == lnb_id.0)
    }).count();
            assert_eq!(lnb_failures, usize::from(!public_voltage && !peer_reader));
        }
        if operation_failed {
            // 本体の障害を受理するとDemuxの隔離も起こるため、独立した回収票による
            // 終端再受付を検査し、ここではDemuxのcloseを対象にしない。
            let ticket = runtime
                .lock()
                .unwrap()
                .frontend_txn()
                .request_worker_stop_for_join(
                    frontend_id,
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::FrontendClosing,
                );
            let outcome = ticket.complete();
            assert!(matches!(
                &outcome, FrontendWorkerStopOutcome::Completed {
                    result: reaped_result,
                    cleanup_result: Ok(()), ..
                } if reaped_result == &result
            ));
            accept_frontend_worker_terminal_outcomes(
                &runtime,
                &[(FrontendWorkerKind::Tune, outcome)],
            )
            .unwrap();
            let guard = runtime.lock().unwrap();
            assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
            check_diagnostics(&guard);
            return;
        }
        // 実close入口から2回とも給電適用まで到達し、workerの隔離へ誤って昇格しない。
        for _ in 0..2 {
            let result = close_frontend_workers_and_live_data(
                runtime.clone(),
                frontend_id,
                FrontendWorkerCancelReason::FrontendClosing,
            );
            assert_eq!(result.is_err(), !public_voltage);
            if let Err(error) = &result {
                assert!(
                    !matches!(error, HalError::WorkerCleanupFailed { .. }),
                    "{error:?}"
                );
            }
            let guard = runtime.lock().unwrap();
            assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
            let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
            assert_eq!(
                lnb.state(),
                if public_voltage || peer_reader {
                    LnbRuntimeState::Open
                } else {
                    LnbRuntimeState::Quarantined
                },
            );
            assert_eq!(lnb.registry_state(), original);
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                (!public_voltage).then_some(lnb_id),
            );
            check_diagnostics(&guard);
            let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
            let close = diagnostics.records().last().unwrap();
            assert_eq!(
                close.kind(),
                FrontendWorkerCleanupDiagnosticKind::FrontendClose
            );
            assert_eq!(close.public_error(), result.as_ref().err());
            let releases = close
                .report()
                .outcomes()
                .iter()
                .filter_map(|step| match step {
                    FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                        operation_generation,
                        result,
                        ..
                    } => Some((*operation_generation, result)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                releases,
                if public_voltage {
                    vec![]
                } else {
                    vec![(
                        guard
                            .query()
                            .frontend_runtime_generation(frontend_id)
                            .unwrap(),
                        &result,
                    )]
                }
            );
        }
    }

    #[test]
    fn child_pump_terminal_diagnostics_keep_panic_distinct_from_sink_failure() {
        struct FailingSink {
            panic: bool,
            invoked: mpsc::Sender<()>,
        }
        impl FrontendLivePacketSink for FailingSink {
            fn deliver_ts_packet(
                &mut self,
                _: &[u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE],
            ) -> Result<(), HalError> {
                self.invoked.send(()).unwrap();
                if self.panic {
                    panic!("試験sink panic");
                }
                // panicと同じ診断文字列でも通常の処理障害を区別する。
                Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "maleicacid-frontend-live-pump: thread panicked",
                ))
            }
        }

        for stop_after_start in [false, true] {
            for panic in [false, true] {
                let service = TunerServiceRuntime::new();
                let mut workers = frontend_worker_registry_with_diagnostics(
                    service.frontend_worker_cleanup_diagnostic_sink(),
                );
                let (entered_tx, entered_rx) = mpsc::channel();
                start_registry_worker_fixture(
                    &mut workers,
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    1,
                    move |ctx| {
                        let (invoked_tx, invoked_rx) = mpsc::channel();
                        let mut packet = [0u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE];
                        packet[0] = 0x47;
                        packet[3] = 0x10;
                        let mut pump = Some(
                            FrontendLivePumpOwner::start(
                                FrontendLiveReaderDescriptor::dvb_dvr_device(
                                    1,
                                    FrontendDevicePath::new("/dev/test-dvr"),
                                ),
                                Box::new(std::io::Cursor::new(packet.repeat(2))),
                                Box::new(FailingSink {
                                    panic,
                                    invoked: invoked_tx,
                                }),
                                |error| panic!("予期しないjoin監視失敗: {error:?}"),
                            )
                            .unwrap(),
                        );
                        invoked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        entered_tx.send(()).unwrap();
                        let mut cleanup = None;
                        let result = if stop_after_start {
                            let deadline = Instant::now() + Duration::from_secs(2);
                            while !ctx.cancel_requested() && Instant::now() < deadline {
                                ctx.wait_until(Some(deadline));
                            }
                            assert!(ctx.cancel_requested());
                            let mut result = Ok(());
                            finish_live_pump_after_worker_body(
                                &mut pump,
                                &mut result,
                                &mut cleanup,
                                || Ok(()),
                                |_| panic!("sink失敗時に正常報告はない"),
                            );
                            result
                        } else {
                            let deadline = Instant::now() + Duration::from_secs(2);
                            loop {
                                match pump.as_mut().unwrap().collect_if_finished() {
                                    FrontendLivePumpJoinOutcome::Running => {
                                        assert!(Instant::now() < deadline);
                                        std::thread::yield_now();
                                    }
                                    FrontendLivePumpJoinOutcome::Completed(joined) => {
                                        pump = None;
                                        break record_live_pump_join_result(joined, &mut cleanup)
                                            .map(|_| ());
                                    }
                                }
                            }
                        };
                        assert!(pump.is_none());
                        let (result, cleanup) =
                            frontend_worker_body_completion(result, cleanup, Ok(()));
                        frontend_worker_execution_result(result, Some(cleanup))
                    },
                )
                .unwrap();
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                let outcome = if stop_after_start {
                    workers
                        .request_stop_for_join(
                            FrontendRuntimeId(1),
                            FrontendWorkerKind::Tune,
                            FrontendWorkerCancelReason::StopRequested,
                        )
                        .complete()
                } else {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        if let Some(outcome) = take_registry_completed_fixture(
                            &mut workers,
                            FrontendRuntimeId(1),
                            FrontendWorkerKind::Tune,
                        ) {
                            break outcome;
                        }
                        assert!(Instant::now() < deadline);
                        std::thread::yield_now();
                    }
                };
                let expected_kind = if panic {
                    HalInternalKind::WorkerPanicOrJoinFailure
                } else {
                    HalInternalKind::InvariantViolation
                };
                let expected_error = HalError::internal(
                    expected_kind,
                    "maleicacid-frontend-live-pump: thread panicked",
                );
                assert!(
                    matches!(
                        &outcome,
                        FrontendWorkerStopOutcome::Completed {
                            result: Err(error),
                            cleanup_result,
                            ..
                        } if error == &expected_error && cleanup_result == &if panic {
                            Err(expected_error.clone())
                        } else {
                            Ok(())
                        }
                    ),
                    "{outcome:?}"
                );
                assert_eq!(workers.has_cleanup_obligations(), panic);
                let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
                assert_eq!(snapshot.records().len(), 1);
                let record = &snapshot.records()[0];
                let category = if panic {
                    WorkerFailureCategory::Join
                } else {
                    WorkerFailureCategory::Unknown
                };
                assert!(matches!(
                    &record.report().outcomes()[0],
                    FrontendWorkerCleanupStepOutcome::WorkerTerminal {
                        category: actual,
                        result: Err(error),
                        ..
                    } if *actual == category && error == &expected_error
                ));
            }
        }
    }

    #[test]
    fn worker_body_cleanup_without_px4_stop_preserves_report_result() {
        for report_result in [Ok(()), Err(HalError::Unsupported("pump report failure"))] {
            let mut pump = Some(
                FrontendLivePumpOwner::start(
                    FrontendLiveReaderDescriptor::dvb_dvr_device(
                        1,
                        FrontendDevicePath::new("/dev/test-dvr"),
                    ),
                    Box::new(std::io::Cursor::new(Vec::<u8>::new())),
                    Box::new(DiscardPackets),
                    |error| panic!("予期しないjoin監視失敗: {error:?}"),
                )
                .unwrap(),
            );
            let mut result = Ok(());
            let mut pump_cleanup_failure = None;
            let mut reports = 0;
            finish_live_pump_after_worker_body(
                &mut pump,
                &mut result,
                &mut pump_cleanup_failure,
                || Ok(()),
                |_| {
                    reports += 1;
                    report_result.clone()
                },
            );
            assert_eq!(reports, 1);
            assert_eq!(result, report_result);
            assert!(pump.is_none());
            assert!(pump_cleanup_failure.is_none());
        }

        let mut result = Ok(());
        finish_live_pump_after_worker_body(
            &mut None,
            &mut result,
            &mut None,
            || panic!("pump未起動ならSTOPを発行しません"),
            |_| panic!("pump未起動なら報告はありません"),
        );
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn stream_stop_precedes_blocked_reader_join_and_stop_failure_retains_owner() {
        let stopped = Arc::new(AtomicBool::new(false));
        let mut pump = Some(start_blocked_pump(1, &stopped));

        let error = stop_stream_then_join_live_pump(&mut pump, &mut None, || {
            Err(HalError::Unsupported("stop error"))
        })
        .expect_err("stop failure cannot be treated as successful cleanup");
        assert!(matches!(error, HalError::Unsupported(_)));
        assert!(pump.is_some(), "failed stop must retain pump ownership");

        let report = stop_stream_then_join_live_pump(&mut pump, &mut None, || {
            stopped.store(true, Ordering::Release);
            Ok(())
        })
        .expect("streaming stop allows join")
        .expect("pump report");
        assert!(report.stopped_by_cancel || report.reached_eof);
        assert!(pump.is_none());
    }
}

fn wait_for_frontend_qualified_lock(
    runtime: &SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: &FrontendBackendSession,
    terminal_deadline: Instant,
    frontend_id: FrontendRuntimeId,
    generation: u64,
) -> Result<FrontendLockWaitOutcome, HalError> {
    loop {
        if ctx.cancel_requested() {
            return Ok(FrontendLockWaitOutcome::Cancelled);
        }
        let (signal_state, qualification) = observe_frontend_lock_qualification(session)?;
        if ctx.cancel_requested() {
            return Ok(FrontendLockWaitOutcome::Cancelled);
        }
        record_frontend_signal_observation(runtime, ctx, frontend_id, generation, signal_state)?;
        if ctx.cancel_requested() {
            return Ok(FrontendLockWaitOutcome::Cancelled);
        }
        if let Some(outcome) =
            frontend_lock_terminal_outcome(qualification, Instant::now() >= terminal_deadline)
        {
            return Ok(outcome);
        }
        ctx.wait_until(Some(
            Instant::now()
                .checked_add(Duration::from_millis(20))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontend poll deadline overflow",
                    )
                })?,
        ));
    }
}

fn record_frontend_tune_no_signal(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    tune_notifier: &FrontendTuneNotifier,
) -> Result<(), HalError> {
    deliver_committed_tune_notification(
        runtime,
        tune_notifier,
        frontend_id,
        generation,
        FrontendTuneNotification::NoSignal,
    )?;
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned while recording tune no-signal",
    )?;
    guard
        .frontend_txn()
        .mark_frontend_tune_no_signal(frontend_id, generation)
}

#[cfg(test)]
mod frontend_readback_tests {
    use super::*;

    #[test]
    fn unlocked_frontend_becomes_no_signal_only_at_terminal_deadline() {
        assert_eq!(
            frontend_lock_terminal_outcome(FrontendLockQualification::Unlocked, false),
            None
        );
        assert_eq!(
            frontend_lock_terminal_outcome(FrontendLockQualification::Unlocked, true),
            Some(FrontendLockWaitOutcome::NoSignal)
        );
    }

    #[test]
    fn locked_frontend_terminates_without_waiting_for_deadline() {
        assert_eq!(
            frontend_lock_terminal_outcome(FrontendLockQualification::Locked, false),
            Some(FrontendLockWaitOutcome::Locked)
        );
    }

    #[test]
    fn terminal_deadline_is_anchored_before_backend_submit() {
        let started = Instant::now();
        let deadline =
            frontend_terminal_deadline_at(started, FrontendBackendKind::Px4CharDevice).unwrap();
        assert_eq!(
            deadline.duration_since(started),
            Duration::from_millis(7_000)
        );
        let after_driver_wait = started + Duration::from_millis(3_000);
        assert_eq!(
            deadline.duration_since(after_driver_wait),
            Duration::from_millis(4_000)
        );
    }

    #[test]
    fn frontend_terminal_deadline_remains_backend_specific() {
        assert_eq!(
            frontend_terminal_deadline(FrontendBackendKind::LinuxDvb),
            Duration::from_millis(4_000)
        );
        assert_eq!(
            frontend_terminal_deadline(FrontendBackendKind::Px4CharDevice),
            Duration::from_millis(7_000)
        );
    }

    #[test]
    fn unspecified_partial_reception_needs_only_demod_lock() {
        assert_eq!(
            classify_frontend_lock_qualification(
                FrontendSignalState::Locked,
                FrontendIsdbtPartialReceptionRequirement::Unspecified,
                None,
            ),
            Ok(FrontendLockQualification::Locked)
        );
        assert_eq!(
            classify_frontend_lock_qualification(
                FrontendSignalState::NoSignal,
                FrontendIsdbtPartialReceptionRequirement::Unspecified,
                None,
            ),
            Ok(FrontendLockQualification::Unlocked)
        );
    }

    #[test]
    fn explicit_partial_reception_requires_matching_fresh_tmcc() {
        for expected in [false, true] {
            assert_eq!(
                classify_frontend_lock_qualification(
                    FrontendSignalState::Locked,
                    FrontendIsdbtPartialReceptionRequirement::Required(expected),
                    Some(FrontendTmccPartialReceptionObservation::Available(expected)),
                ),
                Ok(FrontendLockQualification::Locked)
            );
            assert_eq!(
                classify_frontend_lock_qualification(
                    FrontendSignalState::Locked,
                    FrontendIsdbtPartialReceptionRequirement::Required(expected),
                    Some(FrontendTmccPartialReceptionObservation::Available(
                        !expected
                    )),
                ),
                Ok(FrontendLockQualification::TmccMismatch)
            );
        }
        assert_eq!(
            classify_frontend_lock_qualification(
                FrontendSignalState::Locked,
                FrontendIsdbtPartialReceptionRequirement::Required(true),
                Some(FrontendTmccPartialReceptionObservation::Pending),
            ),
            Ok(FrontendLockQualification::TmccPending)
        );
    }

    #[test]
    fn lock_transition_reports_loss_once_and_relock_once() {
        assert_eq!(
            frontend_lock_transition(
                true,
                FrontendSignalState::NoSignal,
                FrontendLockQualification::Unlocked,
            ),
            FrontendLockTransition::LostLock
        );
        assert_eq!(
            frontend_lock_transition(
                false,
                FrontendSignalState::NoSignal,
                FrontendLockQualification::Unlocked,
            ),
            FrontendLockTransition::None
        );
        assert_eq!(
            frontend_lock_transition(
                false,
                FrontendSignalState::Locked,
                FrontendLockQualification::Locked,
            ),
            FrontendLockTransition::Locked
        );
        assert_eq!(
            frontend_lock_transition(
                true,
                FrontendSignalState::Locked,
                FrontendLockQualification::Locked,
            ),
            FrontendLockTransition::None
        );
    }
}

fn backend_submit_terminal_result(
    backend_stopped: bool,
    public_error: HalError,
    record_result: Result<(), HalError>,
) -> Result<(), HalError> {
    match record_result {
        Ok(()) if backend_stopped => Ok(()),
        Ok(()) => Err(public_error),
        Err(record_error) => Err(compose_primary_cleanup_failure(
            "非同期backend submit失敗状態の記録に失敗しました",
            public_error,
            record_error,
        )),
    }
}

fn record_async_backend_submit_failure(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    failure: FrontendBackendSubmitFailure,
) -> Result<(), HalError> {
    let backend_stopped = failure.rollback_succeeded;
    let step = failure.step;
    let primary_error = failure.error.clone();
    let rollback_failure = failure.rollback_failure.clone();
    let public_error = failure.into_error();
    let mut guard = match lock_runtime(
        runtime,
        "service runtime lock poisoned while recording async backend submit failure",
    ) {
        Ok(guard) => guard,
        Err(lock_error) => {
            return Err(compose_primary_cleanup_failure(
                "async backend submit failure record lock failed",
                public_error,
                lock_error,
            ))
        }
    };
    let record_result = guard
        .frontend_txn()
        .record_frontend_backend_activation_failure_after_commit_context(
            frontend_id,
            generation,
            public_error.clone(),
            backend_stopped,
            step,
            primary_error,
            rollback_failure,
        );
    // rollback済みのbackend submit失敗はoperation失敗としてruntimeへ記録済みであり、
    // 物理終了済みworkerのcleanup失敗へ昇格させない。
    backend_submit_terminal_result(backend_stopped, public_error, record_result)
}

#[cfg(test)]
mod backend_submit_terminal_policy_tests {
    use super::*;

    #[test]
    fn delayed_tune_submit_failure_preserves_replacement_state_and_cleanup_result() {
        use crate::boot::{FrontendProbeOutcome, ServiceBootOutcome};
        use crate::registry::{
            FrontendCapabilitySnapshot, FrontendRuntimeId, FrontendScalarCapability,
            IsdbtSegmentCapability, SatellitePowerTopology,
        };
        use maleicacid_tuner_hal2_device::BackendTuneStep;

        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            let frontend_id = 7;
            let mut service = TunerServiceRuntime::new();
            assert_eq!(
                service.boot_from_probe_results([FrontendProbeOutcome::Available {
                    id: FrontendRuntimeId(frontend_id),
                    backend,
                    system: FrontendSystem::IsdbT,
                    path: match backend {
                        FrontendBackendKind::LinuxDvb =>
                            "/unused-delayed-submit-test/frontend0".into(),
                        FrontendBackendKind::Px4CharDevice => "/unused-delayed-submit-test".into(),
                    },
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
                        exclusive_group_id: match backend {
                            FrontendBackendKind::LinuxDvb => 0x2000_0003,
                            FrontendBackendKind::Px4CharDevice => 0x1000_0003,
                        },
                        isdbt_segment: Some(IsdbtSegmentCapability {
                            is_segment_auto: true,
                            is_full_segment: true,
                        }),
                    },
                }]),
                ServiceBootOutcome::Ready,
            );
            crate::tests::commit_frontend_worker_fixture(
                &mut service,
                frontend_id,
                1,
                FrontendWorkerKind::Tune,
                crate::tests::isdbt_request(473_142_857),
            )
            .unwrap();
            service
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id), 2)
                .unwrap();
            let before = service
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let primary = HalError::cleanup_failed("submit", "primary");
            for rollback_succeeded in [true, false] {
                let failure = FrontendBackendSubmitFailure {
                    generation: 1,
                    error: primary.clone(),
                    rollback_succeeded,
                    step: Some(BackendTuneStep::ApplyChannel),
                    rollback_failure: None,
                };
                let expected = if rollback_succeeded {
                    Ok(())
                } else {
                    Err(failure.clone().into_error())
                };
                assert_eq!(
                    record_async_backend_submit_failure(
                        &runtime,
                        FrontendRuntimeId(frontend_id),
                        1,
                        failure
                    ),
                    expected
                );
                let service = runtime.lock().unwrap();
                assert_eq!(
                    service
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap(),
                    before
                );
                let diagnostics = service.frontend_backend_diagnostic_snapshots().unwrap();
                let diagnostic = diagnostics
                    .iter()
                    .find(|entry| entry.backend == backend)
                    .unwrap();
                assert_eq!(diagnostic.records.last().unwrap().generation, 1);
                assert_eq!(diagnostic.records.last().unwrap().primary_error, primary);
            }
            let future = FrontendBackendSubmitFailure {
                generation: 3,
                error: primary.clone(),
                rollback_succeeded: true,
                step: Some(BackendTuneStep::ApplyChannel),
                rollback_failure: None,
            };
            assert!(record_async_backend_submit_failure(
                &runtime,
                FrontendRuntimeId(frontend_id),
                3,
                future
            )
            .is_err());
        }
    }

    #[test]
    fn rollback_completed_backend_submit_failure_is_not_worker_cleanup_failure() {
        let primary = HalError::IoctlFailed {
            backend: "px4",
            path: Some("/dev/px4video0".into()),
            op: "PTX_SET_CHANNEL",
            errno: 11,
        };
        assert_eq!(
            backend_submit_terminal_result(true, primary.clone(), Ok(())),
            Ok(())
        );
        assert_eq!(
            backend_submit_terminal_result(false, primary.clone(), Ok(())),
            Err(primary)
        );
    }
}

fn run_frontend_backend_tune_submit_worker(
    runtime: SharedRuntime,
    ctx: &FrontendWorkerContext,
    ticket: FrontendWorkerPreparedSubmitTicket,
    backend: FrontendBackendKind,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    tune_notifier: FrontendTuneNotifier,
    cleanup_proof: &mut Option<Result<(), HalError>>,
) -> Result<(), HalError> {
    if ctx.cancel_requested() {
        return complete_prepared_submit_cleanup(ticket);
    }
    let terminal_deadline = frontend_terminal_deadline_at(Instant::now(), backend)?;
    let session = match ticket.submit() {
        Ok(Ok(session)) => session,
        Ok(Err(failure)) => {
            return record_async_backend_submit_failure(&runtime, frontend_id, generation, failure)
        }
        Err(error) => {
            let public_error = {
                let mut guard = lock_runtime(
                    &runtime,
                    "service runtime lock poisoned while recording backend submit owner failure",
                )?;
                match guard
                    .frontend_txn()
                    .record_frontend_backend_activation_failure_after_commit(
                        frontend_id,
                        generation,
                        error.clone(),
                        false,
                    ) {
                    Ok(()) => error,
                    Err(record_error) => compose_primary_cleanup_failure(
                        "backend submit owner failure state record failed",
                        error,
                        record_error,
                    ),
                }
            };
            return Err(public_error);
        }
    };
    if ctx.cancel_requested() {
        return finish_backend_session_after_worker_body(
            ctx,
            session,
            Ok(()),
            ctx.cancel_reason(),
            None,
            cleanup_proof,
        );
    }
    run_frontend_backend_tune_session_worker(
        runtime,
        ctx,
        session,
        backend,
        terminal_deadline,
        frontend_id,
        generation,
        tune_notifier,
        cleanup_proof,
    )
}

fn run_frontend_backend_tune_session_worker(
    runtime: SharedRuntime,
    ctx: &FrontendWorkerContext,
    session: FrontendBackendSession,
    backend: FrontendBackendKind,
    terminal_deadline: Instant,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    tune_notifier: FrontendTuneNotifier,
    cleanup_proof: &mut Option<Result<(), HalError>>,
) -> Result<(), HalError> {
    if ctx.frontend_id() != frontend_id || ctx.generation() != generation {
        return Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "frontend tune worker activation target mismatch",
        ));
    }
    let mut live_pump = None;
    let mut pump_cleanup_failure = None;
    let mut body_result = (|| {
        let lock_outcome = wait_for_frontend_qualified_lock(
            &runtime,
            ctx,
            &session,
            terminal_deadline,
            frontend_id,
            generation,
        )?;
        let initial_outcome = if backend == FrontendBackendKind::Px4CharDevice
            && lock_outcome == FrontendLockWaitOutcome::Locked
        {
            start_px4_live_pump_for_current_consumer(
                &runtime,
                ctx,
                &session,
                backend,
                FrontendSignalState::Locked,
                frontend_id,
                &mut live_pump,
                &mut pump_cleanup_failure,
            )?
            .unwrap_or(lock_outcome)
        } else {
            lock_outcome
        };
        match initial_outcome {
            FrontendLockWaitOutcome::Locked => {
                #[cfg(all(test, feature = "test-px4-session"))]
                if let Some((entered, resume)) =
                    INITIAL_LOCK_TEST_BARRIER.with(|slot| slot.borrow_mut().take())
                {
                    entered.send(()).unwrap();
                    resume.recv().unwrap();
                }
                let _ = observe_and_record_frontend_stream_id_list(
                    &runtime,
                    ctx,
                    &session,
                    frontend_id,
                    generation,
                )?;
                if !record_frontend_tune_lock_qualification(&runtime, ctx, frontend_id, generation)?
                {
                    return Ok(());
                }
                deliver_committed_tune_notification(
                    &runtime,
                    &tune_notifier,
                    frontend_id,
                    generation,
                    FrontendTuneNotification::Locked,
                )?;
            }
            FrontendLockWaitOutcome::NoSignal => {
                record_frontend_tune_no_signal(&runtime, frontend_id, generation, &tune_notifier)?;
                return Ok(());
            }
            FrontendLockWaitOutcome::Cancelled => {}
        }
        let mut lock_announced = true;
        #[cfg(target_os = "android")]
        let mut next_pump_wait_diagnostic = Instant::now();
        while !ctx.cancel_requested() {
            let (signal_state, qualification) = if lock_announced {
                let signal_state = session.observe_signal_state()?;
                let qualification = if signal_state == FrontendSignalState::Locked {
                    FrontendLockQualification::Locked
                } else {
                    FrontendLockQualification::Unlocked
                };
                (signal_state, qualification)
            } else {
                observe_frontend_lock_qualification(&session)?
            };
            if ctx.cancel_requested() {
                break;
            }
            record_frontend_signal_observation(
                &runtime,
                ctx,
                frontend_id,
                generation,
                signal_state,
            )?;
            if ctx.cancel_requested() {
                break;
            }
            if signal_state == FrontendSignalState::Locked {
                let _ = observe_and_record_frontend_stream_id_list(
                    &runtime,
                    ctx,
                    &session,
                    frontend_id,
                    generation,
                )?;
            }
            match frontend_lock_transition(lock_announced, signal_state, qualification) {
                FrontendLockTransition::Locked => {
                    if !record_frontend_tune_lock_qualification(
                        &runtime,
                        ctx,
                        frontend_id,
                        generation,
                    )? {
                        break;
                    }
                    deliver_committed_tune_notification(
                        &runtime,
                        &tune_notifier,
                        frontend_id,
                        generation,
                        FrontendTuneNotification::Locked,
                    )?;
                    lock_announced = true;
                }
                FrontendLockTransition::LostLock => {
                    deliver_committed_tune_notification(
                        &runtime,
                        &tune_notifier,
                        frontend_id,
                        generation,
                        FrontendTuneNotification::LostLock,
                    )?;
                    lock_announced = false;
                }
                FrontendLockTransition::NoSignal => {
                    record_frontend_tune_no_signal(
                        &runtime,
                        frontend_id,
                        generation,
                        &tune_notifier,
                    )?;
                    break;
                }
                FrontendLockTransition::None => {}
            }
            reconcile_px4_live_pump_consumer(
                &runtime,
                ctx,
                &session,
                backend,
                frontend_id,
                &mut live_pump,
                &mut pump_cleanup_failure,
            )?;
            if live_pump.is_none() {
                if let Some(late_bind_outcome) = start_px4_live_pump_for_current_consumer(
                    &runtime,
                    ctx,
                    &session,
                    backend,
                    signal_state,
                    frontend_id,
                    &mut live_pump,
                    &mut pump_cleanup_failure,
                )? {
                    if late_bind_outcome == FrontendLockWaitOutcome::Cancelled {
                        break;
                    }
                } else {
                    let live_reader_descriptor = {
                        let guard = lock_runtime(
                            &runtime,
                            "フロントエンドlive pump準備確認中にservice_runtimeのロックが汚染されました",
                        )?;
                        guard
                            .query()
                            .frontend_live_reader_descriptor_for_live_pump(frontend_id)?
                    };
                    if let Some(descriptor) = live_reader_descriptor {
                        let reader = session.open_live_reader(&descriptor)?;
                        let pump = start_frontend_demux_live_pump_from_reader(
                            Arc::clone(&runtime),
                            frontend_id,
                            generation,
                            reader,
                            descriptor,
                        )?;
                        let progress = pump.progress();
                        live_pump = Some(pump);
                        record_current_live_pump_progress(
                            &runtime,
                            frontend_id,
                            generation,
                            progress,
                        )?;
                    }
                }
            }
            // Section callbackの欠落だけでは、どの境界で停止したかを特定できない。
            // Frontend/Demuxの関係やstreaming状態の第二ownerを保持せず、5秒ごとに有界の診断を1件出力する。
            #[cfg(target_os = "android")]
            if backend == FrontendBackendKind::Px4CharDevice
                && signal_state == FrontendSignalState::Locked
                && live_pump.is_none()
                && Instant::now() >= next_pump_wait_diagnostic
            {
                let (bound_demuxes, has_reader) = {
                    let guard = lock_runtime(
                        &runtime,
                        "live pump未開始診断中にservice runtime lockが汚染されました",
                    )?;
                    (
                        guard.query().bound_demux_runtime_generations(frontend_id)?,
                        guard
                            .query()
                            .frontend_runtime(frontend_id)?
                            .live_reader_descriptor()
                            .is_some(),
                    )
                };
                let reason = if bound_demuxes.is_empty() {
                    "no_bound_demux"
                } else if !has_reader {
                    "missing_live_reader"
                } else {
                    "start_or_activation_pending"
                };
                log::warn!(
                    "HAL_LIVE_PUMP_WAIT frontend={} generation={} reason={} bound_demuxes={:?} has_reader={} streaming_started={}",
                    frontend_id.0,
                    generation,
                    reason,
                    bound_demuxes,
                    has_reader,
                    session.streaming_started(),
                );
                next_pump_wait_diagnostic = Instant::now()
                    .checked_add(Duration::from_secs(5))
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "live pump diagnostic deadline overflow",
                        )
                    })?;
            }
            let completed_live_pump =
                live_pump
                    .as_mut()
                    .and_then(|owner| match owner.collect_if_finished() {
                        FrontendLivePumpJoinOutcome::Running => None,
                        FrontendLivePumpJoinOutcome::Completed(result) => Some(result),
                    });
            if let Some(result) = completed_live_pump {
                live_pump = None;
                let report = record_live_pump_join_result(result, &mut pump_cleanup_failure)?;
                let input_closed = report.reached_eof;
                let mut guard = lock_runtime(
                    &runtime,
                    "service runtime lock poisoned while recording completed live pump report",
                )?;
                guard.frontend_txn().record_live_pump_report(
                    frontend_id,
                    generation,
                    report,
                    ctx.cancel_reason()?,
                )?;
                if input_closed {
                    break;
                }
            }
            ctx.wait_until(Some(
                Instant::now()
                    .checked_add(Duration::from_millis(20))
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "frontend poll deadline overflow",
                        )
                    })?,
            ));
        }
        Ok(())
    })();
    // 初回ロック確定前の取消しなど、正常な早期終了でも既に起動したpumpを回収する。
    finish_live_pump_after_worker_body(
        &mut live_pump,
        &mut body_result,
        &mut pump_cleanup_failure,
        || {
            if backend == FrontendBackendKind::Px4CharDevice {
                ctx.observe_backend_stop(|| session.stop())
            } else {
                Ok(())
            }
        },
        |report| {
            let mut guard = lock_runtime(
                &runtime,
                "service runtime lock poisoned while recording stopped live pump report",
            )?;
            guard.frontend_txn().record_live_pump_report(
                frontend_id,
                generation,
                report,
                ctx.cancel_reason()?,
            )
        },
    );
    // STOP失敗で未終了のpumpが残る場合は、sessionと共に既存worker slotへ退避する。
    // 終了待ちやfdの破棄で失敗公開を塞がず、後片付け義務と資源の隔離を維持する。
    if let Some(owner) = live_pump {
        ctx.quarantine_failed_live_pump(session, owner);
        return body_result;
    }
    finish_backend_session_after_worker_body(
        ctx,
        session,
        body_result,
        ctx.cancel_reason(),
        pump_cleanup_failure,
        cleanup_proof,
    )
}

struct CommittedTuneReplacement {
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    request: FrontendTuneRequest,
    tune_notifier: FrontendTuneNotifier,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
}

fn first_reaped_worker_generation(
    outcomes: &[(FrontendWorkerKind, FrontendWorkerStopOutcome)],
) -> Option<u64> {
    outcomes
        .iter()
        .find_map(|(_, outcome)| frontend_worker_stop_outcome_generation(outcome))
}

fn accept_frontend_worker_terminal_outcomes(
    runtime: &SharedRuntime,
    outcomes: &[(FrontendWorkerKind, FrontendWorkerStopOutcome)],
) -> Result<(), HalError> {
    let mut failures = FirstErrorCollector::new();
    for (_, outcome) in outcomes {
        if let FrontendWorkerStopOutcome::BackendSubmitFailed {
            frontend_id,
            failure,
            ..
        } = outcome
        {
            // 遅延backend failureの保存は診断であり、失敗してもcloseの資源寿命を変更しない。
            let _diagnostic_result = lock_runtime(
                runtime,
                "service runtime lock poisoned while recording delayed backend failure",
            )
            .and_then(|mut guard| {
                guard
                    .frontend_txn()
                    .record_completed_frontend_backend_submit_failure(*frontend_id, failure.clone())
            });
        }
        if let Some(event) = FrontendWorkerTerminalEvent::from_stop_outcome(outcome) {
            // 回収票の再受理では終端状態だけを確定する。給電解放はstop/close txnが所有する。
            let acceptance = lock_runtime(runtime, "frontend worker terminal acceptance").and_then(
                |mut guard| {
                    crate::FrontendWorkerTerminationUseCase::accept_worker_terminal(
                        &mut guard, event,
                    )
                },
            );
            failures.push_result(acceptance.map(|_| ()));
        }
    }
    failures.into_result()
}

fn record_frontend_reaper_completion(
    sink: SharedFrontendWorkerCleanupDiagnostics,
    target: FrontendWorkerCleanupTarget,
    replacement_kind: FrontendWorkerKind,
    new_generation: u64,
    outcomes: &[(FrontendWorkerKind, FrontendWorkerStopOutcome)],
    result: Result<(), HalError>,
) -> Result<(), HalError> {
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    for (kind, outcome) in outcomes {
        report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
            target,
            *kind,
            frontend_worker_stop_outcome_generation(outcome),
            frontend_worker_stop_result_from_outcome(outcome),
        ));
    }
    report.push(FrontendWorkerCleanupStepOutcome::complete_replacement(
        target,
        replacement_kind,
        first_reaped_worker_generation(outcomes),
        new_generation,
        result.clone(),
    ));
    record_frontend_cleanup_diagnostic_preserving_result(
        &sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion,
            target,
            report,
            result.clone().err(),
        ),
    );
    result
}

fn record_aborted_frontend_replacement_after_reap(
    sink: SharedFrontendWorkerCleanupDiagnostics,
    target: FrontendWorkerCleanupTarget,
    replacement_kind: FrontendWorkerKind,
    new_generation: u64,
    outcomes: &[(FrontendWorkerKind, FrontendWorkerStopOutcome)],
    terminal_acceptance: Result<(), HalError>,
    release_result: Option<(u64, Result<(), HalError>)>,
    public_error: HalError,
) -> Result<(), HalError> {
    let public_error = match terminal_acceptance {
        Ok(()) => public_error,
        Err(terminal_error) => compose_primary_cleanup_failure(
            "frontend replacement failed and terminal acceptance failed",
            public_error,
            terminal_error,
        ),
    };
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    for (kind, outcome) in outcomes {
        report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
            target,
            *kind,
            frontend_worker_stop_outcome_generation(outcome),
            frontend_worker_stop_result_from_outcome(outcome),
        ));
    }
    report.push(FrontendWorkerCleanupStepOutcome::complete_replacement(
        target,
        replacement_kind,
        first_reaped_worker_generation(outcomes),
        new_generation,
        Err(public_error.clone()),
    ));
    if let Some((operation_generation, result)) = release_result {
        report.push(FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
            target,
            operation_generation,
            result,
        });
    }
    record_frontend_cleanup_diagnostic(
        &sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion,
            target,
            report,
            Some(public_error),
        ),
    )
}

fn handle_frontend_worker_reaper_deadline(
    runtime: &SharedRuntime,
    target: FrontendWorkerCleanupTarget,
    fenced_generation: u64,
    expected_demux_generations: BoundDemuxGenerationSnapshot,
    diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
    terminal_error: Option<HalError>,
    deadline_step: impl FnOnce(HalError) -> FrontendWorkerCleanupStepOutcome,
) {
    let deadline_error = HalError::cleanup_failed(
        "frontend worker reaper deadline",
        "worker did not exit within 10 seconds after cancellation",
    );
    let result = (|| {
        let mut guard = lock_runtime(
            runtime,
            "service runtime lock poisoned at frontend worker reaper deadline",
        )?;
        let mut lookup_failures = FirstErrorCollector::new();
        let frontend_unfenced = match guard.query().frontend_runtime(target.frontend_id()) {
            Ok(frontend) => {
                frontend.generation() < fenced_generation
                    || frontend.live_reader_descriptor().is_some()
            }
            Err(error) => {
                lookup_failures.push_error(error);
                false
            }
        };
        let demux_unfenced = bound_demux_has_unfenced_generation(
            &guard,
            target.frontend_id(),
            &expected_demux_generations,
            &mut lookup_failures,
        );
        if frontend_unfenced || demux_unfenced {
            guard.mark_service_critical();
            return fail_after_cleanup(
                "frontend worker fence verification",
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend worker remained live without a valid generation fence",
                ),
                lookup_failures.into_result(),
            );
        }
        // fence済みのstop/置換期限は物理workerの終了未確認を意味するだけで、
        // オブジェクトの恒久隔離を確定する根拠ではない。
        // 未完ticketと再利用禁止は既存reaper予約が所有し、遅延終端時に解除する。
        // 不正なfenceは上記のServiceCritical経路へ送る。
        lookup_failures.into_result()
    })();
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(deadline_step(deadline_error.clone()));
    let public_error = match result {
        Ok(()) => deadline_error,
        Err(error) => error,
    };
    let public_error = match terminal_error {
        Some(terminal_error) => compose_primary_cleanup_failure(
            "frontend reaper deadline and terminal acceptance",
            public_error,
            terminal_error,
        ),
        None => public_error,
    };
    let record = FrontendWorkerCleanupDiagnosticRecord::new(
        FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline,
        target,
        report,
        Some(public_error),
    );
    if let Err(error) = record_frontend_cleanup_diagnostic(&diagnostic_sink, record) {
        let _diagnostic_result = writeln!(
            std::io::stderr(),
            "frontend reaper期限診断の記録に失敗しました: {error:?}"
        );
    }
}

fn release_committed_replacement_reservation(
    guard: &mut TunerServiceRuntime,
    reaper: &FrontendWorkerReaperHandle,
    reservation: &mut Option<FrontendWorkerReplacementReservation>,
) -> Result<(), HalError> {
    reservation.take().map_or(Ok(()), |reservation| {
        reaper
            .release_replacement_reservation(reservation)
            .inspect_err(|_| guard.mark_service_critical())
    })
}

// commitと起動通知・予約解放は同じservice lock内。失敗時に限って停止票を発行し、lock外で回収する。
fn start_frontend_replacement_worker(
    runtime: &SharedRuntime,
    mut guard: impl std::ops::DerefMut<Target = TunerServiceRuntime>,
    kind: FrontendWorkerKind,
    plan: FrontendBackendTunePlan,
    run: impl FnOnce(
            &FrontendWorkerContext,
            FrontendWorkerPreparedSubmitTicket,
            &mut Option<Result<(), HalError>>,
        ) -> Result<(), HalError>
        + Send
        + 'static,
    commit: impl FnOnce(&mut TunerServiceRuntime) -> Result<(), HalError>,
    reaper: &FrontendWorkerReaperHandle,
    reservation: &mut Option<FrontendWorkerReplacementReservation>,
) -> Result<(), HalError> {
    let frontend_id = plan.frontend_id();
    let ticket = guard.frontend_txn().prepare_backend_submit(kind, plan)?;
    let (activation_sender, activation_receiver) = mpsc::sync_channel(1);
    #[cfg(test)]
    let worker_barrier = START_WORKER_TEST_BARRIER.with(|barrier| barrier.borrow_mut().take());
    let worker_job = move |ctx: FrontendWorkerContext, ticket| {
        #[cfg(test)]
        if let Some((resume, cancelled)) = worker_barrier {
            resume.recv_timeout(Duration::from_secs(2)).unwrap();
            cancelled.send(ctx.cancel_pending()).unwrap();
        }
        let mut cleanup_proof = None;
        let result = match activation_receiver.recv() {
            Ok(FrontendWorkerActivation::Run) => run(&ctx, ticket, &mut cleanup_proof),
            Ok(FrontendWorkerActivation::Abort) => complete_prepared_submit_cleanup(ticket),
            Err(_) => {
                let (detail, cleanup_detail) = match kind {
                    FrontendWorkerKind::Tune => (
                        "フロントエンド選局ワーカーの起動チャネルが切断されました",
                        "フロントエンド選局ワーカーの起動チャネル切断後の後片付けにも失敗しました",
                    ),
                    FrontendWorkerKind::Scan => (
                        "フロントエンド走査ワーカーの起動チャネルが切断されました",
                        "フロントエンド走査ワーカーの起動チャネル切断後の後片付けにも失敗しました",
                    ),
                };
                fail_after_cleanup(
                    cleanup_detail,
                    HalError::internal(HalInternalKind::InvariantViolation, detail),
                    complete_prepared_submit_cleanup(ticket),
                )
            }
        };
        frontend_worker_execution_result(result, cleanup_proof)
    };
    let terminal_runtime = Arc::clone(runtime);
    if let Err(start_error) = guard.frontend_txn().start_worker_with_prepared_submit(
        ticket,
        worker_job,
        move |terminal| finish_frontend_worker_execution(&terminal_runtime, terminal),
    ) {
        let error = map_frontend_worker_start_error(start_error);
        let cleanup = guard.frontend_txn().request_worker_stop_for_join(
            frontend_id,
            kind,
            FrontendWorkerCancelReason::StopRequested,
        );
        drop(guard);
        return fail_after_cleanup(
            match kind {
                FrontendWorkerKind::Tune => {
                    "frontend backend preparation cleanup failed after tune worker start failure"
                }
                FrontendWorkerKind::Scan => {
                    "frontend backend preparation cleanup failed after scan worker start failure"
                }
            },
            error,
            frontend_worker_stop_result_from_outcome(&cleanup.complete()),
        );
    }
    if let Err(commit_error) = commit(&mut guard) {
        let (abort_detail, cleanup_detail, abort_cleanup_detail) = match kind {
            FrontendWorkerKind::Tune => (
                "frontend tune worker abort activation failed",
                "frontend backend preparation cleanup failed after tune commit failure",
                "frontend tune worker abort failed after commit failure",
            ),
            FrontendWorkerKind::Scan => (
                "frontend scan worker abort activation failed",
                "frontend backend preparation cleanup failed after scan commit failure",
                "frontend scan worker abort failed after commit failure",
            ),
        };
        let activation_error = activation_sender
            .send(FrontendWorkerActivation::Abort)
            .err()
            .map(|_| HalError::internal(HalInternalKind::InvariantViolation, abort_detail));
        let cleanup = guard.frontend_txn().request_worker_stop_for_join(
            frontend_id,
            kind,
            FrontendWorkerCancelReason::StopRequested,
        );
        drop(guard);
        let mut error = maleicacid_tuner_hal2_common::finish_cleanup_after_primary_failure(
            cleanup_detail,
            commit_error,
            frontend_worker_stop_result_from_outcome(&cleanup.complete()),
        );
        if let Some(activation_error) = activation_error {
            error = compose_primary_cleanup_failure(abort_cleanup_detail, error, activation_error);
        }
        return Err(error);
    }
    activation_sender
        .send(FrontendWorkerActivation::Run)
        .map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                match kind {
                    FrontendWorkerKind::Tune => {
                        "バックエンド起動前にフロントエンド選局ワーカーが終了しました"
                    }
                    FrontendWorkerKind::Scan => {
                        "バックエンド起動前にフロントエンド走査ワーカーが終了しました"
                    }
                },
            )
        })?;
    release_committed_replacement_reservation(&mut guard, reaper, reservation)
}

fn finish_committed_tune_replacement(
    runtime: &SharedRuntime,
    transition: CommittedTuneReplacement,
    outcomes: Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
    reaper: &FrontendWorkerReaperHandle,
    reservation: &mut Option<FrontendWorkerReplacementReservation>,
) -> Result<(), HalError> {
    #[cfg(test)]
    if let Some((entered, resume)) =
        START_BEFORE_PUBLICATION.with(|barrier| barrier.borrow_mut().take())
    {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let terminal_acceptance_result = accept_frontend_worker_terminal_outcomes(runtime, &outcomes);
    let frontend_id = transition.frontend_id;
    let generation = transition.generation;
    let completion_diagnostic_sink = transition.cleanup_diagnostic_sink;
    let target = FrontendWorkerCleanupTarget::object(
        frontend_id,
        transition.object_id,
        transition.object_generation,
    );
    let result = (|| {
        for (_, outcome) in &outcomes {
            if let Some(error) = frontend_worker_stop_failure(outcome) {
                return Err(error);
            }
        }
        let guard = lock_runtime(
            runtime,
            "service runtime lock poisoned while completing tune replacement",
        )?;
        if let Some(stopped_generation) = cancelled_replacement_generation(
            &guard,
            transition.object_id,
            transition.object_generation,
            frontend_id,
            generation,
            "frontend replacement fence changed before old worker exit",
        )? {
            let sink = guard.frontend_worker_cleanup_diagnostic_sink();
            drop(guard);
            return fail_after_cleanup(
                "cancelled frontend replacement power cleanup",
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "frontend replacement was cancelled by a later stop or close",
                ),
                FrontendTuneScanTxn::release_cancelled_replacement_fixed_power(
                    runtime,
                    frontend_id,
                    stopped_generation,
                    &sink,
                ),
            );
        }
        let entry = guard.query().frontend_entry_for_public_id(frontend_id)?;
        FrontendTuneScanTxn::validate_fixed_power_before_begin(&guard, entry)?;
        let backend = entry.backend;
        let plan = FrontendBackendTunePlan::new(
            frontend_id,
            generation,
            backend,
            FrontendDevicePath::new(entry.device_path.clone()),
            transition.request.clone(),
        );
        let runtime_for_worker = Arc::clone(runtime);
        let tune_notifier = transition.tune_notifier;
        start_frontend_replacement_worker(
            runtime,
            guard,
            FrontendWorkerKind::Tune,
            plan,
            move |ctx, ticket, cleanup_proof| {
                run_frontend_backend_tune_submit_worker(
                    runtime_for_worker,
                    ctx,
                    ticket,
                    backend,
                    frontend_id,
                    generation,
                    tune_notifier,
                    cleanup_proof,
                )
            },
            |runtime| {
                runtime.frontend_txn().commit_frontend_tune_after_fence(
                    frontend_id,
                    generation,
                    transition.request,
                )
            },
            reaper,
            reservation,
        )
    })();
    #[cfg(test)]
    if let Some((entered, resume)) =
        START_AFTER_PUBLICATION.with(|barrier| barrier.borrow_mut().take())
    {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let result = combine_terminal_acceptance(
        "frontend worker replacement terminal acceptance failed",
        result,
        terminal_acceptance_result,
    );
    record_frontend_reaper_completion(
        completion_diagnostic_sink,
        target,
        FrontendWorkerKind::Tune,
        generation,
        &outcomes,
        result,
    )
}

pub(crate) fn wait_for_frontend_reaper_release<'a>(
    runtime: &'a SharedRuntime,
    reaper: &FrontendWorkerReaperHandle,
    guard: MutexGuard<'a, TunerServiceRuntime>,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    frontend_id: FrontendRuntimeId,
) -> Result<MutexGuard<'a, TunerServiceRuntime>, HalError> {
    let Some((wait, deadline)) = reaper.begin_release_wait(
        frontend_id,
        guard.capability_snapshot().worker_reaper_deadline_ms,
    )?
    else {
        return Ok(guard);
    };
    drop(guard);
    wait.wait(deadline)?;
    reaper.revalidate_release(runtime, object_id, object_generation, frontend_id, deadline)
}

#[must_use = "置換準備票は完了処理で消費する必要があります"]
struct PreparedFrontendReplacement {
    target: FrontendWorkerCleanupTarget,
    kind: FrontendWorkerKind,
    generation: u64,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
    tickets: Result<
        Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
        FrontendWorkerReaperTicketGroup,
    >,
    preparation_error: Option<HalError>,
    reservation: FrontendWorkerReplacementReservation,
    worker_reaper_deadline: Duration,
    fenced_demux_generations: BoundDemuxGenerationSnapshot,
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(PreparedFrontendReplacement: Clone, Copy);

// 呼出し側が保持するservice lock下で、予約・fence・旧worker停止票・demux境界を準備する。
fn prepare_frontend_worker_replacement(
    guard: &mut TunerServiceRuntime,
    reaper: &FrontendWorkerReaperHandle,
    frontend_id: FrontendRuntimeId,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    kind: FrontendWorkerKind,
    running_scan_generation: Option<u64>,
    is_locked_continuation: bool,
) -> Result<PreparedFrontendReplacement, HalError> {
    let cleanup_diagnostic_sink = guard.frontend_worker_cleanup_diagnostic_sink();
    let generation = guard
        .frontend_txn()
        .prepare_frontend_worker_replacement_generation(frontend_id)?;
    let mut reservation = reaper.reserve_replacement(frontend_id, kind, generation)?;
    let demux_ids = if is_locked_continuation {
        Vec::new()
    } else {
        guard.query().bound_demux_ids_for_replacement(frontend_id)?
    };
    if let Some(running_scan_generation) = running_scan_generation {
        guard.frontend_txn().cancel_frontend_scan_session(
            frontend_id,
            running_scan_generation,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        )?;
    }
    guard
        .frontend_txn()
        .fence_frontend_worker_replacement_generation(frontend_id, generation)?;
    // 置換対象と異種の停止を先に発行する。診断結果の順序も従来通り。
    let other_kind = match kind {
        FrontendWorkerKind::Tune => FrontendWorkerKind::Scan,
        FrontendWorkerKind::Scan => FrontendWorkerKind::Tune,
    };
    let tickets = FrontendWorkerReaperTicketGroup::new(
        [other_kind, kind]
            .into_iter()
            .map(|worker_kind| {
                (
                    worker_kind,
                    guard.frontend_txn().request_worker_stop_for_join(
                        frontend_id,
                        worker_kind,
                        FrontendWorkerCancelReason::SupersededByNewRequest,
                    ),
                )
            })
            .collect(),
    );
    let tickets = tickets.try_complete_immediate();
    let completed = match &tickets {
        Ok(outcomes) => outcomes,
        Err(tickets) => &tickets.completed,
    };
    let mut preparation_error = if let Some(error) = completed
        .iter()
        .find_map(|(_, outcome)| frontend_worker_stop_failure(outcome))
    {
        // 一部の停止結果だけが失敗しても、別の未完停止票を捨てない。
        let error = match guard
            .frontend_txn()
            .mark_frontend_worker_stop_pending_failure(frontend_id, generation, error.clone())
        {
            Ok(()) => error,
            Err(mark) => {
                guard.mark_service_critical();
                compose_primary_cleanup_failure(
                    "frontend replacement worker failure state commit failed",
                    error,
                    mark,
                )
            }
        };
        if tickets.is_err() {
            guard.mark_service_critical();
        }
        Some(
            match crate::object_close_txn::quarantine_object_cascade(
                guard,
                object_id,
                object_generation,
            ) {
                Ok(_) => error,
                Err(cleanup) => {
                    guard.mark_service_critical();
                    compose_primary_cleanup_failure(
                        "frontend quarantine failed after worker stop failure",
                        error,
                        cleanup,
                    )
                }
            },
        )
    } else if is_locked_continuation {
        None
    } else {
        guard
            .reset_bound_demuxes_for_frontend_tune_start(&demux_ids)
            .err()
            .map(|(error, unconfirmed_demux_ids)| {
                let error = match guard.frontend_txn().mark_frontend_boundary_failed(
                    frontend_id,
                    kind,
                    error.clone(),
                ) {
                    Ok(()) => error,
                    Err(mark) => {
                        guard.mark_service_critical();
                        compose_primary_cleanup_failure(
                            "frontend replacement boundary state commit failed",
                            error,
                            mark,
                        )
                    }
                };
                finalize_frontend_boundary_failure(
                    guard,
                    object_id,
                    object_generation,
                    unconfirmed_demux_ids,
                    error,
                )
            })
    };
    let fenced_demux_generations = if tickets.is_err() {
        match guard.query().bound_demux_runtime_generations(frontend_id) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                guard.mark_service_critical();
                preparation_error = Some(match preparation_error {
                    Some(primary) => compose_primary_cleanup_failure(
                        "frontend replacement demux fence snapshot failed",
                        primary,
                        error,
                    ),
                    None => error,
                });
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    if let Some(public_error) = preparation_error.as_mut() {
        if let Err(update) =
            reservation.update_group_value(FrontendWorkerReaperPendingState::CleanupOnly)
        {
            guard.mark_service_critical();
            *public_error = compose_primary_cleanup_failure(
                "frontend replacement cleanup reservation update failed",
                public_error.clone(),
                update,
            );
        }
        if let Err(tickets) = tickets {
            // 開始に失敗しても停止票と予約を切り離さない。開始を再試行せず旧workerだけ回収する。
            let job = frontend_replacement_failure_job(
                FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation),
                kind,
                FrontendReplacementFailure {
                    replacement_generation: generation,
                    cleanup_generation: generation,
                    public_error: public_error.clone(),
                },
                fenced_demux_generations,
                tickets,
                cleanup_diagnostic_sink,
                Instant::now(),
            );
            if let Err(transfer_error) =
                reaper.enqueue_with_replacement_reservation(job, reservation)
            {
                guard.mark_service_critical();
                return Err(compose_primary_cleanup_failure(
                    "frontend replacement preparation failure reaper transfer failed",
                    public_error.clone(),
                    transfer_error,
                ));
            }
            return Err(public_error.clone());
        }
    }
    let worker_reaper_deadline =
        Duration::from_millis(guard.capability_snapshot().worker_reaper_deadline_ms);
    Ok(PreparedFrontendReplacement {
        target: FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation),
        kind,
        generation,
        cleanup_diagnostic_sink,
        tickets,
        preparation_error,
        reservation,
        worker_reaper_deadline,
        fenced_demux_generations,
    })
}

fn finish_prepared_frontend_replacement(
    runtime: &SharedRuntime,
    reaper: &FrontendWorkerReaperHandle,
    prepared: PreparedFrontendReplacement,
    finish: impl FnOnce(
        SharedFrontendWorkerCleanupDiagnostics,
        Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
        &mut Option<FrontendWorkerReplacementReservation>,
    ) -> Result<(), HalError>,
) -> Result<(), HalError> {
    let PreparedFrontendReplacement {
        target,
        kind,
        generation,
        cleanup_diagnostic_sink,
        tickets,
        preparation_error,
        reservation,
        worker_reaper_deadline,
        mut fenced_demux_generations,
    } = prepared;
    let (outcomes, reservation) = match tickets {
        Ok(outcomes) => (outcomes, reservation),
        Err(tickets) => {
            #[cfg(test)]
            wait_before_frontend_reaper_for_test();
            let resource = match kind {
                FrontendWorkerKind::Tune => "frontend tune replacement worker stop",
                FrontendWorkerKind::Scan => "frontend scan replacement worker stop",
            };
            let wait_started_at = Instant::now();
            let (wait_outcome, reservation) = match wait_started_at
                .checked_add(worker_reaper_deadline)
            {
                Some(deadline) => wait_for_replacement_on_reaper(
                    runtime,
                    reaper,
                    reservation,
                    target,
                    kind,
                    generation,
                    &mut fenced_demux_generations,
                    tickets,
                    &cleanup_diagnostic_sink,
                    wait_started_at,
                    deadline,
                    HalError::cleanup_failed(
                        resource,
                        "old worker did not exit before the replacement deadline",
                    ),
                )?,
                None => (
                    FrontendWorkerStopWaitOutcome::Failed {
                        tickets,
                        error: HalError::cleanup_failed(resource, "worker stop deadline overflow"),
                    },
                    reservation,
                ),
            };
            let failure = match wait_outcome {
                FrontendWorkerStopWaitOutcome::Completed(outcomes) => Ok(outcomes),
                FrontendWorkerStopWaitOutcome::TimedOut(tickets) => Err((
                    tickets,
                    wait_started_at,
                    HalError::cleanup_failed(
                        resource,
                        "old worker did not exit before the replacement deadline",
                    ),
                )),
                FrontendWorkerStopWaitOutcome::Failed { tickets, error } => {
                    Err((tickets, Instant::now(), error))
                }
            };
            match failure {
                Ok(outcomes) => (outcomes, reservation),
                Err((tickets, failed_at, error)) => {
                    return Err(transfer_frontend_replacement_wait_failure(
                        runtime,
                        reaper,
                        reservation,
                        target,
                        kind,
                        generation,
                        fenced_demux_generations,
                        tickets,
                        cleanup_diagnostic_sink,
                        failed_at,
                        error,
                    ));
                }
            }
        }
    };
    let mut reservation = Some(reservation);
    let result = if let Some(primary) = preparation_error {
        let accepted = accept_frontend_worker_terminal_outcomes(runtime, &outcomes);
        let result = fail_after_cleanup(
            "frontend replacement preparation and terminal acceptance failed",
            primary,
            accepted,
        );
        record_frontend_reaper_completion(
            cleanup_diagnostic_sink,
            target,
            kind,
            generation,
            &outcomes,
            result,
        )
    } else {
        finish(cleanup_diagnostic_sink, outcomes, &mut reservation)
    };
    finish_replacement_with_reservation(runtime, reaper, reservation, result)
}

#[cfg(test)]
const _: fn(
    &SharedRuntime,
    &FrontendWorkerReaperHandle,
    PreparedFrontendReplacement,
    fn(
        SharedFrontendWorkerCleanupDiagnostics,
        Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
        &mut Option<FrontendWorkerReplacementReservation>,
    ) -> Result<(), HalError>,
) -> Result<(), HalError> = finish_prepared_frontend_replacement;

pub(crate) fn start_frontend_backend_tune_worker(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    request: FrontendTuneRequest,
    tune_notifier: FrontendTuneNotifier,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let reaper = ensure_frontend_worker_reaper(&runtime)?;
    let mut guard = lock_runtime(&runtime, "service runtime lock poisoned")?;
    let frontend_id = dispatch.consume_for_frontend(&guard, object_id, object_generation)?;
    guard = wait_for_frontend_reaper_release(
        &runtime,
        &reaper,
        guard,
        object_id,
        object_generation,
        frontend_id,
    )?;
    let entry = guard.validate_frontend_request_for_id(frontend_id, &request)?;
    FrontendTuneScanTxn::validate_fixed_power_before_begin(&guard, entry)?;
    if let Some(generation) = guard
        .frontend_txn()
        .stable_locked_tune_reentry_generation(frontend_id, &request)?
    {
        drop(guard);
        deliver_committed_tune_notification(
            &runtime,
            &tune_notifier,
            frontend_id,
            generation,
            FrontendTuneNotification::Locked,
        )?;
        return Ok(());
    }

    let running_scan_generation = {
        let query = guard.query();
        let frontend = query.frontend_runtime(frontend_id)?;
        frontend
            .active_scan_session()
            .filter(|session| session.phase() == FrontendScanPhase::Running)
            .map(|_| frontend.generation())
    };
    let prepared = prepare_frontend_worker_replacement(
        &mut guard,
        &reaper,
        frontend_id,
        object_id,
        object_generation,
        FrontendWorkerKind::Tune,
        running_scan_generation,
        false,
    )?;
    let generation = prepared.generation;
    drop(guard);

    finish_prepared_frontend_replacement(
        &runtime,
        &reaper,
        prepared,
        |cleanup_diagnostic_sink, outcomes, reservation| {
            finish_committed_tune_replacement(
                &runtime,
                CommittedTuneReplacement {
                    object_id,
                    object_generation,
                    frontend_id,
                    generation,
                    request,
                    tune_notifier,
                    cleanup_diagnostic_sink,
                },
                outcomes,
                &reaper,
                reservation,
            )
        },
    )
}

fn run_frontend_backend_scan_session_worker(
    runtime: SharedRuntime,
    ctx: &FrontendWorkerContext,
    backend: FrontendBackendKind,
    device_path: FrontendDevicePath,
    initial_ticket: FrontendWorkerPreparedSubmitTicket,
    target_for_worker: FrontendWorkerCleanupTarget,
    scan_notifier: FrontendScanNotifier,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
    stopped_worker_generation: Option<u64>,
    cleanup_proof: &mut Option<Result<(), HalError>>,
) -> Result<(), HalError> {
    let mut ticket = initial_ticket;
    loop {
        *cleanup_proof = None;
        if ctx.cancel_requested() {
            return complete_prepared_submit_cleanup(ticket);
        }
        let terminal_deadline = frontend_terminal_deadline_at(Instant::now(), backend)?;
        let session = match ticket.submit() {
            Ok(Ok(session)) => session,
            Ok(Err(failure)) if failure.rollback_succeeded => {
                let primary = failure.error.clone();
                let mut guard = match lock_runtime(
                    &runtime,
                    "service runtime lock poisoned while recording rejected scan submission",
                ) {
                    Ok(guard) => guard,
                    Err(lock_error) => {
                        let error = finish_scan_submit_record_lock_failure(
                            cleanup_diagnostic_sink,
                            primary,
                            lock_error,
                            "frontend scan submission failure marking failed",
                            target_for_worker,
                            stopped_worker_generation,
                            ctx.generation(),
                        );
                        return Err(error);
                    }
                };
                if let Err(record_error) = guard
                    .frontend_txn()
                    .record_completed_frontend_scan_submit_failure(ctx.frontend_id(), failure)
                {
                    return Err(compose_primary_cleanup_failure(
                        "frontend scan submit失敗の記録に失敗しました",
                        primary,
                        record_error,
                    ));
                }
                // rollback済みbackend submit失敗が旧generationから遅延到着した場合は、
                // historical diagnosticだけを保存し、現generationの状態やcleanup ownershipを変更しない。
                return Ok(());
            }
            Ok(Err(failure)) => {
                let primary_error = failure.error.clone();
                let step = failure.step;
                let rollback_failure = failure.rollback_failure.clone();
                let primary = failure.into_error();
                let mut guard = match lock_runtime(
                    &runtime,
                    "service runtime lock poisoned while marking scan backend failure",
                ) {
                    Ok(guard) => guard,
                    Err(lock_error) => {
                        let error = finish_scan_submit_record_lock_failure(
                            cleanup_diagnostic_sink,
                            primary,
                            lock_error,
                            "frontend scan backend failure marking failed",
                            target_for_worker,
                            stopped_worker_generation,
                            ctx.generation(),
                        );
                        return Err(error);
                    }
                };
                if let Err(diagnostic_error) = guard
                    .frontend_txn()
                    .record_frontend_backend_failure_diagnostic(
                        ctx.frontend_id(),
                        ctx.generation(),
                        step,
                        primary_error,
                        rollback_failure,
                    )
                {
                    return Err(compose_primary_cleanup_failure(
                        "frontend scan backend failure diagnostic record failed",
                        primary,
                        diagnostic_error,
                    ));
                }
                if let Err(mark_error) = guard
                    .frontend_txn()
                    .mark_frontend_scan_session_backend_failed(ctx.frontend_id(), ctx.generation())
                {
                    return Err(compose_primary_cleanup_failure(
                        "frontend scan backend failure marking failed",
                        primary,
                        mark_error,
                    ));
                }
                return Err(primary);
            }
            Err(start_error) => {
                let mut guard = lock_runtime(
                    &runtime,
                    "service runtime lock poisoned while recording scan submit owner failure",
                )?;
                if let Err(mark_error) = guard
                    .frontend_txn()
                    .mark_frontend_scan_submit_rejected_after_boundary(
                        ctx.frontend_id(),
                        ctx.generation(),
                        start_error.clone(),
                    )
                {
                    return Err(compose_primary_cleanup_failure(
                        "frontend scan submit owner failure state commit failed",
                        start_error,
                        mark_error,
                    ));
                }
                return Err(start_error);
            }
        };
        let mut signal_state = FrontendSignalState::NoSignal;
        let mut locked_stream_ids = None;
        let body_result = (|| {
            let lock_outcome = wait_for_frontend_qualified_lock(
                &runtime,
                ctx,
                &session,
                terminal_deadline,
                ctx.frontend_id(),
                ctx.generation(),
            )?;
            match lock_outcome {
                FrontendLockWaitOutcome::Locked => {
                    signal_state = FrontendSignalState::Locked;
                    locked_stream_ids = observe_and_record_frontend_stream_id_list_for_scan(
                        &runtime,
                        ctx,
                        &session,
                        ctx.frontend_id(),
                        ctx.generation(),
                    )?;
                }
                FrontendLockWaitOutcome::NoSignal | FrontendLockWaitOutcome::Cancelled => {}
            }
            Ok(())
        })();
        finish_backend_session_after_worker_body(
            ctx,
            session,
            body_result,
            ctx.cancel_reason(),
            None,
            cleanup_proof,
        )?;
        if ctx.cancel_requested() {
            return Ok(());
        }
        if signal_state == FrontendSignalState::Locked {
            commit_and_deliver_frontend_scan_lock(
                &runtime,
                &scan_notifier,
                ctx.frontend_id(),
                ctx.generation(),
                locked_stream_ids,
            )?;
            return Ok(());
        }
        let mut guard = lock_runtime(
            &runtime,
            "service runtime lock poisoned while advancing scan session",
        )?;
        if ctx.cancel_pending() {
            drop(guard);
            ctx.cancel_requested();
            return Ok(());
        }
        let Some(candidate) = guard
            .frontend_txn()
            .advance_frontend_scan_session_after_candidate(ctx.frontend_id(), ctx.generation())?
        else {
            drop(guard);
            deliver_committed_scan_notification(
                &runtime,
                &scan_notifier,
                ctx.frontend_id(),
                ctx.generation(),
                FrontendScanNotification::End,
            )?;
            return Ok(());
        };
        let plan = FrontendBackendTunePlan::new(
            ctx.frontend_id(),
            ctx.generation(),
            backend,
            device_path.clone(),
            candidate,
        );
        ticket = guard
            .frontend_txn()
            .prepare_backend_submit(FrontendWorkerKind::Scan, plan)?;
    }
}

struct CommittedScanReplacement {
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    frontend_id: FrontendRuntimeId,
    generation: u64,
    scan_request: FrontendScanRequest,
    candidates: Vec<FrontendTuneRequest>,
    locked_continuation: bool,
    scan_notifier: FrontendScanNotifier,
    cleanup_diagnostic_sink: SharedFrontendWorkerCleanupDiagnostics,
}

fn finish_committed_scan_replacement(
    runtime: &SharedRuntime,
    transition: CommittedScanReplacement,
    outcomes: Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
    reaper: &FrontendWorkerReaperHandle,
    reservation: &mut Option<FrontendWorkerReplacementReservation>,
    fixed_power: &mut Option<FrontendFixedPowerPreparation>,
) -> Result<(), HalError> {
    let terminal_acceptance_result = accept_frontend_worker_terminal_outcomes(runtime, &outcomes);
    let frontend_id = transition.frontend_id;
    let generation = transition.generation;
    let completion_diagnostic_sink = transition.cleanup_diagnostic_sink;
    let target = FrontendWorkerCleanupTarget::object(
        frontend_id,
        transition.object_id,
        transition.object_generation,
    );
    let stopped_worker_generation = first_reaped_worker_generation(&outcomes);
    let result = (|| {
        for (_, outcome) in &outcomes {
            if let Some(error) = frontend_worker_stop_failure(outcome) {
                return Err(error);
            }
        }
        let mut guard = crate::frontend_ops::LockedScanReplacement::lock(
            runtime,
            "service runtime lock poisoned while completing scan replacement",
        )?;
        if let Some(stopped_generation) = cancelled_replacement_generation(
            &guard,
            transition.object_id,
            transition.object_generation,
            frontend_id,
            generation,
            "frontend scan fence changed before old worker exit",
        )? {
            let sink = guard.frontend_worker_cleanup_diagnostic_sink();
            drop(guard);
            return fail_after_cleanup(
                "cancelled frontend replacement power cleanup",
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "frontend scan replacement was cancelled by a later stop or close",
                ),
                FrontendTuneScanTxn::release_cancelled_replacement_fixed_power(
                    runtime,
                    frontend_id,
                    stopped_generation,
                    &sink,
                ),
            );
        }
        if transition.locked_continuation {
            let continuation = FrontendTuneScanTxn::complete_locked_scan_continuation(
                &mut guard,
                frontend_id,
                generation,
                transition.scan_request,
                transition.candidates,
            )?;
            let reservation_result =
                release_committed_replacement_reservation(&mut guard, reaper, reservation);
            drop(guard);
            // 予約精算失敗でも発行済み継続票を捨てない。既存の後片付け義務・世代の
            // 照合に従って解放可能な給電だけを回収し、END通知は行わず元の失敗を返す。
            let delivered = reservation_result.and_then(|()| {
                #[cfg(test)]
                if let Some((ready, proceed)) =
                    SCAN_CONTINUATION_BEFORE_END.with(|barrier| barrier.borrow_mut().take())
                {
                    ready.send(()).unwrap();
                    proceed.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                // 継続ENDは新しい物理探索の終端ではない。旧workerの解放未試行の
                // 証跡を引き継ぐ。試行済みの記録も保持し、失敗したOFFを再試行しない。
                FrontendTuneScanTxn::accept_operation_event(
                    runtime,
                    frontend_id,
                    generation,
                    FrontendOperationEvent::Scan {
                        notifier: transition.scan_notifier,
                        notification: FrontendScanNotification::End,
                    },
                )
                .map(|_| ())
            });
            return FrontendTuneScanTxn::finish_fixed_power_after_begin(
                fixed_power
                    .take()
                    .unwrap_or(FrontendFixedPowerPreparation::NotRequired),
                delivered,
                Some(continuation),
            );
        }
        let entry = guard.query().frontend_entry_for_public_id(frontend_id)?;
        FrontendTuneScanTxn::validate_fixed_power_before_begin(&guard, entry)?;
        let first_candidate = transition.candidates.first().cloned().ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend scan candidate list is empty after preflight",
            )
        })?;
        let runtime_for_worker = Arc::clone(runtime);
        let backend = entry.backend;
        let device_path = FrontendDevicePath::new(entry.device_path.clone());
        let plan = FrontendBackendTunePlan::new(
            frontend_id,
            generation,
            backend,
            device_path.clone(),
            first_candidate,
        );
        let scan_notifier = transition.scan_notifier;
        let cleanup_diagnostic_sink = completion_diagnostic_sink.clone();
        start_frontend_replacement_worker(
            runtime,
            guard,
            FrontendWorkerKind::Scan,
            plan,
            move |ctx, ticket, cleanup_proof| {
                run_frontend_backend_scan_session_worker(
                    runtime_for_worker,
                    ctx,
                    backend,
                    device_path,
                    ticket,
                    target,
                    scan_notifier,
                    cleanup_diagnostic_sink,
                    stopped_worker_generation,
                    cleanup_proof,
                )
            },
            |runtime| {
                runtime.frontend_txn().commit_frontend_scan_after_fence(
                    frontend_id,
                    generation,
                    transition.scan_request,
                    transition.candidates,
                )
            },
            reaper,
            reservation,
        )
    })();
    let result = combine_terminal_acceptance(
        "frontend worker replacement terminal acceptance failed",
        result,
        terminal_acceptance_result,
    );
    record_frontend_reaper_completion(
        completion_diagnostic_sink,
        target,
        FrontendWorkerKind::Scan,
        generation,
        &outcomes,
        result,
    )
}

pub(crate) fn start_frontend_backend_scan_session_worker(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    scan_request: FrontendScanRequest,
    candidates: Vec<FrontendTuneRequest>,
    scan_notifier: FrontendScanNotifier,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let mut fixed_power = None;
    let result = start_frontend_backend_scan_session_worker_impl(
        runtime,
        object_id,
        object_generation,
        scan_request,
        candidates,
        scan_notifier,
        dispatch,
        &mut fixed_power,
    );
    match fixed_power {
        Some(preparation) => {
            FrontendTuneScanTxn::finish_fixed_power_after_begin(preparation, result, None)
        }
        None => result,
    }
}

fn start_frontend_backend_scan_session_worker_impl(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    scan_request: FrontendScanRequest,
    candidates: Vec<FrontendTuneRequest>,
    scan_notifier: FrontendScanNotifier,
    dispatch: ObjectMethodExecutionToken,
    fixed_power: &mut Option<FrontendFixedPowerPreparation>,
) -> Result<(), HalError> {
    let reaper = ensure_frontend_worker_reaper(&runtime)?;
    let mut guard = lock_runtime(&runtime, "service runtime lock poisoned")?;
    let frontend_id = dispatch.consume_for_frontend(&guard, object_id, object_generation)?;
    let (running_scan_generation, is_locked_continuation) = loop {
        guard = wait_for_frontend_reaper_release(
            &runtime,
            &reaper,
            guard,
            object_id,
            object_generation,
            frontend_id,
        )?;
        let entry = guard.validate_frontend_request_for_id(frontend_id, &scan_request.1)?;
        let query = guard.query();
        let frontend = query.frontend_runtime(frontend_id)?;
        let is_locked_continuation = frontend.is_locked_scan_continuation(&scan_request);
        // 継続ENDは物理探索を行わない。現世代の判定からfenceまで状態ロックを維持する。
        if is_locked_continuation || fixed_power.is_some() {
            if !is_locked_continuation {
                FrontendTuneScanTxn::validate_fixed_power_before_begin(&guard, entry)?;
            }
            let running_scan_generation = frontend
                .active_scan_session()
                .filter(|session| session.phase() == FrontendScanPhase::Running)
                .map(|_| frontend.generation());
            break (running_scan_generation, is_locked_continuation);
        }
        drop(guard);
        #[cfg(test)]
        if let Some((ready, proceed)) =
            SCAN_BEFORE_POWER_PREPARATION.with(|barrier| barrier.borrow_mut().take())
        {
            ready.send(()).unwrap();
            proceed.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let preparation = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
            &runtime,
            object_id,
            object_generation,
            Some(&scan_request),
        )?;
        // skip時は、runtime lock再取得後に必ず継続条件を再確認する。
        if !matches!(
            preparation,
            FrontendFixedPowerPreparation::LockedScanContinuation
        ) {
            *fixed_power = Some(preparation);
        }
        #[cfg(test)]
        if let Some((ready, proceed)) =
            SCAN_AFTER_POWER_PREPARATION.with(|barrier| barrier.borrow_mut().take())
        {
            ready.send(()).unwrap();
            proceed.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        guard = lock_runtime(
            &runtime,
            "frontend scan power preparation runtime lock poisoned",
        )?;
        let revalidated_frontend_id =
            resolve_frontend_object_for_method(&guard, object_id, object_generation)?;
        if revalidated_frontend_id != frontend_id {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend endpoint changed during scan power preparation",
            ));
        }
    };
    let prepared = prepare_frontend_worker_replacement(
        &mut guard,
        &reaper,
        frontend_id,
        object_id,
        object_generation,
        FrontendWorkerKind::Scan,
        running_scan_generation,
        is_locked_continuation,
    )?;
    let generation = prepared.generation;
    drop(guard);

    finish_prepared_frontend_replacement(
        &runtime,
        &reaper,
        prepared,
        |cleanup_diagnostic_sink, outcomes, reservation| {
            finish_committed_scan_replacement(
                &runtime,
                CommittedScanReplacement {
                    object_id,
                    object_generation,
                    frontend_id,
                    generation,
                    scan_request,
                    candidates,
                    locked_continuation: is_locked_continuation,
                    scan_notifier,
                    cleanup_diagnostic_sink,
                },
                outcomes,
                &reaper,
                reservation,
                fixed_power,
            )
        },
    )
}

fn combine_terminal_acceptance(
    context: &'static str,
    result: Result<(), HalError>,
    acceptance: Result<(), HalError>,
) -> Result<(), HalError> {
    match result {
        Ok(()) => acceptance,
        Err(primary) => fail_after_cleanup(context, primary, acceptance),
    }
}

fn record_frontend_stop_reaper_completion(
    runtime: &SharedRuntime,
    sink: SharedFrontendWorkerCleanupDiagnostics,
    target: FrontendWorkerCleanupTarget,
    kind: FrontendWorkerKind,
    generation: u64,
    outcomes: Vec<(FrontendWorkerKind, FrontendWorkerStopOutcome)>,
    terminal_acceptance_result: Result<(), HalError>,
) {
    let outcome = outcomes
        .iter()
        .find(|(outcome_kind, _)| *outcome_kind == kind)
        .map(|(_, outcome)| outcome);
    let worker_result = match outcome {
        Some(outcome) => frontend_worker_stop_result_from_outcome(outcome),
        None => Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "frontend reaper completion omitted the requested worker kind",
        )),
    };
    let result = worker_result.clone();
    let mut result = combine_terminal_acceptance(
        "frontend worker stop terminal acceptance failed",
        result,
        terminal_acceptance_result,
    );
    if result.is_err() {
        if let (Some(object_id), Some(object_generation)) =
            (target.object_id(), target.object_generation())
        {
            let quarantine_result = match lock_runtime(runtime, "frontend reaper quarantine") {
                Ok(mut guard) => {
                    let owner_generation_is_present = guard
                        .object_table()
                        .entry(object_id)
                        .is_some_and(|entry| entry.generation == object_generation);
                    if owner_generation_is_present {
                        crate::object_close_txn::quarantine_object_cascade(
                            &mut guard,
                            object_id,
                            object_generation,
                        )
                        .map(|_| ())
                    } else {
                        Ok(())
                    }
                }
                Err(error) => Err(error),
            };
            if let Err(quarantine_error) = quarantine_result {
                result = Err(match result {
                    Ok(()) => quarantine_error,
                    Err(primary) => compose_primary_cleanup_failure(
                        "frontend quarantine failed after worker reaper completion",
                        primary,
                        quarantine_error,
                    ),
                });
            }
        }
    }
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
        target,
        kind,
        outcome.and_then(frontend_worker_stop_outcome_generation),
        worker_result,
    ));
    report.push(FrontendWorkerCleanupStepOutcome::complete_stop_object(
        target,
        kind,
        outcome.and_then(frontend_worker_stop_outcome_generation),
        result.clone(),
    ));
    // 給電解放は実際の操作結果を独立した工程で保存する。
    let result = result.and_then(|()| {
        let release = FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
            runtime,
            target.frontend_id(),
            generation,
        );
        if let Some(outcome) = release.diagnostic_result() {
            report.push(FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                target,
                operation_generation: generation,
                result: outcome.clone(),
            });
        }
        release.into_result()
    });
    record_frontend_cleanup_diagnostic_preserving_result(
        &sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion,
            target,
            report,
            result.err(),
        ),
    );
}

fn finalize_frontend_boundary_failure(
    guard: &mut TunerServiceRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    unconfirmed_demux_ids: &[crate::registry::DemuxRuntimeId],
    primary: HalError,
) -> HalError {
    let fenced = unconfirmed_demux_ids
        .iter()
        .copied()
        .try_fold(true, |fenced, id| {
            match guard.registry().demux_runtime(id) {
                Some(demux) => demux
                    .old_stream_outputs_fenced()
                    .map(|current| fenced && current)
                    .map_err(crate::boot::demux_runtime_error_to_hal),
                None => Ok(false),
            }
        });
    if matches!(fenced, Ok(true)) {
        primary
    } else {
        let primary = match fenced {
            Err(error) => compose_primary_cleanup_failure(
                "frontend output fence verification failed",
                primary,
                error,
            ),
            Ok(_) => primary,
        };
        match crate::object_close_txn::quarantine_object_cascade(
            guard,
            object_id,
            object_generation,
        ) {
            Ok(_) => primary,
            Err(cleanup) => {
                guard.mark_service_critical();
                compose_primary_cleanup_failure(
                    "frontend quarantine failed after stop boundary failure",
                    primary,
                    cleanup,
                )
            }
        }
    }
}

fn stop_frontend_boundary(
    guard: &mut TunerServiceRuntime,
    frontend_id: FrontendRuntimeId,
    kind: FrontendWorkerKind,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    worker_generation: Option<u64>,
) -> Result<(), HalError> {
    let target = FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation);
    let result = match kind {
        FrontendWorkerKind::Tune => guard
            .frontend_txn()
            .stop_frontend_live_data_and_unbind(frontend_id),
        FrontendWorkerKind::Scan => guard
            .frontend_txn()
            .clear_frontend_live_reader_descriptor_and_idle(frontend_id),
    };
    // 未解除のDemuxの出力を照合する。旧Frontend世代はすでに遮断済みである。
    let result = result.map_err(|primary| {
        let unconfirmed_demux_ids = guard.registry().frontend_bound_demux_ids(frontend_id);
        finalize_frontend_boundary_failure(
            guard,
            object_id,
            object_generation,
            &unconfirmed_demux_ids,
            primary,
        )
    });
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
        target,
        kind,
        worker_generation,
        Ok(()),
    ));
    let (diagnostic_kind, step) = match kind {
        FrontendWorkerKind::Tune => (
            FrontendWorkerCleanupDiagnosticKind::StopTuneObject,
            FrontendWorkerCleanupStepOutcome::stop_live_data_and_unbind(target, result.clone()),
        ),
        FrontendWorkerKind::Scan => (
            FrontendWorkerCleanupDiagnosticKind::StopScanObject,
            FrontendWorkerCleanupStepOutcome::clear_live_reader_descriptor(target, result.clone()),
        ),
    };
    report.push(step);
    record_frontend_cleanup_diagnostic_preserving_result(
        &guard.frontend_worker_cleanup_diagnostic_sink(),
        FrontendWorkerCleanupDiagnosticRecord::new(
            diagnostic_kind,
            target,
            report,
            result.clone().err(),
        ),
    );
    result
}

fn stop_frontend_object_without_join(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    kind: FrontendWorkerKind,
    reason: FrontendWorkerCancelReason,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    #[cfg(test)]
    if let Some((ready, proceed)) = STOP_BEFORE_LOCK.with(|barrier| barrier.borrow_mut().take()) {
        ready.send(()).unwrap();
        proceed.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let reaper = ensure_frontend_worker_reaper(&runtime)?;
    let mut guard = lock_runtime(&runtime, "service runtime lock poisoned")?;
    let frontend_id = dispatch.consume_for_frontend(&guard, object_id, object_generation)?;
    if let Some((failed_kind, error)) = guard
        .query()
        .frontend_runtime(frontend_id)?
        .stop_boundary_failure()
    {
        // 失敗した同種停止の再呼出しを成功とせず、異種停止で境界失敗を消さない。
        return if kind == failed_kind {
            Err(error.clone())
        } else {
            Ok(())
        };
    }
    let replacement_generation = match reaper.pending_state(frontend_id, kind)? {
        FrontendWorkerReaperPendingState::NotPending => None,
        FrontendWorkerReaperPendingState::CleanupOnly => return Ok(()),
        FrontendWorkerReaperPendingState::Replacement(replacement_kind, generation)
            if replacement_kind == kind =>
        {
            Some(generation)
        }
        FrontendWorkerReaperPendingState::Replacement(_, _) => return Ok(()),
    };
    #[cfg(test)]
    if let Some((ready, proceed)) =
        STOP_AFTER_PENDING_LOOKUP.with(|barrier| barrier.borrow_mut().take())
    {
        ready.send(()).unwrap();
        proceed.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let (current_generation, state, scan_session) = {
        let query = guard.query();
        let frontend = query.frontend_runtime(frontend_id)?;
        (
            frontend.generation(),
            frontend.state(),
            frontend
                .active_scan_session()
                .map(|session| (session.generation(), session.phase())),
        )
    };
    // Idleに移った直後も現世代の別種ワーカーは終端通知・後片付けを行い得る。
    // 種別・世代の照合から停止対象の世代遮断まで同じ状態ロックで確定する。
    if let Some(generation) = replacement_generation {
        // 既に取り消した開始世代を再びfenceしない。予約には変更権限を取得しない。
        if current_generation != generation {
            return Ok(());
        }
    } else {
        let other_kind = match kind {
            FrontendWorkerKind::Tune => FrontendWorkerKind::Scan,
            FrontendWorkerKind::Scan => FrontendWorkerKind::Tune,
        };
        // 別種の回収義務が残る間は旧世代を維持し、その完了に給電解放を任せる。
        if reaper.pending_state(frontend_id, other_kind)?
            == FrontendWorkerReaperPendingState::CleanupOnly
        {
            return Ok(());
        }
        let other_operation_current = match (kind, state) {
            (FrontendWorkerKind::Tune, FrontendRuntimeState::Scanning { .. })
            | (FrontendWorkerKind::Scan, FrontendRuntimeState::Tuning { .. }) => true,
            (FrontendWorkerKind::Tune, FrontendRuntimeState::Idle) => {
                scan_session.is_some_and(|(generation, phase)| {
                    generation == current_generation
                        && matches!(
                            phase,
                            FrontendScanPhase::LockedReported | FrontendScanPhase::Completed
                        )
                })
            }
            _ => false,
        };
        if other_operation_current
            || guard
                .frontend_txn()
                .has_uncollected_frontend_cleanup(frontend_id, Some(other_kind))
        {
            return Ok(());
        }
    }
    let generation = guard
        .frontend_txn()
        .prepare_frontend_worker_replacement_generation(frontend_id)?;
    if kind == FrontendWorkerKind::Scan
        && scan_session.is_some_and(|(_, phase)| phase == FrontendScanPhase::Running)
    {
        guard.frontend_txn().cancel_frontend_scan_session(
            frontend_id,
            current_generation,
            reason,
        )?;
    }
    guard
        .frontend_txn()
        .fence_frontend_worker_replacement_generation(frontend_id, generation)?;
    if replacement_generation.is_some() {
        // 取消はFrontendの世代遮断だけで確定する。旧workerの予約は所有者に残す。
        return stop_frontend_boundary(
            &mut guard,
            frontend_id,
            kind,
            object_id,
            object_generation,
            None,
        );
    }
    let ticket = guard
        .frontend_txn()
        .request_worker_stop_for_join(frontend_id, kind, reason);
    let worker_generation = ticket.worker_generation();
    let tickets = FrontendWorkerReaperTicketGroup::new(vec![(kind, ticket)]);
    let tickets = match tickets.try_complete_immediate() {
        Ok(outcomes) => {
            if let Some(error) = outcomes
                .iter()
                .find_map(|(_, outcome)| frontend_worker_stop_failure(outcome))
            {
                let public_error = match crate::object_close_txn::quarantine_object_cascade(
                    &mut guard,
                    object_id,
                    object_generation,
                ) {
                    Ok(_) => error,
                    Err(quarantine_error) => {
                        guard.mark_service_critical();
                        compose_primary_cleanup_failure(
                            "frontend quarantine failed after stop worker failure",
                            error,
                            quarantine_error,
                        )
                    }
                };
                return Err(public_error);
            }
            Ok(outcomes)
        }
        Err(tickets) => Err(tickets),
    };
    let target = FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation);
    let boundary_result = stop_frontend_boundary(
        &mut guard,
        frontend_id,
        kind,
        object_id,
        object_generation,
        worker_generation,
    );
    let cleanup_diagnostic_sink = guard.frontend_worker_cleanup_diagnostic_sink();
    let fenced_demux_generations = if tickets.is_err() {
        match guard.query().bound_demux_runtime_generations(frontend_id) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                guard.mark_service_critical();
                drop(tickets);
                return Err(error);
            }
        }
    } else {
        Vec::new()
    };
    // 回収予約を世代遮断と同じ状態ロック内で公開し、別種stopが
    // worker移管から予約までの間に世代を更新しないようにする。
    let reservation = if tickets.is_err() {
        match reaper.runtime.reserve_pending([(
            (frontend_id, kind),
            FrontendWorkerReaperPendingState::CleanupOnly,
        )]) {
            Ok(reservation) => Some(reservation),
            Err(error) => {
                guard.mark_service_critical();
                drop(guard);
                drop(tickets);
                return Err(error);
            }
        }
    } else {
        None
    };
    drop(guard);

    match tickets {
        Ok(outcomes) => {
            let terminal_acceptance = accept_frontend_worker_terminal_outcomes(&runtime, &outcomes);
            record_frontend_stop_reaper_completion(
                &runtime,
                cleanup_diagnostic_sink,
                target,
                kind,
                generation,
                outcomes,
                terminal_acceptance,
            )
        }
        Err(tickets) => {
            #[cfg(test)]
            wait_before_frontend_reaper_for_test();
            let completion_sink = cleanup_diagnostic_sink.clone();
            let deadline_diagnostic_sink = cleanup_diagnostic_sink;
            let job = FrontendWorkerReaperJob {
                caller: None,
                keys: vec![(frontend_id, kind)],

                tickets,
                accepted_completed: 0,
                acceptance_failure: None,
                transferred_at: Instant::now(),
                deadline_action: Some(Box::new(move |runtime, _, terminal_error| {
                    handle_frontend_worker_reaper_deadline(
                        runtime,
                        target,
                        generation,
                        fenced_demux_generations,
                        deadline_diagnostic_sink,
                        terminal_error,
                        |error| {
                            FrontendWorkerCleanupStepOutcome::complete_stop_object(
                                target,
                                kind,
                                worker_generation,
                                Err(error),
                            )
                        },
                    );
                })),
                completion_action: Box::new(move |runtime, outcomes, terminal_acceptance| {
                    record_frontend_stop_reaper_completion(
                        runtime,
                        completion_sink,
                        target,
                        kind,
                        generation,
                        outcomes,
                        terminal_acceptance,
                    );
                }),
            };
            let reservation = reservation.ok_or_else(|| {
                TunerServiceRuntime::mark_shared_service_critical(&runtime);
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend stop reaper reservation missing",
                )
            })?;
            if let Err(error) = reaper.runtime.enqueue_with_reservation(job, reservation) {
                TunerServiceRuntime::mark_shared_service_critical(&runtime);
                return Err(error);
            }
        }
    }
    boundary_result
}

pub(crate) fn stop_frontend_tune_object(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    reason: FrontendWorkerCancelReason,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    stop_frontend_object_without_join(
        runtime,
        object_id,
        object_generation,
        FrontendWorkerKind::Tune,
        reason,
        dispatch,
    )
}

pub(crate) fn stop_frontend_scan_object(
    runtime: SharedRuntime,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    reason: FrontendWorkerCancelReason,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    stop_frontend_object_without_join(
        runtime,
        object_id,
        object_generation,
        FrontendWorkerKind::Scan,
        reason,
        dispatch,
    )
}

fn append_owner_loss_lnb_report(
    report: &mut FrontendWorkerCleanupExecutionReport,
    target: FrontendWorkerCleanupTarget,
    lnb_report: crate::lnb_ops::OwnerLossLnbCloseReport,
) -> Vec<i32> {
    use crate::lnb_ops::OwnerLossLnbCloseReport;
    use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
    match lnb_report {
        OwnerLossLnbCloseReport::EnumerationFailed(error) => {
            report.push(FrontendWorkerCleanupStepOutcome::EnumerateOwnedLnbs {
                target,
                result: Err(error),
            });
            Vec::new()
        }
        OwnerLossLnbCloseReport::Enumerated {
            lnb_outcomes,
            assignment_release_error,
        } => {
            let mut closed_lnb_ids = Vec::with_capacity(lnb_outcomes.len());
            for (lnb_id, result) in lnb_outcomes {
                if matches!(result, Ok(LnbRuntimeState::Closed)) {
                    closed_lnb_ids.push(lnb_id.0);
                }
                report.push(FrontendWorkerCleanupStepOutcome::close_owned_lnb(
                    target,
                    lnb_id,
                    result.map(|_| ()),
                ));
            }
            if let Some(error) = assignment_release_error {
                report.push(
                    FrontendWorkerCleanupStepOutcome::ReleaseFrontendLnbAssignment {
                        target,
                        result: Err(error),
                    },
                );
            }
            closed_lnb_ids
        }
    }
}

#[test]
fn owner_loss_diagnostic_keeps_frontend_failure_separate_from_lnb_results() {
    use crate::lnb_ops::OwnerLossLnbCloseReport;
    use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
    let target = FrontendWorkerCleanupTarget::object(
        FrontendRuntimeId(1),
        AidlObjectId(2),
        AidlObjectGeneration(3),
    );
    let lock_error = HalError::ServiceRuntimeLockPoisoned {
        operation: "test lock",
    };
    let prior_error = HalError::Unsupported("prior worker cleanup");
    for prior_failure in [false, true] {
        for final_failure in [false, true] {
            let mut report = FrontendWorkerCleanupExecutionReport::new();
            report.push(
                FrontendWorkerCleanupStepOutcome::close_frontend_workers_and_live_data(
                    target,
                    if prior_failure {
                        Err(prior_error.clone())
                    } else {
                        Ok(())
                    },
                ),
            );
            let lnb_report = if final_failure {
                OwnerLossLnbCloseReport::Enumerated {
                    lnb_outcomes: vec![
                        (LnbRuntimeId(10001), Ok(LnbRuntimeState::Closed)),
                        (LnbRuntimeId(10002), Ok(LnbRuntimeState::Quarantined)),
                    ],
                    assignment_release_error: Some(lock_error.clone()),
                }
            } else {
                OwnerLossLnbCloseReport::EnumerationFailed(lock_error.clone())
            };
            let closed = append_owner_loss_lnb_report(&mut report, target, lnb_report);
            let steps: Vec<_> = report
                .outcomes()
                .iter()
                .map(FrontendWorkerCleanupStepOutcome::step)
                .collect();
            if final_failure {
                assert_eq!(closed, [10001]);
                assert_eq!(
                    &steps[1..],
                    [
                        FrontendWorkerCleanupStep::CloseOwnedLnb(10001),
                        FrontendWorkerCleanupStep::CloseOwnedLnb(10002),
                        FrontendWorkerCleanupStep::ReleaseFrontendLnbAssignment
                    ]
                );
                assert_eq!(report.outcomes()[1].result(), Ok(()));
                assert_eq!(report.outcomes()[2].result(), Ok(()));
            } else {
                assert!(closed.is_empty());
                assert_eq!(&steps[1..], [FrontendWorkerCleanupStep::EnumerateOwnedLnbs]);
            }
            assert!(report
                .outcomes()
                .iter()
                .all(|outcome| outcome.target() == target));
            assert_eq!(
                report.outcomes().last().unwrap().result(),
                Err(lock_error.clone())
            );
            assert_eq!(
                report.into_result(),
                Err(if prior_failure {
                    prior_error.clone()
                } else {
                    lock_error.clone()
                })
            );
        }
    }
    // 個別失敗を含む列挙結果は全項目をそのまま報告する。
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    let closed = append_owner_loss_lnb_report(
        &mut report,
        target,
        OwnerLossLnbCloseReport::Enumerated {
            lnb_outcomes: vec![
                (LnbRuntimeId(10001), Err(prior_error.clone())),
                (LnbRuntimeId(10002), Ok(LnbRuntimeState::Closed)),
                (LnbRuntimeId(10003), Ok(LnbRuntimeState::Quarantined)),
            ],
            assignment_release_error: None,
        },
    );
    assert_eq!(closed, [10002]);
    assert_eq!(
        report.outcomes()[0].step(),
        FrontendWorkerCleanupStep::CloseOwnedLnb(10001)
    );
    assert_eq!(report.outcomes()[0].result(), Err(prior_error.clone()));
    assert_eq!(
        report.outcomes()[1].step(),
        FrontendWorkerCleanupStep::CloseOwnedLnb(10002)
    );
    assert_eq!(report.outcomes()[1].result(), Ok(()));
    assert_eq!(
        report.outcomes()[2].step(),
        FrontendWorkerCleanupStep::CloseOwnedLnb(10003)
    );
    assert_eq!(report.outcomes()[2].result(), Ok(()));
    assert_eq!(report.into_result(), Err(prior_error));
}

pub(crate) fn cleanup_frontend_object_after_close_begin(
    runtime: SharedRuntime,
    command: ObjectDomainCleanupCommand,
    reason: FrontendWorkerCancelReason,
) -> Result<FrontendCloseCleanupReport, HalError> {
    let object_id = command.object_id();
    let object_generation = command.generation();
    let (frontend_id, cleanup_diagnostic_sink) = {
        let guard = lock_runtime(&runtime, "service runtime lock poisoned")?;
        let frontend_id = FrontendRuntimeId(aidl_frontend_public_runtime_id_for_domain_cleanup(
            &guard, &command,
        )?);
        guard.query().frontend_entry_for_public_id(frontend_id)?;
        let cleanup_diagnostic_sink = guard.frontend_worker_cleanup_diagnostic_sink();
        (frontend_id, cleanup_diagnostic_sink)
    };
    let target = FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation);
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    let worker_cleanup_result = close_frontend_workers_and_live_data_with_sink(
        Arc::clone(&runtime),
        frontend_id,
        reason,
        Ok(cleanup_diagnostic_sink.clone()),
        target,
    );
    report.push(
        FrontendWorkerCleanupStepOutcome::close_frontend_workers_and_live_data(
            target,
            worker_cleanup_result,
        ),
    );
    let lnb_outcomes = crate::lnb_ops::close_lnbs_from_frontend_owner_loss_report(
        Arc::clone(&runtime),
        frontend_id,
    );
    let closed_lnb_ids = append_owner_loss_lnb_report(&mut report, target, lnb_outcomes);
    let cleanup_result = report.first_error().map_or(Ok(()), Err);
    let public_error = cleanup_result.clone().err();
    let record = FrontendWorkerCleanupDiagnosticRecord::new(
        FrontendWorkerCleanupDiagnosticKind::FrontendCloseOwnerLoss,
        target,
        report,
        public_error,
    );
    record_frontend_cleanup_diagnostic_preserving_result(&cleanup_diagnostic_sink, record);
    Ok(FrontendCloseCleanupReport {
        frontend_id: frontend_id.0,
        closed_lnb_ids,
        cleanup_result,
    })
}

#[cfg(test)]
pub(crate) fn close_frontend_workers_and_live_data(
    runtime: SharedRuntime,
    frontend_id: FrontendRuntimeId,
    reason: FrontendWorkerCancelReason,
) -> Result<(), HalError> {
    let cleanup_diagnostic_sink = lock_runtime(
        &runtime,
        "service runtime lock poisoned while preparing frontend worker cleanup diagnostic",
    )
    .map(|guard| guard.frontend_worker_cleanup_diagnostic_sink());
    close_frontend_workers_and_live_data_with_sink(
        runtime,
        frontend_id,
        reason,
        cleanup_diagnostic_sink,
        FrontendWorkerCleanupTarget::frontend(frontend_id),
    )
}

fn close_frontend_live_data_and_unbind_after_worker_completion(
    runtime: &SharedRuntime,
    frontend_id: FrontendRuntimeId,
) -> Result<(), HalError> {
    let mut guard = lock_runtime(
        runtime,
        "service runtime lock poisoned while closing frontend live data after worker completion",
    )?;
    guard
        .frontend_txn()
        .close_frontend_live_data_and_unbind(frontend_id)
}

fn close_frontend_workers_and_live_data_with_sink(
    runtime: SharedRuntime,
    frontend_id: FrontendRuntimeId,
    reason: FrontendWorkerCancelReason,
    cleanup_diagnostic_sink: Result<SharedFrontendWorkerCleanupDiagnostics, HalError>,
    target: FrontendWorkerCleanupTarget,
) -> Result<(), HalError> {
    let reaper = ensure_frontend_worker_reaper(&runtime)?;
    // 既存reaperに所有権がある場合、呼出元は無期限に待たない。
    // 期限切れでもreaperとObjectCloseTxnの未完義務は削除しない。
    let budget = {
        let guard = lock_runtime(&runtime, "frontend cleanup deadline snapshot")?;
        Duration::from_millis(guard.capability_snapshot().worker_reaper_deadline_ms)
    };
    let deadline = Instant::now().checked_add(budget).ok_or_else(|| {
        HalError::cleanup_failed("frontend close cleanup", "worker close deadline overflow")
    })?;
    reaper.wait_until_frontend_released(frontend_id, deadline)?;
    let sink = cleanup_diagnostic_sink?;
    let (generation, tickets) = {
        let mut guard = TunerServiceRuntime::lock_shared_by(
            &runtime,
            deadline,
            "service runtime lock poisoned while preparing frontend close reaping",
            "frontend worker reaperの受付",
        )?;
        let cancel_scan_generation = {
            let query = guard.query();
            let frontend = query.frontend_runtime(frontend_id)?;
            frontend
                .active_scan_session()
                .filter(|session| {
                    session.generation() == frontend.generation()
                        && matches!(
                            session.phase(),
                            FrontendScanPhase::Running | FrontendScanPhase::LockedReported
                        )
                })
                .map(|session| session.generation())
        };
        let generation = guard
            .frontend_txn()
            .prepare_frontend_worker_replacement_generation(frontend_id)?;
        if let Some(cancel_scan_generation) = cancel_scan_generation {
            guard.frontend_txn().cancel_frontend_scan_session(
                frontend_id,
                cancel_scan_generation,
                reason,
            )?;
        }
        guard
            .frontend_txn()
            .fence_frontend_worker_replacement_generation(frontend_id, generation)?;
        let tune_ticket = guard.frontend_txn().request_worker_stop_for_join(
            frontend_id,
            FrontendWorkerKind::Tune,
            reason,
        );
        let scan_ticket = guard.frontend_txn().request_worker_stop_for_join(
            frontend_id,
            FrontendWorkerKind::Scan,
            reason,
        );
        let tickets = match FrontendWorkerReaperTicketGroup::new(vec![
            (FrontendWorkerKind::Tune, tune_ticket),
            (FrontendWorkerKind::Scan, scan_ticket),
        ])
        .try_complete_immediate()
        {
            Ok(outcomes) => Ok(outcomes),
            Err(tickets) => {
                let reservation = reaper.runtime.reserve_pending([
                    (
                        (frontend_id, FrontendWorkerKind::Tune),
                        FrontendWorkerReaperPendingState::CleanupOnly,
                    ),
                    (
                        (frontend_id, FrontendWorkerKind::Scan),
                        FrontendWorkerReaperPendingState::CleanupOnly,
                    ),
                ])?;
                Err((tickets, reservation))
            }
        };
        (generation, tickets)
    };

    // 保持票の物理終了待ちは既存laneに渡す。close呼出元自身は期限付き受信だけを行う。
    let outcomes = match tickets {
        Ok(outcomes) => outcomes,
        Err((tickets, reservation)) => {
            let (sender, receiver) = mpsc::sync_channel(0);
            let job = FrontendWorkerReaperJob::caller_wait(
                vec![
                    (frontend_id, FrontendWorkerKind::Tune),
                    (frontend_id, FrontendWorkerKind::Scan),
                ],
                tickets,
                Instant::now(),
                FrontendWorkerReaperCaller {
                    deadline,
                    result: sender,
                    late_job: None,
                },
            );
            reaper.enqueue_with_replacement_reservation(job, reservation)?;
            let (outcome, reservation) =
                match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(handoff) => handoff,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        return Err(HalError::cleanup_failed(
                            "frontend close cleanup",
                            "frontend worker did not finish within the close deadline",
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        TunerServiceRuntime::mark_shared_service_critical(&runtime);
                        return Err(HalError::WorkerReaperUnavailable);
                    }
                };
            let outcome = match outcome {
                FrontendWorkerStopWaitOutcome::Completed(outcomes)
                    if Instant::now() >= deadline =>
                {
                    let mut group = FrontendWorkerReaperTicketGroup::new(Vec::new());
                    group.completed = outcomes;
                    FrontendWorkerStopWaitOutcome::TimedOut(group)
                }
                outcome => outcome,
            };
            let failure = match outcome {
                FrontendWorkerStopWaitOutcome::Completed(outcomes) => Ok(outcomes),
                FrontendWorkerStopWaitOutcome::TimedOut(tickets) => Err((
                    tickets,
                    HalError::cleanup_failed(
                        "frontend close cleanup",
                        "frontend worker did not finish within the close deadline",
                    ),
                )),
                FrontendWorkerStopWaitOutcome::Failed { tickets, error } => Err((tickets, error)),
            };
            match failure {
                Ok(outcomes) => {
                    reaper.release_replacement_reservation(reservation)?;
                    outcomes
                }
                Err((tickets, primary)) => {
                    let terminal =
                        accept_frontend_worker_terminal_outcomes(&runtime, &tickets.completed);
                    let error = match terminal {
                        Ok(()) => primary,
                        Err(terminal_error) => compose_primary_cleanup_failure(
                            "frontend close wait and terminal acceptance failed",
                            primary,
                            terminal_error,
                        ),
                    };
                    // laneから期限付き結果を受け取れた場合も、未完票と元の予約を
                    // 一緒に再投入する。期限切れ後のclose再試行は物理完了を待つ。
                    let job = FrontendWorkerReaperJob {
                        caller: None,
                        keys: vec![
                            (frontend_id, FrontendWorkerKind::Tune),
                            (frontend_id, FrontendWorkerKind::Scan),
                        ],
                        accepted_completed: tickets.completed.len(),
                        tickets,
                        acceptance_failure: None,
                        transferred_at: Instant::now(),
                        deadline_action: None,
                        completion_action: Box::new(|_, _, _| {}),
                    };
                    if let Err(transfer_error) =
                        reaper.enqueue_with_replacement_reservation(job, reservation)
                    {
                        TunerServiceRuntime::mark_shared_service_critical(&runtime);
                        return Err(compose_primary_cleanup_failure(
                            "frontend close wait failure reaper transfer failed",
                            error,
                            transfer_error,
                        ));
                    }
                    return Err(error);
                }
            }
        }
    };
    let mut report = FrontendWorkerCleanupExecutionReport::new();
    for (kind, outcome) in &outcomes {
        report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
            target,
            *kind,
            frontend_worker_stop_outcome_generation(outcome),
            frontend_worker_stop_result_from_outcome(outcome),
        ));
    }
    if let Some((_, scan_outcome)) = outcomes
        .iter()
        .find(|(kind, _)| *kind == FrontendWorkerKind::Scan)
    {
        // 現世代の走査取消はfence前に確定済み。旧workerの終端で再度取消しない。
        let scan_cancel_result = match scan_outcome {
            FrontendWorkerStopOutcome::StopRequestFailed { error, .. } => Err(error.clone()),
            _ => Ok(()),
        };
        report.push(FrontendWorkerCleanupStepOutcome::record_scan_cancelled(
            target,
            frontend_worker_stop_outcome_generation(scan_outcome),
            scan_cancel_result,
        ));
    }

    let terminal_acceptance_result = accept_frontend_worker_terminal_outcomes(&runtime, &outcomes);
    let close_result =
        close_frontend_live_data_and_unbind_after_worker_completion(&runtime, frontend_id);
    let mut terminal_result = Ok(());
    for (_, outcome) in outcomes {
        if let Some(error) = frontend_worker_stop_failure(&outcome) {
            terminal_result = Err(error);
            break;
        }
    }
    terminal_result = combine_terminal_acceptance(
        "frontend worker termination and terminal acceptance both failed",
        terminal_result,
        terminal_acceptance_result,
    );

    report.push(
        FrontendWorkerCleanupStepOutcome::close_live_data_and_unbind(target, close_result.clone()),
    );
    let fixed_power_result = if terminal_result.is_ok() && close_result.is_ok() {
        let release = FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
            &runtime,
            frontend_id,
        );
        if let Some(outcome) = release.diagnostic_result() {
            report.push(FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                target,
                operation_generation: generation,
                result: outcome.clone(),
            });
        }
        release.into_result()
    } else {
        // STOP/join失敗時には給電FDを閉じない。既存のworker cleanup義務と共にleaseを保持する。
        Ok(())
    };

    let terminal_and_close_result = match (terminal_result, close_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(compose_primary_cleanup_failure(
            "frontend worker termination and live-data cleanup both failed",
            primary,
            cleanup,
        )),
    };
    let cleanup_result = match (terminal_and_close_result, fixed_power_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(compose_primary_cleanup_failure(
            "frontend close cleanup and fixed LNB power cleanup both failed",
            primary,
            cleanup,
        )),
    };
    let public_error = cleanup_result.clone().err();
    record_frontend_cleanup_diagnostic_preserving_result(
        &sink,
        FrontendWorkerCleanupDiagnosticRecord::new(
            FrontendWorkerCleanupDiagnosticKind::FrontendClose,
            target,
            report,
            public_error,
        ),
    );
    cleanup_result
}

#[cfg(test)]
mod scan_contract_tests {
    use super::*;
    use crate::boot::{FrontendProbeOutcome, ServiceBootOutcome};
    use crate::frontend_ops::begin_frontend_tune;
    use crate::registry::{
        FrontendCapabilitySnapshot, FrontendRuntimeId, FrontendScalarCapability,
        SatellitePowerTopology,
    };
    use crate::worker_runtime::WorkerTerminalResult;
    use std::collections::VecDeque;

    // TLS解放前の観測は一時的な競合だけ再試行する。汚染と期限超過は区別し、
    // 呼出元でTLSを解放してから失敗を検査できるよう結果を返す。
    fn snapshot_before_tls_release<T>(
        runtime: &SharedRuntime,
        snapshot: impl FnOnce(&TunerServiceRuntime) -> T,
    ) -> Result<Option<T>, &'static str> {
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match runtime.try_lock() {
                Ok(guard) => return Ok(Some(snapshot(&guard))),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err("service runtime lock poisoned")
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    std::thread::yield_now();
                }
            }
        }
    }

    // 独立したカーネルのtask寿命を使い、試験からjoin observerを起動しない。
    fn native_worker_task_path() -> std::path::PathBuf {
        std::path::Path::new("/proc").join(std::fs::read_link("/proc/thread-self").unwrap())
    }

    fn wait_for_native_worker_exit(path: &std::path::Path) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match std::fs::metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(error) => panic!("worker task照会失敗: {error}"),
                Ok(_) => assert!(Instant::now() < deadline, "worker taskが終了しません"),
            }
            std::thread::yield_now();
        }
    }

    fn begin_auto_scan_for_test(
        runtime: &SharedRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        request: FrontendTuneRequest,
        notifier: FrontendScanNotifier,
    ) -> Result<(), crate::object_method_use_case::ObjectMethodUseCaseBuildError<HalError>> {
        use crate::object_method_use_case::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, FrontendSettingsRequest};

        ObjectMethodUseCase::execute_shared_after_live(
            runtime,
            object_id,
            object_generation,
            AidlObjectKind::Frontend,
            || {
                Ok::<_, HalError>((
                    AidlMethodCall::FrontendScan(request.clone()),
                    FrontendSettingsRequest {
                        request,
                        requested_settings: Vec::new(),
                    },
                ))
            },
            |shared, token, settings| {
                FrontendTuneScanTxn::begin_scan(
                    shared,
                    object_id,
                    object_generation,
                    settings,
                    FrontendScanMode::Auto,
                    notifier,
                    token,
                )
            },
        )
    }

    fn dvb_isdbt_probe_for_test(
        frontend_id: FrontendRuntimeId,
        exclusive_group_id: i32,
        dvb_adapter: &crate::dvb_test_adapter::DvbTestAdapter,
    ) -> FrontendProbeOutcome {
        FrontendProbeOutcome::Available {
            id: frontend_id,
            backend: FrontendBackendKind::LinuxDvb,
            system: FrontendSystem::IsdbT,
            path: dvb_adapter.frontend_path(),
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
                exclusive_group_id,
                isdbt_segment: Some(crate::registry::IsdbtSegmentCapability {
                    is_segment_auto: true,
                    is_full_segment: true,
                }),
            },
        }
    }

    fn open_stop_kind_test_frontend(
        runtime: &SharedRuntime,
        frontend_id: i32,
        dvb_adapter: &crate::dvb_test_adapter::DvbTestAdapter,
    ) -> (AidlObjectId, AidlObjectGeneration) {
        let mut service = runtime.lock().unwrap();
        assert_eq!(
            service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                FrontendRuntimeId(frontend_id),
                0x2000_0013,
                dvb_adapter
            )]),
            ServiceBootOutcome::Ready,
        );
        let object = service
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
            .map(|(entry, _)| entry)
            .unwrap();
        let demux = open_frontend_worker_demux_for_test(&mut service);
        service
            .set_demux_frontend_data_source(demux.id.0, frontend_id)
            .unwrap();
        (object.object_id(), object.generation())
    }

    #[cfg(feature = "test-playback-fmq")]
    fn register_rollback_batch_section_filter(
        service: &mut TunerServiceRuntime,
        demux_id: crate::registry::DemuxRuntimeId,
        filter_id: i32,
    ) {
        use maleicacid_tuner_hal2_demux::{
            FilterOpenType, FilterRuntimeRegistrationRequest, OpenFilterRequest,
        };
        service
            .registry_mut_for_test()
            .demux_runtime_mut(demux_id)
            .unwrap()
            .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                filter_id,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsSection,
                    buffer_size: 4096,
                    callback_present: false,
                },
                64,
            ))
            .unwrap();
    }

    #[cfg(feature = "test-playback-fmq")]
    fn rollback_batch_test_runtime(
        frontend_id: i32,
    ) -> (
        SharedRuntime,
        Vec<crate::registry::DemuxRuntimeId>,
        crate::dvb_test_adapter::DvbTestAdapter,
    ) {
        let adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        open_stop_kind_test_frontend(&runtime, frontend_id, &adapter);
        let ids = {
            let mut service = runtime.lock().unwrap();
            for _ in 0..2 {
                let demux = service.allocate_demux_runtime().unwrap();
                service
                    .set_demux_frontend_data_source(demux.id.0, frontend_id)
                    .unwrap();
            }
            let ids = service
                .registry()
                .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id));
            assert_eq!(ids.len(), 3);
            // 発行元の実gateを用いる。Filter IDはDemuxごとに異なる。
            for (index, id) in ids.iter().enumerate() {
                register_rollback_batch_section_filter(&mut service, *id, 100 + index as i32);
            }
            ids
        };
        (runtime, ids, adapter)
    }

    #[cfg(feature = "test-playback-fmq")]
    fn rollback_batch_counts(
        service: &TunerServiceRuntime,
        ids: &[crate::registry::DemuxRuntimeId],
    ) -> Vec<usize> {
        ids.iter()
            .map(|id| {
                service
                    .registry()
                    .demux_runtime(*id)
                    .unwrap()
                    .rollback_snapshot_count_for_test()
            })
            .collect()
    }

    #[cfg(feature = "test-playback-fmq")]
    fn open_rollback_batch_probe_filters(
        service: &mut TunerServiceRuntime,
        ids: &[crate::registry::DemuxRuntimeId],
    ) {
        // 退避後の未使用Filterは復元で消え、確定では残る。
        for &id in ids {
            register_rollback_batch_section_filter(service, id, 200);
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn rollback_batch_probe_filters_present(
        service: &TunerServiceRuntime,
        ids: &[crate::registry::DemuxRuntimeId],
    ) -> Vec<bool> {
        ids.iter()
            .map(|id| {
                match service
                    .registry()
                    .demux_runtime(*id)
                    .unwrap()
                    .filter_snapshot(200)
                {
                    Ok(_) => true,
                    Err(error) => {
                        assert_eq!(
                            error,
                            maleicacid_tuner_hal2_demux::DemuxRuntimeError::filter_missing(200)
                        );
                        false
                    }
                }
            })
            .collect()
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn prepare_bound_demux_rollback_discards_partial_batch_on_actual_gate_failure() {
        let frontend_id = 1_000_014;
        for failure in [Some(0), Some(1), Some(2), None] {
            let (runtime, ids, _adapter) = rollback_batch_test_runtime(frontend_id);
            let mut service = runtime.lock().unwrap();
            if let Some(failure) = failure {
                service
                    .registry()
                    .demux_runtime(ids[failure])
                    .unwrap()
                    .poison_filter_producer_gate_for_test(100 + failure as i32);
            }
            for _ in 0..3 {
                let result = service
                    .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id));
                if let Some(failure) = failure {
                    assert!(matches!(
                        result.unwrap_err(),
                        HalError::FilterGateLockPoisoned { filter_id: Some(id), .. }
                            if id == 100 + failure as i32
                    ));
                } else {
                    let tokens = result.unwrap();
                    assert_eq!(rollback_batch_counts(&service, &ids), [1, 1, 1]);
                    service
                        .frontend_txn()
                        .commit_bound_demux_runtime_rollback_tokens(tokens)
                        .unwrap();
                }
                assert_eq!(
                    rollback_batch_counts(&service, &ids),
                    [0, 0, 0],
                    "failure={failure:?}"
                );
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn bound_demux_completion_continues_after_stale_commit_or_failed_restore() {
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeRollbackRestoreRequest, DemuxRuntimeRollbackTokenPrepareRequest,
        };
        let frontend_id = 1_000_014;
        for restore in [false, true] {
            for failure in [Some(0), Some(1), Some(2), None] {
                let (runtime, ids, _adapter) = rollback_batch_test_runtime(frontend_id);
                let mut service = runtime.lock().unwrap();
                let tokens = service
                    .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
                    .unwrap();
                assert_eq!(rollback_batch_counts(&service, &ids), [1, 1, 1]);
                if let Some(failure) = failure {
                    let demux = service
                        .registry_mut_for_test()
                        .demux_runtime_mut(ids[failure])
                        .unwrap();
                    if restore {
                        demux.poison_filter_producer_gate_for_test(100 + failure as i32);
                    } else {
                        // 同じ発行元で後続の復元を完了して古い票を失効させる。
                        let newer = demux
                            .rollback_token_from_typed_request(
                                DemuxRuntimeRollbackTokenPrepareRequest::new(ids[failure].0),
                            )
                            .unwrap();
                        demux
                            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                                newer,
                            ))
                            .unwrap();
                    }
                }
                open_rollback_batch_probe_filters(&mut service, &ids);
                let result = if restore {
                    service
                        .frontend_txn()
                        .restore_bound_demux_runtime_rollback_tokens(tokens)
                } else {
                    service
                        .frontend_txn()
                        .commit_bound_demux_runtime_rollback_tokens(tokens)
                };
                if let Some(failure) = failure {
                    let error = result.unwrap_err();
                    if restore {
                        assert!(
                            matches!(error, HalError::FilterGateLockPoisoned { filter_id: Some(id), .. }
                            if id == 100 + failure as i32)
                        );
                    } else {
                        assert_eq!(
                            error,
                            HalError::invalid_state(
                                HalInvalidStateKind::InvalidLifecycle,
                                "demux runtimeのライフサイクルが不正です",
                            )
                        );
                    }
                } else {
                    result.unwrap();
                }
                assert_eq!(
                    rollback_batch_counts(&service, &ids),
                    [0, 0, 0],
                    "restore={restore} failure={failure:?}"
                );
                let expected = (0..ids.len())
                    .map(|index| !restore || failure == Some(index))
                    .collect::<Vec<_>>();
                assert_eq!(
                    rollback_batch_probe_filters_present(&service, &ids),
                    expected,
                    "restore={restore} failure={failure:?}"
                );
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn bound_demux_completion_rejects_replaced_issuer_and_preserves_new_snapshot() {
        use maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackTokenPrepareRequest;
        let frontend_id = 1_000_014;
        for restore in [false, true] {
            for replaced in 0..3 {
                let (runtime, ids, _adapter) = rollback_batch_test_runtime(frontend_id);
                let mut service = runtime.lock().unwrap();
                let tokens = service
                    .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
                    .unwrap();
                let registry = service.registry_mut_for_test();
                let entry = registry.unregister_demux(ids[replaced]).unwrap().unwrap();
                registry.register_demux(entry).unwrap();
                service
                    .set_demux_frontend_data_source(ids[replaced].0, frontend_id)
                    .unwrap();
                let replacement = service
                    .registry_mut_for_test()
                    .demux_runtime_mut(ids[replaced])
                    .unwrap()
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(ids[replaced].0),
                    )
                    .unwrap();
                // 数値ID・番号・世代が一致しても、別lifetimeの票は消費しない。
                assert_eq!(tokens[replaced].demux_id(), replacement.demux_id());
                assert_eq!(tokens[replaced].sequence(), replacement.sequence());
                assert_eq!(tokens[replaced].generation(), replacement.generation());
                open_rollback_batch_probe_filters(&mut service, &ids);
                let result = if restore {
                    service
                        .frontend_txn()
                        .restore_bound_demux_runtime_rollback_tokens(tokens)
                } else {
                    service
                        .frontend_txn()
                        .commit_bound_demux_runtime_rollback_tokens(tokens)
                };
                assert_eq!(
                    result.unwrap_err(),
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "demux runtimeのライフサイクルが不正です",
                    )
                );
                let mut expected = [0, 0, 0];
                expected[replaced] = 1;
                assert_eq!(rollback_batch_counts(&service, &ids), expected);
                let expected_filters = (0..ids.len())
                    .map(|index| !restore || index == replaced)
                    .collect::<Vec<_>>();
                assert_eq!(
                    rollback_batch_probe_filters_present(&service, &ids),
                    expected_filters,
                    "restore={restore} replaced={replaced}"
                );
                service
                    .frontend_txn()
                    .commit_bound_demux_runtime_rollback_tokens(vec![replacement])
                    .unwrap();
                assert_eq!(rollback_batch_counts(&service, &ids), [0, 0, 0]);
                assert_eq!(
                    rollback_batch_probe_filters_present(&service, &ids),
                    expected_filters
                );
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn bound_demux_completion_preserves_primary_when_issuer_disappears() {
        let frontend_id = 1_000_014;
        for restore in [false, true] {
            for missing in 0..3 {
                let (runtime, ids, _adapter) = rollback_batch_test_runtime(frontend_id);
                let mut service = runtime.lock().unwrap();
                let tokens = service
                    .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
                    .unwrap();
                service
                    .registry_mut_for_test()
                    .unregister_demux(ids[missing])
                    .unwrap();
                let remaining: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| *id != ids[missing])
                    .collect();
                open_rollback_batch_probe_filters(&mut service, &remaining);
                let result = if restore {
                    service
                        .frontend_txn()
                        .restore_bound_demux_runtime_rollback_tokens(tokens)
                } else {
                    service
                        .frontend_txn()
                        .commit_bound_demux_runtime_rollback_tokens(tokens)
                };
                let error = result.unwrap_err();
                let detail = if restore {
                    "bound demux runtime is missing while restoring tune rollback snapshot"
                } else {
                    "bound demux runtime is missing while committing tune boundary"
                };
                assert_eq!(
                    error.primary_error(),
                    &HalError::invalid_state(HalInvalidStateKind::InvalidLifecycle, detail)
                );
                assert!(error.cleanup_error().is_none());
                // 元runtimeの保存分は解放済み。残る両発行元も取り残さない。
                assert_eq!(rollback_batch_counts(&service, &remaining), [0, 0]);
                assert_eq!(
                    rollback_batch_probe_filters_present(&service, &remaining),
                    [!restore, !restore],
                    "restore={restore} missing={missing}"
                );
            }
        }
    }

    #[test]
    fn full_replacement_queue_does_not_prepare_demux_rollback() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use crate::object_method_use_case::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError};
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
        let frontend_id = 1_000_014;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (object_id, object_generation) =
            open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
        let control = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        open_stop_kind_test_frontend(&control, frontend_id, &dvb_adapter);
        let expected_tokens = control
            .lock()
            .unwrap()
            .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
            .unwrap();
        assert_eq!(expected_tokens.len(), 1);
        let (reaper, reservation) =
            reserve_full_reaper_for_test(&runtime, FrontendRuntimeId(frontend_id));
        for kind in [
            FrontendWorkerKind::Tune,
            FrontendWorkerKind::Scan,
            FrontendWorkerKind::Tune,
        ] {
            let request = FrontendTuneRequest {
                system: FrontendSystem::IsdbT,
                frequency: 473_142_857,
                end_frequency: None,
                stream_id: None,
                stream_id_kind: None,
                bandwidth_hz: Some(6_000_000),
                symbol_rate: None,
                isdbt_layer_settings: Vec::new(),
                partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            };
            let result = ObjectMethodUseCase::execute_shared_after_live(
                &runtime,
                object_id,
                object_generation,
                AidlObjectKind::Frontend,
                || {
                    Ok::<_, HalError>((
                        match kind {
                            FrontendWorkerKind::Tune => {
                                AidlMethodCall::FrontendTune(request.clone())
                            }
                            FrontendWorkerKind::Scan => {
                                AidlMethodCall::FrontendScan(request.clone())
                            }
                        },
                        request,
                    ))
                },
                |shared, token, request| match kind {
                    FrontendWorkerKind::Tune => start_frontend_backend_tune_worker(
                        shared,
                        object_id,
                        object_generation,
                        request,
                        Arc::new(|_, _, _| Ok(())),
                        token,
                    ),
                    FrontendWorkerKind::Scan => {
                        let candidates = {
                            let guard = shared.lock().unwrap();
                            let entry = guard
                                .query()
                                .frontend_entry_for_aidl_object(object_id, object_generation)?;
                            guard.scan_candidates_for_frontend_entry(
                                entry,
                                &request,
                                FrontendScanMode::Auto,
                            )?
                        };
                        start_frontend_backend_scan_session_worker(
                            shared,
                            object_id,
                            object_generation,
                            (FrontendScanMode::Auto, request),
                            candidates,
                            Arc::new(|_, _, _| Ok(())),
                            token,
                        )
                    }
                },
            );
            assert!(matches!(
                result,
                Err(ObjectMethodUseCaseBuildError::Runtime(
                    HalError::Busy { .. }
                ))
            ));
            assert!(!reaper
                .has_pending_frontend(FrontendRuntimeId(frontend_id))
                .unwrap());
        }
        // 同じ初期状態のDemuxが初めて発行する票と照合し、失敗時の余分な退避を検出する。
        let mut guard = runtime.lock().unwrap();
        let actual_tokens = guard
            .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
            .unwrap();
        assert_eq!(
            actual_tokens
                .iter()
                .map(|token| (
                    token.demux_id(),
                    token.generation(),
                    #[cfg(feature = "test-playback-fmq")]
                    token.sequence(),
                ))
                .collect::<Vec<_>>(),
            expected_tokens
                .iter()
                .map(|token| (
                    token.demux_id(),
                    token.generation(),
                    #[cfg(feature = "test-playback-fmq")]
                    token.sequence(),
                ))
                .collect::<Vec<_>>()
        );
        guard
            .frontend_txn()
            .commit_bound_demux_runtime_rollback_tokens(actual_tokens)
            .unwrap();
        control
            .lock()
            .unwrap()
            .frontend_txn()
            .commit_bound_demux_runtime_rollback_tokens(expected_tokens)
            .unwrap();
        reaper.release_replacement_reservation(reservation).unwrap();
    }

    fn stop_operation_for_test(
        runtime: &SharedRuntime,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        kind: FrontendWorkerKind,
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
                    match kind {
                        FrontendWorkerKind::Tune => AidlMethodCall::FrontendStopTune,
                        FrontendWorkerKind::Scan => AidlMethodCall::FrontendStopScan,
                    },
                    (),
                ))
            },
            |shared, token, ()| match kind {
                FrontendWorkerKind::Tune => FrontendTuneScanTxn::stop_tune(
                    shared,
                    object_id,
                    object_generation,
                    FrontendWorkerCancelReason::StopRequested,
                    token,
                ),
                FrontendWorkerKind::Scan => FrontendTuneScanTxn::stop_scan(
                    shared,
                    object_id,
                    object_generation,
                    FrontendWorkerCancelReason::StopRequested,
                    token,
                ),
            },
        )
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum StopKindTerminalStage {
        ScanLocked,
        ScanEnd,
        TuneNoSignal,
    }

    fn check_stop_kind_active_operation(
        active: FrontendWorkerKind,
        requested: FrontendWorkerKind,
        commit_during_stop: bool,
        terminal_stage: Option<StopKindTerminalStage>,
    ) {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_014;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (object_id, object_generation) =
            open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
        let stop_runtime = Arc::clone(&runtime);
        let stop =
            move || stop_operation_for_test(&stop_runtime, object_id, object_generation, requested);
        // 停止の旧事前確認と最終ロックの間でscanを確定する順序を再現する。
        let delayed_stop = if commit_during_stop {
            let (ready_tx, ready_rx) = mpsc::channel();
            let (proceed_tx, proceed_rx) = mpsc::channel();
            let task = std::thread::spawn(move || {
                STOP_BEFORE_LOCK.with(|barrier| {
                    *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                });
                stop()
            });
            ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            Some((task, proceed_tx))
        } else {
            None
        };

        let (observe_tx, observe_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let (notification_tx, notification_rx) = mpsc::channel();
        let (terminal_ready_tx, terminal_ready_rx) = mpsc::channel();
        let (mut before, demux_before) = {
            let mut guard = runtime.lock().unwrap();
            let request = FrontendTuneRequest {
                system: FrontendSystem::IsdbT,
                frequency: 473_142_857,
                end_frequency: None,
                stream_id: None,
                stream_id_kind: None,
                bandwidth_hz: Some(6_000_000),
                symbol_rate: None,
                isdbt_layer_settings: Vec::new(),
                partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            };
            let mut txn = guard.frontend_txn();
            let generation = txn
                .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
                .unwrap();
            txn.fence_frontend_worker_replacement_generation(
                FrontendRuntimeId(frontend_id),
                generation,
            )
            .unwrap();
            match active {
                FrontendWorkerKind::Tune => txn
                    .commit_frontend_tune_after_fence(
                        FrontendRuntimeId(frontend_id),
                        generation,
                        request.clone(),
                    )
                    .unwrap(),
                FrontendWorkerKind::Scan => txn
                    .commit_frontend_scan_after_fence(
                        FrontendRuntimeId(frontend_id),
                        generation,
                        (FrontendScanMode::Auto, request.clone()),
                        vec![request.clone()],
                    )
                    .unwrap(),
            }
            let plan = FrontendBackendTunePlan::new(
                FrontendRuntimeId(frontend_id),
                generation,
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/unused-stop-kind-test"),
                request,
            );
            let ticket = txn.prepare_backend_submit(active, plan).unwrap();
            let worker_runtime = Arc::clone(&runtime);
            txn.start_worker_with_prepared_submit(
                ticket,
                move |ctx, ticket| {
                    assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                    // 実際の状態確定入口でIdleへ遷移させ、通知配送・終端回収の直前に止める。
                    let pending_scan = match terminal_stage {
                        Some(StopKindTerminalStage::ScanLocked) => {
                            worker_runtime
                                .lock()
                                .unwrap()
                                .frontend_txn()
                                .mark_frontend_scan_session_locked_reported(
                                    FrontendRuntimeId(frontend_id),
                                    generation,
                                )?;
                            Some(FrontendScanNotification::Locked)
                        }
                        Some(StopKindTerminalStage::ScanEnd) => {
                            assert!(worker_runtime
                                .lock()
                                .unwrap()
                                .frontend_txn()
                                .advance_frontend_scan_session_after_candidate(
                                    FrontendRuntimeId(frontend_id),
                                    generation
                                )?
                                .is_none());
                            Some(FrontendScanNotification::End)
                        }
                        Some(StopKindTerminalStage::TuneNoSignal) => {
                            let delivered = notification_tx.clone();
                            let notifier: FrontendTuneNotifier =
                                Arc::new(move |_, _, notification| {
                                    assert_eq!(notification, FrontendTuneNotification::NoSignal);
                                    delivered.send(()).unwrap();
                                    Ok(())
                                });
                            record_frontend_tune_no_signal(
                                &worker_runtime,
                                FrontendRuntimeId(frontend_id),
                                generation,
                                &notifier,
                            )?;
                            None
                        }
                        None => None,
                    };
                    if terminal_stage.is_some() {
                        terminal_ready_tx.send(()).unwrap();
                    }
                    observe_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let cancelled = ctx.cancel_pending();
                    let result = (|| {
                        if cancelled {
                            return Ok(());
                        }
                        if let Some(notification) = pending_scan {
                            let expected = notification.clone();
                            let notifier: FrontendScanNotifier =
                                Arc::new(move |_, _, notification| {
                                    assert_eq!(notification, expected);
                                    notification_tx.send(()).unwrap();
                                    Ok(())
                                });
                            return deliver_committed_scan_notification(
                                &worker_runtime,
                                &notifier,
                                FrontendRuntimeId(frontend_id),
                                generation,
                                notification,
                            );
                        }
                        if terminal_stage == Some(StopKindTerminalStage::TuneNoSignal) {
                            return Ok(());
                        }
                        record_frontend_signal_observation(
                            &worker_runtime,
                            &ctx,
                            FrontendRuntimeId(frontend_id),
                            generation,
                            FrontendSignalState::Locked,
                        )?;
                        assert_eq!(
                            worker_runtime
                                .lock()
                                .unwrap()
                                .query()
                                .frontend_runtime_snapshot(frontend_id)
                                .unwrap()
                                .signal_state,
                            FrontendSignalState::Locked,
                        );
                        match active {
                            FrontendWorkerKind::Tune => {
                                assert!(record_frontend_tune_lock_qualification(
                                    &worker_runtime,
                                    &ctx,
                                    FrontendRuntimeId(frontend_id),
                                    generation
                                )?);
                                let notifier: FrontendTuneNotifier =
                                    Arc::new(move |_, _, notification| {
                                        assert_eq!(notification, FrontendTuneNotification::Locked);
                                        notification_tx.send(()).unwrap();
                                        Ok(())
                                    });
                                deliver_committed_tune_notification(
                                    &worker_runtime,
                                    &notifier,
                                    FrontendRuntimeId(frontend_id),
                                    generation,
                                    FrontendTuneNotification::Locked,
                                )
                            }
                            FrontendWorkerKind::Scan => {
                                let notifier: FrontendScanNotifier =
                                    Arc::new(move |_, _, notification| {
                                        assert_eq!(notification, FrontendScanNotification::Locked);
                                        notification_tx.send(()).unwrap();
                                        Ok(())
                                    });
                                commit_and_deliver_frontend_scan_lock(
                                    &worker_runtime,
                                    &notifier,
                                    FrontendRuntimeId(frontend_id),
                                    generation,
                                    None,
                                )
                            }
                        }
                    })();
                    result_tx.send((cancelled, result.clone())).unwrap();
                    result?;
                    if terminal_stage == Some(StopKindTerminalStage::ScanLocked) {
                        return Ok(());
                    }
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !ctx.cancel_requested() {
                        assert!(Instant::now() < deadline, "試験の停止要求が届いていません");
                        ctx.wait_until(Some(deadline));
                    }
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
            (
                guard
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                guard
                    .query()
                    .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                    .unwrap(),
            )
        };
        assert_eq!(demux_before.len(), 1);
        if let Some(stage) = terminal_stage {
            terminal_ready_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
            before = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert_eq!(before.state, FrontendRuntimeState::Idle);
            match stage {
                StopKindTerminalStage::ScanLocked => assert_eq!(
                    before.scan_session.as_ref().unwrap().phase(),
                    FrontendScanPhase::LockedReported,
                ),
                StopKindTerminalStage::ScanEnd => assert_eq!(
                    before.scan_session.as_ref().unwrap().phase(),
                    FrontendScanPhase::Completed,
                ),
                StopKindTerminalStage::TuneNoSignal => {
                    assert_eq!(before.signal_state, FrontendSignalState::NoSignal,)
                }
            }
        }

        if let Some((task, proceed_tx)) = delayed_stop {
            proceed_tx.send(()).unwrap();
            task.join().unwrap().unwrap();
        } else {
            stop_operation_for_test(&runtime, object_id, object_generation, requested).unwrap();
        }

        let matching = active == requested;
        {
            let guard = runtime.lock().unwrap();
            let after = guard
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            if matching {
                assert!(after.generation > before.generation);
                assert_eq!(after.state, FrontendRuntimeState::Idle);
            } else {
                assert_eq!(after, before);
                assert_eq!(
                    guard
                        .query()
                        .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                        .unwrap(),
                    demux_before
                );
            }
        }

        observe_tx.send(()).unwrap();
        let (cancelled, result) = result_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(cancelled, matching);
        result.unwrap();
        if matching {
            ensure_frontend_worker_reaper(&runtime)
                .unwrap()
                .wait_until_frontend_released(
                    FrontendRuntimeId(frontend_id),
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
            assert!(notification_rx.try_recv().is_err());
        } else {
            notification_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
            let guard = runtime.lock().unwrap();
            let after_notification = guard
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert_eq!(after_notification.generation, before.generation);
            if terminal_stage.is_some() {
                assert_eq!(after_notification, before);
            } else {
                match active {
                    FrontendWorkerKind::Tune => {
                        assert_eq!(after_notification.signal_state, FrontendSignalState::Locked);
                        assert!(after_notification.tune_lock_qualified);
                    }
                    FrontendWorkerKind::Scan => {
                        assert_eq!(after_notification.state, FrontendRuntimeState::Idle);
                        assert_eq!(
                            after_notification.scan_session.unwrap().phase(),
                            FrontendScanPhase::LockedReported
                        );
                    }
                }
            }
            assert_eq!(
                guard
                    .query()
                    .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                    .unwrap(),
                demux_before
            );
        }
        if terminal_stage == Some(StopKindTerminalStage::ScanLocked) {
            // ワーカーが正常終了しても現世代のscan継続待ちは対象外のstopTuneで破棄しない。
            let deadline = Instant::now() + Duration::from_secs(2);
            while runtime
                .lock()
                .unwrap()
                .frontend_txn()
                .is_frontend_worker_running_for_generation(
                    FrontendRuntimeId(frontend_id),
                    active,
                    before.generation,
                )
            {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            stop_operation_for_test(&runtime, object_id, object_generation, requested).unwrap();
            let guard = runtime.lock().unwrap();
            assert_eq!(
                guard
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                before
            );
            assert_eq!(
                guard
                    .query()
                    .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                    .unwrap(),
                demux_before
            );
        }
        if terminal_stage.is_some() {
            // 同種の停止はIdleの現世代でも世代を遮断し、ワーカーを回収する。
            stop_operation_for_test(&runtime, object_id, object_generation, active).unwrap();
            assert!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap()
                    .generation
                    > before.generation
            );
            ensure_frontend_worker_reaper(&runtime)
                .unwrap()
                .wait_until_frontend_released(
                    FrontendRuntimeId(frontend_id),
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
        }
        close_frontend_workers_and_live_data(
            Arc::clone(&runtime),
            FrontendRuntimeId(frontend_id),
            FrontendWorkerCancelReason::FrontendClosing,
        )
        .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .query()
            .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn stop_scan_keeps_active_tune_generation_and_close() {
        check_stop_kind_active_operation(
            FrontendWorkerKind::Tune,
            FrontendWorkerKind::Scan,
            false,
            None,
        );
    }

    #[test]
    fn stop_tune_keeps_active_scan_generation_and_close() {
        check_stop_kind_active_operation(
            FrontendWorkerKind::Scan,
            FrontendWorkerKind::Tune,
            false,
            None,
        );
    }

    #[test]
    fn stop_tune_keeps_scan_committed_during_stop_and_close() {
        check_stop_kind_active_operation(
            FrontendWorkerKind::Scan,
            FrontendWorkerKind::Tune,
            true,
            None,
        );
    }

    #[test]
    fn matching_stop_still_cancels_active_worker() {
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            check_stop_kind_active_operation(kind, kind, false, None);
        }
    }

    #[test]
    fn stop_tune_preserves_scan_terminal_notifications() {
        for stage in [
            StopKindTerminalStage::ScanLocked,
            StopKindTerminalStage::ScanEnd,
        ] {
            check_stop_kind_active_operation(
                FrontendWorkerKind::Scan,
                FrontendWorkerKind::Tune,
                false,
                Some(stage),
            );
        }
    }

    #[test]
    fn stop_tune_preserves_workerless_scan_continuation_end() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        for (stop_kind, before_delivery) in [
            (None, false),
            (Some(FrontendWorkerKind::Tune), true),
            (Some(FrontendWorkerKind::Tune), false),
            (Some(FrontendWorkerKind::Scan), true),
        ] {
            let frontend_id = 1_000_014;
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let (object_id, object_generation) =
                open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
            let control = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            open_stop_kind_test_frontend(&control, frontend_id, &dvb_adapter);
            let expected_tokens = control
                .lock()
                .unwrap()
                .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
                .unwrap();
            assert_eq!(expected_tokens.len(), 1);
            let request = FrontendTuneRequest {
                system: FrontendSystem::IsdbT,
                frequency: 473_142_857,
                end_frequency: None,
                stream_id: None,
                stream_id_kind: None,
                bandwidth_hz: Some(6_000_000),
                symbol_rate: None,
                isdbt_layer_settings: Vec::new(),
                partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            };
            let (generation, demux_before) = {
                let mut guard = runtime.lock().unwrap();
                let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                    &mut guard,
                    frontend_id,
                    &request,
                );
                let mut txn = guard.frontend_txn();
                txn.mark_frontend_scan_session_locked_reported(
                    FrontendRuntimeId(frontend_id),
                    generation,
                )
                .unwrap();
                let demux = guard
                    .query()
                    .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                    .unwrap();
                assert_eq!(demux.len(), 1);
                (generation, demux)
            };
            let locked_notifier: FrontendScanNotifier = Arc::new(|_, _, event| {
                assert_eq!(event, FrontendScanNotification::Locked);
                Ok(())
            });
            deliver_committed_scan_notification(
                &runtime,
                &locked_notifier,
                FrontendRuntimeId(frontend_id),
                generation,
                FrontendScanNotification::Locked,
            )
            .unwrap();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (proceed_tx, proceed_rx) = mpsc::channel();
            let (notified, notifications) = mpsc::channel();
            let worker_runtime = runtime.clone();
            let callback_runtime = runtime.clone();
            let continuation = std::thread::spawn(move || {
                if before_delivery {
                    SCAN_CONTINUATION_BEFORE_END.with(|barrier| {
                        *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                    });
                }
                begin_auto_scan_for_test(
                    &worker_runtime,
                    object_id,
                    object_generation,
                    request,
                    Arc::new(move |_, _, notification| {
                        if !before_delivery {
                            if let Some(kind) = stop_kind {
                                stop_operation_for_test(
                                    &callback_runtime,
                                    object_id,
                                    object_generation,
                                    kind,
                                )
                                .unwrap();
                            }
                        }
                        notified.send(notification).unwrap();
                        Ok(())
                    }),
                )
                .unwrap();
            });
            if before_delivery {
                ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                {
                    let mut guard = runtime.lock().unwrap();
                    let snapshot = guard
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap();
                    assert_eq!(snapshot.generation, generation + 1);
                    assert_eq!(
                        snapshot.scan_session.unwrap().phase(),
                        FrontendScanPhase::Completed
                    );
                    assert!(!guard
                        .frontend_txn()
                        .has_uncollected_frontend_cleanup(FrontendRuntimeId(frontend_id), None));
                }
                stop_operation_for_test(&runtime, object_id, object_generation, stop_kind.unwrap())
                    .unwrap();
                proceed_tx.send(()).unwrap();
            }
            continuation.join().unwrap();
            let snapshot = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            if stop_kind == Some(FrontendWorkerKind::Scan) {
                assert_eq!(snapshot.generation, generation + 2);
                assert!(notifications.try_recv().is_err());
            } else {
                assert_eq!(snapshot.generation, generation + 1);
                assert_eq!(
                    notifications.try_iter().collect::<Vec<_>>(),
                    vec![FrontendScanNotification::End]
                );
                assert_eq!(
                    runtime
                        .lock()
                        .unwrap()
                        .query()
                        .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                        .unwrap(),
                    demux_before
                );
                // 継続自体が不要な復元票を発行していないことも比較する。
                let mut guard = runtime.lock().unwrap();
                let actual_tokens = guard
                    .prepare_bound_demux_runtime_rollback_tokens(FrontendRuntimeId(frontend_id))
                    .unwrap();
                assert_eq!(
                    actual_tokens
                        .iter()
                        .map(|token| (
                            token.demux_id(),
                            token.generation(),
                            #[cfg(feature = "test-playback-fmq")]
                            token.sequence(),
                        ))
                        .collect::<Vec<_>>(),
                    expected_tokens
                        .iter()
                        .map(|token| (
                            token.demux_id(),
                            token.generation(),
                            #[cfg(feature = "test-playback-fmq")]
                            token.sequence(),
                        ))
                        .collect::<Vec<_>>()
                );
                guard
                    .frontend_txn()
                    .commit_bound_demux_runtime_rollback_tokens(actual_tokens)
                    .unwrap();
                drop(guard);
            }
            control
                .lock()
                .unwrap()
                .frontend_txn()
                .commit_bound_demux_runtime_rollback_tokens(expected_tokens)
                .unwrap();
        }
    }

    #[test]
    fn stop_scan_preserves_tune_terminal_cleanup() {
        check_stop_kind_active_operation(
            FrontendWorkerKind::Tune,
            FrontendWorkerKind::Scan,
            false,
            Some(StopKindTerminalStage::TuneNoSignal),
        );
    }

    #[test]
    fn initial_tune_reserves_kind_before_publication() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        for stop_before_publication in [false, true] {
            let frontend_id = 7;
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let (object_id, object_generation) =
                open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
            let (entered_tx, entered_rx) = mpsc::channel();
            let (resume_tx, resume_rx) = mpsc::channel();
            let (published_tx, published_rx) = mpsc::channel();
            let (return_tx, return_rx) = mpsc::channel();
            let (worker_resume_tx, worker_resume_rx) = mpsc::channel();
            let (cancelled_tx, cancelled_rx) = mpsc::channel();
            let tune_runtime = Arc::clone(&runtime);
            let tune = std::thread::spawn(move || {
                START_BEFORE_PUBLICATION
                    .with(|barrier| *barrier.borrow_mut() = Some((entered_tx, resume_rx)));
                START_AFTER_PUBLICATION
                    .with(|barrier| *barrier.borrow_mut() = Some((published_tx, return_rx)));
                START_WORKER_TEST_BARRIER
                    .with(|barrier| *barrier.borrow_mut() = Some((worker_resume_rx, cancelled_tx)));
                let request = FrontendTuneRequest {
                    system: FrontendSystem::IsdbT,
                    frequency: 473_142_857,
                    end_frequency: None,
                    stream_id: None,
                    stream_id_kind: None,
                    bandwidth_hz: Some(6_000_000),
                    symbol_rate: None,
                    isdbt_layer_settings: Vec::new(),
                    partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
                };
                begin_frontend_tune(
                    &tune_runtime,
                    object_id,
                    object_generation,
                    request,
                    Arc::new(|_, _, _| Ok(())),
                )
            });
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let before = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
            assert_eq!(
                reaper
                    .pending_state(FrontendRuntimeId(frontend_id), FrontendWorkerKind::Tune)
                    .unwrap(),
                FrontendWorkerReaperPendingState::Replacement(
                    FrontendWorkerKind::Tune,
                    before.generation
                )
            );
            assert_eq!(
                reaper
                    .pending_state(FrontendRuntimeId(frontend_id), FrontendWorkerKind::Scan)
                    .unwrap(),
                FrontendWorkerReaperPendingState::Replacement(
                    FrontendWorkerKind::Tune,
                    before.generation
                )
            );
            stop_operation_for_test(
                &runtime,
                object_id,
                object_generation,
                FrontendWorkerKind::Scan,
            )
            .unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                before
            );
            if stop_before_publication {
                stop_operation_for_test(
                    &runtime,
                    object_id,
                    object_generation,
                    FrontendWorkerKind::Tune,
                )
                .unwrap();
                let stopped = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap();
                assert!(stopped.generation > before.generation);
                assert!(stopped.live_reader_descriptor.is_none());
                resume_tx.send(()).unwrap();
                published_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(
                    runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap(),
                    stopped
                );
                return_tx.send(()).unwrap();
                assert!(matches!(
                    tune.join().unwrap(),
                    Err(ObjectMethodUseCaseBuildError::Runtime(
                        HalError::InvalidState {
                            kind: HalInvalidStateKind::InvalidLifecycle,
                            ..
                        }
                    ))
                ));
                assert!(matches!(
                    cancelled_rx.recv_timeout(Duration::from_secs(2)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ));
                reaper
                    .wait_until_frontend_released(
                        FrontendRuntimeId(frontend_id),
                        std::time::Instant::now() + Duration::from_secs(2),
                    )
                    .unwrap();
                continue;
            }
            resume_tx.send(()).unwrap();
            published_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(!ensure_frontend_worker_reaper(&runtime)
                .unwrap()
                .has_pending_frontend(FrontendRuntimeId(frontend_id))
                .unwrap());
            let after_publication = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            stop_operation_for_test(
                &runtime,
                object_id,
                object_generation,
                FrontendWorkerKind::Scan,
            )
            .unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                after_publication
            );
            stop_operation_for_test(
                &runtime,
                object_id,
                object_generation,
                FrontendWorkerKind::Tune,
            )
            .unwrap();
            worker_resume_tx.send(()).unwrap();
            assert!(cancelled_rx.recv_timeout(Duration::from_secs(2)).unwrap());
            return_tx.send(()).unwrap();
            tune.join().unwrap().unwrap();
            ensure_frontend_worker_reaper(&runtime)
                .unwrap()
                .wait_until_frontend_released(
                    FrontendRuntimeId(frontend_id),
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
        }
    }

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
    fn check_replacement_reaps_old_worker_outside_service_lock(deadline_expires: bool) {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;

        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbElectricalState, LnbVoltage};
        for active in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for replacement in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for before_ticket in [false, true] {
                    for cleanup_failed in [false, true] {
                        let frontend_id = if deadline_expires { 1 } else { 1_000_015 };
                        let lnb_id = LnbRuntimeId(10001);
                        let (runtime, object_id, object_generation) = if deadline_expires {
                            let mut service =
                                runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                            service.set_worker_reaper_deadline_for_test(25);
                            let object = service
                                .root_open_txn()
                                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                                .map(|(entry, _)| entry)
                                .unwrap();
                            let registry = service.registry_mut_for_test();
                            assert!(registry
                                .retain_frontend_fixed_power_lease(
                                    FrontendRuntimeId(frontend_id),
                                    lnb_id,
                                )
                                .unwrap()
                                .is_new());
                            let prepared = registry
                                .prepare_public_lnb_voltage_apply(
                                    lnb_id,
                                    LnbElectricalState {
                                        voltage: LnbVoltage::Voltage15V,
                                        ..LnbElectricalState::safe()
                                    },
                                )
                                .unwrap();
                            registry
                                .finish_lnb_state_apply(
                                    lnb_id,
                                    prepared,
                                    LnbBackendApplyOutcome::Applied,
                                )
                                .unwrap();
                            (
                                Arc::new(Mutex::new(service)),
                                object.object_id(),
                                object.generation(),
                            )
                        } else {
                            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                            let (object_id, object_generation) =
                                open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
                            (runtime, object_id, object_generation)
                        };
                        let (body_tx, body_rx) = mpsc::channel();
                        let (entered_tx, entered_rx) = mpsc::channel();
                        let (release_tx, release_rx) = mpsc::channel();
                        start_frontend_worker_fixture(
                            &mut runtime.lock().unwrap(),
                            frontend_id,
                            active,
                            0,
                            move |ctx| {
                                if before_ticket {
                                    body_rx.recv().unwrap();
                                } else {
                                    while !ctx.cancel_requested() {
                                        std::thread::yield_now();
                                    }
                                }
                                TEARDOWN.with(|slot| {
                                    *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx))
                                });
                                let mut completion = FrontendWorkerCompletion::from(Ok(()));
                                if cleanup_failed {
                                    completion.cleanup_result = Err(HalError::Unsupported(
                                        "injected replacement cleanup failure",
                                    ));
                                }
                                completion
                            },
                        )
                        .unwrap();
                        if before_ticket {
                            body_tx.send(()).unwrap();
                            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                        let begin_runtime = runtime.clone();
                        let (begin_tx, begin_rx) = mpsc::channel();
                        let (begin_started_tx, begin_started_rx) = mpsc::channel();
                        let begin = std::thread::spawn(move || {
                            let request = FrontendTuneRequest {
                                system: if deadline_expires {
                                    FrontendSystem::IsdbS
                                } else {
                                    FrontendSystem::IsdbT
                                },
                                frequency: if deadline_expires {
                                    1_049_480_000
                                } else {
                                    473_142_857
                                },
                                end_frequency: None,
                                stream_id: None,
                                stream_id_kind: None,
                                bandwidth_hz: if deadline_expires {
                                    None
                                } else {
                                    Some(6_000_000)
                                },
                                symbol_rate: deadline_expires.then_some(28_860_000),
                                isdbt_layer_settings: Vec::new(),
                                partial_reception:
                                    FrontendIsdbtPartialReceptionRequirement::Unspecified,
                            };
                            begin_started_tx.send(()).unwrap();
                            begin_tx
                                .send(match replacement {
                                    FrontendWorkerKind::Tune => begin_frontend_tune(
                                        &begin_runtime,
                                        object_id,
                                        object_generation,
                                        request,
                                        Arc::new(|_, _, _| Ok(())),
                                    ),
                                    FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                        &begin_runtime,
                                        object_id,
                                        object_generation,
                                        request,
                                        Arc::new(|_, _, _| Ok(())),
                                    ),
                                })
                                .unwrap();
                        });
                        begin_started_rx
                            .recv_timeout(Duration::from_secs(2))
                            .unwrap();
                        if !before_ticket {
                            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        if deadline_expires {
                            // 旧TLSを解放せずに期限失敗・給電保持・保留予約を観測する。
                            let result = begin_rx.recv_timeout(Duration::from_secs(2));
                            let before = snapshot_before_tls_release(&runtime, |guard| {
                                (
                                    guard
                                        .query()
                                        .frontend_runtime_snapshot(frontend_id)
                                        .unwrap(),
                                    guard
                                        .registry()
                                        .frontend_fixed_power_lnb(FrontendRuntimeId(frontend_id)),
                                    reaper
                                        .pending_state(FrontendRuntimeId(frontend_id), replacement)
                                        .unwrap(),
                                )
                            });
                            release_tx.send(()).unwrap();
                            begin.join().unwrap();
                            let expected = HalError::cleanup_failed(
                                match replacement {
                                    FrontendWorkerKind::Tune => {
                                        "frontend tune replacement worker stop"
                                    }
                                    FrontendWorkerKind::Scan => {
                                        "frontend scan replacement worker stop"
                                    }
                                },
                                "old worker did not exit before the replacement deadline",
                            );
                            assert!(
                                matches!(result.unwrap(), Err(ObjectMethodUseCaseBuildError::Runtime(error)) if error == expected)
                            );
                            let (before, lease, pending) = before.unwrap().unwrap();
                            assert_eq!(before.generation, 1);
                            assert_eq!(before.state, FrontendRuntimeState::Failed);
                            assert_eq!(lease, Some(lnb_id));
                            assert_eq!(pending, FrontendWorkerReaperPendingState::CleanupOnly);
                            reaper
                                .wait_until_frontend_released(
                                    FrontendRuntimeId(frontend_id),
                                    std::time::Instant::now() + Duration::from_secs(2),
                                )
                                .unwrap();
                            let mut guard = runtime.lock().unwrap();
                            let after = guard
                                .query()
                                .frontend_runtime_snapshot(frontend_id)
                                .unwrap();
                            assert_eq!(after.generation, 1);
                            assert_eq!(after.state, FrontendRuntimeState::Failed);
                            assert!(!guard
                                .frontend_txn()
                                .is_frontend_worker_running_for_generation(
                                    FrontendRuntimeId(frontend_id),
                                    replacement,
                                    1
                                ));
                            assert_eq!(
                                guard
                                    .registry()
                                    .frontend_fixed_power_lnb(FrontendRuntimeId(frontend_id)),
                                cleanup_failed.then_some(lnb_id)
                            );
                            assert_eq!(guard.frontend_worker_cleanup_diagnostics().unwrap().records().iter().filter(|record|
                            record.kind() == FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                            && record.frontend_id() == frontend_id
                        ).count(), 1);
                            continue;
                        }
                        // 旧workerのTLS破棄待ち中にも、置換予約と新世代を共通ロックで参照できる。
                        let deadline = Instant::now() + Duration::from_millis(500);
                        let observed = loop {
                            if let Ok(guard) = runtime.try_lock() {
                                if reaper
                                    .pending_state(FrontendRuntimeId(frontend_id), replacement)
                                    .unwrap()
                                    == FrontendWorkerReaperPendingState::Replacement(replacement, 1)
                                {
                                    break Some(
                                        guard
                                            .query()
                                            .frontend_runtime_snapshot(frontend_id)
                                            .unwrap()
                                            .generation,
                                    );
                                }
                            }
                            if Instant::now() >= deadline {
                                break None;
                            }
                            std::thread::yield_now();
                        };
                        let returned_before_release = begin_rx.try_recv().is_ok();
                        release_tx.send(()).unwrap();
                        begin.join().unwrap();
                        assert_eq!(observed, Some(1), "{active:?} -> {replacement:?}");
                        assert!(!returned_before_release);
                        let result = begin_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        if cleanup_failed {
                            assert!(matches!(
                                result,
                                Err(ObjectMethodUseCaseBuildError::Runtime(
                                    HalError::Unsupported("injected replacement cleanup failure")
                                ))
                            ));
                        } else {
                            // /dev/nullのbackendでは要求は成功しない場合がある。旧worker回収の失敗とは区別する。
                            assert!(!matches!(
                                result,
                                Err(ObjectMethodUseCaseBuildError::Runtime(
                                    HalError::CleanupFailed { .. }
                                ))
                            ));
                        }
                        assert!(!reaper
                            .has_pending_frontend(FrontendRuntimeId(frontend_id))
                            .unwrap());
                    }
                }
            }
        }
    }

    #[test]
    fn replacement_reaps_old_worker_outside_service_lock() {
        check_replacement_reaps_old_worker_outside_service_lock(false);
    }

    #[test]
    fn replacement_deadline_retains_worker_until_thread_local_teardown_finishes() {
        check_replacement_reaps_old_worker_outside_service_lock(true);
    }

    #[test]
    fn scan_submit_record_failure_diagnostic_keeps_actual_step_and_generations() {
        let service = TunerServiceRuntime::new();
        let target = FrontendWorkerCleanupTarget::frontend(FrontendRuntimeId(1));
        for old in [None, Some(8)] {
            for primary in [
                HalError::Unsupported("巻戻し済み投入失敗"),
                HalError::cleanup_failed("scan投入", "巻戻し未確定"),
            ] {
                let lock_error = HalError::ServiceRuntimeLockPoisoned {
                    operation: "Scan投入結果の記録",
                };
                let error = finish_scan_submit_record_lock_failure(
                    service.frontend_worker_cleanup_diagnostic_sink(),
                    primary.clone(),
                    lock_error.clone(),
                    "Scan投入結果の記録失敗",
                    target,
                    old,
                    9,
                );
                assert_eq!(error.primary_error(), &primary);
                assert_eq!(error.cleanup_error(), Some(&lock_error));
                let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
                let record = snapshot.records().last().unwrap();
                assert_eq!(
                    record.kind(),
                    FrontendWorkerCleanupDiagnosticKind::ScanSubmitFailureRecord
                );
                assert_eq!(record.public_error(), Some(&error));
                let steps = record.report().outcomes();
                assert_eq!(steps.len(), 2);
                assert!(
                    matches!(&steps[0], FrontendWorkerCleanupStepOutcome::CompleteReplacement {
                    worker_kind: FrontendWorkerKind::Scan, stopped_worker_generation, new_worker_generation: 9, result: Ok(()), ..
                } if stopped_worker_generation.as_option() == old)
                );
                assert!(
                    matches!(&steps[1], FrontendWorkerCleanupStepOutcome::RecordScanSubmitFailure { result: Err(actual), .. } if actual == &lock_error)
                );
            }
        }
    }

    #[test]
    fn pending_replacement_is_cancelled_only_by_matching_stop() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        for (replacement, other, poisoned) in [
            (FrontendWorkerKind::Tune, FrontendWorkerKind::Scan),
            (FrontendWorkerKind::Scan, FrontendWorkerKind::Tune),
        ]
        .into_iter()
        .flat_map(|(replacement, other)| {
            [false, true].map(|poisoned| (replacement, other, poisoned))
        }) {
            let frontend_id = 1_000_015;
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let (object_id, object_generation) =
                open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
            if poisoned {
                runtime
                    .lock()
                    .unwrap()
                    .frontend_worker_cleanup_diagnostic_sink()
                    .poison_for_test();
            }
            let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
            let (before, reservation) = {
                let mut guard = runtime.lock().unwrap();
                let mut txn = guard.frontend_txn();
                let generation = txn
                    .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
                    .unwrap();
                txn.fence_frontend_worker_replacement_generation(
                    FrontendRuntimeId(frontend_id),
                    generation,
                )
                .unwrap();
                (
                    guard
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap(),
                    reaper
                        .reserve_replacement(
                            FrontendRuntimeId(frontend_id),
                            replacement,
                            generation,
                        )
                        .unwrap(),
                )
            };
            stop_operation_for_test(&runtime, object_id, object_generation, other).unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                before
            );
            stop_operation_for_test(&runtime, object_id, object_generation, replacement).unwrap();
            let after = runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert!(after.generation > before.generation);
            assert!(after.live_reader_descriptor.is_none());
            assert!(reaper
                .has_pending_frontend(FrontendRuntimeId(frontend_id))
                .unwrap());
            assert_eq!(
                reaper
                    .pending_state(FrontendRuntimeId(frontend_id), replacement)
                    .unwrap(),
                FrontendWorkerReaperPendingState::Replacement(replacement, before.generation)
            );
            stop_operation_for_test(&runtime, object_id, object_generation, replacement).unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id)
                    .unwrap(),
                after
            );
            reaper.release_replacement_reservation(reservation).unwrap();
        }
    }

    #[test]
    fn opposite_stop_preserves_fixed_power_until_pending_stop_completes() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbElectricalState, LnbRuntimeState, LnbVoltage,
        };

        for (active, other, poisoned) in [
            (FrontendWorkerKind::Tune, FrontendWorkerKind::Scan),
            (FrontendWorkerKind::Scan, FrontendWorkerKind::Tune),
        ]
        .into_iter()
        .flat_map(|(active, other)| [false, true].map(|poisoned| (active, other, poisoned)))
        {
            for (cleanup_failed, powered, owner_drop) in [
                (false, false, false),
                (false, true, false),
                (false, true, true),
                (true, true, false),
            ] {
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let object = service
                    .root_open_txn()
                    .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id.0))
                    .map(|(entry, _)| entry)
                    .unwrap();
                if poisoned {
                    service
                        .frontend_worker_cleanup_diagnostic_sink()
                        .poison_for_test();
                }
                let registry = service.registry_mut_for_test();
                assert!(registry
                    .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                    .unwrap()
                    .is_new());
                if powered {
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
                }
                let generation = service
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap()
                    .generation;
                let (started_tx, started_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut service,
                    frontend_id.0,
                    active,
                    generation,
                    move |_| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        FrontendWorkerCompletion::new(
                            Ok(()),
                            if cleanup_failed {
                                Err(HalError::Unsupported("injected worker cleanup failure"))
                            } else {
                                Ok(())
                            },
                        )
                    },
                )
                .unwrap();
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                stop_operation_for_test(&runtime, object.object_id(), object.generation(), active)
                    .unwrap();
                let before = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap();
                assert_eq!(
                    reaper.pending_state(frontend_id, active).unwrap(),
                    FrontendWorkerReaperPendingState::CleanupOnly
                );
                for requested in [active, other] {
                    stop_operation_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        requested,
                    )
                    .unwrap();
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard
                            .query()
                            .frontend_runtime_snapshot(frontend_id.0)
                            .unwrap(),
                        before
                    );
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        LnbRuntimeState::Open
                    );
                }
                release_tx.send(()).unwrap();
                reaper
                    .wait_until_frontend_released(
                        frontend_id,
                        std::time::Instant::now() + Duration::from_secs(2),
                    )
                    .unwrap();
                let guard = runtime.lock().unwrap();
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    if powered || cleanup_failed {
                        Some(lnb_id)
                    } else {
                        None
                    },
                );
                // 給電中は回収成功後のOFF試行だけが /dev/null で失敗し、LNBを隔離する。
                assert_eq!(
                    guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                    if powered && !cleanup_failed {
                        LnbRuntimeState::Quarantined
                    } else {
                        LnbRuntimeState::Open
                    },
                );
                assert_eq!(
                    guard
                        .object_table()
                        .entry(object.object_id())
                        .unwrap()
                        .lifecycle,
                    if cleanup_failed {
                        crate::RuntimeObjectLifecycle::Quarantined
                    } else {
                        crate::RuntimeObjectLifecycle::Live
                    }
                );
                if !poisoned && !cleanup_failed {
                    let records = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let record = records
                        .records()
                        .iter()
                        .find(|record| {
                            record.kind()
                                == FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                        })
                        .unwrap();
                    assert!(matches!(record.report().outcomes(), [
                        FrontendWorkerCleanupStepOutcome::StopWorker { result: Ok(()), .. },
                        FrontendWorkerCleanupStepOutcome::CompleteStopObject { result: Ok(()), .. },
                        FrontendWorkerCleanupStepOutcome::ReleaseFixedPower { operation_generation, result, .. }
                    ] if *operation_generation == before.generation && result.is_err() == powered));
                }
                drop(guard);
                if !cleanup_failed {
                    // OFFのみ失敗した場合も、実際のclose入口が回収を開始できる。
                    let close = if owner_drop {
                        let plan = crate::quarantine_object_drop_leak_use_case(
                            &mut runtime.lock().unwrap(),
                            object.object_id(),
                            object.generation(),
                        )
                        .unwrap()
                        .expect_prepared();
                        plan.execute_frontend_domain_for_test(runtime.clone())
                    } else {
                        let plan = crate::close_object_use_case(
                            &mut runtime.lock().unwrap(),
                            object.object_id(),
                            object.generation(),
                            AidlObjectKind::Frontend,
                            AidlMethodCall::FrontendClose,
                        )
                        .unwrap();
                        let _attempt = plan
                            .begin_cleanup_attempt(&mut runtime.lock().unwrap())
                            .unwrap();
                        close_frontend_workers_and_live_data(
                            runtime.clone(),
                            frontend_id,
                            FrontendWorkerCancelReason::StopRequested,
                        )
                    };
                    assert_eq!(close.is_err(), powered);
                    if !poisoned {
                        let guard = runtime.lock().unwrap();
                        let generation = guard
                            .query()
                            .frontend_runtime_generation(frontend_id)
                            .unwrap();
                        let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                        let record = diagnostics
                            .records()
                            .iter()
                            .rev()
                            .find(|record| {
                                record.kind() == FrontendWorkerCleanupDiagnosticKind::FrontendClose
                            })
                            .unwrap();
                        assert_eq!(record.report().outcomes().iter().any(|step| matches!(step,
                            FrontendWorkerCleanupStepOutcome::ReleaseFixedPower { operation_generation, result: Err(_), .. }
                            if *operation_generation == generation)), powered);
                        assert_eq!(record.report().first_error().is_some(), powered);
                    }

                    if powered {
                        let guard = runtime.lock().unwrap();
                        let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                        assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                        assert_eq!(
                            lnb.last_failure().unwrap().step,
                            maleicacid_tuner_hal2_lnb::LnbFailureStep::ApplyBackend
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn product_stop_tune_recovers_after_deadline_without_second_client_request() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use crate::object_method_use_case::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, AidlObjectKind};
        let frontend_id = 1_000_013;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (object_id, object_generation, worker_generation, started_rx, cancelled_rx, release_tx) = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0013,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            service.set_worker_reaper_deadline_for_test(20);
            let object = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id))
                .map(|(entry, _)| entry)
                .unwrap();
            let generation = service
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap()
                .generation;
            let plan = FrontendBackendTunePlan::new(
                FrontendRuntimeId(frontend_id),
                generation,
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/unused-stop-tune-product-test"),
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
            );
            let ticket = service
                .frontend_txn()
                .prepare_backend_submit(FrontendWorkerKind::Tune, plan)
                .unwrap();
            let (started_tx, started_rx) = mpsc::channel();
            let (cancelled_tx, cancelled_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            service
                .frontend_txn()
                .start_worker_with_prepared_submit(
                    ticket,
                    move |ctx, ticket| {
                        assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                        started_tx.send(()).unwrap();
                        while !ctx.cancel_requested() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        cancelled_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok(())
                    },
                    |_| {},
                )
                .unwrap();
            (
                object.object_id(),
                object.generation(),
                generation,
                started_rx,
                cancelled_rx,
                release_tx,
            )
        };
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let stop = || {
            ObjectMethodUseCase::execute_shared_after_live(
                &runtime,
                object_id,
                object_generation,
                AidlObjectKind::Frontend,
                || Ok::<_, HalError>((AidlMethodCall::FrontendStopTune, ())),
                |shared, token, ()| {
                    FrontendTuneScanTxn::stop_tune(
                        shared,
                        object_id,
                        object_generation,
                        FrontendWorkerCancelReason::SupersededByNewRequest,
                        token,
                    )
                },
            )
        };
        stop().unwrap();
        cancelled_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
        let mut observed_deadline = false;
        for _ in 0..100 {
            if runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink()
                .snapshot()
                .unwrap()
                .records()
                .iter()
                .any(|record| {
                    record.frontend_id() == frontend_id
                        && record.kind()
                            == FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline
                })
            {
                observed_deadline = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            observed_deadline,
            "worker解放前に期限処理が実行されていません"
        );
        let snapshot = runtime
            .lock()
            .unwrap()
            .frontend_worker_cleanup_diagnostics()
            .unwrap();
        let deadline = snapshot
            .records()
            .iter()
            .find(|record| {
                record.kind() == FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline
                    && record.frontend_id() == frontend_id
            })
            .unwrap();
        assert!(matches!(deadline.report().outcomes(), [
            FrontendWorkerCleanupStepOutcome::CompleteStopObject {
                worker_kind: FrontendWorkerKind::Tune,
                worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(generation),
                result: Err(_), ..
            }
        ] if *generation == worker_generation));
        assert!(reaper
            .has_pending_frontend(FrontendRuntimeId(frontend_id))
            .unwrap());
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .object_table()
                .entry(object_id)
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Live,
            "fence済みの停止期限はAIDL objectを永久隔離してはならない"
        );

        release_tx.send(()).unwrap();
        reaper
            .wait_until_frontend_released(
                FrontendRuntimeId(frontend_id),
                std::time::Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .object_table()
                .entry(object_id)
                .unwrap()
                .lifecycle,
            crate::RuntimeObjectLifecycle::Live,
        );
        // 同じ公開Frontend objectの正規stop入口が再び受付可能になる。
        stop().unwrap();
    }

    // 意図的な期限超過対照と成功側の実競合を異なる試験予算で検査する。
    const FIXED_POWER_RECEIPT_TEST_BUDGET_MS: u64 = 1_000;
    const FIXED_POWER_TEST_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
    #[cfg(feature = "test-reaper-state-lock")]
    const FIXED_POWER_CONTENTION_TEST_BUDGET_MS: u64 = 5_000;

    fn fixed_power_reaper_fixture(
        profile: crate::registry::LnbRegistryProfile,
        budget_ms: u64,
    ) -> (
        SharedRuntime,
        FrontendWorkerReaperHandle,
        crate::RuntimeObjectEntry,
        FrontendTuneRequest,
    ) {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        let mut service = runtime_with_lnb(profile);
        let frontend_id = FrontendRuntimeId(1);
        let object = service
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(frontend_id.0))
            .unwrap()
            .0;
        if profile != crate::registry::LnbRegistryProfile::NoPower {
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                10001,
                maleicacid_tuner_hal2_domain_request::LnbVoltageRequest::Voltage15V,
            );
        }
        service.set_worker_reaper_deadline_for_test(budget_ms);
        let runtime = Arc::new(Mutex::new(service));
        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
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
        (runtime, reaper, object, request)
    }

    fn verify_fixed_power_reaper_result(
        runtime: &SharedRuntime,
        reaper: &FrontendWorkerReaperHandle,
        frontend: FrontendRuntimeId,
        result: Result<FrontendFixedPowerPreparation, HalError>,
        expect_rejection: bool,
    ) {
        let lease = || {
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend)
        };
        if expect_rejection {
            assert!(
                matches!(result, Err(HalError::CleanupFailed { .. })),
                "{result:?}"
            );
        } else {
            let preparation = result.unwrap();
            assert_eq!(lease(), Some(crate::registry::LnbRuntimeId(10001)));
            FrontendTuneScanTxn::finish_fixed_power_after_begin(preparation, Ok(()), None).unwrap();
            FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(runtime, frontend, 0)
                .into_result()
                .unwrap();
        }
        assert!(!reaper.has_pending_frontend(frontend).unwrap());
        assert_eq!(lease(), None);
    }

    #[test]
    fn fixed_power_initial_pending_receipt_survives_gate_handoff_and_original_deadline() {
        use crate::registry::LnbRegistryProfile;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for late in [false, true] {
                    let budget = Duration::from_millis(FIXED_POWER_RECEIPT_TEST_BUDGET_MS);
                    let (runtime, reaper, object, request) =
                        fixed_power_reaper_fixture(profile, FIXED_POWER_RECEIPT_TEST_BUDGET_MS);
                    let frontend = FrontendRuntimeId(1);
                    let reservation = reaper.reserve_replacement(frontend, kind, 0).unwrap();
                    let scan = (kind == FrontendWorkerKind::Scan)
                        .then_some((FrontendScanMode::Auto, request));
                    let start = Instant::now();
                    let result = std::thread::scope(|scope| {
                        let (gate_tx, gate_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        let caller = scope.spawn(|| {
                            crate::registry::AFTER_LNB_PHYSICAL_IO.with(|slot| {
                                *slot.borrow_mut() = Some(Box::new(move || {
                                    gate_tx.send(()).unwrap();
                                    resume_rx
                                        .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                        .unwrap();
                                }));
                            });
                            FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                &runtime,
                                object.object_id(),
                                object.generation(),
                                scan.as_ref(),
                            )
                        });
                        gate_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .frontend_fixed_power_lnb(frontend),
                            None
                        );
                        if late {
                            std::thread::sleep(budget);
                        }
                        reaper.release_replacement_reservation(reservation).unwrap();
                        if !late {
                            assert!(start.elapsed() < budget, "期限内実解放の前提");
                            // 呼出元を元の期限より遅く再開させる。
                            std::thread::sleep(budget);
                        }
                        resume_tx.send(()).unwrap();
                        caller.join().unwrap()
                    });
                    verify_fixed_power_reaper_result(&runtime, &reaper, frontend, result, late);
                }
            }
        }
    }

    #[cfg(feature = "test-reaper-state-lock")]
    #[test]
    fn public_tune_scan_carries_fixed_power_receipt_across_both_reaper_locks() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId, AFTER_LNB_PHYSICAL_IO};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                // 期限後再開の対照と、予約台帳／終端ロックの実競合を区別する。
                for (contended, terminal) in [(false, false), (true, false), (true, true)] {
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, false, false);
                    let budget_ms = if contended {
                        FIXED_POWER_CONTENTION_TEST_BUDGET_MS
                    } else {
                        FIXED_POWER_RECEIPT_TEST_BUDGET_MS
                    };
                    let budget = Duration::from_millis(budget_ms);
                    service.set_worker_reaper_deadline_for_test(budget_ms);
                    let frontend = FrontendRuntimeId(1);
                    let lnb = LnbRuntimeId(10001);
                    let object = service
                        .root_open_txn()
                        .open_root_object(crate::RootOpenRequest::FrontendById(frontend.0))
                        .unwrap()
                        .0;
                    crate::tests::apply_public_voltage_for_test(
                        &mut service,
                        lnb.0,
                        maleicacid_tuner_hal2_domain_request::LnbVoltageRequest::Voltage15V,
                    );
                    let runtime = Arc::new(Mutex::new(service));
                    let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let mut old = (kind == FrontendWorkerKind::Tune)
                        .then(|| reaper.reserve_replacement(frontend, kind, 0).unwrap());
                    std::thread::scope(|scope| {
                        let (scan_ready_tx, scan_ready_rx) = mpsc::channel();
                        let (scan_go_tx, scan_go_rx) = mpsc::channel();
                        let (gate_tx, gate_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        let (prepared_tx, prepared_rx) = mpsc::channel();
                        let (contended_tx, contended_rx) = mpsc::channel();
                        let observed = runtime.clone();
                        let mut attempt_started = Instant::now();
                        let caller = scope.spawn(|| {
                            if contended {
                                maleicacid_tuner_hal2_control_core::on_registered_reaper_wait_contended_for_test(move || {
                                    contended_tx.send(()).unwrap();
                                });
                            }
                            if kind == FrontendWorkerKind::Scan {
                                SCAN_BEFORE_POWER_PREPARATION.with(|slot| {
                                    *slot.borrow_mut() = Some((scan_ready_tx, scan_go_rx));
                                });
                            }
                            AFTER_LNB_PHYSICAL_IO.with(|slot| {
                                *slot.borrow_mut() = Some(Box::new(move || {
                                    gate_tx.send(()).unwrap();
                                    resume_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                                    AFTER_LNB_PHYSICAL_IO.with(|next| {
                                        *next.borrow_mut() = Some(Box::new(move || {
                                            let guard = observed.lock().unwrap();
                                            prepared_tx
                                                .send((
                                                    guard
                                                        .registry()
                                                        .frontend_fixed_power_lnb(frontend),
                                                    guard
                                                        .registry()
                                                        .fixed_power_begin_pending(frontend),
                                                ))
                                                .unwrap();
                                        }));
                                    });
                                }));
                            });
                            match kind {
                                FrontendWorkerKind::Tune => begin_frontend_tune(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    request,
                                    Arc::new(|_, _, _| Ok(())),
                                ),
                                FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    request,
                                    Arc::new(|_, _, _| Ok(())),
                                ),
                            }
                        });
                        if kind == FrontendWorkerKind::Scan {
                            // 最初の通常受付が終わった直後に実回収予約を取得し、固定給電準備を待機させる。
                            scan_ready_rx
                                .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                .unwrap();
                            old = Some(reaper.reserve_replacement(frontend, kind, 0).unwrap());
                            attempt_started = Instant::now();
                            scan_go_tx.send(()).unwrap();
                        }
                        gate_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .frontend_fixed_power_lnb(frontend),
                            None
                        );
                        if contended {
                            // 呼出元をロック保持中に再開し、登録済み観測票による実際の競合を確認してから解放する。
                            reaper
                                .runtime
                                .with_reaper_state_lock_for_test(terminal, || {
                                    resume_tx.send(()).unwrap();
                                    contended_rx
                                        .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                        .unwrap();
                                })
                                .unwrap();
                        }
                        reaper
                            .release_replacement_reservation(old.take().unwrap())
                            .unwrap();
                        assert!(attempt_started.elapsed() < budget, "期限内実解放の前提");
                        if !contended {
                            // こちらは競合を模擬せず、受理済み時刻証跡による期限後再開だけを確認する。
                            std::thread::sleep(budget);
                            resume_tx.send(()).unwrap();
                        }
                        assert_eq!(
                            prepared_rx
                                .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                .unwrap(),
                            (Some(lnb), true)
                        );
                        caller.join().unwrap().unwrap();
                    });
                    assert_eq!(
                        runtime
                            .lock()
                            .unwrap()
                            .query()
                            .frontend_runtime_generation(frontend)
                            .unwrap(),
                        1
                    );
                    runtime
                        .lock()
                        .unwrap()
                        .set_worker_reaper_deadline_for_test(5_000);
                    stop_operation_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        kind,
                    )
                    .unwrap();
                    reaper
                        .wait_until_frontend_released(
                            frontend,
                            Instant::now() + Duration::from_secs(2),
                        )
                        .unwrap();
                    assert!(!reaper.has_pending_frontend(frontend).unwrap());
                    assert_eq!(
                        runtime
                            .lock()
                            .unwrap()
                            .registry()
                            .frontend_fixed_power_lnb(frontend),
                        None
                    );
                }
            }
        }
    }

    #[cfg(feature = "test-reaper-state-lock")]
    fn finish_reaper_contention_test<T>(
        caller: std::thread::ScopedJoinHandle<'_, Result<T, HalError>>,
        holder: std::thread::ScopedJoinHandle<'_, ()>,
        release: mpsc::Sender<()>,
        contended: mpsc::Receiver<()>,
        success_deadline: Option<Instant>,
    ) -> Result<T, HalError> {
        if let Some(deadline) = success_deadline {
            // 実競合を観測するまで解放せず、実際にholderが終了した時点も期限内と確認する。
            contended
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("期限内に実競合を観測する");
            release.send(()).unwrap();
            holder.join().unwrap();
            assert!(
                Instant::now() < deadline,
                "期限内の実ロック解放が試験の前提"
            );
            caller.join().unwrap()
        } else {
            // 期限超過対照では呼出し拒否までロックを保持する。
            let result = caller.join().unwrap();
            release.send(()).unwrap();
            holder.join().unwrap();
            result
        }
    }

    #[cfg(feature = "test-reaper-state-lock")]
    #[test]
    fn frontend_revalidation_distinguishes_actual_re_reservation_and_state_contention() {
        use crate::registry::LnbRegistryProfile;
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                let (runtime, reaper, object, _) =
                    fixed_power_reaper_fixture(profile, FIXED_POWER_CONTENTION_TEST_BUDGET_MS);
                let frontend = FrontendRuntimeId(1);
                let reservation = reaper.reserve_replacement(frontend, kind, 0).unwrap();
                assert!(matches!(
                    reaper.revalidate_release(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        frontend,
                        Instant::now() + Duration::from_secs(1)
                    ),
                    Err(HalError::CleanupFailed { .. })
                ));
                reaper.release_replacement_reservation(reservation).unwrap();
                for (terminal, late) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    std::thread::scope(|scope| {
                        let (held_tx, held_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        let holder = scope.spawn(|| {
                            reaper
                                .runtime
                                .with_reaper_state_lock_for_test(terminal, move || {
                                    held_tx.send(()).unwrap();
                                    resume_rx
                                        .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                        .unwrap();
                                })
                                .unwrap();
                        });
                        held_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                        let deadline = Instant::now()
                            + if late {
                                Duration::ZERO
                            } else {
                                Duration::from_millis(FIXED_POWER_CONTENTION_TEST_BUDGET_MS)
                            };
                        let (contended_tx, contended_rx) = mpsc::channel();
                        let (runtime_ref, reaper_ref, object_ref) = (&runtime, &reaper, &object);
                        let caller = scope.spawn(move || {
                            if !late {
                                maleicacid_tuner_hal2_control_core::on_reaper_wait_contended_for_test(
                                    move || contended_tx.send(()).unwrap(),
                                );
                            }
                            reaper_ref.revalidate_release(
                                runtime_ref, object_ref.object_id(), object_ref.generation(), frontend, deadline,
                            ).map(|_| ())
                        });
                        let result = finish_reaper_contention_test(
                            caller,
                            holder,
                            resume_tx,
                            contended_rx,
                            (!late).then_some(deadline),
                        );
                        assert_eq!(result.is_ok(), !late);
                        if late {
                            assert!(matches!(result, Err(HalError::CleanupFailed { .. })));
                        }
                    });
                    assert!(!reaper.has_pending_frontend(frontend).unwrap());
                }
            }
        }
    }

    #[cfg(feature = "test-reaper-state-lock")]
    #[test]
    fn fixed_power_revalidation_retries_only_contention_under_original_deadline() {
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                // 0:予約台帳、1:runtime、2:物理gate、3:実際の再予約、4:回収終端。
                for (lock, late) in [
                    (0, false),
                    (0, true),
                    (1, false),
                    (1, true),
                    (2, false),
                    (2, true),
                    (3, false),
                    (4, false),
                    (4, true),
                ] {
                    let budget_ms = if late {
                        FIXED_POWER_RECEIPT_TEST_BUDGET_MS
                    } else {
                        FIXED_POWER_CONTENTION_TEST_BUDGET_MS
                    };
                    let (runtime, reaper, object, request) =
                        fixed_power_reaper_fixture(profile, budget_ms);
                    let frontend = FrontendRuntimeId(1);
                    let old = reaper.reserve_replacement(frontend, kind, 0).unwrap();
                    let authority = runtime
                        .lock()
                        .unwrap()
                        .registry()
                        .lnb_physical_io_authority(LnbRuntimeId(10001))
                        .unwrap();
                    let scan = (kind == FrontendWorkerKind::Scan)
                        .then_some((FrontendScanMode::Auto, request));
                    let result = std::thread::scope(|scope| {
                        let (entered_tx, entered_rx) = mpsc::channel();
                        let (proceed_tx, proceed_rx) = mpsc::channel();
                        let release_reaper = reaper.clone();
                        let (contended_tx, contended_rx) = mpsc::channel();
                        let started = Instant::now();
                        let caller = scope.spawn(|| {
                            crate::registry::AFTER_LNB_PHYSICAL_IO.with(|slot| {
                                *slot.borrow_mut() = Some(Box::new(move || {
                                    release_reaper.release_replacement_reservation(old).unwrap();
                                }));
                            });
                            crate::frontend_ops::FIXED_POWER_BEFORE_REVALIDATION.with(|slot| {
                                *slot.borrow_mut() = Some(Box::new(move || {
                                    entered_tx.send(()).unwrap();
                                    proceed_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                                    if !late && lock != 3 {
                                        maleicacid_tuner_hal2_control_core::on_reaper_wait_contended_for_test(
                                            move || contended_tx.send(()).unwrap(),
                                        );
                                    }
                                }));
                            });
                            FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                &runtime,
                                object.object_id(),
                                object.generation(),
                                scan.as_ref(),
                            )
                        });
                        entered_rx
                            .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                            .unwrap();
                        if lock == 3 {
                            let newer = reaper.reserve_replacement(frontend, kind, 1).unwrap();
                            proceed_tx.send(()).unwrap();
                            let result = caller.join().unwrap();
                            assert!(reaper.has_pending_frontend(frontend).unwrap());
                            reaper.release_replacement_reservation(newer).unwrap();
                            return result;
                        }
                        let (held_tx, held_rx) = mpsc::channel();
                        let (release_tx, release_rx) = mpsc::channel();
                        let holder = scope.spawn(|| {
                            let hold = move || {
                                held_tx.send(()).unwrap();
                                release_rx
                                    .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                    .unwrap();
                            };
                            match lock {
                                0 | 4 => reaper
                                    .runtime
                                    .with_reaper_state_lock_for_test(lock == 4, hold)
                                    .unwrap(),
                                1 => {
                                    let _held = runtime.lock().unwrap();
                                    hold();
                                }
                                _ => authority
                                    .execute(|_| {
                                        hold();
                                        Ok(())
                                    })
                                    .unwrap(),
                            }
                        });
                        held_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                        proceed_tx.send(()).unwrap();
                        finish_reaper_contention_test(
                            caller,
                            holder,
                            release_tx,
                            contended_rx,
                            (!late).then_some(started + Duration::from_millis(budget_ms)),
                        )
                    });
                    verify_fixed_power_reaper_result(
                        &runtime,
                        &reaper,
                        frontend,
                        result,
                        late || lock == 3,
                    );
                }
            }
        }
    }

    #[cfg(feature = "test-reaper-state-lock")]
    #[test]
    fn frontend_initial_unknown_lock_does_not_create_release_receipt() {
        use crate::registry::LnbRegistryProfile;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for (terminal, late) in [(false, false), (false, true), (true, false), (true, true)] {
                let budget_ms = if late {
                    0
                } else {
                    FIXED_POWER_CONTENTION_TEST_BUDGET_MS
                };
                let (runtime, reaper, object, _) = fixed_power_reaper_fixture(
                    LnbRegistryProfile::NoPower,
                    FIXED_POWER_CONTENTION_TEST_BUDGET_MS,
                );
                let frontend = FrontendRuntimeId(1);
                // 直前の回収が確定済みでも、初回照会が競合している間はその時刻証跡を発行できない。
                let old = reaper.reserve_replacement(frontend, kind, 0).unwrap();
                reaper.release_replacement_reservation(old).unwrap();
                runtime
                    .lock()
                    .unwrap()
                    .set_worker_reaper_deadline_for_test(budget_ms);
                std::thread::scope(|scope| {
                    let (held_tx, held_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    let holder = scope.spawn(|| {
                        reaper
                            .runtime
                            .with_reaper_state_lock_for_test(terminal, move || {
                                held_tx.send(()).unwrap();
                                release_rx
                                    .recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT)
                                    .unwrap();
                            })
                            .unwrap();
                    });
                    held_rx.recv_timeout(FIXED_POWER_TEST_SYNC_TIMEOUT).unwrap();
                    let (contended_tx, contended_rx) = mpsc::channel();
                    let started = Instant::now();
                    let caller = scope.spawn(|| {
                        if !late {
                            maleicacid_tuner_hal2_control_core::on_reaper_wait_contended_for_test(
                                move || contended_tx.send(()).unwrap(),
                            );
                        }
                        wait_for_frontend_reaper_release(
                            &runtime,
                            &reaper,
                            runtime.lock().unwrap(),
                            object.object_id(),
                            object.generation(),
                            frontend,
                        )
                        .map(|_| ())
                    });
                    let result = finish_reaper_contention_test(
                        caller,
                        holder,
                        release_tx,
                        contended_rx,
                        (!late).then_some(started + Duration::from_millis(budget_ms)),
                    );
                    assert_eq!(result.is_ok(), !late);
                    if late {
                        assert!(matches!(result, Err(HalError::CleanupFailed { .. })));
                    }
                });
                assert!(!reaper.has_pending_frontend(frontend).unwrap());
                assert_eq!(
                    runtime
                        .lock()
                        .unwrap()
                        .registry()
                        .frontend_fixed_power_lnb(frontend),
                    None
                );
            }
        }
    }

    #[test]
    fn frontend_revalidation_at_expired_deadline_allows_only_immediate_lock() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let deadline = Instant::now() - Duration::from_millis(1);
        let held = runtime.lock().unwrap();
        assert!(matches!(
            TunerServiceRuntime::lock_shared_by(
                &runtime,
                deadline,
                "再検証期限試験",
                "frontend worker reaperの受付"
            ),
            Err(HalError::CleanupFailed { .. })
        ));
        drop(held);
        // 最終照会で期限内の完了を確認した後は、再検証のための待機は追加しない。
        assert!(TunerServiceRuntime::lock_shared_by(
            &runtime,
            deadline,
            "再検証期限試験",
            "frontend worker reaperの受付"
        )
        .is_ok());
    }

    #[test]
    fn frontend_admission_budget_retains_pending_tune_and_scan_ownership() {
        let mut capability = crate::CapabilitySnapshot::product_default();
        capability.worker_reaper_deadline_ms = 5;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(capability),
        ));
        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            let reservation = reaper
                .reserve_replacement(FrontendRuntimeId(7), kind, 0)
                .unwrap();
            let budget = Duration::from_millis(
                runtime
                    .lock()
                    .unwrap()
                    .capability_snapshot()
                    .worker_reaper_deadline_ms,
            );
            let started = Instant::now();
            assert!(matches!(
                reaper.wait_until_frontend_released(
                    FrontendRuntimeId(7),
                    std::time::Instant::now() + budget
                ),
                Err(HalError::CleanupFailed { .. })
            ));
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(reaper.has_pending_frontend(FrontendRuntimeId(7)).unwrap());
            assert!(reaper
                .reserve_replacement(FrontendRuntimeId(7), kind, 0)
                .is_err());
            reaper.release_replacement_reservation(reservation).unwrap();
            assert!(reaper
                .wait_until_frontend_released(
                    FrontendRuntimeId(7),
                    std::time::Instant::now() + Duration::ZERO
                )
                .is_ok());
        }
    }

    #[test]
    fn join_observer_notice_keeps_typed_error_and_is_not_a_worker_terminal() {
        use maleicacid_tuner_hal2_common::HalErrorDetail;
        let runtime = TunerServiceRuntime::new();
        let sink = runtime.frontend_worker_cleanup_diagnostic_sink();
        let frontend_id = FrontendRuntimeId(7);
        let error = HalError::Io {
            backend: "maleicacid-frontend-live-pump",
            operation: "物理join実行thread生成",
            path: None,
            errno: Some(11),
            detail: HalErrorDetail::new("join observer could not start"),
        };
        let failure_state = runtime.failure_state().snapshot();
        record_frontend_join_observer_failure(
            &sink,
            frontend_id,
            FrontendWorkerKind::Tune,
            12,
            error.clone(),
        )
        .unwrap();
        let snapshot = sink.snapshot().unwrap();
        assert_eq!(snapshot.records().len(), 1);
        let record = &snapshot.records()[0];
        assert_eq!(
            record.kind(),
            FrontendWorkerCleanupDiagnosticKind::JoinObserverFailure
        );
        assert_eq!(
            record.target(),
            FrontendWorkerCleanupTarget::frontend(frontend_id)
        );
        assert_eq!(record.public_error(), Some(&error));
        assert!(
            matches!(record.report().outcomes(), [FrontendWorkerCleanupStepOutcome::JoinObserver {
            target, worker_kind: FrontendWorkerKind::Tune,
            worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(12), result: Err(actual),
        }] if *target == FrontendWorkerCleanupTarget::frontend(frontend_id) && actual == &error)
        );
        assert_eq!(runtime.failure_state().snapshot(), failure_state);
    }

    #[test]
    fn frontend_cleanup_severity_tracks_operation_and_actual_failure() {
        use FrontendWorkerCleanupDiagnosticKind::*;
        let target = FrontendWorkerCleanupTarget::frontend(FrontendRuntimeId(7));
        let failure = HalError::Unsupported("強制したcleanup失敗");
        for (kind, intrinsic_failure) in [
            (StopTuneObject, false),
            (StopScanObject, false),
            (FrontendClose, false),
            (FrontendCloseOwnerLoss, false),
            (WorkerReaperCompletion, false),
            (WorkerTerminal, true),
            (JoinObserverFailure, true),
            (ScanSubmitFailureRecord, true),
            (WorkerReaperDeadline, true),
            (DeferredFixedPowerRelease, false),
        ] {
            for step_failed in [false, true] {
                for public_failed in [false, true] {
                    let mut report = FrontendWorkerCleanupExecutionReport::new();
                    report.push(FrontendWorkerCleanupStepOutcome::stop_worker(
                        target,
                        FrontendWorkerKind::Tune,
                        Some(3),
                        if step_failed {
                            Err(failure.clone())
                        } else {
                            Ok(())
                        },
                    ));
                    let record = FrontendWorkerCleanupDiagnosticRecord::new(
                        kind,
                        target,
                        report,
                        public_failed.then(|| failure.clone()),
                    );
                    assert_eq!(
                        frontend_cleanup_diagnostic_is_error(&record),
                        intrinsic_failure || step_failed || public_failed,
                        "{kind:?}, {step_failed}, {public_failed}"
                    );
                }
            }
        }
    }

    #[test]
    fn frontend_close_keeps_demux_relation_until_worker_exit() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_003;
        let mut capability = crate::CapabilitySnapshot::product_default();
        capability.worker_io_deadline_ms = 20;
        capability.worker_reaper_deadline_ms = 2_000;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(capability),
        ));
        let (demux_id, started_rx, cancel_seen_rx, release_tx) = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0003,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            let demux = open_frontend_worker_demux_for_test(&mut service);
            service
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();

            let generation = service
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap()
                .generation;
            let plan = FrontendBackendTunePlan::new(
                FrontendRuntimeId(frontend_id),
                generation,
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/unused-close-order-test"),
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
            );
            let ticket = service
                .frontend_txn()
                .prepare_backend_submit(FrontendWorkerKind::Tune, plan)
                .unwrap();
            let runtime_for_worker = Arc::clone(&runtime);
            let demux_id_for_worker = demux.id.0;
            let (started_tx, started_rx) = mpsc::channel();
            let (cancel_seen_tx, cancel_seen_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            service
                .frontend_txn()
                .start_worker_with_prepared_submit(
                    ticket,
                    move |ctx, ticket| {
                        assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                        record_frontend_signal_observation(
                            &runtime_for_worker,
                            &ctx,
                            FrontendRuntimeId(frontend_id),
                            generation,
                            FrontendSignalState::Locked,
                        )?;
                        assert_eq!(
                            runtime_for_worker
                                .lock()
                                .unwrap()
                                .query()
                                .frontend_runtime_snapshot(frontend_id)
                                .unwrap()
                                .signal_state,
                            FrontendSignalState::Locked,
                        );

                        // 観測後からロック取得前までにcloseが世代を更新し、停止を要求する。
                        SIGNAL_BEFORE_LOCK.set(Some(started_tx));
                        let observation = record_frontend_signal_observation(
                            &runtime_for_worker,
                            &ctx,
                            FrontendRuntimeId(frontend_id),
                            generation,
                            FrontendSignalState::Locked,
                        );
                        let relation_is_still_bound = runtime_for_worker
                            .lock()
                            .unwrap()
                            .registry()
                            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                            .contains(&crate::registry::DemuxRuntimeId(demux_id_for_worker));
                        cancel_seen_tx.send(relation_is_still_bound).unwrap();
                        release_rx.recv().unwrap();
                        observation
                    },
                    |_| {},
                )
                .unwrap();
            (demux.id.0, started_rx, cancel_seen_rx, release_tx)
        };

        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let close_runtime = Arc::clone(&runtime);
        let close = std::thread::spawn(move || {
            close_frontend_workers_and_live_data(
                close_runtime,
                FrontendRuntimeId(frontend_id),
                FrontendWorkerCancelReason::FrontendClosing,
            )
        });
        assert!(cancel_seen_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .contains(&crate::registry::DemuxRuntimeId(demux_id)));

        assert!(!close.is_finished(), "回収前にcloseを返してはならない");
        release_tx.send(()).unwrap();
        close.join().unwrap().expect("実回収後にcloseが成功する");
        for _ in 0..100 {
            if runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                .is_empty()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("worker終了後もdemux relationが解除されませんでした: demux={demux_id}");
    }

    #[test]
    fn frontend_close_deadline_retains_thread_local_teardown() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use crate::tests::start_frontend_worker_fixture;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            let frontend_id = 1_000_015;
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
            runtime
                .lock()
                .unwrap()
                .set_worker_reaper_deadline_for_test(25);
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut runtime.lock().unwrap(),
                frontend_id,
                kind,
                0,
                move |_| {
                    TEARDOWN
                        .with(|slot| *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx)));
                    Ok(())
                },
            )
            .unwrap();
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
            let close_runtime = runtime.clone();
            let (result_tx, result_rx) = mpsc::channel();
            let close = std::thread::spawn(move || {
                result_tx
                    .send(close_frontend_workers_and_live_data(
                        close_runtime,
                        FrontendRuntimeId(frontend_id),
                        FrontendWorkerCancelReason::FrontendClosing,
                    ))
                    .unwrap();
            });
            let result = result_rx.recv_timeout(Duration::from_millis(250));
            let before = snapshot_before_tls_release(&runtime, |guard| {
                !guard
                    .registry()
                    .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                    .is_empty()
                    && reaper
                        .pending_state(FrontendRuntimeId(frontend_id), kind)
                        .unwrap()
                        == FrontendWorkerReaperPendingState::CleanupOnly
            });
            release_tx.send(()).unwrap();
            close.join().unwrap();
            assert_eq!(
                result.unwrap(),
                Err(HalError::cleanup_failed(
                    "frontend close cleanup",
                    "frontend worker did not finish within the close deadline",
                ))
            );
            assert_eq!(before, Ok(Some(true)));
            reaper
                .wait_until_frontend_released(
                    FrontendRuntimeId(frontend_id),
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
            close_frontend_workers_and_live_data(
                runtime.clone(),
                FrontendRuntimeId(frontend_id),
                FrontendWorkerCancelReason::FrontendClosing,
            )
            .unwrap();
            assert!(runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                .is_empty());
        }
    }

    #[test]
    fn frontend_close_and_replacement_receive_join_before_deadline() {
        use crate::tests::start_frontend_worker_fixture;
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for replacement in [false, true] {
                let frontend_id = 1_000_015;
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                let (object_id, object_generation) =
                    open_stop_kind_test_frontend(&runtime, frontend_id, &dvb_adapter);
                runtime
                    .lock()
                    .unwrap()
                    .set_worker_reaper_deadline_for_test(500);
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut runtime.lock().unwrap(),
                    frontend_id,
                    kind,
                    0,
                    move |_| {
                        TEARDOWN.with(|slot| {
                            *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx))
                        });
                        Ok(())
                    },
                )
                .unwrap();
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                let caller_runtime = runtime.clone();
                let (wait_ready_tx, wait_ready_rx) = mpsc::channel();
                let (wait_go_tx, wait_go_rx) = mpsc::channel();
                let caller = std::thread::spawn(move || {
                    if replacement {
                        FRONTEND_BEFORE_REAPER_WAIT.with(|barrier| {
                            *barrier.borrow_mut() = Some((wait_ready_tx, wait_go_rx));
                        });
                        let request = FrontendTuneRequest {
                            system: FrontendSystem::IsdbT,
                            frequency: 473_142_857,
                            end_frequency: None,
                            stream_id: None,
                            stream_id_kind: None,
                            bandwidth_hz: Some(6_000_000),
                            symbol_rate: None,
                            isdbt_layer_settings: Vec::new(),
                            partial_reception:
                                FrontendIsdbtPartialReceptionRequirement::Unspecified,
                        };
                        let result = match kind {
                            FrontendWorkerKind::Tune => begin_frontend_tune(
                                &caller_runtime,
                                object_id,
                                object_generation,
                                request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                            FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                &caller_runtime,
                                object_id,
                                object_generation,
                                request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                        };
                        // 公開入口の拒否は許容しない。機器要求の失敗は新worker側の診断で検査する。
                        result.unwrap();
                    } else {
                        close_frontend_workers_and_live_data(
                            caller_runtime,
                            FrontendRuntimeId(frontend_id),
                            FrontendWorkerCancelReason::FrontendClosing,
                        )
                        .unwrap();
                    }
                });
                // 旧workerはTLS破棄で保留中。置換は既存の回収待機入口に到達した証拠を得る。
                let frontend_id = FrontendRuntimeId(frontend_id);
                if replacement {
                    wait_ready_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("置換が旧workerの回収待機へ到達しませんでした");
                    assert_eq!(
                        reaper.pending_state(frontend_id, kind).unwrap(),
                        FrontendWorkerReaperPendingState::Replacement(kind, 1)
                    );
                    wait_go_tx.send(()).unwrap();
                } else {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !reaper.has_pending_frontend(frontend_id).unwrap() {
                        assert!(
                            !caller.is_finished() && Instant::now() < deadline,
                            "closeが旧workerの回収待機に入りませんでした"
                        );
                        std::thread::yield_now();
                    }
                    assert_eq!(
                        reaper.pending_state(frontend_id, kind).unwrap(),
                        FrontendWorkerReaperPendingState::CleanupOnly
                    );
                }
                assert!(!caller.is_finished());
                release_tx.send(()).unwrap();
                caller.join().unwrap();
                assert!(!reaper.has_pending_frontend(frontend_id).unwrap());
                if replacement {
                    // /dev/nullを接続したDVB機器へ新世代が実際に要求した失敗だけを許容する。
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        let guard = runtime.lock().unwrap();
                        assert_eq!(
                            guard
                                .query()
                                .frontend_runtime_snapshot(frontend_id.0)
                                .unwrap()
                                .generation,
                            1
                        );
                        let diagnostics = guard.frontend_backend_diagnostic_snapshots().unwrap();
                        if diagnostics.iter().any(|snapshot| {
                            snapshot.frontend_id == frontend_id.0
                                && snapshot.backend == FrontendBackendKind::LinuxDvb
                                && snapshot.records.iter().any(|record| {
                                    record.generation == 1
                                        && matches!(
                                            &record.primary_error,
                                            HalError::IoctlFailed { errno: 25, .. }
                                        )
                                })
                        }) {
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "置換先の新workerが実機器要求に到達しませんでした: {diagnostics:?}"
                        );
                        drop(guard);
                        std::thread::yield_now();
                    }
                }
            }
        }
    }

    #[test]
    fn frontend_close_deadline_preserves_pending_worker_and_demux_binding() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_006;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (demux_id, started_rx, cancel_seen_rx, release_tx) = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0006,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            // 起動時に能力が再構成されるため、確定後の試験環境に期限を設定する。
            service.set_worker_reaper_deadline_for_test(1_000);
            let demux = open_frontend_worker_demux_for_test(&mut service);
            service
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();

            let plan = FrontendBackendTunePlan::new(
                FrontendRuntimeId(frontend_id),
                1,
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/unused-close-timeout-test"),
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
            );
            let ticket = service
                .frontend_txn()
                .prepare_backend_submit(FrontendWorkerKind::Tune, plan)
                .unwrap();
            let runtime_for_worker = Arc::clone(&runtime);
            let demux_id_for_worker = demux.id.0;
            let (started_tx, started_rx) = mpsc::channel();
            let (cancel_seen_tx, cancel_seen_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            service
                .frontend_txn()
                .start_worker_with_prepared_submit(
                    ticket,
                    move |ctx, ticket| {
                        assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                        started_tx.send(()).unwrap();
                        while !ctx.cancel_requested() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        let relation_is_still_bound = runtime_for_worker
                            .lock()
                            .unwrap()
                            .registry()
                            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                            .contains(&crate::registry::DemuxRuntimeId(demux_id_for_worker));
                        cancel_seen_tx.send(relation_is_still_bound).unwrap();
                        let _ = release_rx.recv();
                        Ok(())
                    },
                    |_| {},
                )
                .unwrap();
            (demux.id.0, started_rx, cancel_seen_rx, release_tx)
        };

        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
        let previous = reaper
            .runtime
            .reserve_pending([(
                (FrontendRuntimeId(frontend_id), FrontendWorkerKind::Tune),
                FrontendWorkerReaperPendingState::CleanupOnly,
            )])
            .unwrap();
        let (close_started_tx, close_started_rx) = mpsc::channel();
        let close_runtime = Arc::clone(&runtime);
        let (closed_tx, closed_rx) = mpsc::channel();
        let close = std::thread::spawn(move || {
            close_started_tx.send(Instant::now()).unwrap();
            let result = close_frontend_workers_and_live_data(
                close_runtime,
                FrontendRuntimeId(frontend_id),
                FrontendWorkerCancelReason::FrontendClosing,
            );
            let _ = closed_tx.send(result);
        });
        let close_started = close_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let verification_deadline = close_started + Duration::from_millis(1_500);
        std::thread::sleep(Duration::from_millis(750).saturating_sub(close_started.elapsed()));
        reaper.runtime.release_reservation(previous).unwrap();
        assert!(cancel_seen_rx
            .recv_timeout(verification_deadline.saturating_duration_since(Instant::now()))
            .unwrap());
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .contains(&crate::registry::DemuxRuntimeId(demux_id)));

        // 無応答workerを無期限にjoinせず、同じ世代の回収義務を保持する。
        assert!(matches!(
            closed_rx
                .recv_timeout(verification_deadline.saturating_duration_since(Instant::now()))
                .unwrap(),
            Err(HalError::CleanupFailed { .. })
        ));
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .contains(&crate::registry::DemuxRuntimeId(demux_id)));

        close.join().unwrap();
        release_tx.send(()).unwrap();
        close_frontend_workers_and_live_data(
            Arc::clone(&runtime),
            FrontendRuntimeId(frontend_id),
            FrontendWorkerCancelReason::FrontendClosing,
        )
        .expect("遅延workerの終了後に同じ未完義務を回収");
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .is_empty());
    }

    #[test]
    fn frontend_close_waits_beyond_individual_io_deadline_for_worker_exit() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_004;
        let mut capability = crate::CapabilitySnapshot::product_default();
        capability.worker_io_deadline_ms = 1;
        capability.worker_reaper_deadline_ms = 250;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(capability),
        ));
        let (demux_id, started_rx) = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0004,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            let demux = open_frontend_worker_demux_for_test(&mut service);
            service
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();

            let plan = FrontendBackendTunePlan::new(
                FrontendRuntimeId(frontend_id),
                1,
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/unused-close-wait-test"),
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
            );
            let ticket = service
                .frontend_txn()
                .prepare_backend_submit(FrontendWorkerKind::Tune, plan)
                .unwrap();
            let (started_tx, started_rx) = mpsc::channel();
            service
                .frontend_txn()
                .start_worker_with_prepared_submit(
                    ticket,
                    move |ctx, ticket| {
                        assert_eq!(ticket.complete(), FrontendWorkerStopOutcome::NotRunning);
                        started_tx.send(()).unwrap();
                        while !ctx.cancel_requested() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        Ok(())
                    },
                    |_| {},
                )
                .unwrap();
            (demux.id.0, started_rx)
        };

        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        close_frontend_workers_and_live_data(
            Arc::clone(&runtime),
            FrontendRuntimeId(frontend_id),
            FrontendWorkerCancelReason::FrontendClosing,
        )
        .expect("ワーカーが速やかに終了した場合、回収処理へ失敗を残さずフロントエンドのcloseが完了しなければなりません");

        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .is_empty());
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .demux(crate::registry::DemuxRuntimeId(demux_id))
            .is_some());
    }

    struct NoopSink;
    impl maleicacid_tuner_hal2_device::FrontendLivePacketSink for NoopSink {
        fn deliver_ts_packet(
            &mut self,
            _packet: &[u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE],
        ) -> Result<(), HalError> {
            Ok(())
        }
    }

    fn px4_terrestrial_demux_test_runtime(
        frontend_id: i32,
        path: &str,
        exclusive_group_id: i32,
    ) -> (SharedRuntime, i32) {
        let mut service = TunerServiceRuntime::new();
        assert_eq!(
            service.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(frontend_id),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: path.into(),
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
                    exclusive_group_id,
                    isdbt_segment: Some(crate::registry::IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready,
        );
        let demux = open_frontend_worker_demux_for_test(&mut service);
        (Arc::new(Mutex::new(service)), demux.id.0)
    }

    fn bound_px4_terrestrial_demux_test_runtime(
        frontend_id: i32,
        path: &str,
        exclusive_group_id: i32,
    ) -> (SharedRuntime, i32) {
        let (runtime, demux_id) =
            px4_terrestrial_demux_test_runtime(frontend_id, path, exclusive_group_id);
        runtime
            .lock()
            .unwrap()
            .set_demux_frontend_data_source(demux_id, frontend_id)
            .unwrap();
        (runtime, demux_id)
    }

    #[test]
    fn started_phase_holds_relation_guard_until_activate_finishes() {
        let frontend_id = 1_000_000;
        let (runtime, demux_id) =
            bound_px4_terrestrial_demux_test_runtime(frontend_id, "/dev/px4video0", 0x1000_0000);

        let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
            frontend_id,
            FrontendDevicePath::new("/dev/null"),
        );
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let runtime_for_worker = Arc::clone(&runtime);
        let mut worker_registry = frontend_worker_registry_with_diagnostics(Default::default());
        start_registry_worker_fixture(
            &mut worker_registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            1,
            move |ctx| {
                let prepared = FrontendLivePumpOwner::prepare(
                    descriptor,
                    Box::new(std::io::Cursor::new(Vec::<u8>::new())),
                    Box::new(NoopSink),
                    &ctx,
                    |error| panic!("予期しないjoin監視失敗: {error:?}"),
                )
                .map_err(FrontendLivePumpPrepareFailure::into_error)?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用の準備済みlive pumpが取消されました",
                    )
                })?;
                let start_guard = lock_runtime(
                    &runtime_for_worker,
                    "試験中にservice_runtimeのロックが汚染されました",
                )?
                .try_begin_frontend_demux_start(FrontendRuntimeId(frontend_id))?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用のSTART guardを取得できませんでした",
                    )
                })?;
                install_start_activate_test_barrier(entered_tx, resume_rx);
                let mut live_pump = None;
                let outcome = finish_started_px4_live_pump(
                    &ctx,
                    prepared,
                    start_guard,
                    &mut live_pump,
                    &mut None,
                )?;
                let owner = live_pump.take().ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "activate完了後のlive pumpがありません",
                    )
                })?;
                owner.join_after_stop()??;
                outcome_tx.send(outcome).map_err(|_| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用のSTART結果を返却できませんでした",
                    )
                })
            },
        )
        .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .transact_unregister_demux_runtime(demux_id)
            .unwrap()
            .is_some());

        resume_tx.send(()).unwrap();
        assert_eq!(
            outcome_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Some(FrontendLockWaitOutcome::Locked)
        );
        let mut worker_completed = false;
        for _ in 0..100 {
            if let Some(outcome) = take_registry_completed_fixture(
                &mut worker_registry,
                FrontendRuntimeId(frontend_id),
                FrontendWorkerKind::Tune,
            ) {
                assert!(matches!(
                    outcome,
                    FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
                ));
                worker_completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            worker_completed,
            "試験用フロントエンドワーカーが終了していません"
        );
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .is_empty());
    }

    #[test]
    fn cancel_after_start_allows_relation_change_while_prepared_cleanup_finishes() {
        let frontend_id = 1_000_001;
        let (runtime, demux_id) =
            bound_px4_terrestrial_demux_test_runtime(frontend_id, "/dev/px4video1", 0x1000_0001);

        let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
            frontend_id,
            FrontendDevicePath::new("/dev/null"),
        );
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let runtime_for_worker = Arc::clone(&runtime);
        let mut worker_registry = frontend_worker_registry_with_diagnostics(Default::default());
        start_registry_worker_fixture(
            &mut worker_registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            1,
            move |ctx| {
                let prepared = FrontendLivePumpOwner::prepare(
                    descriptor,
                    Box::new(std::io::Cursor::new(Vec::<u8>::new())),
                    Box::new(NoopSink),
                    &ctx,
                    |error| panic!("予期しないjoin監視失敗: {error:?}"),
                )
                .map_err(FrontendLivePumpPrepareFailure::into_error)?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用の準備済みlive pumpが取消されました",
                    )
                })?;
                let start_guard = lock_runtime(
                    &runtime_for_worker,
                    "試験中にservice_runtimeのロックが汚染されました",
                )?
                .try_begin_frontend_demux_start(FrontendRuntimeId(frontend_id))?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用のSTART guardを取得できませんでした",
                    )
                })?;
                install_start_activate_test_barrier(entered_tx, resume_rx);
                let mut live_pump = None;
                finish_started_px4_live_pump(&ctx, prepared, start_guard, &mut live_pump, &mut None)
                    .map(|_| ())
            },
        )
        .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let stop_ticket = worker_registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert!(runtime
            .lock()
            .unwrap()
            .transact_unregister_demux_runtime(demux_id)
            .unwrap()
            .is_some());

        resume_tx.send(()).unwrap();
        let outcome = stop_ticket.complete();
        assert!(matches!(
            outcome,
            FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
        ));
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
            .is_empty());
    }

    #[test]
    fn start_failure_allows_relation_change_while_prepared_cleanup_finishes() {
        let frontend_id = 1_000_002;
        let (runtime, demux_id) =
            bound_px4_terrestrial_demux_test_runtime(frontend_id, "/dev/px4video2", 0x1000_0002);

        let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
            frontend_id,
            FrontendDevicePath::new("/dev/null"),
        );
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let runtime_for_worker = Arc::clone(&runtime);
        let (result_tx, result_rx) = mpsc::channel();
        let mut worker_registry = frontend_worker_registry_with_diagnostics(Default::default());
        start_registry_worker_fixture(
            &mut worker_registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            1,
            move |ctx| {
                let prepared = FrontendLivePumpOwner::prepare(
                    descriptor,
                    Box::new(std::io::Cursor::new(Vec::<u8>::new())),
                    Box::new(NoopSink),
                    &ctx,
                    |error| panic!("予期しないjoin監視失敗: {error:?}"),
                )
                .map_err(FrontendLivePumpPrepareFailure::into_error)?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用の準備済みlive pumpが取消されました",
                    )
                })?;
                let start_guard = lock_runtime(
                    &runtime_for_worker,
                    "試験中にservice_runtimeのロックが汚染されました",
                )?
                .try_begin_frontend_demux_start(FrontendRuntimeId(frontend_id))?
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "試験用のSTART guardを取得できませんでした",
                    )
                })?;
                install_start_failure_cleanup_test_barrier(entered_tx, resume_rx);
                let error = finish_failed_px4_streaming_start(
                    prepared,
                    start_guard,
                    HalError::Unsupported("forced START failure"),
                    &mut None,
                );
                result_tx.send(error).unwrap();
                Ok(())
            },
        )
        .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .transact_unregister_demux_runtime(demux_id)
            .unwrap()
            .is_some());

        resume_tx.send(()).unwrap();
        assert!(matches!(
            result_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            HalError::Unsupported("forced START failure")
        ));
        for _ in 0..100 {
            if take_registry_completed_fixture(
                &mut worker_registry,
                FrontendRuntimeId(frontend_id),
                FrontendWorkerKind::Tune,
            )
            .is_some()
            {
                assert!(runtime
                    .lock()
                    .unwrap()
                    .registry()
                    .frontend_bound_demux_ids(FrontendRuntimeId(frontend_id))
                    .is_empty());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("START失敗後のprepared pump cleanupが終了していません");
    }

    #[test]
    fn repeated_terrestrial_retune_fences_old_demux_generation_and_rebinds_after_loss() {
        let frontend_id = 1_000_100;
        let (runtime, demux_id) =
            px4_terrestrial_demux_test_runtime(frontend_id, "/dev/px4video100", 0x1000_0100);
        assert!(runtime
            .lock()
            .unwrap()
            .query()
            .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
            .unwrap()
            .is_empty());
        runtime
            .lock()
            .unwrap()
            .set_demux_frontend_data_source(demux_id, frontend_id)
            .unwrap();
        let first = runtime
            .lock()
            .unwrap()
            .query()
            .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
            .unwrap();
        assert_eq!(first.len(), 1);
        // MX→NHK→MXと同じ連続同type選局では、接続を消さずdemux世代を更新する。
        let mut prior = first;
        for _ in 0..3 {
            let current = runtime
                .lock()
                .unwrap()
                .query()
                .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                .unwrap();
            let expected = PreparedFrontendConsumerSnapshot {
                demux_generations: current.clone(),
            };
            assert_eq!(current.len(), 1);
            let start_guard = try_begin_frontend_demux_streaming_start(
                &runtime,
                FrontendRuntimeId(frontend_id),
                &expected,
            )
            .unwrap()
            .expect("現在のDemux関係はPX4 STARTを許可する");
            assert!(try_begin_frontend_demux_streaming_start(
                &runtime,
                FrontendRuntimeId(frontend_id),
                &expected,
            )
            .unwrap()
            .is_none());
            start_guard.release();
            {
                let mut guard = runtime.lock().unwrap();
                let ids = guard
                    .query()
                    .bound_demux_ids_for_replacement(FrontendRuntimeId(frontend_id))
                    .unwrap();
                guard
                    .reset_bound_demuxes_for_frontend_tune_start(&ids)
                    .unwrap();
            }
            let updated = runtime
                .lock()
                .unwrap()
                .query()
                .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
                .unwrap();
            assert_eq!(updated.len(), 1);
            assert_eq!(
                updated[0].demux_id,
                crate::registry::DemuxRuntimeId(demux_id)
            );
            assert!(updated[0].stream_generation > prior[0].stream_generation);
            assert!(try_begin_frontend_demux_streaming_start(
                &runtime,
                FrontendRuntimeId(frontend_id),
                &PreparedFrontendConsumerSnapshot {
                    demux_generations: prior.clone(),
                },
            )
            .unwrap()
            .is_none());
            prior = updated;
        }
        runtime
            .lock()
            .unwrap()
            .frontend_txn()
            .stop_frontend_live_data_and_unbind(FrontendRuntimeId(frontend_id))
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .query()
            .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
            .unwrap()
            .is_empty());
        runtime
            .lock()
            .unwrap()
            .set_demux_frontend_data_source(demux_id, frontend_id)
            .unwrap();
        let rebound = runtime
            .lock()
            .unwrap()
            .query()
            .bound_demux_runtime_generations(FrontendRuntimeId(frontend_id))
            .unwrap();
        assert_eq!(rebound.len(), 1);
        assert_eq!(
            rebound[0].demux_id,
            crate::registry::DemuxRuntimeId(demux_id)
        );
        assert!(try_begin_frontend_demux_streaming_start(
            &runtime,
            FrontendRuntimeId(frontend_id),
            &PreparedFrontendConsumerSnapshot {
                demux_generations: prior,
            },
        )
        .unwrap()
        .is_none());
        let guard = try_begin_frontend_demux_streaming_start(
            &runtime,
            FrontendRuntimeId(frontend_id),
            &PreparedFrontendConsumerSnapshot {
                demux_generations: rebound,
            },
        )
        .unwrap()
        .expect("再接続後のDemux世代でSTART許可を再取得する");
        guard.release();
    }

    #[test]
    fn frontend_demux_start_guard_does_not_reject_relation_change() {
        let frontend_id = 1_000_000;
        let (runtime, demux_id) =
            bound_px4_terrestrial_demux_test_runtime(frontend_id, "/dev/px4video0", 0x1000_0000);

        let start_guard = runtime
            .lock()
            .unwrap()
            .try_begin_frontend_demux_start(FrontendRuntimeId(frontend_id))
            .unwrap()
            .unwrap();

        assert!(runtime
            .lock()
            .unwrap()
            .transact_unregister_demux_runtime(demux_id)
            .unwrap()
            .is_some());
        start_guard.release();
    }

    #[test]
    fn spawn_failure_keeps_io_error_and_errno_at_service_boundary() {
        let error = HalError::Io {
            backend: "maleicacid-frontend-worker",
            operation: "thread spawn",
            path: None,
            errno: Some(11),
            detail: maleicacid_tuner_hal2_common::HalErrorDetail::new("resource unavailable"),
        };
        assert_eq!(
            map_frontend_worker_start_error(FrontendWorkerStartError::SpawnFailed {
                error: error.clone()
            },),
            error,
        );
    }

    #[test]
    fn pending_stop_poll_keeps_bound_terminal_diagnostic_until_completion() {
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for failure in [false, true] {
                for immediate in [false, true] {
                    for checks in [0, 1, 3] {
                        let service = TunerServiceRuntime::new();
                        let mut registry = frontend_worker_registry_with_diagnostics(
                            service.frontend_worker_cleanup_diagnostic_sink(),
                        );
                        let expected = if failure {
                            Err(HalError::Unsupported("実worker操作障害"))
                        } else {
                            Ok(())
                        };
                        let operation = expected.clone();
                        let (ready_tx, ready_rx) = mpsc::channel();
                        let (release_tx, release_rx) = mpsc::channel();
                        start_registry_worker_fixture(
                            &mut registry,
                            FrontendRuntimeId(16),
                            kind,
                            12,
                            move |_| {
                                ready_tx.send(()).unwrap();
                                release_rx.recv().unwrap();
                                FrontendWorkerCompletion::new(operation, Ok(()))
                            },
                        )
                        .unwrap();
                        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        let mut ticket = registry.request_stop_for_join(
                            FrontendRuntimeId(16),
                            kind,
                            FrontendWorkerCancelReason::StopRequested,
                        );
                        for _ in 0..checks {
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
                            assert!(service
                                .frontend_worker_cleanup_diagnostics()
                                .unwrap()
                                .records()
                                .is_empty());
                        }
                        release_tx.send(()).unwrap();
                        let outcome = ticket.complete();
                        assert!(matches!(outcome, FrontendWorkerStopOutcome::Completed {
                            result, cleanup_result: Ok(()), ..
                        } if result == expected));
                        assert!(!registry.has_cleanup_obligations());
                        let diagnostics = service.frontend_worker_cleanup_diagnostics().unwrap();
                        assert_eq!(diagnostics.records().len(), usize::from(failure));
                        if failure {
                            assert_eq!(
                                diagnostics.records()[0].public_error(),
                                expected.as_ref().err()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn superseded_stop_tickets_do_not_record_nonexistent_worker_terminals() {
        use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
        let stale_error = HalError::WorkerCleanupFailed {
            kind: WorkerCleanupFailureKind::Superseded,
        };
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for operation_failed in [false, true] {
                for cleanup_failed in [false, true] {
                    for (old_count, old_before_current) in
                        [(0, false), (1, false), (1, true), (2, false), (2, true)]
                    {
                        for poll in [false, true] {
                            let service = TunerServiceRuntime::new();
                            let mut registry = frontend_worker_registry_with_diagnostics(
                                service.frontend_worker_cleanup_diagnostic_sink(),
                            );
                            let operation = if operation_failed {
                                Err(HalError::Unsupported("実worker操作失敗"))
                            } else {
                                Ok(())
                            };
                            let cleanup = if cleanup_failed {
                                Err(HalError::Unsupported("実worker後片付け失敗"))
                            } else {
                                Ok(())
                            };
                            let worker_operation = operation.clone();
                            let worker_cleanup = cleanup.clone();
                            let (started_tx, started_rx) = mpsc::channel();
                            let (release_tx, release_rx) = mpsc::channel();
                            start_registry_worker_fixture(
                                &mut registry,
                                FrontendRuntimeId(16),
                                kind,
                                12,
                                move |_| {
                                    started_tx.send(()).unwrap();
                                    release_rx.recv().unwrap();
                                    FrontendWorkerCompletion::new(worker_operation, worker_cleanup)
                                },
                            )
                            .unwrap();
                            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let mut old = [
                                FrontendWorkerCancelReason::FrontendClosing,
                                FrontendWorkerCancelReason::SupersededByNewRequest,
                            ]
                            .into_iter()
                            .take(old_count)
                            .map(|reason| {
                                (
                                    reason,
                                    registry.request_stop_for_join(
                                        FrontendRuntimeId(16),
                                        kind,
                                        reason,
                                    ),
                                )
                            })
                            .collect::<Vec<_>>();
                            let current = registry.request_stop_for_join(
                                FrontendRuntimeId(16),
                                kind,
                                FrontendWorkerCancelReason::StopRequested,
                            );

                            let reject_old = |tickets: &mut Vec<(
                                FrontendWorkerCancelReason,
                                FrontendWorkerStopTicket,
                            )>| {
                                for (issued_reason, ticket) in tickets.drain(..) {
                                    let outcome = if poll {
                                        let FrontendWorkerStopPoll::Completed(outcome) =
                                            ticket.try_complete()
                                        else {
                                            panic!("失効票は保留にならない");
                                        };
                                        outcome
                                    } else {
                                        ticket.complete()
                                    };
                                    assert!(
                                        matches!(&outcome, FrontendWorkerStopOutcome::StopRequestFailed {
                                            generation: 12, reason, error, ..
                                        } if error == &stale_error && reason == &issued_reason)
                                    );
                                    assert!(FrontendWorkerTerminalEvent::from_stop_outcome(
                                        &outcome
                                    )
                                    .is_none());
                                }
                            };
                            let diagnostic_count = || {
                                service
                                    .frontend_worker_cleanup_diagnostics()
                                    .unwrap()
                                    .records()
                                    .iter()
                                    .filter(|record| {
                                        record.kind()
                                            == FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
                                    })
                                    .count()
                            };
                            if old_before_current {
                                reject_old(&mut old);
                                assert_eq!(diagnostic_count(), 0);
                                assert!(registry.has_cleanup_obligations());
                            }
                            release_tx.send(()).unwrap();
                            assert!(current
                                .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                                .unwrap());
                            let outcome = if poll {
                                let FrontendWorkerStopPoll::Completed(outcome) =
                                    current.try_complete()
                                else {
                                    panic!("完了済みの現行票は保留にならない");
                                };
                                outcome
                            } else {
                                current.complete()
                            };
                            assert!(matches!(outcome, FrontendWorkerStopOutcome::Completed {
                                    generation: 12, result, cleanup_result, ..
                                } if result == operation && cleanup_result == cleanup));
                            assert_eq!(registry.has_cleanup_obligations(), cleanup_failed);
                            assert_eq!(diagnostic_count(), usize::from(operation_failed));
                            if !old_before_current {
                                reject_old(&mut old);
                                assert_eq!(diagnostic_count(), usize::from(operation_failed));
                            }
                            let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
                            if operation_failed {
                                assert_eq!(
                                    snapshot.records()[0].public_error(),
                                    operation.as_ref().err()
                                );
                            }
                            assert_eq!(snapshot.record_failure_count(), 0);
                        }
                    }
                }
            }
        }

        // worker自身が同じ型の操作失敗を返したときは、失効票の拒否とは区別する。
        let service = TunerServiceRuntime::new();
        let mut registry = frontend_worker_registry_with_diagnostics(
            service.frontend_worker_cleanup_diagnostic_sink(),
        );
        let worker_error = stale_error.clone();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(16),
            FrontendWorkerKind::Tune,
            12,
            move |_| FrontendWorkerCompletion::new(Err(worker_error), Ok(())),
        )
        .unwrap();
        let outcome = registry
            .request_stop_for_join(
                FrontendRuntimeId(16),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            )
            .complete();
        assert!(matches!(&outcome, FrontendWorkerStopOutcome::Completed {
            result: Err(error), cleanup_result: Ok(()), ..
        } if error == &stale_error));
        assert!(FrontendWorkerTerminalEvent::from_stop_outcome(&outcome).is_some());
        let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].public_error(), Some(&stale_error));
    }

    #[test]
    fn panic_after_worker_body_records_actual_final_terminal_once() {
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for body_failure in [false, true] {
                let service = TunerServiceRuntime::new();
                let mut registry = frontend_worker_registry_with_diagnostics(
                    service.frontend_worker_cleanup_diagnostic_sink(),
                );
                let original = HalError::Unsupported("既存worker本体失敗");
                let result = if body_failure {
                    Err(original.clone())
                } else {
                    Ok(())
                };
                let (entered_tx, entered_rx) = mpsc::channel();
                start_registry_worker_terminal_fixture(
                    &mut registry,
                    FrontendRuntimeId(16),
                    kind,
                    12,
                    move |_| FrontendWorkerCompletion::new(result, Ok(())),
                    move |_| {
                        entered_tx.send(()).unwrap();
                        panic!("実worker終端受付のpanicを注入");
                    },
                )
                .unwrap();
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let outcome = registry
                    .request_stop_for_join(
                        FrontendRuntimeId(16),
                        kind,
                        FrontendWorkerCancelReason::StopRequested,
                    )
                    .complete();
                assert!(matches!(
                    outcome,
                    FrontendWorkerStopOutcome::Completed {
                        exit: maleicacid_tuner_hal2_control_core::WorkerExit::PanicOrJoinFailure,
                        result: Err(_),
                        cleanup_result: Err(_),
                        ..
                    }
                ));
                assert!(registry.has_cleanup_obligations());
                // 本体が失敗していても終端受付がpanicした実終端分類はJoinであり、一度だけ記録する。
                let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
                assert_eq!(snapshot.records().len(), 1);
                assert!(matches!(
                    &snapshot.records()[0].report().outcomes()[0],
                    FrontendWorkerCleanupStepOutcome::WorkerTerminal {
                        category: WorkerFailureCategory::Join,
                        result: Err(_),
                        ..
                    }
                ));
            }
        }
    }

    #[test]
    fn pending_terminal_failure_reaches_existing_diagnostic_snapshot() {
        let service = TunerServiceRuntime::new();
        let error = HalError::WorkerLockPoisoned {
            owner: "frontend",
            lock: maleicacid_tuner_hal2_common::WorkerLockKind::Result,
        };
        let mut registry = frontend_worker_registry_with_diagnostics(
            service.frontend_worker_cleanup_diagnostic_sink(),
        );
        let worker_error = error.clone();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(16),
            FrontendWorkerKind::Tune,
            12,
            move |_| Err(worker_error),
        )
        .unwrap();
        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(16),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(ticket.worker_generation(), Some(12));
        let mut outcome = ticket.complete();
        assert!(
            matches!(&outcome, FrontendWorkerStopOutcome::Completed {generation:12,result:Err(recorded),..} if recorded==&error)
        );
        // 公開回収結果には診断記録の変更権限を持たせない。結果を書き換えても既存診断は保たれる。
        if let FrontendWorkerStopOutcome::Completed { result, .. } = &mut outcome {
            *result = Ok(());
        }
        let repeated = registry
            .request_stop_for_join(
                FrontendRuntimeId(16),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            )
            .complete();
        assert!(matches!(
            repeated,
            FrontendWorkerStopOutcome::StopRequestFailed {
                generation: 12,
                error: HalError::WorkerCleanupFailed {
                    kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined
                },
                ..
            }
        ));
        let snapshot = service.frontend_worker_cleanup_diagnostics().unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.dropped_count(), 0);
        assert_eq!(snapshot.record_failure_count(), 0);
        let record = &snapshot.records()[0];
        assert_eq!(
            record.kind(),
            FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
        );
        assert_eq!(record.frontend_id(), 16);
        assert_eq!(record.public_error(), Some(&error));
        match &record.report().outcomes()[0] {
            FrontendWorkerCleanupStepOutcome::WorkerTerminal {
                worker_kind,
                worker_generation,
                category,
                result,
                ..
            } => {
                assert_eq!(*worker_kind, FrontendWorkerKind::Tune);
                assert_eq!(
                    *worker_generation,
                    FrontendWorkerCleanupWorkerGeneration::Known(12)
                );
                assert_eq!(*category, WorkerFailureCategory::LockPoison);
                assert_eq!(*result, Err(error));
            }
            other => panic!("unexpected diagnostic: {other:?}"),
        }
    }

    #[test]
    fn replacement_wait_accepts_a_delayed_normal_worker_stop() {
        let mut registry = frontend_worker_registry_with_diagnostics(Default::default());
        let (started_tx, started_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(41),
            FrontendWorkerKind::Tune,
            3,
            move |ctx| {
                started_tx.send(()).unwrap();
                while !ctx.cancel_requested() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::thread::sleep(Duration::from_millis(20));
                Ok(())
            },
        )
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(41),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        );
        let group = FrontendWorkerReaperTicketGroup::new(vec![(FrontendWorkerKind::Tune, ticket)]);
        match group.wait_until_deadline(Instant::now() + Duration::from_secs(1)) {
            FrontendWorkerStopWaitOutcome::Completed(outcomes) => {
                assert_eq!(outcomes.len(), 1);
                assert!(frontend_worker_stop_failure(&outcomes[0].1).is_none());
            }
            FrontendWorkerStopWaitOutcome::TimedOut(_) => {
                panic!("normal delayed worker stop was treated as a timeout")
            }
            FrontendWorkerStopWaitOutcome::Failed { error, .. } => {
                panic!("normal delayed worker stop failed: {error:?}")
            }
        }
    }

    #[test]
    fn replacement_wait_timeout_preserves_the_stop_ticket_for_later_completion() {
        let mut registry = frontend_worker_registry_with_diagnostics(Default::default());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(42),
            FrontendWorkerKind::Tune,
            4,
            move |_ctx| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
        )
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(42),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        );
        let group = FrontendWorkerReaperTicketGroup::new(vec![(FrontendWorkerKind::Tune, ticket)]);
        let group = match group.wait_until_deadline(Instant::now() + Duration::from_millis(10)) {
            FrontendWorkerStopWaitOutcome::TimedOut(group) => group,
            FrontendWorkerStopWaitOutcome::Completed(_) => {
                panic!("blocked worker unexpectedly completed before timeout")
            }
            FrontendWorkerStopWaitOutcome::Failed { error, .. } => {
                panic!("blocked worker wait failed before timeout: {error:?}")
            }
        };

        release_tx.send(()).unwrap();
        match group.wait_until_deadline(Instant::now() + Duration::from_secs(1)) {
            FrontendWorkerStopWaitOutcome::Completed(outcomes) => {
                assert_eq!(outcomes.len(), 1);
                assert!(frontend_worker_stop_failure(&outcomes[0].1).is_none());
            }
            FrontendWorkerStopWaitOutcome::TimedOut(_) => {
                panic!("preserved stop ticket did not complete after release")
            }
            FrontendWorkerStopWaitOutcome::Failed { error, .. } => {
                panic!("preserved stop ticket failed after release: {error:?}")
            }
        }
    }

    fn fixed_15v_state_for_test() -> maleicacid_tuner_hal2_lnb::LnbElectricalState {
        use maleicacid_tuner_hal2_lnb::{LnbElectricalState, LnbVoltage};
        LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        }
    }

    fn open_frontend_with_fixed_15v_for_test(
        service: &mut TunerServiceRuntime,
        frontend_id: FrontendRuntimeId,
        lnb_id: crate::registry::LnbRuntimeId,
        public_id: Option<crate::registry::LnbRuntimeId>,
    ) -> crate::RuntimeObjectEntry {
        use maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome;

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
        let electrical = fixed_15v_state_for_test();
        let prepared = match public_id {
            Some(public_id) => registry.prepare_public_lnb_voltage_apply(public_id, electrical),
            None => registry.prepare_lnb_state_apply(lnb_id, electrical),
        }
        .unwrap();
        registry
            .finish_lnb_state_apply(
                public_id.unwrap_or(lnb_id),
                prepared,
                LnbBackendApplyOutcome::Applied,
            )
            .unwrap();
        object
    }

    fn fixed_power_isdbs_request(stream_id: Option<u32>) -> FrontendTuneRequest {
        FrontendTuneRequest {
            system: FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id,
            stream_id_kind: stream_id
                .map(|_| maleicacid_tuner_hal2_common::FrontendStreamIdKind::AbsoluteStreamId),
            bandwidth_hz: None,
            symbol_rate: Some(28_860_000),
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        }
    }

    #[test]
    fn replacement_stop_boundary_failure_is_never_a_successful_repeat() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest;

        for (late, public_voltage, cleanup_failed, unfenced) in [
            (false, true, false, false),
            (true, true, false, false),
            (false, false, false, false),
            (true, false, false, false),
            (false, false, true, false),
            (true, false, true, false),
            (false, true, false, true),
            (true, true, false, true),
            (false, false, false, true),
            (true, false, false, true),
        ] {
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            service.set_worker_reaper_deadline_for_test(if late { 250 } else { 5_000 });
            let object = open_frontend_with_fixed_15v_for_test(
                &mut service,
                frontend_id,
                lnb_id,
                public_voltage.then_some(lnb_id),
            );
            let request = fixed_power_isdbs_request(None);
            let mut old_request = request.clone();
            old_request.frequency = 1_087_840_000;
            let old_generation =
                crate::tests::commit_tune_for_test(&mut service, frontend_id.0, old_request);
            let demux = open_frontend_worker_demux_for_test(&mut service).id;
            service
                .set_demux_frontend_data_source(demux.0, frontend_id.0)
                .unwrap();
            let first_filter = service.transact_allocate_filter_runtime(demux.0).unwrap();
            service
                .register_demux_filter_runtime(
                    demux.0,
                    first_filter.id.0,
                    &maleicacid_tuner_hal2_demux::OpenFilterRequest {
                        open_type: maleicacid_tuner_hal2_demux::FilterOpenType::TsPes,
                        buffer_size: 4096,
                        callback_present: false,
                    },
                )
                .unwrap();
            if unfenced {
                let other = open_frontend_worker_demux_for_test(&mut service).id;
                service
                    .set_demux_frontend_data_source(other.0, frontend_id.0)
                    .unwrap();
                let filter = service.transact_allocate_filter_runtime(other.0).unwrap();
                service
                    .register_demux_filter_runtime(
                        other.0,
                        filter.id.0,
                        &maleicacid_tuner_hal2_demux::OpenFilterRequest {
                            open_type: maleicacid_tuner_hal2_demux::FilterOpenType::TsPes,
                            buffer_size: 4096,
                            callback_present: false,
                        },
                    )
                    .unwrap();
            }
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut service,
                frontend_id.0,
                FrontendWorkerKind::Tune,
                old_generation,
                move |_| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    let mut completion =
                        maleicacid_tuner_hal2_device::FrontendWorkerCompletion::from(Ok(()));
                    if cleanup_failed {
                        completion.cleanup_result =
                            Err(HalError::Unsupported("injected worker cleanup failure"));
                    }
                    completion
                },
            )
            .unwrap();
            started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
            let begin_runtime = runtime.clone();
            let object_id = object.object_id();
            let object_generation = object.generation();
            let (done_tx, done_rx) = mpsc::channel();
            let begin = std::thread::spawn(move || {
                done_tx
                    .send(begin_frontend_tune(
                        &begin_runtime,
                        object_id,
                        object_generation,
                        request,
                        Arc::new(|_, _, _| Ok(())),
                    ))
                    .unwrap();
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let mut guard = runtime.lock().unwrap();
                if reaper
                    .pending_state(frontend_id, FrontendWorkerKind::Tune)
                    .unwrap()
                    == FrontendWorkerReaperPendingState::Replacement(
                        FrontendWorkerKind::Tune,
                        old_generation + 1,
                    )
                {
                    guard
                        .registry_mut_for_test()
                        .demux_runtime_mut(demux)
                        .unwrap()
                        .quarantine_runtime_from_typed_request(DemuxRuntimeQuarantineRequest::new());
                    break;
                }
                assert!(Instant::now() < deadline);
                drop(guard);
                std::thread::yield_now();
            }
            for _ in 0..2 {
                assert!(stop_operation_for_test(
                    &runtime,
                    object_id,
                    object_generation,
                    FrontendWorkerKind::Tune
                )
                .is_err());
            }
            if late {
                assert!(done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .is_err());
            }
            release_tx.send(()).unwrap();
            if !late {
                assert!(done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .is_err());
            }
            begin.join().unwrap();
            reaper
                .wait_until_frontend_released(
                    frontend_id,
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
            assert!(stop_operation_for_test(
                &runtime,
                object_id,
                object_generation,
                FrontendWorkerKind::Tune
            )
            .is_err());
            let mut guard = runtime.lock().unwrap();
            let frontend = guard
                .query()
                .frontend_runtime_snapshot(frontend_id.0)
                .unwrap();
            assert_eq!(frontend.generation, old_generation + 2);
            assert_eq!(frontend.state, FrontendRuntimeState::Failed);
            assert!(frontend.last_error.is_some());
            assert_eq!(
                guard.object_table().entry(object_id).unwrap().lifecycle,
                if unfenced {
                    crate::RuntimeObjectLifecycle::Quarantined
                } else {
                    crate::RuntimeObjectLifecycle::Live
                }
            );
            assert_eq!(
                guard
                    .frontend_txn()
                    .has_uncollected_frontend_cleanup(frontend_id, None),
                cleanup_failed
            );
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                (!public_voltage || cleanup_failed).then_some(lnb_id)
            );
            let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
            let release_failures = diagnostics
                .records()
                .iter()
                .flat_map(|record| record.report().outcomes())
                .filter_map(|step| match step {
                    FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                        operation_generation,
                        result: Err(_),
                        ..
                    } => Some(*operation_generation),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                release_failures,
                if !cleanup_failed && !public_voltage {
                    vec![old_generation + 2]
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn normal_stop_records_only_actual_fixed_power_release_after_reservation_settlement() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for (public_voltage, cleanup_failed) in [(false, false), (true, false), (false, true)] {
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                let object = open_frontend_with_fixed_15v_for_test(
                    &mut service,
                    frontend_id,
                    lnb_id,
                    public_voltage.then_some(lnb_id),
                );
                let request = fixed_power_isdbs_request(None);
                let generation = if kind == FrontendWorkerKind::Tune {
                    crate::tests::commit_tune_for_test(&mut service, frontend_id.0, request)
                } else {
                    crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        frontend_id.0,
                        &request,
                    )
                };
                let (started_tx, started_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut service,
                    frontend_id.0,
                    kind,
                    generation,
                    move |_| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        FrontendWorkerCompletion::new(
                            Ok(()),
                            if cleanup_failed {
                                Err(HalError::Unsupported("injected worker cleanup failure"))
                            } else {
                                Ok(())
                            },
                        )
                    },
                )
                .unwrap();
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let held = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    None,
                )
                .unwrap();
                let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                stop_operation_for_test(&runtime, object.object_id(), object.generation(), kind)
                    .unwrap();
                release_tx.send(()).unwrap();
                reaper
                    .wait_until_frontend_released(
                        frontend_id,
                        std::time::Instant::now() + Duration::from_secs(2),
                    )
                    .unwrap();
                let releases = |guard: &TunerServiceRuntime| {
                    guard
                        .frontend_worker_cleanup_diagnostics()
                        .unwrap()
                        .records()
                        .iter()
                        .flat_map(|record| record.report().outcomes())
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
                let stopped_generation = {
                    let guard = runtime.lock().unwrap();
                    assert!(releases(&guard).is_empty());
                    assert!(guard.registry().fixed_power_begin_pending(frontend_id));
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    guard
                        .query()
                        .frontend_runtime_generation(frontend_id)
                        .unwrap()
                };
                let primary = HalError::Unsupported("injected other begin failure");
                let failure = FrontendTuneScanTxn::finish_fixed_power_after_begin(
                    held,
                    Err(primary.clone()),
                    None,
                )
                .unwrap_err();
                assert_eq!(failure.primary_error(), &primary);
                assert_eq!(
                    failure.cleanup_error().is_some(),
                    !public_voltage && !cleanup_failed
                );
                let guard = runtime.lock().unwrap();
                assert_eq!(
                    releases(&guard),
                    if cleanup_failed {
                        vec![]
                    } else {
                        vec![(stopped_generation, public_voltage)]
                    }
                );
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    (!public_voltage || cleanup_failed).then_some(lnb_id)
                );
            }
        }
    }

    #[test]
    fn boundary_failure_before_replacement_hands_old_worker_to_reaper() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeQuarantineRequest, FilterOpenType, OpenFilterRequest,
        };
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;

        for (old_kind, replacement, public_voltage, cleanup_failed, unfenced) in [
            (
                FrontendWorkerKind::Tune,
                Some(FrontendWorkerKind::Tune),
                true,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Tune,
                Some(FrontendWorkerKind::Tune),
                false,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Tune,
                Some(FrontendWorkerKind::Scan),
                true,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Tune,
                Some(FrontendWorkerKind::Scan),
                false,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Scan,
                Some(FrontendWorkerKind::Tune),
                true,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Scan,
                Some(FrontendWorkerKind::Tune),
                false,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Scan,
                Some(FrontendWorkerKind::Scan),
                true,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Scan,
                Some(FrontendWorkerKind::Scan),
                false,
                false,
                false,
            ),
            (
                FrontendWorkerKind::Tune,
                Some(FrontendWorkerKind::Scan),
                false,
                true,
                false,
            ),
            (
                FrontendWorkerKind::Scan,
                Some(FrontendWorkerKind::Tune),
                true,
                false,
                true,
            ),
            (FrontendWorkerKind::Tune, None, true, false, false),
        ] {
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            let object = open_frontend_with_fixed_15v_for_test(
                &mut service,
                frontend_id,
                lnb_id,
                public_voltage.then_some(lnb_id),
            );
            let request = fixed_power_isdbs_request(None);
            let generation = match old_kind {
                FrontendWorkerKind::Tune => {
                    let mut old = request.clone();
                    old.frequency = 1_087_840_000;
                    crate::tests::commit_tune_for_test(&mut service, frontend_id.0, old)
                }
                FrontendWorkerKind::Scan => {
                    crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        frontend_id.0,
                        &request,
                    )
                }
            };
            let demux = open_frontend_worker_demux_for_test(&mut service).id;
            service
                .set_demux_frontend_data_source(demux.0, frontend_id.0)
                .unwrap();
            let filter = service.transact_allocate_filter_runtime(demux.0).unwrap();
            service
                .register_demux_filter_runtime(
                    demux.0,
                    filter.id.0,
                    &OpenFilterRequest {
                        open_type: FilterOpenType::TsPes,
                        buffer_size: 4096,
                        callback_present: false,
                    },
                )
                .unwrap();
            if unfenced {
                let other = open_frontend_worker_demux_for_test(&mut service).id;
                service
                    .set_demux_frontend_data_source(other.0, frontend_id.0)
                    .unwrap();
                let filter = service.transact_allocate_filter_runtime(other.0).unwrap();
                service
                    .register_demux_filter_runtime(
                        other.0,
                        filter.id.0,
                        &OpenFilterRequest {
                            open_type: FilterOpenType::TsPes,
                            buffer_size: 4096,
                            callback_present: false,
                        },
                    )
                    .unwrap();
            }
            service
                .registry_mut_for_test()
                .demux_runtime_mut(demux)
                .unwrap()
                .quarantine_runtime_from_typed_request(DemuxRuntimeQuarantineRequest::new());
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_frontend_worker_fixture(
                &mut service,
                frontend_id.0,
                old_kind,
                generation,
                move |_| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    FrontendWorkerCompletion::new(
                        Ok(()),
                        if cleanup_failed {
                            Err(HalError::Unsupported("injected worker cleanup failure"))
                        } else {
                            Ok(())
                        },
                    )
                },
            )
            .unwrap();
            started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
            let object_id = object.object_id();
            let object_generation = object.generation();
            match replacement {
                Some(FrontendWorkerKind::Tune) => assert!(begin_frontend_tune(
                    &runtime,
                    object_id,
                    object_generation,
                    request,
                    Arc::new(|_, _, _| Ok(()))
                )
                .is_err()),
                Some(FrontendWorkerKind::Scan) => assert!(begin_auto_scan_for_test(
                    &runtime,
                    object_id,
                    object_generation,
                    request,
                    Arc::new(|_, _, _| Ok(()))
                )
                .is_err()),
                None => assert!(stop_operation_for_test(
                    &runtime,
                    object_id,
                    object_generation,
                    old_kind
                )
                .is_err()),
            }
            {
                let guard = runtime.lock().unwrap();
                assert!(reaper.has_pending_frontend(frontend_id).unwrap());
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    Some(lnb_id)
                );
                let snapshot = guard
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap();
                assert_eq!(snapshot.generation, generation + 1);
                assert_eq!(snapshot.state, FrontendRuntimeState::Failed);
                assert_eq!(
                    guard.object_table().entry(object_id).unwrap().lifecycle,
                    if unfenced {
                        crate::RuntimeObjectLifecycle::Quarantined
                    } else {
                        crate::RuntimeObjectLifecycle::Live
                    }
                );
            }
            let assert_repeated_stop_preserves_boundary = || {
                let failed_kind = replacement.unwrap_or(old_kind);
                let other_kind = match failed_kind {
                    FrontendWorkerKind::Tune => FrontendWorkerKind::Scan,
                    FrontendWorkerKind::Scan => FrontendWorkerKind::Tune,
                };
                let expected_error = HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "demux runtimeのライフサイクルが不正です",
                );
                let before = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap();
                assert_eq!(before.generation, generation + 1);
                assert_eq!(before.state, FrontendRuntimeState::Failed);
                assert_eq!(before.last_error.as_ref(), Some(&expected_error));
                for kind in [other_kind, failed_kind, other_kind, failed_kind] {
                    let result =
                        stop_operation_for_test(&runtime, object_id, object_generation, kind);
                    if kind == failed_kind {
                        assert!(matches!(
                            result,
                            Err(crate::object_method_use_case::ObjectMethodUseCaseBuildError::Runtime(error))
                                if error == expected_error
                        ));
                    } else {
                        assert!(result.is_ok());
                    }
                    let snapshot = runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap();
                    assert_eq!(snapshot, before);
                }
            };
            if !unfenced {
                assert_repeated_stop_preserves_boundary();
            }
            release_tx.send(()).unwrap();
            reaper
                .wait_until_frontend_released(
                    frontend_id,
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
            if !unfenced {
                assert_repeated_stop_preserves_boundary();
            }
            let mut guard = runtime.lock().unwrap();
            let snapshot = guard
                .query()
                .frontend_runtime_snapshot(frontend_id.0)
                .unwrap();
            assert_eq!(snapshot.generation, generation + 1);
            assert_eq!(snapshot.state, FrontendRuntimeState::Failed);
            assert_eq!(
                guard
                    .frontend_txn()
                    .has_uncollected_frontend_cleanup(frontend_id, None),
                cleanup_failed
            );
            // 正常に回収できた物理leaseのみ解放し、OFF失敗や未回収時は保持する。
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                (!public_voltage || cleanup_failed).then_some(lnb_id)
            );
            let releases = guard
                .frontend_worker_cleanup_diagnostics()
                .unwrap()
                .records()
                .iter()
                .flat_map(|record| record.report().outcomes())
                .filter_map(|step| match step {
                    FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                        operation_generation,
                        result,
                        ..
                    } => Some((*operation_generation, result.is_ok())),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                releases,
                if cleanup_failed {
                    vec![]
                } else {
                    vec![(generation + 1, public_voltage)]
                }
            );
        }
    }

    #[test]
    fn replacement_boundary_failure_only_verifies_unconfirmed_demuxes() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeQuarantineRequest, DemuxRuntimeState, FilterConfig, FilterConfigKind,
            FilterOpenType, OpenFilterRequest,
        };
        use maleicacid_tuner_hal2_domain_request::{DvrOpenKind, OpenDvrRequest};

        for old_kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for replacement in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for failing_first in [false, true] {
                    for (filter, dvr, retained_bytes) in [
                        (false, None, false),
                        (true, None, false),
                        (false, Some(DvrOpenKind::Record), false),
                        (false, Some(DvrOpenKind::Playback), false),
                        (true, None, true),
                    ] {
                        let frontend_id = FrontendRuntimeId(1);
                        let lnb_id = LnbRuntimeId(10001);
                        let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                        let object = open_frontend_with_fixed_15v_for_test(
                            &mut service,
                            frontend_id,
                            lnb_id,
                            Some(lnb_id),
                        );
                        let mut request = fixed_power_isdbs_request(None);
                        request.frequency = 1_087_840_000;
                        let generation = match old_kind {
                            FrontendWorkerKind::Tune => crate::tests::commit_tune_for_test(
                                &mut service,
                                frontend_id.0,
                                request,
                            ),
                            FrontendWorkerKind::Scan => {
                                crate::tests::commit_single_candidate_auto_scan_for_test(
                                    &mut service,
                                    frontend_id.0,
                                    &request,
                                )
                            }
                        };
                        let entries = [0, 1].map(|_| {
                            let demux = open_frontend_worker_demux_for_test(&mut service).id;
                            service
                                .set_demux_frontend_data_source(demux.0, frontend_id.0)
                                .unwrap();
                            let filter_id = if filter {
                                let entry =
                                    service.transact_allocate_filter_runtime(demux.0).unwrap();
                                let open_type = if retained_bytes {
                                    FilterOpenType::TsRaw
                                } else {
                                    FilterOpenType::TsPes
                                };
                                service
                                    .register_demux_filter_runtime(
                                        demux.0,
                                        entry.id.0,
                                        &OpenFilterRequest {
                                            open_type,
                                            buffer_size: 4096,
                                            callback_present: retained_bytes,
                                        },
                                    )
                                    .unwrap();
                                if retained_bytes {
                                    service
                                        .transact_configure_filter_runtime_request(
                                            entry.id.0,
                                            FilterConfig {
                                                open_type,
                                                tpid: 200,
                                                kind: FilterConfigKind::TsRaw,
                                            },
                                        )
                                        .unwrap();
                                    service.transact_start_filter_runtime(entry.id.0).unwrap();
                                }
                                Some(entry.id.0)
                            } else {
                                None
                            };
                            if let Some(kind) = dvr {
                                let entry = service.transact_allocate_dvr_runtime(demux.0).unwrap();
                                service
                                    .register_demux_dvr_runtime(
                                        demux.0,
                                        entry.id.0,
                                        &OpenDvrRequest {
                                            kind,
                                            buffer_size: 4096,
                                        },
                                        true,
                                    )
                                    .unwrap();
                            }
                            (demux, filter_id)
                        });
                        let demuxes = entries.map(|(demux, _)| demux);
                        if retained_bytes {
                            let mut packet = [0xff; maleicacid_tuner_hal2_common::TS_PACKET_SIZE];
                            packet[..4].copy_from_slice(&[0x47, 0, 200, 0x10]);
                            service
                                .push_frontend_ts_packet_to_bound_demuxes(
                                    frontend_id,
                                    &packet,
                                    &crate::descrambler_key_table::DescramblerPacketKeys::default(),
                                )
                                .unwrap();
                            for (id, filter_id) in entries {
                                assert_eq!(
                                    service
                                        .registry()
                                        .demux_runtime(id)
                                        .unwrap()
                                        .filter_snapshot(filter_id.unwrap())
                                        .unwrap()
                                        .queued_bytes,
                                    packet.len(),
                                );
                            }
                        }
                        assert_eq!(
                            service.registry().frontend_bound_demux_ids(frontend_id),
                            demuxes,
                        );
                        let [failed, other] = if failing_first {
                            demuxes
                        } else {
                            [demuxes[1], demuxes[0]]
                        };
                        service
                            .registry_mut_for_test()
                            .demux_runtime_mut(failed)
                            .unwrap()
                            .quarantine_runtime_from_typed_request(
                                DemuxRuntimeQuarantineRequest::new(),
                            );
                        let failed_runtime = service.registry().demux_runtime(failed).unwrap();
                        assert_eq!(
                            failed_runtime.old_stream_outputs_fenced(),
                            Ok(!retained_bytes)
                        );
                        let failed_generation = failed_runtime.generation();
                        let other_runtime = service.registry().demux_runtime(other).unwrap();
                        let other_generation = other_runtime.generation();
                        let has_outputs = filter || dvr.is_some();
                        assert_eq!(other_runtime.old_stream_outputs_fenced(), Ok(!has_outputs));
                        let (release_tx, release_rx) = mpsc::channel();
                        start_frontend_worker_fixture(
                            &mut service,
                            frontend_id.0,
                            old_kind,
                            generation,
                            move |_| {
                                release_rx.recv().unwrap();
                                Ok(())
                            },
                        )
                        .unwrap();
                        let runtime = Arc::new(Mutex::new(service));
                        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                        let request = fixed_power_isdbs_request(None);
                        let result = match replacement {
                            FrontendWorkerKind::Tune => begin_frontend_tune(
                                &runtime,
                                object.object_id(),
                                object.generation(),
                                request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                            FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                &runtime,
                                object.object_id(),
                                object.generation(),
                                request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                        };
                        release_tx.send(()).unwrap();
                        assert!(
                            matches!(
                                result,
                                Err(ObjectMethodUseCaseBuildError::Runtime(ref e))
                                    if matches!(e.primary_error(), HalError::InvalidState {
                                        kind: HalInvalidStateKind::InvalidLifecycle, .. })
                            ),
                            "{result:?}"
                        );
                        reaper
                            .wait_until_frontend_released(
                                frontend_id,
                                std::time::Instant::now() + Duration::from_secs(2),
                            )
                            .unwrap();
                        let guard = runtime.lock().unwrap();
                        assert_eq!(
                            guard.object_table().entry(object.object_id()).unwrap().lifecycle,
                            if retained_bytes || (failing_first && has_outputs) {
                                crate::RuntimeObjectLifecycle::Quarantined
                            } else {
                                crate::RuntimeObjectLifecycle::Live
                            },
                            "{old_kind:?} → {replacement:?}, failed first: {failing_first}, filter: {filter}, DVR: {dvr:?}, retained bytes: {retained_bytes}",
                        );
                        let snapshot = guard
                            .query()
                            .frontend_runtime_snapshot(frontend_id.0)
                            .unwrap();
                        assert_eq!(snapshot.state, FrontendRuntimeState::Failed);
                        assert_eq!(snapshot.generation, generation + 1);
                        assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                        let failed_runtime = guard.registry().demux_runtime(failed).unwrap();
                        assert_eq!(failed_runtime.generation(), failed_generation);
                        assert_eq!(failed_runtime.state(), DemuxRuntimeState::Quarantined);
                        let other_runtime = guard.registry().demux_runtime(other).unwrap();
                        assert_eq!(
                            other_runtime.generation(),
                            other_generation + u64::from(!failing_first)
                        );
                        assert_eq!(other_runtime.state(), DemuxRuntimeState::Open);
                    }
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum DeadlineFenceCase {
        Valid,
        OldFrontendGeneration,
        OldReader,
        OldDemuxGeneration,
    }

    #[derive(Clone, Copy, Debug)]
    enum MissingBoundDemux {
        None,
        RuntimeFirst,
        RuntimeLast,
        RuntimeThenObject,
        ObjectThenRuntime,
    }

    fn check_reaper_deadline_service_critical(
        case: DeadlineFenceCase,
        missing: MissingBoundDemux,
        replacement: bool,
    ) {
        let reader_remains = case == DeadlineFenceCase::OldReader;
        let restore_old_demux_generation = case == DeadlineFenceCase::OldDemuxGeneration;
        let expected_critical = case != DeadlineFenceCase::Valid;
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = FrontendRuntimeId(1_000_015);
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (object_id, object_generation) =
            open_stop_kind_test_frontend(&runtime, frontend_id.0, &dvb_adapter);
        let target = FrontendWorkerCleanupTarget::object(frontend_id, object_id, object_generation);
        let (old_generation, fenced_generation, expected_demuxes, sink) = {
            let mut service = runtime.lock().unwrap();
            let old_generation = crate::tests::commit_tune_for_test(
                &mut service,
                frontend_id.0,
                crate::tests::isdbt_request(473_142_857),
            );
            assert!(service
                .query()
                .frontend_runtime(frontend_id)
                .unwrap()
                .live_reader_descriptor()
                .is_some());
            let fenced_generation = if reader_remains {
                // 世代そのものは不足していないが、旧readerが残る状態を検査する。
                old_generation
            } else {
                let next = service
                    .frontend_txn()
                    .prepare_frontend_worker_replacement_generation(frontend_id)
                    .unwrap();
                if case == DeadlineFenceCase::OldFrontendGeneration {
                    // 次世代の遮断を要求したが、readerの解除だけが確定した状態。
                    service
                        .frontend_txn()
                        .clear_frontend_live_reader_descriptor_and_idle(frontend_id)
                        .unwrap();
                } else {
                    service
                        .frontend_txn()
                        .fence_frontend_worker_replacement_generation(frontend_id, next)
                        .unwrap();
                }
                next
            };
            let rollback = service
                .prepare_bound_demux_runtime_rollback_tokens(frontend_id)
                .unwrap();
            let ids = service
                .query()
                .bound_demux_ids_for_replacement(frontend_id)
                .unwrap();
            service
                .reset_bound_demuxes_for_frontend_tune_start(&ids)
                .unwrap();
            let expected = service
                .query()
                .bound_demux_runtime_generations(frontend_id)
                .unwrap();
            if restore_old_demux_generation {
                // 期限時の期待値を採取した後、同じ個体に実際の旧世代を復元する。
                for (id, token) in rollback {
                    service
                        .registry_mut_for_test()
                        .demux_runtime_mut(id)
                        .unwrap()
                        .restore_from_rollback_request(
                            maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackRestoreRequest::new(
                                token,
                            ),
                        )
                        .unwrap();
                }
            } else {
                service
                    .frontend_txn()
                    .commit_bound_demux_runtime_rollback_tokens(rollback)
                    .unwrap();
            }
            let frontend = service.query().frontend_runtime(frontend_id).unwrap();
            if case == DeadlineFenceCase::OldFrontendGeneration {
                assert!(frontend.generation() < fenced_generation);
            } else {
                assert_eq!(frontend.generation(), fenced_generation);
            }
            assert_eq!(frontend.live_reader_descriptor().is_some(), reader_remains);
            let actual = service
                .query()
                .bound_demux_runtime_generations(frontend_id)
                .unwrap();
            assert_eq!(actual.len(), 1);
            assert_eq!(expected.len(), 1);
            assert_eq!(actual[0].demux_id, expected[0].demux_id);
            assert_eq!(actual[0].object_id, expected[0].object_id);
            assert_eq!(actual[0].object_generation, expected[0].object_generation);
            if restore_old_demux_generation {
                assert!(actual[0].stream_generation < expected[0].stream_generation);
            } else {
                assert_eq!(actual[0].stream_generation, expected[0].stream_generation);
            }
            // 欠落を実際の結合一覧の先頭・末尾へ作る。複数欠落では異なる型付き原因を区別する。
            let (missing_runtime, missing_object) = match missing {
                MissingBoundDemux::None => (None, None),
                MissingBoundDemux::RuntimeFirst => (Some(0), None),
                MissingBoundDemux::RuntimeLast => (Some(i32::MAX), None),
                MissingBoundDemux::RuntimeThenObject => (Some(0), Some(i32::MAX)),
                MissingBoundDemux::ObjectThenRuntime => (Some(i32::MAX), Some(0)),
            };
            if let Some(id) = missing_object {
                service
                    .transact_allocate_demux_runtime_for_public_id(id)
                    .unwrap();
            }
            for id in missing_runtime.into_iter().chain(missing_object) {
                let registry = service.registry_mut_for_test();
                let prepared = registry
                    .prepare_demux_frontend_binding_change(
                        crate::registry::DemuxRuntimeId(id),
                        Some(frontend_id),
                    )
                    .unwrap();
                registry
                    .commit_prepared_demux_frontend_binding_change(prepared)
                    .unwrap();
            }
            assert!(!service.failure_state().snapshot().service_critical);
            (
                old_generation,
                fenced_generation,
                expected,
                service.frontend_worker_cleanup_diagnostic_sink(),
            )
        };

        // 時間待ち自体を模擬せず、回収期限で本番から呼ばれる判定・診断入口を実行する。
        handle_frontend_worker_reaper_deadline(
            &runtime,
            target,
            fenced_generation,
            expected_demuxes,
            sink,
            None,
            |error| {
                if replacement {
                    FrontendWorkerCleanupStepOutcome::complete_replacement(
                        target,
                        FrontendWorkerKind::Tune,
                        Some(old_generation),
                        fenced_generation,
                        Err(error),
                    )
                } else {
                    FrontendWorkerCleanupStepOutcome::complete_stop_object(
                        target,
                        FrontendWorkerKind::Tune,
                        Some(old_generation),
                        Err(error),
                    )
                }
            },
        );

        let service = runtime.lock().unwrap();
        assert_eq!(
            service.failure_state().snapshot().service_critical,
            expected_critical,
            "{case:?}, {missing:?}, replacement={replacement}",
        );
        let diagnostics = service.frontend_worker_cleanup_diagnostics().unwrap();
        let record = diagnostics.records().last().unwrap();
        assert_eq!(
            record.kind(),
            FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline
        );
        assert_eq!(record.target(), target);
        let deadline = HalError::cleanup_failed(
            "frontend worker reaper deadline",
            "worker did not exit within 10 seconds after cancellation",
        );
        let query_error = match missing {
            MissingBoundDemux::None => None,
            MissingBoundDemux::ObjectThenRuntime => Some(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "bound demux public object is missing while reading stream generation",
            )),
            _ => Some(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "bound demux runtime is missing while reading stream generation",
            )),
        };
        let expected_error = if expected_critical {
            let invariant = HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend worker remained live without a valid generation fence",
            );
            match query_error {
                Some(error) => compose_primary_cleanup_failure(
                    "frontend worker fence verification",
                    invariant,
                    error,
                ),
                None => invariant,
            }
        } else {
            query_error.unwrap_or_else(|| deadline.clone())
        };
        assert_eq!(record.public_error(), Some(&expected_error));
        if replacement {
            assert!(matches!(
                record.report().outcomes(),
                [FrontendWorkerCleanupStepOutcome::CompleteReplacement {
                    target: recorded_target,
                    worker_kind: FrontendWorkerKind::Tune,
                    stopped_worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(generation),
                    new_worker_generation,
                    result: Err(error),
                }] if *recorded_target == target && *generation == old_generation
                    && *new_worker_generation == fenced_generation && *error == deadline
            ));
        } else {
            assert!(matches!(
                record.report().outcomes(),
                [FrontendWorkerCleanupStepOutcome::CompleteStopObject {
                    target: recorded_target,
                    worker_kind: FrontendWorkerKind::Tune,
                    worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(generation),
                    result: Err(error),
                }] if *recorded_target == target && *generation == old_generation && *error == deadline
            ));
        }
    }

    #[test]
    fn reaper_deadline_service_critical_when_old_reader_remains() {
        check_reaper_deadline_service_critical(
            DeadlineFenceCase::OldReader,
            MissingBoundDemux::None,
            false,
        );
    }

    #[test]
    fn reaper_deadline_service_critical_when_same_demux_lifetime_rolls_back() {
        check_reaper_deadline_service_critical(
            DeadlineFenceCase::OldDemuxGeneration,
            MissingBoundDemux::None,
            false,
        );
    }

    #[test]
    fn reaper_deadline_service_critical_not_set_for_valid_fence() {
        check_reaper_deadline_service_critical(
            DeadlineFenceCase::Valid,
            MissingBoundDemux::None,
            false,
        );
    }

    #[test]
    fn reaper_deadline_service_critical_when_frontend_generation_is_old() {
        check_reaper_deadline_service_critical(
            DeadlineFenceCase::OldFrontendGeneration,
            MissingBoundDemux::None,
            false,
        );
    }

    #[test]
    fn reaper_deadline_service_critical_keeps_known_failure_and_first_lookup_error() {
        // 各遮断不成立と正常対照 × 欠落の順序・複数欠落 × 停止・置換の報告。
        for case in [
            DeadlineFenceCase::Valid,
            DeadlineFenceCase::OldFrontendGeneration,
            DeadlineFenceCase::OldReader,
            DeadlineFenceCase::OldDemuxGeneration,
        ] {
            for missing in [
                MissingBoundDemux::RuntimeFirst,
                MissingBoundDemux::RuntimeLast,
                MissingBoundDemux::RuntimeThenObject,
                MissingBoundDemux::ObjectThenRuntime,
            ] {
                for replacement in [false, true] {
                    check_reaper_deadline_service_critical(case, missing, replacement);
                }
            }
        }
    }

    #[test]
    fn reaper_deadline_compares_demux_stream_generation_only_within_lifetime() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;

        // 4種の置換×2順序×3個体条件と、単独停止2種×3個体条件。
        for old_kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for replacement in [
                Some(FrontendWorkerKind::Tune),
                Some(FrontendWorkerKind::Scan),
                None,
            ] {
                for stop_before_deadline in [true, false] {
                    if replacement.is_none() && !stop_before_deadline {
                        continue;
                    }
                    for reopen in [Some(true), Some(false), None] {
                        let frontend_id = FrontendRuntimeId(1);
                        let lnb_id = LnbRuntimeId(10001);
                        let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                        service.set_worker_reaper_deadline_for_test(120);
                        let object = open_frontend_with_fixed_15v_for_test(
                            &mut service,
                            frontend_id,
                            lnb_id,
                            Some(lnb_id),
                        );
                        let object_id = object.object_id();
                        let object_generation = object.generation();
                        let mut request = fixed_power_isdbs_request(None);
                        let old_generation = match old_kind {
                            FrontendWorkerKind::Tune => crate::tests::commit_tune_for_test(
                                &mut service,
                                frontend_id.0,
                                request.clone(),
                            ),
                            FrontendWorkerKind::Scan => {
                                crate::tests::commit_single_candidate_auto_scan_for_test(
                                    &mut service,
                                    frontend_id.0,
                                    &request,
                                )
                            }
                        };
                        let (old_demux, old_id) = service
                            .root_open_txn()
                            .open_root_object(crate::RootOpenRequest::Demux)
                            .unwrap();
                        service
                            .set_demux_frontend_data_source(old_id, frontend_id.0)
                            .unwrap();
                        // 新しい個体と同じ初期世代ではなく、比較誤りが露呈する世代まで進める。
                        let ids = service
                            .query()
                            .bound_demux_ids_for_replacement(frontend_id)
                            .unwrap();
                        service
                            .reset_bound_demuxes_for_frontend_tune_start(&ids)
                            .unwrap();
                        let (started_tx, started_rx) = mpsc::channel();
                        let (release_tx, release_rx) = mpsc::channel();
                        start_frontend_worker_fixture(
                            &mut service,
                            frontend_id.0,
                            old_kind,
                            old_generation,
                            move |_| {
                                started_tx.send(()).unwrap();
                                release_rx.recv().unwrap();
                                Ok(())
                            },
                        )
                        .unwrap();
                        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                        let runtime = Arc::new(Mutex::new(service));
                        let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                        let (done_tx, done_rx) = mpsc::channel();
                        let (ready_tx, ready_rx) = mpsc::channel();
                        let (proceed_tx, proceed_rx) = mpsc::channel();
                        let stop_kind = replacement.unwrap_or(old_kind);
                        let operation = {
                            let runtime = runtime.clone();
                            request.frequency = 1_087_840_000;
                            std::thread::spawn(move || {
                                FRONTEND_BEFORE_REAPER_WAIT.with(|barrier| {
                                    *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                                });
                                let Some(replacement) = replacement else {
                                    stop_operation_for_test(
                                        &runtime,
                                        object_id,
                                        object_generation,
                                        stop_kind,
                                    )
                                    .unwrap();
                                    return;
                                };
                                let result = match replacement {
                                    FrontendWorkerKind::Tune => begin_frontend_tune(
                                        &runtime,
                                        object_id,
                                        object_generation,
                                        request,
                                        Arc::new(|_, _, _| Ok(())),
                                    ),
                                    FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                        &runtime,
                                        object_id,
                                        object_generation,
                                        request,
                                        Arc::new(|_, _, _| Ok(())),
                                    ),
                                };
                                done_tx.send(result).unwrap();
                            })
                        };
                        // 予約・世代遮断後、期限の計測開始前に再結合を完了する。
                        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        if let Some(replacement) = replacement {
                            assert_eq!(
                                reaper.pending_state(frontend_id, replacement).unwrap(),
                                FrontendWorkerReaperPendingState::Replacement(
                                    replacement,
                                    old_generation + 1,
                                )
                            );
                        }
                        if replacement.is_some() && stop_before_deadline {
                            stop_operation_for_test(
                                &runtime,
                                object_id,
                                object_generation,
                                stop_kind,
                            )
                            .unwrap();
                        }
                        {
                            let mut service = runtime.lock().unwrap();
                            if let Some(same_id) = reopen {
                                crate::object_close_txn::close_empty_demux_for_frontend_test(
                                    &mut service,
                                    &old_demux,
                                );
                                let id = if same_id {
                                    old_id
                                } else {
                                    service
                                        .capability_snapshot()
                                        .public_demux_ids()
                                        .unwrap()
                                        .into_iter()
                                        .find(|id| *id != old_id)
                                        .unwrap()
                                };
                                let (new_demux, new_id) = service
                                    .root_open_txn()
                                    .open_root_object(crate::RootOpenRequest::DemuxById(id))
                                    .unwrap();
                                assert_ne!(old_demux.object_id(), new_demux.object_id());
                                assert_eq!(new_id, id);
                                service
                                    .set_demux_frontend_data_source(new_id, frontend_id.0)
                                    .unwrap();
                            }
                        }
                        proceed_tx.send(()).unwrap();
                        if replacement.is_some() {
                            assert!(done_rx
                                .recv_timeout(Duration::from_secs(2))
                                .unwrap()
                                .is_err());
                        }
                        // callerのtimeoutとは別に、監督側の期限処理を確認してから物理workerを解放する。
                        let deadline = Instant::now() + Duration::from_secs(2);
                        loop {
                            let guard = runtime.lock().unwrap();
                            let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                            if diagnostics.records().iter().any(|record| {
                                record.kind()
                                    == FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline
                            }) {
                                assert!(!guard.failure_state().snapshot().service_critical,
                                    "{old_kind:?} → {replacement:?}, stop first: {stop_before_deadline}, reopen={reopen:?}");
                                break;
                            }
                            assert!(Instant::now() < deadline);
                            drop(guard);
                            std::thread::yield_now();
                        }
                        if !stop_before_deadline {
                            stop_operation_for_test(
                                &runtime,
                                object_id,
                                object_generation,
                                stop_kind,
                            )
                            .unwrap();
                        }
                        release_tx.send(()).unwrap();
                        operation.join().unwrap();
                        reaper
                            .wait_until_frontend_released(
                                frontend_id,
                                std::time::Instant::now() + Duration::from_secs(2),
                            )
                            .unwrap();
                        let guard = runtime.lock().unwrap();
                        assert!(!guard.failure_state().snapshot().service_critical);
                        assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                    }
                }
            }
        }
    }

    #[test]
    fn px4_start_rejects_reopened_same_id_and_generation_and_missing_later_runtime() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = FrontendRuntimeId(1_000_015);
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        open_stop_kind_test_frontend(&runtime, frontend_id.0, &dvb_adapter);
        let (old, expected, new_snapshot) = {
            let mut service = runtime.lock().unwrap();
            // helperで開いた個体とは別に、明示IDで開いた個体を比較対象にする。
            let (old, id) = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .unwrap();
            service
                .set_demux_frontend_data_source(id, frontend_id.0)
                .unwrap();
            let expected = service
                .query()
                .bound_demux_runtime_generations(frontend_id)
                .unwrap();
            crate::object_close_txn::close_empty_demux_for_frontend_test(&mut service, &old);
            let (new, _) = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::DemuxById(id))
                .unwrap();
            service
                .set_demux_frontend_data_source(id, frontend_id.0)
                .unwrap();
            let new_snapshot = service
                .query()
                .bound_demux_runtime_generations(frontend_id)
                .unwrap();
            assert_ne!(old.object_id(), new.object_id());
            assert_eq!(
                expected.last().unwrap().stream_generation,
                new_snapshot.last().unwrap().stream_generation
            );
            assert_eq!(
                expected.last().unwrap().demux_id,
                new_snapshot.last().unwrap().demux_id
            );
            (old, expected, new_snapshot)
        };
        assert!(
            try_begin_frontend_demux_streaming_start(
                &runtime,
                frontend_id,
                &PreparedFrontendConsumerSnapshot {
                    demux_generations: expected.clone()
                },
            )
            .unwrap()
            .is_none(),
            "{old:?}"
        );
        try_begin_frontend_demux_streaming_start(
            &runtime,
            frontend_id,
            &PreparedFrontendConsumerSnapshot {
                demux_generations: new_snapshot.clone(),
            },
        )
        .unwrap()
        .unwrap()
        .release();
        let mut service = runtime.lock().unwrap();
        let rollback = service
            .prepare_bound_demux_runtime_rollback_tokens(frontend_id)
            .unwrap();
        let ids = service
            .query()
            .bound_demux_ids_for_replacement(frontend_id)
            .unwrap();
        service
            .reset_bound_demuxes_for_frontend_tune_start(&ids)
            .unwrap();
        let unfenced = service
            .query()
            .bound_demux_runtime_generations(frontend_id)
            .unwrap();
        for (id, token) in rollback {
            service
                .registry_mut_for_test()
                .demux_runtime_mut(id)
                .unwrap()
                .restore_from_rollback_request(
                    maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackRestoreRequest::new(token),
                )
                .unwrap();
        }
        assert_eq!(
            service
                .query()
                .bound_demux_runtime_generations(frontend_id)
                .unwrap(),
            new_snapshot
        );
        let mut lookup_failures = FirstErrorCollector::new();
        assert!(bound_demux_has_unfenced_generation(
            &service,
            frontend_id,
            &unfenced,
            &mut lookup_failures,
        ));
        lookup_failures.into_result().unwrap();
        // 意図的な関係破損。先行要素の不一致があっても後続の欠落runtimeを型付きで検出する。
        let registry = service.registry_mut_for_test();
        let missing_id = crate::registry::DemuxRuntimeId(i32::MAX);
        let prepared = registry
            .prepare_demux_frontend_binding_change(missing_id, Some(frontend_id))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(prepared)
            .unwrap();
        assert!(matches!(
            bound_demux_snapshot_matches(&service, frontend_id, &expected),
            Err(HalError::InvalidState { .. })
        ));
        let mut lookup_failures = FirstErrorCollector::new();
        assert!(bound_demux_has_unfenced_generation(
            &service,
            frontend_id,
            &unfenced,
            &mut lookup_failures,
        ));
        assert!(matches!(
            lookup_failures.into_result(),
            Err(HalError::InvalidState { .. })
        ));
        assert!(matches!(
            service.query().bound_demux_ids_for_replacement(frontend_id),
            Err(HalError::InvalidState { .. })
        ));
    }

    #[test]
    fn matching_stop_during_real_replacement_wait_preserves_cleanup_generation() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        for (old_kind, replacement, locked_continuation) in [
            (FrontendWorkerKind::Tune, FrontendWorkerKind::Tune, false),
            (FrontendWorkerKind::Tune, FrontendWorkerKind::Scan, false),
            (FrontendWorkerKind::Scan, FrontendWorkerKind::Tune, false),
            (FrontendWorkerKind::Scan, FrontendWorkerKind::Scan, false),
            (FrontendWorkerKind::Scan, FrontendWorkerKind::Scan, true),
        ] {
            for (
                after_timeout,
                complete_before_timeout,
                complete_before_stop,
                cleanup_failed,
                public_voltage,
                hold_reservation,
            ) in [
                (false, false, false, false, false, false),
                (false, false, false, false, true, false),
                (false, false, false, true, false, false),
                (false, false, false, true, true, false),
                (true, false, false, false, false, false),
                (true, false, false, false, true, false),
                (true, false, false, true, false, false),
                (true, false, false, true, true, false),
                (false, true, false, false, true, false),
                (false, true, false, false, false, false),
                (false, true, false, true, false, false),
                (false, false, true, false, true, false),
                (false, false, true, true, true, false),
                (false, true, false, false, true, true),
                (false, true, false, false, false, true),
                (false, false, false, false, true, true),
                (false, false, false, false, false, true),
                (true, false, false, false, true, true),
                (true, false, false, false, false, true),
                (false, true, false, true, false, true),
                (true, false, false, true, true, true),
            ] {
                if locked_continuation && complete_before_stop {
                    continue;
                }
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                service.set_worker_reaper_deadline_for_test(
                    if complete_before_timeout || complete_before_stop {
                        5_000
                    } else {
                        250
                    },
                );
                let expected_timeout = HalError::cleanup_failed(
                    match replacement {
                        FrontendWorkerKind::Tune => "frontend tune replacement worker stop",
                        FrontendWorkerKind::Scan => "frontend scan replacement worker stop",
                    },
                    "old worker did not exit before the replacement deadline",
                );
                let object = open_frontend_with_fixed_15v_for_test(
                    &mut service,
                    frontend_id,
                    lnb_id,
                    public_voltage.then_some(lnb_id),
                );
                let request = fixed_power_isdbs_request(None);
                // 旧workerだけでなく、実際に確定した選局または走査状態を準備する。
                let old_generation = if old_kind == FrontendWorkerKind::Scan {
                    crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        frontend_id.0,
                        &request,
                    )
                } else {
                    let mut old_request = request.clone();
                    old_request.frequency = 1_087_840_000;
                    let generation = crate::tests::commit_tune_for_test(
                        &mut service,
                        frontend_id.0,
                        old_request.clone(),
                    );
                    let before = service
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap();
                    assert!(before.live_reader_descriptor.is_some());
                    assert_eq!(before.active_tune_request, Some(old_request));
                    generation
                };
                if locked_continuation {
                    service
                        .frontend_txn()
                        .mark_frontend_scan_session_locked_reported(frontend_id, old_generation)
                        .unwrap();
                }
                let replacement_generation = old_generation + 1;
                let (started_tx, started_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut service,
                    frontend_id.0,
                    old_kind,
                    old_generation,
                    move |_| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        let mut completion = FrontendWorkerCompletion::from(Ok(()));
                        if cleanup_failed {
                            completion.cleanup_result =
                                Err(HalError::Unsupported("injected worker cleanup failure"));
                        }
                        completion
                    },
                )
                .unwrap();
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                let object_id = object.object_id();
                let object_generation = object.generation();
                let runtime = Arc::new(Mutex::new(service));
                let held = hold_reservation.then(|| {
                    FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                        &runtime,
                        object_id,
                        object_generation,
                        None,
                    )
                    .unwrap()
                });
                let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                let begin_runtime = runtime.clone();
                let (begin_done_tx, begin_done_rx) = mpsc::channel();
                let (finish_ready_tx, finish_ready_rx) = mpsc::channel();
                let (finish_resume_tx, finish_resume_rx) = mpsc::channel();
                let (worker_resume_tx, worker_resume_rx) = mpsc::channel();
                let (cancelled_tx, cancelled_rx) = mpsc::channel();
                let begin = std::thread::spawn(move || {
                    if complete_before_stop {
                        if !cleanup_failed {
                            START_WORKER_TEST_BARRIER.with(|barrier| {
                                *barrier.borrow_mut() = Some((worker_resume_rx, cancelled_tx))
                            });
                        }
                        REPLACEMENT_BEFORE_FALLBACK_RELEASE.with(|barrier| {
                            *barrier.borrow_mut() = Some((finish_ready_tx, finish_resume_rx))
                        });
                    }
                    let result = match replacement {
                        FrontendWorkerKind::Tune => begin_frontend_tune(
                            &begin_runtime,
                            object_id,
                            object_generation,
                            request,
                            Arc::new(|_, _, _| Ok(())),
                        ),
                        FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                            &begin_runtime,
                            object_id,
                            object_generation,
                            request,
                            Arc::new(|_, _, _| Ok(())),
                        ),
                    };
                    begin_done_tx
                        .send(result.map_err(|error| match error {
                            ObjectMethodUseCaseBuildError::Runtime(error) => error,
                            ObjectMethodUseCaseBuildError::Builder(error) => {
                                panic!("unexpected request builder failure: {error:?}")
                            }
                        }))
                        .unwrap();
                });
                if after_timeout {
                    assert_eq!(
                        begin_done_rx
                            .recv_timeout(Duration::from_secs(2))
                            .unwrap()
                            .err(),
                        Some(expected_timeout.clone())
                    );
                    assert_eq!(
                        reaper.pending_state(frontend_id, replacement).unwrap(),
                        FrontendWorkerReaperPendingState::CleanupOnly
                    );
                } else {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        // 初回予約も状態ロック内で確定する構成では、予約の存在だけでは
                        // 旧worker停止票の取得・待機開始が完了したことにならない。
                        let pending = {
                            let _guard = runtime.lock().unwrap();
                            reaper.pending_state(frontend_id, replacement).unwrap()
                        };
                        if pending
                            == FrontendWorkerReaperPendingState::Replacement(
                                replacement,
                                replacement_generation,
                            )
                        {
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "actual begin never entered replacement wait"
                        );
                        std::thread::yield_now();
                    }
                }
                if old_kind == FrontendWorkerKind::Tune {
                    let waiting = runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap();
                    assert_eq!(waiting.generation, replacement_generation);
                    assert!(waiting.live_reader_descriptor.is_none());
                    assert!(waiting.active_tune_request.is_none());
                }
                if complete_before_stop {
                    release_tx.send(()).unwrap();
                    finish_ready_rx
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                    assert_eq!(
                        reaper.pending_state(frontend_id, replacement).unwrap(),
                        if cleanup_failed {
                            FrontendWorkerReaperPendingState::Replacement(
                                replacement,
                                replacement_generation,
                            )
                        } else {
                            FrontendWorkerReaperPendingState::NotPending
                        }
                    );
                    if !cleanup_failed {
                        let mut guard = runtime.lock().unwrap();
                        assert!(guard
                            .frontend_txn()
                            .is_frontend_worker_running_for_generation(
                                frontend_id,
                                replacement,
                                replacement_generation
                            ));
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                    }
                    let stop_runtime = runtime.clone();
                    let (stop_ready_tx, stop_ready_rx) = mpsc::channel();
                    let (stop_resume_tx, stop_resume_rx) = mpsc::channel();
                    let stop = std::thread::spawn(move || {
                        STOP_AFTER_PENDING_LOOKUP.with(|barrier| {
                            *barrier.borrow_mut() = Some((stop_ready_tx, stop_resume_rx))
                        });
                        stop_operation_for_test(
                            &stop_runtime,
                            object_id,
                            object_generation,
                            replacement,
                        )
                    });
                    stop_ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    finish_resume_tx.send(()).unwrap();
                    // 停止処理が状態ロックを保持している間は、失敗時の解放処理で回収予約を外してはならない。
                    if cleanup_failed {
                        assert!(matches!(
                            begin_done_rx.recv_timeout(Duration::from_millis(40)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ));
                        assert_eq!(
                            reaper.pending_state(frontend_id, replacement).unwrap(),
                            FrontendWorkerReaperPendingState::Replacement(
                                replacement,
                                replacement_generation
                            )
                        );
                    }
                    stop_resume_tx.send(()).unwrap();
                    stop.join().unwrap().unwrap();
                    if !cleanup_failed {
                        worker_resume_tx.send(()).unwrap();
                        assert!(cancelled_rx.recv_timeout(Duration::from_secs(2)).unwrap());
                    }
                    let result = begin_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    if cleanup_failed {
                        assert_eq!(
                            result.err(),
                            Some(HalError::Unsupported("injected worker cleanup failure"))
                        );
                    } else {
                        assert!(result.is_ok());
                    }
                    begin.join().unwrap();
                    reaper
                        .wait_until_frontend_released(
                            frontend_id,
                            std::time::Instant::now() + Duration::from_secs(2),
                        )
                        .unwrap();
                    let mut guard = runtime.lock().unwrap();
                    assert!(!guard.failure_state().snapshot().service_critical);
                    assert_eq!(
                        guard
                            .query()
                            .frontend_runtime_snapshot(frontend_id.0)
                            .unwrap()
                            .generation,
                        replacement_generation + 1
                    );
                    assert!(!guard
                        .frontend_txn()
                        .is_frontend_worker_running_for_generation(
                            frontend_id,
                            replacement,
                            replacement_generation
                        ));
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        cleanup_failed.then_some(lnb_id)
                    );
                    let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                    assert_eq!(lnb.state(), LnbRuntimeState::Open);
                    assert!(lnb.has_public_voltage_demand());
                    assert_eq!(
                        lnb.registry_state().voltage,
                        maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(lnb_id),
                        Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V)
                    );
                    continue;
                }
                let other = if replacement == FrontendWorkerKind::Tune {
                    FrontendWorkerKind::Scan
                } else {
                    FrontendWorkerKind::Tune
                };
                stop_operation_for_test(&runtime, object_id, object_generation, other).unwrap();
                stop_operation_for_test(&runtime, object_id, object_generation, replacement)
                    .unwrap();
                stop_operation_for_test(&runtime, object_id, object_generation, replacement)
                    .unwrap();
                let stopped_generation = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap()
                    .generation;
                assert_eq!(
                    stopped_generation,
                    if after_timeout {
                        replacement_generation
                    } else {
                        replacement_generation + 1
                    }
                );
                let mut release_tx = Some(release_tx);
                if complete_before_timeout {
                    release_tx.take().unwrap().send(()).unwrap();
                }
                if !after_timeout {
                    let result = begin_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    if !complete_before_timeout {
                        assert_eq!(result.err(), Some(expected_timeout.clone()));
                    } else if cleanup_failed {
                        assert_eq!(
                            result.err(),
                            Some(HalError::Unsupported("injected worker cleanup failure"))
                        );
                    } else if public_voltage || hold_reservation {
                        assert!(matches!(
                            result,
                            Err(HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            })
                        ));
                    } else {
                        let error = result.unwrap_err();
                        assert!(matches!(
                            error.primary_error(),
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ));
                        assert!(error.cleanup_error().is_some());
                    }
                }
                assert!(
                    !runtime
                        .lock()
                        .unwrap()
                        .failure_state()
                        .snapshot()
                        .service_critical
                );
                if !complete_before_timeout {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        let diagnostics = runtime
                            .lock()
                            .unwrap()
                            .frontend_worker_cleanup_diagnostics()
                            .unwrap();
                        if let Some(record) = diagnostics.records().iter().find(|record| {
                            record.kind()
                                == FrontendWorkerCleanupDiagnosticKind::WorkerReaperDeadline
                                && record.frontend_id() == frontend_id.0
                        }) {
                            assert!(matches!(record.report().outcomes(), [
                                FrontendWorkerCleanupStepOutcome::CompleteReplacement {
                                    worker_kind,
                                    stopped_worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(old),
                                    new_worker_generation: new,
                                    result: Err(_), ..
                                }
                            ] if *worker_kind == replacement && *old == old_generation && *new == replacement_generation));
                            break;
                        }
                        assert!(Instant::now() < deadline, "置換の回収期限診断がありません");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                if let Some(release_tx) = release_tx {
                    release_tx.send(()).unwrap();
                }
                begin.join().unwrap();
                reaper
                    .wait_until_frontend_released(
                        frontend_id,
                        std::time::Instant::now() + Duration::from_secs(2),
                    )
                    .unwrap();
                // 予約が消滅しても別種の旧workerの回収義務が残る場合は、
                // 同じ停止要求を再度受理しても世代・固定給電を変更しない。
                if cleanup_failed && old_kind != replacement {
                    assert!(runtime
                        .lock()
                        .unwrap()
                        .frontend_txn()
                        .has_uncollected_frontend_cleanup(frontend_id, Some(old_kind)));
                    assert_eq!(
                        reaper.pending_state(frontend_id, replacement).unwrap(),
                        FrontendWorkerReaperPendingState::NotPending
                    );
                    stop_operation_for_test(&runtime, object_id, object_generation, replacement)
                        .unwrap();
                }
                if let Some(held) = held {
                    {
                        let guard = runtime.lock().unwrap();
                        assert!(guard.registry().fixed_power_begin_pending(frontend_id));
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        assert!(!guard
                            .frontend_worker_cleanup_diagnostics()
                            .unwrap()
                            .records()
                            .iter()
                            .flat_map(|r| r.report().outcomes())
                            .any(|s| matches!(
                                s,
                                FrontendWorkerCleanupStepOutcome::ReleaseFixedPower { .. }
                            )));
                    }
                    let primary = HalError::Unsupported("injected other begin failure");
                    let result = FrontendTuneScanTxn::finish_fixed_power_after_begin(
                        held,
                        Err(primary.clone()),
                        None,
                    );
                    assert_eq!(result.as_ref().unwrap_err().primary_error(), &primary);
                    assert_eq!(
                        result.unwrap_err().cleanup_error().is_some(),
                        !public_voltage && !cleanup_failed
                    );
                }
                let mut guard = runtime.lock().unwrap();
                if !complete_before_timeout && !cleanup_failed && !hold_reservation {
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let completion = diagnostics
                        .records()
                        .iter()
                        .find(|record| {
                            record.kind()
                                == FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                                && record.public_error() == Some(&expected_timeout)
                        })
                        .unwrap();
                    let release = completion
                        .report()
                        .outcomes()
                        .iter()
                        .find_map(|step| match step {
                            FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                operation_generation,
                                result,
                                ..
                            } => Some((*operation_generation, result)),
                            _ => None,
                        })
                        .unwrap();
                    assert_eq!(release.0, stopped_generation);
                    assert_eq!(release.1.is_ok(), public_voltage);
                }
                if (complete_before_timeout || hold_reservation) && !cleanup_failed {
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let records = diagnostics
                        .records()
                        .iter()
                        .filter(|record| {
                            record.kind()
                                == FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(records.len(), 1);
                    assert!(matches!(records[0].report().outcomes(), [
                        FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                            operation_generation, result, ..
                        }
                    ] if *operation_generation == stopped_generation && result.is_ok() == public_voltage));
                }
                let actual_releases = guard
                    .frontend_worker_cleanup_diagnostics()
                    .unwrap()
                    .records()
                    .iter()
                    .flat_map(|record| record.report().outcomes())
                    .filter_map(|step| match step {
                        FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                            operation_generation,
                            result,
                            ..
                        } => Some((*operation_generation, result.is_ok())),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    actual_releases,
                    if cleanup_failed {
                        vec![]
                    } else {
                        vec![(stopped_generation, public_voltage)]
                    }
                );
                assert_eq!(
                    guard
                        .frontend_txn()
                        .has_uncollected_frontend_cleanup(frontend_id, Some(old_kind)),
                    cleanup_failed
                );
                assert!(!guard.failure_state().snapshot().service_critical);
                assert_eq!(
                    guard
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap()
                        .generation,
                    stopped_generation
                );
                // /dev/nullのOFF試行だけが失敗するため、成功したworker回収でのみLNB隔離に進む。
                assert_eq!(
                    guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                    if !cleanup_failed && !public_voltage {
                        LnbRuntimeState::Quarantined
                    } else {
                        LnbRuntimeState::Open
                    }
                );
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    if public_voltage && !cleanup_failed {
                        None
                    } else {
                        Some(lnb_id)
                    }
                );
            }
        }
    }

    #[test]
    fn scan_continuation_requires_next_generation_and_settles_reaper_and_power() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb_on_device;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbVoltage;

        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let dvb_path = dvb_adapter.frontend_path();
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for (public_voltage, with_preparation) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                for (advance_count, foreign_reservation) in
                    [(0, false), (1, false), (2, false), (1, true)]
                {
                    let control = if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                        dvb_path.to_str().unwrap()
                    } else {
                        "/dev/null"
                    };
                    let mut service = runtime_with_lnb_on_device(profile, control);
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        public_voltage.then_some(lnb_id),
                    );
                    let runtime = Arc::new(Mutex::new(service));
                    let mut fixed_power = if with_preparation {
                        Some(
                            FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                &runtime,
                                object.object_id(),
                                object.generation(),
                                None,
                            )
                            .unwrap(),
                        )
                    } else {
                        None
                    };
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let (previous_generation, generation, sink, before) = {
                        let mut guard = runtime.lock().unwrap();
                        let mut txn = guard.frontend_txn();
                        let generation = txn
                            .prepare_frontend_worker_replacement_generation(frontend_id)
                            .unwrap();
                        txn.fence_frontend_worker_replacement_generation(frontend_id, generation)
                            .unwrap();
                        txn.commit_frontend_scan_after_fence(
                            frontend_id,
                            generation,
                            (FrontendScanMode::Auto, request.clone()),
                            vec![request.clone()],
                        )
                        .unwrap();
                        txn.mark_frontend_scan_session_locked_reported(frontend_id, generation)
                            .unwrap();
                        let mut next = generation;
                        for _ in 0..advance_count {
                            next = txn
                                .prepare_frontend_worker_replacement_generation(frontend_id)
                                .unwrap();
                            txn.fence_frontend_worker_replacement_generation(frontend_id, next)
                                .unwrap();
                        }
                        (
                            generation,
                            next,
                            guard.frontend_worker_cleanup_diagnostic_sink(),
                            guard
                                .registry()
                                .frontend_runtime(frontend_id)
                                .unwrap()
                                .snapshot(),
                        )
                    };
                    let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                    // 正規reaperに存在しない予約票を渡し、確定後の精算失敗を注入する。
                    let foreign = FrontendWorkerReaperHandle::start(
                        Arc::downgrade(&runtime),
                        2,
                        Duration::from_millis(20),
                        sink.clone(),
                    )
                    .unwrap();
                    let mut reservation = Some(
                        (if foreign_reservation {
                            &foreign
                        } else {
                            &reaper
                        })
                        .reserve_replacement(frontend_id, FrontendWorkerKind::Scan, generation)
                        .unwrap(),
                    );
                    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let notified = Arc::clone(&called);
                    let result = finish_committed_scan_replacement(
                        &runtime,
                        CommittedScanReplacement {
                            object_id: object.object_id(),
                            object_generation: object.generation(),
                            frontend_id,
                            generation,
                            scan_request: (FrontendScanMode::Auto, request.clone()),
                            candidates: vec![request],
                            locked_continuation: true,
                            scan_notifier: Arc::new(move |_, _, _| {
                                notified.store(true, std::sync::atomic::Ordering::SeqCst);
                                Ok(())
                            }),
                            cleanup_diagnostic_sink: sink.clone(),
                        },
                        Vec::new(),
                        &reaper,
                        &mut reservation,
                        &mut fixed_power,
                    );
                    if advance_count != 1 {
                        assert!(matches!(result, Err(HalError::Internal { .. })));
                        assert!(reservation.is_some());
                        assert_eq!(fixed_power.is_some(), with_preparation);
                        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
                        {
                            let guard = runtime.lock().unwrap();
                            let frontend = guard.registry().frontend_runtime(frontend_id).unwrap();
                            if advance_count == 0 {
                                assert_eq!(
                                    frontend.active_scan_session().unwrap().generation(),
                                    previous_generation
                                );
                                assert_eq!(
                                    frontend.active_scan_session().unwrap().phase(),
                                    FrontendScanPhase::LockedReported
                                );
                            } else {
                                // 次々世代へのfenceで旧継続待ちは失効する。
                                assert!(frontend.active_scan_session().is_none());
                            }
                            assert_eq!(frontend.snapshot(), before);
                            assert_eq!(
                                guard.registry().frontend_fixed_power_lnb(frontend_id),
                                Some(lnb_id)
                            );
                            assert_eq!(
                                guard.registry().lnb_committed_rail_voltage(lnb_id),
                                Some(LnbVoltage::Voltage15V)
                            );
                            assert!(guard
                                .registry()
                                .fixed_power_release_evidence(frontend_id)
                                .is_none());
                        }
                        assert!(reaper.has_pending_frontend(frontend_id).unwrap());
                        assert!(finish_replacement_with_reservation(
                            &runtime,
                            &reaper,
                            reservation.take(),
                            result
                        )
                        .is_err());
                        assert!(!reaper.has_pending_frontend(frontend_id).unwrap());
                        if let Some(preparation) = fixed_power.take() {
                            FrontendTuneScanTxn::finish_fixed_power_after_begin(
                                preparation,
                                Ok(()),
                                None,
                            )
                            .unwrap();
                        }
                        continue;
                    }
                    if foreign_reservation {
                        let error = result.unwrap_err();
                        assert_eq!(
                            error.primary_error(),
                            &HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "ワーカー回収予約は別のキューに属しています",
                            )
                        );
                        assert_eq!(error.cleanup_error().is_some(), !public_voltage);
                    } else {
                        assert!(result.is_ok(), "{result:?}");
                    }
                    assert!(reservation.is_none());
                    assert!(fixed_power.is_none());
                    assert_eq!(
                        called.load(std::sync::atomic::Ordering::SeqCst),
                        !foreign_reservation
                    );
                    assert!(!foreign.has_pending_frontend(frontend_id).unwrap());
                    assert!(!reaper.has_pending_frontend(frontend_id).unwrap());
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.failure_state().snapshot().service_critical,
                        foreign_reservation
                    );
                    assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        (!public_voltage).then_some(lnb_id)
                    );
                    if public_voltage {
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(lnb_id),
                            Some(LnbVoltage::Voltage15V)
                        );
                    } else {
                        assert!(
                            guard
                                .registry()
                                .fixed_power_release_evidence(frontend_id)
                                .unwrap()
                                .attempted
                        );
                        assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
                    }
                }
            }
        }
    }

    fn fail_peer_voltage_for_test(runtime: &SharedRuntime, peer: &crate::RuntimeObjectEntry) {
        use crate::object_method_use_case::ObjectMethodUseCase;
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, LnbVoltageRequest};
        let result = ObjectMethodUseCase::execute_shared_after_live(
            runtime,
            peer.object_id(),
            peer.generation(),
            AidlObjectKind::Lnb,
            || {
                Ok::<_, HalError>((
                    AidlMethodCall::LnbSetVoltage(LnbVoltageRequest::Voltage15V),
                    LnbVoltageRequest::Voltage15V,
                ))
            },
            |shared, token, request| {
                crate::lnb_ops::apply_lnb_voltage_object_use_case(
                    shared,
                    peer.object_id(),
                    peer.generation(),
                    request,
                    token,
                )
            },
        );
        assert!(result.is_err());
        // 非対応値などI/O前の拒否では、独立レールの電圧まで未確定にはならない。
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .lnb_committed_rail_voltage(crate::registry::LnbRuntimeId(10002)),
            None
        );
    }

    fn assert_fixed_power_fixture_close(
        runtime: SharedRuntime,
        frontend_id: FrontendRuntimeId,
        lnb_id: crate::registry::LnbRuntimeId,
        public_voltage: bool,
        worker: Option<(FrontendWorkerKind, mpsc::Sender<()>, mpsc::Receiver<bool>)>,
        worker_first: bool,
    ) {
        use maleicacid_tuner_hal2_lnb::{
            LnbFailureKind, LnbFailureRecord, LnbFailureStep, LnbRuntimeState, LnbVoltage,
        };
        // workerが存在する場合は呼出元のbarrierで止まっている。世代と既存記録の
        // 間にworker終端が入らない状態で、今回の解放の期待値を固定する。
        let (operation_generation, count_before) = {
            let guard = runtime.lock().unwrap();
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            (
                guard
                    .query()
                    .frontend_runtime_generation(frontend_id)
                    .unwrap(),
                guard
                    .frontend_worker_cleanup_diagnostics()
                    .unwrap()
                    .records()
                    .len(),
            )
        };
        let expected_release = if public_voltage {
            Ok(())
        } else {
            Err(crate::boot::lnb_txn::map_lnb_failure(LnbFailureRecord {
                lnb_id: lnb_id.0,
                kind: LnbFailureKind::BackendApplyFailed,
                step: LnbFailureStep::ApplyBackend,
            }))
        };
        let target = FrontendWorkerCleanupTarget::frontend(frontend_id);
        let observed_releases = |guard: &TunerServiceRuntime| {
            guard
                .frontend_worker_cleanup_diagnostics()
                .unwrap()
                .records()
                .iter()
                .skip(count_before)
                .flat_map(|record| {
                    record.report().outcomes().iter().filter_map(move |step| {
                        if let FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                            target,
                            operation_generation,
                            result,
                        } = step
                        {
                            Some((
                                record.kind(),
                                *target,
                                *operation_generation,
                                result.clone(),
                            ))
                        } else {
                            None
                        }
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut expected_releases = Vec::new();
        let close_generation = operation_generation + 1;
        let worker_kind = worker.as_ref().map(|(kind, _, _)| *kind);
        let close = move |shared: SharedRuntime| {
            close_frontend_workers_and_live_data(
                shared,
                frontend_id,
                FrontendWorkerCancelReason::FrontendClosing,
            )
        };
        let result = match worker {
            Some((kind, resume, cancelled)) if worker_first => {
                // 実worker終端を先に完了させ、同じ世代での解放だけを検査してからcloseする。
                resume.send(()).unwrap();
                assert!(!cancelled.recv_timeout(Duration::from_secs(2)).unwrap());
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let mut guard = runtime.lock().unwrap();
                    if !guard
                        .frontend_txn()
                        .is_frontend_worker_running_for_generation(
                            frontend_id,
                            kind,
                            operation_generation,
                        )
                    {
                        expected_releases.push((
                            FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease,
                            target,
                            operation_generation,
                            expected_release.clone(),
                        ));
                        assert_eq!(observed_releases(&guard), expected_releases);
                        assert_eq!(
                            guard
                                .query()
                                .frontend_runtime_generation(frontend_id)
                                .unwrap(),
                            operation_generation
                        );
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            (!public_voltage).then_some(lnb_id)
                        );
                        break;
                    }
                    drop(guard);
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                close(runtime.clone())
            }
            Some((_, resume, cancelled)) => {
                // closeの世代fenceと停止要求を同じ状態ロックで確認してからworkerを進める。
                let shared = runtime.clone();
                let close_thread = std::thread::spawn(move || close(shared));
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let guard = runtime.lock().unwrap();
                    if guard
                        .query()
                        .frontend_runtime_generation(frontend_id)
                        .unwrap()
                        == close_generation
                    {
                        assert!(observed_releases(&guard).is_empty());
                        break;
                    }
                    drop(guard);
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                resume.send(()).unwrap();
                assert!(cancelled.recv_timeout(Duration::from_secs(2)).unwrap());
                close_thread.join().unwrap()
            }
            None => {
                assert!(!worker_first);
                close(runtime.clone())
            }
        };
        let guard = runtime.lock().unwrap();
        assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
        let record = guard.frontend_worker_cleanup_diagnostics().unwrap();
        let close = record.records().last().unwrap();
        assert_eq!(
            close.kind(),
            FrontendWorkerCleanupDiagnosticKind::FrontendClose
        );
        assert_eq!(close.target(), target);
        assert_eq!(close.public_error(), result.as_ref().err());
        assert_eq!(
            guard
                .query()
                .frontend_runtime_generation(frontend_id)
                .unwrap(),
            close_generation
        );
        let close_releases = !worker_first || !public_voltage;
        if close_releases {
            expected_releases.push((
                FrontendWorkerCleanupDiagnosticKind::FrontendClose,
                target,
                close_generation,
                expected_release,
            ));
        }
        assert_eq!(observed_releases(&guard), expected_releases);
        let steps = close.report().outcomes();
        assert_eq!(steps.len(), 4 + usize::from(close_releases), "{steps:?}");
        // worker回収と明示closeは異なる世代・工程として別々に確認する。
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            let expected_generation = if worker_kind == Some(kind) {
                FrontendWorkerCleanupWorkerGeneration::Known(operation_generation)
            } else {
                FrontendWorkerCleanupWorkerGeneration::NotAvailable
            };
            assert_eq!(steps.iter().filter(|step| matches!(
                step,
                FrontendWorkerCleanupStepOutcome::StopWorker {
                    worker_kind, worker_generation, result: Ok(()), target: step_target
                } if *worker_kind == kind && *worker_generation == expected_generation && *step_target == target
            )).count(), 1, "{steps:?}");
        }
        assert!(steps.iter().any(|step| matches!(
            step,
            FrontendWorkerCleanupStepOutcome::RecordScanCancelled { result: Ok(()), .. }
        )));
        assert!(steps.iter().any(|step| matches!(
            step,
            FrontendWorkerCleanupStepOutcome::CloseLiveDataAndUnbind { result: Ok(()), .. }
        )));
        assert_eq!(close.report().first_error(), result.clone().err());
        let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
        if public_voltage {
            // 公開需要を保つ論理解放は機器OFF不要なので後始末は正常に完了する。
            assert_eq!(result, Ok(()));
            assert_eq!(lnb.state(), LnbRuntimeState::Open);
            assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
            assert_eq!(
                guard.registry().lnb_committed_rail_voltage(lnb_id),
                Some(LnbVoltage::Voltage15V)
            );
        } else {
            // 代用nodeは物理OFFを拒否する。worker回収の失敗をこれと取り違えない。
            let failure = LnbFailureRecord {
                lnb_id: lnb_id.0,
                kind: LnbFailureKind::BackendApplyFailed,
                step: LnbFailureStep::ApplyBackend,
            };
            assert_eq!(
                result,
                Err(crate::boot::lnb_txn::map_lnb_failure(failure.clone()))
            );
            assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
            assert_eq!(lnb.last_failure(), Some(&failure));
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
            assert!(guard.startup_diagnostic_snapshot().records().iter().any(|entry| {
                matches!(entry, crate::StartupDiagnosticRecord::LnbBackendFailure { record }
                    if record.lnb_id == lnb_id.0 && record.class == crate::LnbBackendFailureClass::Indeterminate
                    && matches!(record.error, HalError::IoctlFailed { errno: 25, .. }))
            }));
        }
    }

    fn px4_fixed_15v_pair_for_test(
        shared_rail: bool,
        public_voltage: bool,
    ) -> (
        TunerServiceRuntime,
        crate::RuntimeObjectEntry,
        crate::RuntimeObjectEntry,
        FrontendTuneRequest,
    ) {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};

        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let mut service = power_profile_pair_runtime_on_device(
            LnbRegistryProfile::Px4Device15VOnly,
            "/dev/null",
            "/dev/zero",
            shared_rail,
        );
        let object = open_frontend_with_fixed_15v_for_test(
            &mut service,
            frontend_id,
            lnb_id,
            public_voltage.then_some(lnb_id),
        );
        let peer = crate::tests::open_lnb(&mut service, 10002);
        let request = fixed_power_isdbs_request(Some(0x4010));
        (service, object, peer, request)
    }

    #[test]
    fn power_preparation_rechecks_shared_rail_before_scan_or_locked_tune() {
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRuntimeId, AFTER_LNB_PHYSICAL_IO};
        use maleicacid_tuner_hal2_lnb::LnbVoltage;

        for (shared, public_voltage) in [(true, false), (false, false), (false, true)] {
            for (kind, worker_first) in [
                (FrontendWorkerKind::Scan, false),
                (FrontendWorkerKind::Scan, true),
                (FrontendWorkerKind::Tune, false),
            ] {
                if shared && worker_first {
                    continue;
                }
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let (mut service, object, peer, request) =
                    px4_fixed_15v_pair_for_test(shared, public_voltage);
                let (release_tx, release_rx) = mpsc::channel();
                let (cancelled_tx, cancelled_rx) = mpsc::channel();
                let old_generation = if kind == FrontendWorkerKind::Tune {
                    let generation = crate::tests::commit_tune_for_test(
                        &mut service,
                        frontend_id.0,
                        request.clone(),
                    );
                    let mut txn = service.frontend_txn();
                    txn.record_frontend_signal_state(
                        frontend_id,
                        generation,
                        FrontendSignalState::Locked,
                    )
                    .unwrap();
                    txn.record_frontend_tune_lock_qualified(frontend_id, generation)
                        .unwrap();
                    crate::tests::start_frontend_worker_fixture(
                        &mut service,
                        frontend_id.0,
                        kind,
                        generation,
                        move |ctx| {
                            release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            cancelled_tx.send(ctx.cancel_pending()).unwrap();
                            Ok(())
                        },
                    )
                    .unwrap();
                    assert_eq!(
                        service
                            .frontend_txn()
                            .stable_locked_tune_reentry_generation(frontend_id, &request)
                            .unwrap(),
                        Some(generation)
                    );
                    generation
                } else {
                    if !shared {
                        START_WORKER_TEST_BARRIER.with(|barrier| {
                            *barrier.borrow_mut() = Some((release_rx, cancelled_tx));
                        });
                    }
                    0
                };
                let runtime = Arc::new(Mutex::new(service));
                let failure_runtime = runtime.clone();
                // 物理gate解放直後、開始側が最終状態lockを取る前に別端子の実ioctlを失敗させる。
                AFTER_LNB_PHYSICAL_IO.with(|hook| {
                    *hook.borrow_mut() = Some(Box::new(move || {
                        fail_peer_voltage_for_test(&failure_runtime, &peer);
                        assert_eq!(
                            failure_runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .lnb_committed_rail_voltage(lnb_id),
                            if shared {
                                None
                            } else {
                                Some(LnbVoltage::Voltage15V)
                            }
                        );
                    }));
                });
                let (notify_tx, notify_rx) = mpsc::channel();
                let result = match kind {
                    FrontendWorkerKind::Tune => begin_frontend_tune(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        request,
                        Arc::new(move |_, generation, notification| {
                            assert_eq!(notification, FrontendTuneNotification::Locked);
                            notify_tx.send(generation).unwrap();
                            Ok(())
                        }),
                    ),
                    FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        request,
                        Arc::new(move |_, generation, _| {
                            notify_tx.send(generation).unwrap();
                            Ok(())
                        }),
                    ),
                };
                {
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard
                            .query()
                            .frontend_runtime_generation(frontend_id)
                            .unwrap(),
                        old_generation + u64::from(!shared && kind == FrontendWorkerKind::Scan)
                    );
                    assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
                }
                if shared {
                    assert!(
                        matches!(result, Err(ObjectMethodUseCaseBuildError::Runtime(ref error))
                        if matches!(error.primary_error(), HalError::InvalidState { .. })),
                        "{result:?}"
                    );
                    assert!(notify_rx.try_recv().is_err());
                } else {
                    assert!(result.is_ok(), "{result:?}");
                    if kind == FrontendWorkerKind::Tune {
                        assert_eq!(notify_rx.try_recv().unwrap(), old_generation);
                        assert!(notify_rx.try_recv().is_err());
                    }
                }
                // 未確認の実波結果ではなく、開始受付結果・世代・通知を検証した。
                let worker = (kind == FrontendWorkerKind::Tune || !shared).then_some((
                    kind,
                    release_tx,
                    cancelled_rx,
                ));
                assert_fixed_power_fixture_close(
                    runtime,
                    frontend_id,
                    lnb_id,
                    public_voltage,
                    worker,
                    worker_first,
                );
            }
        }
    }

    #[test]
    fn power_replacement_rechecks_shared_rail_after_fence_and_old_worker_reap() {
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::LnbRuntimeId;
        use maleicacid_tuner_hal2_lnb::LnbVoltage;

        for (shared, public_voltage) in [(true, false), (false, false), (false, true)] {
            for (kind, worker_first) in [
                (FrontendWorkerKind::Tune, false),
                (FrontendWorkerKind::Scan, false),
                (FrontendWorkerKind::Tune, true),
                (FrontendWorkerKind::Scan, true),
            ] {
                if shared && worker_first {
                    continue;
                }
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let (mut service, object, peer, mut request) =
                    px4_fixed_15v_pair_for_test(shared, public_voltage);
                let old_generation = crate::tests::commit_tune_for_test(
                    &mut service,
                    frontend_id.0,
                    request.clone(),
                );
                request.frequency = 1_087_840_000;
                let (cancel_tx, cancel_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                crate::tests::start_frontend_worker_fixture(
                    &mut service,
                    frontend_id.0,
                    FrontendWorkerKind::Tune,
                    old_generation,
                    move |ctx| {
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while !ctx.cancel_pending() {
                            assert!(Instant::now() < deadline);
                            std::thread::yield_now();
                        }
                        cancel_tx.send(()).unwrap();
                        release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        Ok(())
                    },
                )
                .unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let begin_runtime = runtime.clone();
                let (notify_tx, notify_rx) = mpsc::channel();
                let (worker_resume_tx, worker_resume_rx) = mpsc::channel();
                let (worker_cancelled_tx, worker_cancelled_rx) = mpsc::channel();
                let begin = std::thread::spawn(move || {
                    if !shared {
                        // 独立レールでは開始が受理されても、新workerの実機失敗が
                        // 先に給電を解放しないよう開始時点の証跡まで待機させる。
                        START_WORKER_TEST_BARRIER.with(|barrier| {
                            *barrier.borrow_mut() = Some((worker_resume_rx, worker_cancelled_tx));
                        });
                    }
                    match kind {
                        FrontendWorkerKind::Tune => begin_frontend_tune(
                            &begin_runtime,
                            object.object_id(),
                            object.generation(),
                            request,
                            Arc::new(move |_, _, notification| {
                                notify_tx
                                    .send(notification == FrontendTuneNotification::Locked)
                                    .unwrap();
                                Ok(())
                            }),
                        ),
                        FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                            &begin_runtime,
                            object.object_id(),
                            object.generation(),
                            request,
                            Arc::new(move |_, _, notification| {
                                notify_tx
                                    .send(notification == FrontendScanNotification::Locked)
                                    .unwrap();
                                Ok(())
                            }),
                        ),
                    }
                });
                cancel_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                {
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard
                            .query()
                            .frontend_runtime_generation(frontend_id)
                            .unwrap(),
                        old_generation + 1
                    );
                    assert!(guard.registry().fixed_power_begin_pending(frontend_id));
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(lnb_id),
                        Some(LnbVoltage::Voltage15V)
                    );
                }
                fail_peer_voltage_for_test(&runtime, &peer);
                release_tx.send(()).unwrap();
                let result = begin.join().unwrap();
                let mut guard = runtime.lock().unwrap();
                assert_eq!(
                    guard
                        .query()
                        .frontend_runtime_generation(frontend_id)
                        .unwrap(),
                    old_generation + 1
                );
                assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
                if shared {
                    assert!(
                        matches!(result, Err(ObjectMethodUseCaseBuildError::Runtime(ref error))
                        if matches!(error.primary_error(), HalError::InvalidState { .. })),
                        "{result:?}"
                    );
                    assert!(!guard
                        .frontend_txn()
                        .is_frontend_worker_running_for_generation(
                            frontend_id,
                            kind,
                            old_generation + 1
                        ));
                    assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
                    assert!(notify_rx.try_recv().is_err());
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
                } else {
                    assert!(result.is_ok(), "{result:?}");
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(lnb_id),
                        Some(LnbVoltage::Voltage15V)
                    );
                }
                drop(guard);
                let worker = (!shared).then_some((kind, worker_resume_tx, worker_cancelled_rx));
                assert_fixed_power_fixture_close(
                    runtime,
                    frontend_id,
                    lnb_id,
                    public_voltage,
                    worker,
                    worker_first,
                );
            }
        }
    }

    #[test]
    fn locked_scan_continuation_does_not_require_confirmed_rail() {
        use crate::registry::LnbRuntimeId;
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let (mut service, object, peer, request) = px4_fixed_15v_pair_for_test(true, false);
        let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
            &mut service,
            frontend_id.0,
            &request,
        );
        service
            .frontend_txn()
            .mark_frontend_scan_session_locked_reported(frontend_id, generation)
            .unwrap();
        let runtime = Arc::new(Mutex::new(service));
        fail_peer_voltage_for_test(&runtime, &peer);
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .lnb_committed_rail_voltage(lnb_id),
            None
        );
        let (notify_tx, notify_rx) = mpsc::channel();
        begin_auto_scan_for_test(
            &runtime,
            object.object_id(),
            object.generation(),
            request,
            Arc::new(move |_, generation, notification| {
                notify_tx.send((generation, notification)).unwrap();
                Ok(())
            }),
        )
        .unwrap();
        assert_eq!(
            notify_rx.try_recv().unwrap(),
            (generation + 1, FrontendScanNotification::End)
        );
        assert!(notify_rx.try_recv().is_err());
        let mut guard = runtime.lock().unwrap();
        assert_eq!(
            guard
                .query()
                .frontend_runtime_generation(frontend_id)
                .unwrap(),
            generation + 1
        );
        assert!(!guard
            .frontend_txn()
            .is_frontend_worker_running_for_generation(
                frontend_id,
                FrontendWorkerKind::Scan,
                generation + 1,
            ));
        assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
        assert_eq!(
            guard.registry().frontend_fixed_power_lnb(frontend_id),
            Some(lnb_id)
        );
        assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb_id), None);
    }

    #[test]
    fn normal_scan_end_fixed_power_failure_is_not_an_operation_failure() {
        #[cfg(feature = "test-px4-session")]
        use crate::lnb_ops::wp_r11_lnb_apply_tests::retain_reader_after_session_close;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::{
            frontend_power_profile_runtime, power_profile_pair_runtime_on_device,
        };
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for (public_voltage, unavailable, peer_reader) in [
                (false, false, false),
                (false, true, false),
                (true, false, false),
                #[cfg(feature = "test-px4-session")]
                (false, false, true),
            ] {
                if peer_reader && profile != LnbRegistryProfile::Px4Device15VOnly {
                    continue;
                }
                for (notification_failed, operation_failed) in
                    [(false, false), (true, false), (false, true)]
                {
                    for locked in [false, true] {
                        let frontend_id = FrontendRuntimeId(1);
                        let lnb_id = LnbRuntimeId(10001);
                        let (mut service, _adapter) = if peer_reader {
                            (
                                power_profile_pair_runtime_on_device(
                                    profile,
                                    "/dev/null",
                                    "/dev/zero",
                                    true,
                                ),
                                None,
                            )
                        } else {
                            frontend_power_profile_runtime(profile, false, unavailable)
                        };
                        let _object = open_frontend_with_fixed_15v_for_test(
                            &mut service,
                            frontend_id,
                            lnb_id,
                            public_voltage.then_some(lnb_id),
                        );
                        #[cfg(feature = "test-px4-session")]
                        let _reader =
                            peer_reader.then(|| retain_reader_after_session_close(&service, 2));
                        let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                            &mut service,
                            frontend_id.0,
                            &fixed_power_isdbs_request(Some(0x4010)),
                        );
                        let runtime = Arc::new(Mutex::new(service));
                        let worker_runtime = runtime.clone();
                        let terminal_runtime = runtime.clone();
                        let (notified_tx, notified_rx) = mpsc::channel();
                        let (done_tx, done_rx) = mpsc::channel();
                        let operation_error =
                            HalError::Unsupported("injected scan operation failure");
                        let worker_error = operation_error.clone();
                        // 実機選局/STOPのみfixtureで代替し、最終候補の確定、通知、実worker終端、
                        // 給電I/O・回収票・診断は製品入口を通す。
                        crate::tests::start_frontend_worker_terminal_fixture(
                            &mut runtime.lock().unwrap(),
                            frontend_id.0,
                            FrontendWorkerKind::Scan,
                            generation,
                            move |ctx| {
                                let notifier: FrontendScanNotifier =
                                    Arc::new(move |id, gen, event| {
                                        assert_eq!(id, frontend_id.0);
                                        assert_eq!(gen, generation);
                                        notified_tx.send(event).unwrap();
                                        if notification_failed {
                                            Err(HalError::Unsupported("injected callback failure"))
                                        } else {
                                            Ok(())
                                        }
                                    });
                                let result = if locked {
                                    commit_and_deliver_frontend_scan_lock(
                                        &worker_runtime,
                                        &notifier,
                                        ctx.frontend_id(),
                                        ctx.generation(),
                                        None,
                                    )
                                } else {
                                    assert!(worker_runtime
                                        .lock()
                                        .unwrap()
                                        .frontend_txn()
                                        .advance_frontend_scan_session_after_candidate(
                                            ctx.frontend_id(),
                                            ctx.generation()
                                        )
                                        .unwrap()
                                        .is_none());
                                    deliver_committed_scan_notification(
                                        &worker_runtime,
                                        &notifier,
                                        ctx.frontend_id(),
                                        ctx.generation(),
                                        FrontendScanNotification::End,
                                    )
                                };
                                frontend_worker_execution_result(
                                    result.and_then(|()| {
                                        if operation_failed {
                                            Err(worker_error)
                                        } else {
                                            Ok(())
                                        }
                                    }),
                                    Some(Ok(())),
                                )
                            },
                            move |terminal| {
                                finish_frontend_worker_execution(&terminal_runtime, terminal);
                                let completion = terminal.completion();
                                done_tx
                                    .send((
                                        completion.result.clone(),
                                        completion.cleanup_result.clone(),
                                    ))
                                    .unwrap();
                            },
                        )
                        .unwrap();
                        assert_eq!(
                            notified_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                            if locked {
                                FrontendScanNotification::Locked
                            } else {
                                FrontendScanNotification::End
                            }
                        );
                        let (result, cleanup) =
                            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        assert_eq!(cleanup, Ok(()));
                        assert_eq!(result.is_err(), !public_voltage || operation_failed);
                        let off_error = if public_voltage {
                            None
                        } else {
                            let error = result.as_ref().unwrap_err();
                            Some(if operation_failed {
                                error.cleanup_error().unwrap()
                            } else {
                                error
                            })
                        };
                        if operation_failed {
                            assert_eq!(
                                result.as_ref().unwrap_err().primary_error(),
                                &operation_error
                            );
                        }
                        // 実workerの完了結果を回収し、終端の再受付で重複しないことを確認する。
                        let deadline = Instant::now() + Duration::from_secs(2);
                        loop {
                            if !runtime
                                .lock()
                                .unwrap()
                                .frontend_txn()
                                .is_frontend_worker_running_for_generation(
                                    frontend_id,
                                    FrontendWorkerKind::Scan,
                                    generation,
                                )
                            {
                                break;
                            }
                            assert!(Instant::now() < deadline);
                            std::thread::yield_now();
                        }
                        let ticket = runtime
                            .lock()
                            .unwrap()
                            .frontend_txn()
                            .request_worker_stop_for_join(
                                frontend_id,
                                FrontendWorkerKind::Scan,
                                FrontendWorkerCancelReason::FrontendClosing,
                            );
                        let outcome = ticket.complete();
                        assert!(matches!(&outcome, FrontendWorkerStopOutcome::Completed {
                            result: reaped, cleanup_result: Ok(()), ..
                        } if reaped == &result));
                        accept_frontend_worker_terminal_outcomes(
                            &runtime,
                            &[(FrontendWorkerKind::Scan, outcome)],
                        )
                        .unwrap();
                        let guard = runtime.lock().unwrap();
                        assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
                        assert_eq!(
                            guard
                                .query()
                                .frontend_runtime_snapshot(frontend_id.0)
                                .unwrap()
                                .state,
                            FrontendRuntimeState::Idle
                        );
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            (!public_voltage).then_some(lnb_id)
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            if public_voltage || peer_reader || unavailable {
                                LnbRuntimeState::Open
                            } else {
                                LnbRuntimeState::Quarantined
                            }
                        );
                        let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                        let records = diagnostics.records();
                        let fixed_errors = records.iter().flat_map(|record| {
                            record.report().outcomes().iter().filter_map(move |step| {
                                if let FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                    target, operation_generation, result,
                                } = step {
                                    assert_eq!(record.kind(), FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease);
                                    assert_eq!(target.frontend_id(), frontend_id);
                                    assert_eq!(*operation_generation, generation);
                                    result.as_ref().err()
                                } else { None }
                            })
                        }).collect::<Vec<_>>();
                        assert_eq!(fixed_errors, off_error.into_iter().collect::<Vec<_>>());
                        assert_eq!(
                            records
                                .iter()
                                .filter(|record| record.kind()
                                    == FrontendWorkerCleanupDiagnosticKind::WorkerTerminal)
                                .count(),
                            usize::from(operation_failed)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn locked_scan_continuation_releases_fixed_power_after_normal_reap_without_retry() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRuntimeState, LnbVoltage};

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for (shared, public_id, prior_off_rejected) in [
                (false, Some(LnbRuntimeId(10001)), false),
                (true, Some(LnbRuntimeId(10001)), false),
                (true, Some(LnbRuntimeId(10002)), false),
                (false, None, false),
                (false, Some(LnbRuntimeId(10001)), true),
            ] {
                for (old_worker_completed, cleanup_failed) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let frontend_id = FrontendRuntimeId(1);
                    let lnb_id = LnbRuntimeId(10001);
                    // open失敗で明示拒否を再現し、物理結果が不明の隔離とは区別する。
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, shared, prior_off_rejected);
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        public_id.filter(|_| !prior_off_rejected),
                    );
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let runtime = Arc::new(Mutex::new(service));
                    if prior_off_rejected {
                        // 以前の物理scanの正常終端でOFFを一度試行し、明示拒否を記録する。
                        let prior_generation = {
                            let mut guard = runtime.lock().unwrap();
                            let generation =
                                crate::tests::commit_single_candidate_auto_scan_for_test(
                                    &mut guard,
                                    frontend_id.0,
                                    &request,
                                );
                            guard
                                .frontend_txn()
                                .mark_frontend_scan_session_locked_reported(frontend_id, generation)
                                .unwrap();
                            generation
                        };
                        assert!(matches!(
                            FrontendTuneScanTxn::accept_worker_terminal(
                                &runtime,
                                FrontendWorkerTerminalEvent::new(
                                    frontend_id,
                                    prior_generation,
                                    FrontendWorkerKind::Scan,
                                    WorkerTerminalResult::Normal(()),
                                    true,
                                ),
                            )
                            .unwrap(),
                            FrontendWorkerTerminalEventAcceptance::AcceptedFixedPowerFailure(_),
                        ));
                        let mut guard = runtime.lock().unwrap();
                        let proof = guard
                            .registry()
                            .fixed_power_release_evidence(frontend_id)
                            .unwrap();
                        assert_eq!(proof.generation, prior_generation);
                        assert!(proof.attempted);
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        // 次の独立scanでは公開需要も存在する。新scanのLOCKED/回収までは旧証跡を残す。
                        let registry = guard.registry_mut_for_test();
                        let prepared = registry
                            .prepare_public_lnb_voltage_apply(lnb_id, fixed_15v_state_for_test())
                            .unwrap();
                        registry
                            .finish_lnb_state_apply(
                                lnb_id,
                                prepared,
                                LnbBackendApplyOutcome::Applied,
                            )
                            .unwrap();
                    }
                    let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut runtime.lock().unwrap(),
                        frontend_id.0,
                        &request,
                    );
                    let off_failures = |guard: &TunerServiceRuntime| {
                        guard.startup_diagnostic_snapshot().records().iter().filter(|entry| {
                            matches!(entry, crate::StartupDiagnosticRecord::LnbBackendFailure { record } if record.lnb_id == lnb_id.0)
                        }).count()
                    };
                    let worker_runtime = runtime.clone();
                    let (done_tx, done_rx) = mpsc::channel();
                    let (locked_tx, locked_rx) = mpsc::channel();
                    let terminal_runtime = runtime.clone();
                    crate::tests::start_frontend_worker_terminal_fixture(
                        &mut runtime.lock().unwrap(),
                        frontend_id.0,
                        FrontendWorkerKind::Scan,
                        generation,
                        move |ctx| {
                            let notifier: FrontendScanNotifier = Arc::new(move |_, _, event| {
                                assert_eq!(event, FrontendScanNotification::Locked);
                                locked_tx.send(()).unwrap();
                                Ok(())
                            });
                            commit_and_deliver_frontend_scan_lock(
                                &worker_runtime,
                                &notifier,
                                frontend_id,
                                ctx.generation(),
                                None,
                            )
                            .unwrap();
                            if !old_worker_completed {
                                let deadline = Instant::now() + Duration::from_secs(2);
                                while !ctx.cancel_pending() {
                                    assert!(Instant::now() < deadline);
                                    std::thread::yield_now();
                                }
                            }
                            frontend_worker_execution_result(
                                Ok(()),
                                Some(if cleanup_failed {
                                    Err(HalError::Unsupported("injected scan cleanup failure"))
                                } else {
                                    Ok(())
                                }),
                            )
                        },
                        move |terminal| {
                            finish_frontend_worker_execution(&terminal_runtime, terminal);
                            let completion = terminal.completion();
                            done_tx
                                .send((
                                    completion.result.clone(),
                                    completion.cleanup_result.clone(),
                                ))
                                .unwrap();
                        },
                    )
                    .unwrap();
                    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    if old_worker_completed {
                        // /dev/nullでは物理OFFが失敗するが、回収自体の成功とは分離される。
                        let (result, cleanup) =
                            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        assert_eq!(result.is_err(), !cleanup_failed && public_id.is_none());
                        assert_eq!(cleanup.is_err(), cleanup_failed);
                    }
                    let (notified, notifications) = mpsc::channel();
                    let begin = begin_auto_scan_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        request,
                        Arc::new(move |_, _, event| {
                            notified.send(event).unwrap();
                            Ok(())
                        }),
                    );
                    if !old_worker_completed {
                        let (result, cleanup) =
                            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        assert_eq!(result, Ok(()));
                        assert_eq!(cleanup.is_err(), cleanup_failed);
                    }
                    if cleanup_failed {
                        assert!(begin.is_err());
                        assert!(notifications.try_iter().next().is_none());
                        let guard = runtime.lock().unwrap();
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        assert_eq!(off_failures(&guard), usize::from(prior_off_rejected));
                        continue;
                    }
                    begin.unwrap();
                    assert_eq!(
                        notifications.try_iter().collect::<Vec<_>>(),
                        vec![FrontendScanNotification::End]
                    );
                    {
                        let mut guard = runtime.lock().unwrap();
                        let snapshot = guard
                            .query()
                            .frontend_runtime_snapshot(frontend_id.0)
                            .unwrap();
                        assert_eq!(snapshot.generation, generation + 1);
                        assert_eq!(
                            snapshot.scan_session.unwrap().phase(),
                            FrontendScanPhase::Completed
                        );
                        assert!(!guard.has_frontend_cleanup_obligations(frontend_id, None));
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            public_id.is_none().then_some(lnb_id),
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            if public_id.is_none() {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Open
                            },
                        );
                        assert_eq!(
                            off_failures(&guard),
                            usize::from(prior_off_rejected) + usize::from(public_id.is_none())
                        );
                        if let Some(public_id) = public_id {
                            assert!(guard.registry().rail_has_public_voltage_demand(public_id));
                            assert_eq!(
                                guard
                                    .registry()
                                    .lnb_runtime(public_id)
                                    .unwrap()
                                    .public_voltage_demand(),
                                Some(LnbVoltage::Voltage15V)
                            );
                            assert_eq!(
                                guard.registry().lnb_committed_rail_voltage(public_id),
                                Some(LnbVoltage::Voltage15V)
                            );
                            crate::tests::apply_public_voltage_for_test(
                                &mut guard,
                                public_id.0,
                                LnbVoltageRequest::None,
                            );
                            continue;
                        }
                        let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                        let release_generations = diagnostics
                            .records()
                            .iter()
                            .flat_map(|record| {
                                record
                                    .report()
                                    .outcomes()
                                    .iter()
                                    .filter_map(|step| match step {
                                        FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                            operation_generation,
                                            result: Err(_),
                                            ..
                                        } => Some(*operation_generation),
                                        _ => None,
                                    })
                            })
                            .collect::<Vec<_>>();
                        // 物理worker自身の終端と、後続の継続ENDのどちらが解放を試みても一度だけ。
                        assert_eq!(
                            release_generations,
                            vec![generation + u64::from(!old_worker_completed)]
                        );
                    }
                    // 正常回収後のOFF失敗ではleaseを保持し、明示停止だけが再試行できる。
                    stop_operation_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        FrontendWorkerKind::Scan,
                    )
                    .unwrap();
                    let guard = runtime.lock().unwrap();
                    assert_eq!(off_failures(&guard), 2);
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let last = diagnostics.records().last().unwrap();
                    assert_eq!(
                        last.kind(),
                        FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                    );
                    assert!(last.public_error().is_some());
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        LnbRuntimeState::Quarantined
                    );
                }
            }
        }
    }

    #[test]
    fn fresh_fixed_power_begin_waits_for_scan_continuation_reap_before_acquisition() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId, AFTER_LNB_PHYSICAL_IO};
        use maleicacid_tuner_hal2_lnb::LnbVoltage;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for competing in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                // 回収待機timeout、期限内の回収成功、既に回収済みの対照。
                for (pending, timeout) in [(true, true), (true, false), (false, false)] {
                    let frontend_id = FrontendRuntimeId(1);
                    let lnb_id = LnbRuntimeId(10001);
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, false, false);
                    service.set_worker_reaper_deadline_for_test(if timeout { 300 } else { 5_000 });
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        Some(lnb_id),
                    );
                    let object_id = object.object_id();
                    let object_generation = object.generation();
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let old_generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        frontend_id.0,
                        &request,
                    );
                    let runtime = Arc::new(Mutex::new(service));
                    let worker_runtime = runtime.clone();
                    let (finish_tx, finish_rx) = mpsc::channel();
                    let (finished_tx, finished_rx) = mpsc::channel();
                    let (return_tx, return_rx) = mpsc::channel();
                    let terminal_runtime = runtime.clone();
                    crate::tests::start_frontend_worker_terminal_fixture(
                        &mut runtime.lock().unwrap(),
                        frontend_id.0,
                        FrontendWorkerKind::Scan,
                        old_generation,
                        move |ctx| {
                            finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let notifier: FrontendScanNotifier = Arc::new(|_, _, _| Ok(()));
                            commit_and_deliver_frontend_scan_lock(
                                &worker_runtime,
                                &notifier,
                                frontend_id,
                                ctx.generation(),
                                None,
                            )
                            .unwrap();
                            frontend_worker_execution_result(Ok(()), Some(Ok(())))
                        },
                        move |terminal| {
                            finish_frontend_worker_execution(&terminal_runtime, terminal);
                            let completion = terminal.completion();
                            finished_tx.send(completion.cleanup_result.clone()).unwrap();
                            // 終端受理とlease解放は完了したがworkerのreturnはまだ。
                            return_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                        },
                    )
                    .unwrap();
                    let (begin_ready_tx, begin_ready_rx) = mpsc::channel();
                    let (begin_go_tx, begin_go_rx) = mpsc::channel();
                    let (acquire_tx, acquire_rx) = mpsc::channel();
                    let (acquired_tx, acquired_rx) = mpsc::channel();
                    let (acquired_go_tx, acquired_go_rx) = mpsc::channel();
                    let competing_runtime = runtime.clone();
                    let mut competing_request = request.clone();
                    competing_request.frequency = 1_087_840_000;
                    let new_begin = std::thread::spawn(move || {
                        if competing == FrontendWorkerKind::Scan && pending {
                            // Scanは最初の回収確認を済ませた後、固定給電準備の前で停止。
                            SCAN_BEFORE_POWER_PREPARATION.with(|barrier| {
                                *barrier.borrow_mut() = Some((begin_ready_tx, begin_go_rx));
                            });
                        } else {
                            begin_ready_tx.send(()).unwrap();
                            begin_go_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let observed_runtime = competing_runtime.clone();
                        AFTER_LNB_PHYSICAL_IO.with(|hook| {
                            *hook.borrow_mut() = Some(Box::new(move || {
                                acquire_tx
                                    .send(
                                        observed_runtime
                                            .lock()
                                            .unwrap()
                                            .registry()
                                            .frontend_fixed_power_lnb(frontend_id),
                                    )
                                    .unwrap();
                                if !timeout {
                                    let acquired_barrier = move || {
                                        acquired_tx.send(()).unwrap();
                                        acquired_go_rx
                                            .recv_timeout(Duration::from_secs(2))
                                            .unwrap();
                                    };
                                    if pending {
                                        // 回収待機後に新leaseの取得が完了した点で停止する。
                                        AFTER_LNB_PHYSICAL_IO.with(|next| {
                                            *next.borrow_mut() = Some(Box::new(acquired_barrier));
                                        });
                                    } else {
                                        acquired_barrier();
                                    }
                                }
                            }));
                        });
                        match competing {
                            FrontendWorkerKind::Tune => begin_frontend_tune(
                                &competing_runtime,
                                object_id,
                                object_generation,
                                competing_request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                            FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                &competing_runtime,
                                object_id,
                                object_generation,
                                competing_request,
                                Arc::new(|_, _, _| Ok(())),
                            ),
                        }
                    });
                    begin_ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    finish_tx.send(()).unwrap();
                    assert_eq!(
                        finished_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                        Ok(())
                    );
                    assert_eq!(
                        runtime
                            .lock()
                            .unwrap()
                            .registry()
                            .frontend_fixed_power_lnb(frontend_id),
                        None
                    );
                    if !pending {
                        return_tx.send(()).unwrap();
                    }
                    let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                    let continuation_runtime = runtime.clone();
                    let (continuation_notification_tx, continuation_notification_rx) =
                        mpsc::channel();
                    let (wait_ready_tx, wait_ready_rx) = mpsc::channel();
                    let (wait_go_tx, wait_go_rx) = mpsc::channel();
                    let continuation = std::thread::spawn(move || {
                        if timeout {
                            // 置換予約とfence確定後、deadline開始前に競合要求を進める。
                            FRONTEND_BEFORE_REAPER_WAIT.with(|barrier| {
                                *barrier.borrow_mut() = Some((wait_ready_tx, wait_go_rx));
                            });
                        }
                        begin_auto_scan_for_test(
                            &continuation_runtime,
                            object_id,
                            object_generation,
                            request,
                            Arc::new(move |_, _, event| {
                                continuation_notification_tx.send(event).unwrap();
                                Ok(())
                            }),
                        )
                    });
                    let continuation = if pending {
                        if timeout {
                            wait_ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let deadline = Instant::now() + Duration::from_secs(2);
                        loop {
                            let guard = runtime.lock().unwrap();
                            if reaper.has_pending_frontend(frontend_id).unwrap() {
                                assert_eq!(
                                    guard
                                        .query()
                                        .frontend_runtime_snapshot(frontend_id.0)
                                        .unwrap()
                                        .generation,
                                    old_generation + 1
                                );
                                break;
                            }
                            assert!(Instant::now() < deadline);
                            drop(guard);
                            std::thread::yield_now();
                        }
                        Some(continuation)
                    } else {
                        continuation.join().unwrap().unwrap();
                        None
                    };
                    begin_go_tx.send(()).unwrap();
                    let first_lease = acquire_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    if timeout {
                        assert!(matches!(
                            new_begin.join().unwrap(),
                            Err(ObjectMethodUseCaseBuildError::Runtime(
                                HalError::CleanupFailed {
                                    resource: "ワーカー回収の受付待機",
                                    ..
                                }
                            ))
                        ));
                        return_tx.send(()).unwrap();
                        wait_go_tx.send(()).unwrap();
                        continuation.unwrap().join().unwrap().unwrap();
                        reaper
                            .wait_until_frontend_released(
                                frontend_id,
                                std::time::Instant::now() + Duration::from_secs(2),
                            )
                            .unwrap();
                        assert_eq!(
                            continuation_notification_rx.try_iter().collect::<Vec<_>>(),
                            vec![FrontendScanNotification::End]
                        );
                        let mut guard = runtime.lock().unwrap();
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            None,
                            "profile={profile:?} competing={competing:?}"
                        );
                        assert_eq!(first_lease, None);
                        assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(lnb_id),
                            Some(LnbVoltage::Voltage15V)
                        );
                        crate::tests::apply_public_voltage_for_test(
                            &mut guard,
                            lnb_id.0,
                            maleicacid_tuner_hal2_domain_request::LnbVoltageRequest::None,
                        );
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(lnb_id),
                            Some(LnbVoltage::None)
                        );
                    } else {
                        if let Some(continuation) = continuation {
                            return_tx.send(()).unwrap();
                            continuation.join().unwrap().unwrap();
                        }
                        acquired_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        {
                            let guard = runtime.lock().unwrap();
                            assert_eq!(
                                first_lease,
                                (!pending).then_some(lnb_id),
                                "profile={profile:?} competing={competing:?}"
                            );
                            assert_eq!(
                                guard.registry().frontend_fixed_power_lnb(frontend_id),
                                Some(lnb_id)
                            );
                            assert_eq!(
                                guard
                                    .query()
                                    .frontend_runtime_snapshot(frontend_id.0)
                                    .unwrap()
                                    .generation,
                                old_generation + 1
                            );
                        }
                        acquired_go_tx.send(()).unwrap();
                        new_begin.join().unwrap().unwrap();
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .query()
                                .frontend_runtime_snapshot(frontend_id.0)
                                .unwrap()
                                .generation,
                            old_generation + 2
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn scan_continuation_racing_fixed_power_preparation_releases_only_its_lease() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for shared in [false, true] {
                for (before_prepare, public_voltage, newer_operation) in [
                    (true, true, None),
                    (false, true, None),
                    (false, false, None),
                    (true, false, None),
                    (false, true, Some((FrontendWorkerKind::Scan, false))),
                    (false, true, Some((FrontendWorkerKind::Scan, true))),
                    (false, false, Some((FrontendWorkerKind::Scan, false))),
                    (false, false, Some((FrontendWorkerKind::Scan, true))),
                    (false, true, Some((FrontendWorkerKind::Tune, false))),
                    (false, true, Some((FrontendWorkerKind::Tune, true))),
                    (false, false, Some((FrontendWorkerKind::Tune, false))),
                    (false, false, Some((FrontendWorkerKind::Tune, true))),
                ] {
                    let frontend_id = FrontendRuntimeId(1);
                    let lnb_id = LnbRuntimeId(10001);
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, shared, false);
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        public_voltage.then_some(lnb_id),
                    );
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let old_generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        frontend_id.0,
                        &request,
                    );
                    let runtime = Arc::new(Mutex::new(service));
                    let worker_runtime = runtime.clone();
                    let (lock_tx, lock_rx) = mpsc::channel();
                    let (done_tx, done_rx) = mpsc::channel();
                    let terminal_runtime = runtime.clone();
                    crate::tests::start_frontend_worker_terminal_fixture(
                        &mut runtime.lock().unwrap(),
                        frontend_id.0,
                        FrontendWorkerKind::Scan,
                        old_generation,
                        move |ctx| {
                            lock_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let notifier: FrontendScanNotifier = Arc::new(|_, _, event| {
                                assert_eq!(event, FrontendScanNotification::Locked);
                                Ok(())
                            });
                            commit_and_deliver_frontend_scan_lock(
                                &worker_runtime,
                                &notifier,
                                frontend_id,
                                ctx.generation(),
                                None,
                            )
                            .unwrap();
                            frontend_worker_execution_result(Ok(()), Some(Ok(())))
                        },
                        move |terminal| {
                            finish_frontend_worker_execution(&terminal_runtime, terminal);
                            let completion = terminal.completion();
                            done_tx
                                .send((
                                    completion.result.clone(),
                                    completion.cleanup_result.clone(),
                                ))
                                .unwrap();
                        },
                    )
                    .unwrap();
                    let object_id = object.object_id();
                    let object_generation = object.generation();
                    let (ready_tx, ready_rx) = mpsc::channel();
                    let (proceed_tx, proceed_rx) = mpsc::channel();
                    let (notified, notifications) = mpsc::channel();
                    let begin_runtime = runtime.clone();
                    let callback_runtime = runtime.clone();
                    let begin = std::thread::spawn(move || {
                        if before_prepare {
                            SCAN_BEFORE_POWER_PREPARATION.with(|barrier| {
                                *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                            });
                        } else {
                            SCAN_AFTER_POWER_PREPARATION.with(|barrier| {
                                *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                            });
                        }
                        let next_request = request.clone();
                        begin_auto_scan_for_test(
                            &begin_runtime,
                            object_id,
                            object_generation,
                            request,
                            Arc::new(move |_, generation, event| {
                                notified.send(event).unwrap();
                                if let Some((kind, ends)) = newer_operation {
                                    // END callbackから、次要求が同じ固定leaseを予約し、
                                    // 新世代を確定した後に旧準備の精算を行う場合。
                                    let preparation = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                    &callback_runtime, object_id, object_generation, None,
                                ).unwrap();
                                    let mut guard = callback_runtime.lock().unwrap();
                                    let mut txn = guard.frontend_txn();
                                    let next_generation = txn
                                        .prepare_frontend_worker_replacement_generation(frontend_id)
                                        .unwrap();
                                    assert_eq!(next_generation, generation + 1);
                                    txn.fence_frontend_worker_replacement_generation(
                                        frontend_id,
                                        next_generation,
                                    )
                                    .unwrap();
                                    match kind {
                                        FrontendWorkerKind::Scan => txn
                                            .commit_frontend_scan_after_fence(
                                                frontend_id,
                                                next_generation,
                                                (FrontendScanMode::Auto, next_request.clone()),
                                                vec![next_request.clone()],
                                            ),
                                        FrontendWorkerKind::Tune => txn
                                            .commit_frontend_tune_after_fence(
                                                frontend_id,
                                                next_generation,
                                                next_request.clone(),
                                            ),
                                    }
                                    .unwrap();
                                    drop(guard);
                                    FrontendTuneScanTxn::finish_fixed_power_after_begin(
                                        preparation,
                                        Ok(()),
                                        None,
                                    )
                                    .unwrap();
                                    if ends {
                                        if kind == FrontendWorkerKind::Scan {
                                            callback_runtime
                                                .lock()
                                                .unwrap()
                                                .frontend_txn()
                                                .mark_frontend_scan_session_locked_reported(
                                                    frontend_id,
                                                    next_generation,
                                                )
                                                .unwrap();
                                        }
                                        // 後続要求自身の正常回収も旧準備中は保留される。
                                        assert_eq!(
                                            FrontendTuneScanTxn::accept_worker_terminal(
                                                &callback_runtime,
                                                FrontendWorkerTerminalEvent::new(
                                                    frontend_id,
                                                    next_generation,
                                                    kind,
                                                    WorkerTerminalResult::Normal(()),
                                                    true,
                                                ),
                                            )
                                            .unwrap(),
                                            FrontendWorkerTerminalEventAcceptance::Accepted,
                                        );
                                    }
                                }
                                Ok(())
                            }),
                        )
                    });
                    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    lock_tx.send(()).unwrap();
                    let (result, cleanup) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert_eq!(cleanup, Ok(()));
                    assert_eq!(result.is_ok(), public_voltage || !before_prepare);
                    // 旧workerのLOCKED+終端受理・給電解放（又は保留）を同期点で完了させる。
                    proceed_tx.send(()).unwrap();
                    begin.join().unwrap().unwrap();
                    assert_eq!(
                        notifications.try_iter().collect::<Vec<_>>(),
                        vec![FrontendScanNotification::End],
                    );
                    let mut guard = runtime.lock().unwrap();
                    let snapshot = guard
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap();
                    assert_eq!(
                        snapshot.generation,
                        old_generation + 1 + u64::from(newer_operation.is_some())
                    );
                    match newer_operation {
                        Some((FrontendWorkerKind::Tune, ends)) => {
                            assert!(snapshot.scan_session.is_none());
                            assert_eq!(
                                snapshot.state,
                                if ends {
                                    FrontendRuntimeState::Idle
                                } else {
                                    FrontendRuntimeState::Tuning {
                                        generation: snapshot.generation,
                                    }
                                }
                            );
                        }
                        _ => assert_eq!(
                            snapshot.scan_session.unwrap().phase(),
                            match newer_operation {
                                Some((_, false)) => FrontendScanPhase::Running,
                                Some((_, true)) => FrontendScanPhase::LockedReported,
                                None => FrontendScanPhase::Completed,
                            }
                        ),
                    }
                    let newer_active = newer_operation.is_some_and(|(_, ends)| !ends);
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        (!public_voltage || newer_active).then_some(lnb_id),
                        "profile={profile:?} shared={shared} before_prepare={before_prepare} public_voltage={public_voltage} newer_operation={newer_operation:?}",
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        if public_voltage || newer_active {
                            LnbRuntimeState::Open
                        } else {
                            LnbRuntimeState::Quarantined
                        },
                    );
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let deferred_failures = diagnostics
                        .records()
                        .iter()
                        .flat_map(|record| {
                            record.report().outcomes().iter().filter_map(move |step| {
                                if let FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                    operation_generation,
                                    result,
                                    ..
                                } = step
                                {
                                    assert_eq!(record.kind(), FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease);
                                    assert_eq!(frontend_cleanup_diagnostic_is_error(record), result.is_err());
                                    assert_eq!(record.public_error(), None);
                                    result.is_err().then_some(*operation_generation)
                                } else {
                                    None
                                }
                            })
                        })
                        .collect::<Vec<_>>();
                    if !public_voltage && !newer_active {
                        assert_eq!(
                            deferred_failures,
                            vec![if before_prepare {
                                old_generation
                            } else {
                                old_generation + 1 + u64::from(newer_operation.is_some())
                            }]
                        );
                    } else {
                        assert!(deferred_failures.is_empty());
                    }
                    if public_voltage && !newer_active {
                        // 公開電圧だけが残るので、後続の0Vの準備と確定も成功する。
                        crate::tests::apply_public_voltage_for_test(
                            &mut guard,
                            lnb_id.0,
                            LnbVoltageRequest::None,
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn fixed_power_release_follows_locked_scan_before_begin_settlement() {
        verify_fixed_power_release_follows_locked_scan(false, false, None, None);
    }

    #[test]
    fn fixed_power_release_follows_locked_scan_after_begin_settlement() {
        verify_fixed_power_release_follows_locked_scan(true, false, None, None);
    }

    #[test]
    fn fixed_power_release_follows_nested_locked_scan() {
        verify_fixed_power_release_follows_locked_scan(false, true, None, None);
    }

    #[derive(Clone, Copy, Debug)]
    enum FixedPowerContinuationOrder {
        BeforeSettlement,
        AfterSettlement,
        NoContinuation,
    }

    #[test]
    fn rejected_fixed_power_off_is_not_retried_by_unrelated_busy_rollback() {
        for order in [
            FixedPowerContinuationOrder::NoContinuation,
            FixedPowerContinuationOrder::AfterSettlement,
            FixedPowerContinuationOrder::BeforeSettlement,
        ] {
            verify_fixed_power_release_follows_locked_scan(false, false, Some(order), None);
        }
    }

    #[test]
    fn newly_acquired_fixed_power_is_rolled_back_by_busy_begin_across_scan_continuation() {
        for order in [
            FixedPowerContinuationOrder::BeforeSettlement,
            FixedPowerContinuationOrder::AfterSettlement,
            FixedPowerContinuationOrder::NoContinuation,
        ] {
            verify_fixed_power_release_follows_locked_scan(
                matches!(order, FixedPowerContinuationOrder::AfterSettlement),
                false,
                None,
                Some(order),
            );
        }
    }

    fn reserve_full_reaper_for_test(
        runtime: &SharedRuntime,
        frontend_id: FrontendRuntimeId,
    ) -> (
        FrontendWorkerReaperHandle,
        FrontendWorkerReplacementReservation,
    ) {
        let reaper = FrontendWorkerReaperHandle::start(
            Arc::downgrade(runtime),
            1,
            Duration::from_millis(20),
            runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink(),
        )
        .unwrap();
        runtime
            .lock()
            .unwrap()
            .install_frontend_worker_reaper_handle(reaper.clone());
        let full = reaper
            .reserve_replacement(
                FrontendRuntimeId(frontend_id.0 + 10),
                FrontendWorkerKind::Tune,
                1,
            )
            .unwrap();
        (reaper, full)
    }

    fn reacquire_fixed_15v_after_public_off_for_test(
        service: &mut TunerServiceRuntime,
        frontend_id: FrontendRuntimeId,
        lnb_id: crate::registry::LnbRuntimeId,
    ) {
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;

        crate::tests::apply_public_voltage_for_test(service, lnb_id.0, LnbVoltageRequest::None);
        crate::tests::acquire_probe_fixed_15v(service, frontend_id, lnb_id);
    }

    #[test]
    fn accepted_tune_scan_begin_is_independent_of_terminal_power_release_order() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for public_voltage in [false, true] {
                for terminal_first in [false, true] {
                    let frontend_id = FrontendRuntimeId(1);
                    let lnb_id = LnbRuntimeId(10001);
                    let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        public_voltage.then_some(lnb_id),
                    );
                    let runtime = Arc::new(Mutex::new(service));
                    let prepared = FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        None,
                    )
                    .unwrap();
                    let generation = {
                        let mut guard = runtime.lock().unwrap();
                        let request = fixed_power_isdbs_request(None);
                        match kind {
                            FrontendWorkerKind::Tune => crate::tests::commit_tune_for_test(
                                &mut guard,
                                frontend_id.0,
                                request,
                            ),
                            FrontendWorkerKind::Scan => {
                                crate::tests::commit_single_candidate_auto_scan_for_test(
                                    &mut guard,
                                    frontend_id.0,
                                    &request,
                                )
                            }
                        }
                    };
                    let (finish_tx, finish_rx) = mpsc::channel();
                    let (completed_tx, completed_rx) = mpsc::channel();
                    let worker_runtime = runtime.clone();
                    let terminal_runtime = runtime.clone();
                    crate::tests::start_frontend_worker_terminal_fixture(
                        &mut runtime.lock().unwrap(),
                        frontend_id.0,
                        kind,
                        generation,
                        move |_| {
                            finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            if kind == FrontendWorkerKind::Scan {
                                let notifier: FrontendScanNotifier = Arc::new(|_, _, event| {
                                    assert_eq!(event, FrontendScanNotification::Locked);
                                    Ok(())
                                });
                                commit_and_deliver_frontend_scan_lock(
                                    &worker_runtime,
                                    &notifier,
                                    frontend_id,
                                    generation,
                                    None,
                                )
                                .unwrap();
                            }
                            frontend_worker_execution_result(Ok(()), Some(Ok(())))
                        },
                        move |terminal| {
                            finish_frontend_worker_execution(&terminal_runtime, terminal);
                            completed_tx
                                .send(terminal.completion().cleanup_result.clone())
                                .unwrap();
                        },
                    )
                    .unwrap();
                    let releases = |guard: &TunerServiceRuntime| {
                        guard
                            .frontend_worker_cleanup_diagnostics()
                            .unwrap()
                            .records()
                            .iter()
                            .flat_map(|record| record.report().outcomes())
                            .filter_map(|step| match step {
                                FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                    target,
                                    operation_generation,
                                    result,
                                } => {
                                    assert_eq!(target.frontend_id(), frontend_id);
                                    Some((*operation_generation, result.clone()))
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    };
                    let release_worker = || {
                        finish_tx.send(()).unwrap();
                        completed_rx
                            .recv_timeout(Duration::from_secs(2))
                            .unwrap()
                            .unwrap();
                    };
                    if terminal_first {
                        release_worker();
                        let guard = runtime.lock().unwrap();
                        assert!(guard.registry().fixed_power_begin_pending(frontend_id));
                        assert!(releases(&guard).is_empty());
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                    }
                    // 実際の開始受付後の予約精算を通す。終端の順序は受付結果を変えてはならない。
                    let result =
                        FrontendTuneScanTxn::finish_fixed_power_after_begin(prepared, Ok(()), None);
                    if !terminal_first {
                        assert!(releases(&runtime.lock().unwrap()).is_empty());
                        release_worker();
                    }
                    assert_eq!(
                        result,
                        Ok(()),
                        "{kind:?} public={public_voltage} terminal_first={terminal_first}"
                    );
                    let guard = runtime.lock().unwrap();
                    let actual = releases(&guard);
                    assert_eq!(actual.len(), 1);
                    assert_eq!(actual[0].0, generation);
                    assert_eq!(actual[0].1.is_ok(), public_voltage);
                    assert!(!guard.registry().fixed_power_begin_pending(frontend_id));
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        (!public_voltage).then_some(lnb_id)
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        if public_voltage {
                            LnbRuntimeState::Open
                        } else {
                            LnbRuntimeState::Quarantined
                        }
                    );
                    if !public_voltage {
                        let evidence = guard
                            .registry()
                            .fixed_power_release_evidence(frontend_id)
                            .unwrap();
                        assert_eq!(evidence.generation, generation);
                        assert!(evidence.attempted);
                    }
                }
            }
        }
    }

    #[test]
    fn busy_fixed_power_begin_distinguishes_old_worker_cleanup_from_lease_lifetime() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let request = fixed_power_isdbs_request(Some(0x4010));
        let off_attempts = |guard: &TunerServiceRuntime| {
            guard.startup_diagnostic_snapshot().records().iter().filter(|entry| {
                matches!(entry, crate::StartupDiagnosticRecord::LnbBackendFailure { record } if record.lnb_id == lnb_id.0)
            }).count()
        };
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for old_kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                for new_kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                    for public_voltage in [false, true] {
                        // None: 未受理、Some(false): 回収失敗、Some(true): 正常回収済み。
                        for old_cleanup in [None, Some(false), Some(true)] {
                            let (mut service, _adapter) =
                                frontend_power_profile_runtime(profile, false, false);
                            // 正常な旧lease解放は公開15Vを使い、実機I/Oを要しない。
                            let object = open_frontend_with_fixed_15v_for_test(
                                &mut service,
                                frontend_id,
                                lnb_id,
                                (public_voltage || old_cleanup == Some(true)).then_some(lnb_id),
                            );
                            let generation = {
                                let mut txn = service.frontend_txn();
                                let generation = txn
                                    .prepare_frontend_worker_replacement_generation(frontend_id)
                                    .unwrap();
                                txn.fence_frontend_worker_replacement_generation(
                                    frontend_id,
                                    generation,
                                )
                                .unwrap();
                                match old_kind {
                                    FrontendWorkerKind::Tune => {
                                        txn.commit_frontend_tune_after_fence(
                                            frontend_id,
                                            generation,
                                            request.clone(),
                                        )
                                        .unwrap();
                                        if old_cleanup != Some(true) {
                                            // NO_SIGNAL後はIdleでも、終端未受理・回収失敗なら回収義務を保持する。
                                            txn.mark_frontend_tune_no_signal(
                                                frontend_id,
                                                generation,
                                            )
                                            .unwrap();
                                        }
                                    }
                                    FrontendWorkerKind::Scan => {
                                        txn.commit_frontend_scan_after_fence(
                                            frontend_id,
                                            generation,
                                            (FrontendScanMode::Auto, request.clone()),
                                            vec![request.clone()],
                                        )
                                        .unwrap();
                                        txn.mark_frontend_scan_session_locked_reported(
                                            frontend_id,
                                            generation,
                                        )
                                        .unwrap();
                                    }
                                }
                                generation
                            };
                            let runtime = Arc::new(Mutex::new(service));
                            let (complete_tx, complete_rx) = mpsc::channel();
                            let (done_tx, done_rx) = mpsc::channel();
                            let (return_tx, return_rx) = mpsc::channel();
                            let terminal_runtime = runtime.clone();
                            crate::tests::start_frontend_worker_terminal_fixture(
                                &mut runtime.lock().unwrap(),
                                frontend_id.0,
                                old_kind,
                                generation,
                                move |_| {
                                    complete_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                    let cleanup = if old_cleanup == Some(false) {
                                        Err(HalError::Unsupported("injected cleanup failure"))
                                    } else {
                                        Ok(())
                                    };
                                    frontend_worker_execution_result(Ok(()), Some(cleanup))
                                },
                                move |terminal| {
                                    finish_frontend_worker_execution(&terminal_runtime, terminal);
                                    let completion = terminal.completion();
                                    done_tx.send(completion.cleanup_result.clone()).unwrap();
                                    // 実終端受付後のworker復帰を保留し、解放判定が完了通知の競合に依存しないことを検査する。
                                    return_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                },
                            )
                            .unwrap();
                            if let Some(success) = old_cleanup {
                                complete_tx.send(()).unwrap();
                                assert_eq!(
                                    done_rx
                                        .recv_timeout(Duration::from_secs(2))
                                        .unwrap()
                                        .is_ok(),
                                    success
                                );
                            }
                            if old_cleanup == Some(true) {
                                let mut guard = runtime.lock().unwrap();
                                assert_eq!(
                                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                                    None
                                );
                                if !public_voltage {
                                    // 旧leaseを解放後、新要求の物理15V適用成功を注入する。
                                    reacquire_fixed_15v_after_public_off_for_test(
                                        &mut guard,
                                        frontend_id,
                                        lnb_id,
                                    );
                                }
                            }
                            let (reaper, full) =
                                reserve_full_reaper_for_test(&runtime, frontend_id);
                            let mut busy_request = request.clone();
                            busy_request.frequency = 1_087_840_000;
                            let result = match new_kind {
                                FrontendWorkerKind::Tune => begin_frontend_tune(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    busy_request,
                                    Arc::new(|_, _, _| panic!("unexpected tune notification")),
                                ),
                                FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    busy_request,
                                    Arc::new(|_, _, _| panic!("unexpected scan notification")),
                                ),
                            };
                            reaper.release_replacement_reservation(full).unwrap();
                            let Err(ObjectMethodUseCaseBuildError::Runtime(error)) = result else {
                                panic!("expected full reaper Busy, got {result:?}");
                            };
                            assert!(
                                matches!(error.primary_error(), HalError::Busy { .. }),
                                "{error:?}"
                            );
                            let recovery = old_cleanup == Some(true) && !public_voltage;
                            assert_eq!(error.cleanup_error().is_some(), recovery);
                            {
                                let mut guard = runtime.lock().unwrap();
                                assert_eq!(
                                    guard
                                        .query()
                                        .frontend_runtime_generation(frontend_id)
                                        .unwrap(),
                                    generation
                                );
                                assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id),
                                    (old_cleanup != Some(true) || !public_voltage).then_some(lnb_id),
                                    "profile={profile:?} old={old_kind:?} new={new_kind:?} public={public_voltage} cleanup={old_cleanup:?}");
                                assert_eq!(off_attempts(&guard), usize::from(recovery));
                                assert_eq!(
                                    guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                                    if recovery {
                                        LnbRuntimeState::Quarantined
                                    } else {
                                        LnbRuntimeState::Open
                                    }
                                );
                                if old_cleanup == Some(true) && public_voltage {
                                    // 公開要求そのものの解除を妨げる新leaseがない。
                                    crate::tests::apply_public_voltage_for_test(
                                        &mut guard,
                                        lnb_id.0,
                                        LnbVoltageRequest::None,
                                    );
                                }
                            }
                            if old_cleanup.is_none() {
                                complete_tx.send(()).unwrap();
                                assert!(done_rx
                                    .recv_timeout(Duration::from_secs(2))
                                    .unwrap()
                                    .is_ok());
                            }
                            return_tx.send(()).unwrap();
                        }
                    }
                }
            }
        }
    }

    fn verify_fixed_power_release_follows_locked_scan(
        already_settled: bool,
        nested: bool,
        prior_rejected: Option<FixedPowerContinuationOrder>,
        new_lease: Option<FixedPowerContinuationOrder>,
    ) {
        use crate::frontend_ops::FIXED_POWER_AFTER_BEGIN_SETTLEMENT;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::object_method_use_case::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError};
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::{LnbBackendFailureClass, StartupDiagnosticRecord};
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, LnbVoltageRequest};
        use maleicacid_tuner_hal2_lnb::{LnbRuntimeState, LnbVoltage};

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for shared in [false, true] {
                for (public_voltage, prior_kind, prior_busy) in [
                    (false, FrontendWorkerKind::Tune, false),
                    (false, FrontendWorkerKind::Scan, false),
                    (false, FrontendWorkerKind::Tune, true),
                    (false, FrontendWorkerKind::Scan, true),
                    (true, FrontendWorkerKind::Tune, false),
                    (true, FrontendWorkerKind::Scan, false),
                    (true, FrontendWorkerKind::Tune, true),
                    (true, FrontendWorkerKind::Scan, true),
                ] {
                    if prior_rejected.is_some() && (!prior_busy || public_voltage) {
                        continue;
                    }
                    if new_lease.is_some() && (!prior_busy || shared) {
                        continue;
                    }
                    let frontend_id = FrontendRuntimeId(1);
                    let lnb_id = LnbRuntimeId(10001);
                    // 存在しないデバイスのopen失敗は明示拒否であり、15Vの確定済み状態を維持する。
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, shared, prior_rejected.is_some());
                    let object = open_frontend_with_fixed_15v_for_test(
                        &mut service,
                        frontend_id,
                        lnb_id,
                        (public_voltage || new_lease.is_some()).then_some(lnb_id),
                    );
                    let request = fixed_power_isdbs_request(Some(0x4010));
                    let runtime = Arc::new(Mutex::new(service));
                    let object_id = object.object_id();
                    let object_generation = object.generation();
                    let complete_operation =
                        move |runtime: &SharedRuntime,
                              request: &FrontendTuneRequest,
                              kind: FrontendWorkerKind,
                              expect_rejected: bool| {
                            let generation = {
                                let mut guard = runtime.lock().unwrap();
                                let mut txn = guard.frontend_txn();
                                let generation = txn
                                    .prepare_frontend_worker_replacement_generation(frontend_id)
                                    .unwrap();
                                txn.fence_frontend_worker_replacement_generation(
                                    frontend_id,
                                    generation,
                                )
                                .unwrap();
                                match kind {
                                    FrontendWorkerKind::Tune => txn
                                        .commit_frontend_tune_after_fence(
                                            frontend_id,
                                            generation,
                                            request.clone(),
                                        )
                                        .unwrap(),
                                    FrontendWorkerKind::Scan => {
                                        txn.commit_frontend_scan_after_fence(
                                            frontend_id,
                                            generation,
                                            (FrontendScanMode::Auto, request.clone()),
                                            vec![request.clone()],
                                        )
                                        .unwrap();
                                        txn.mark_frontend_scan_session_locked_reported(
                                            frontend_id,
                                            generation,
                                        )
                                        .unwrap();
                                    }
                                }
                                generation
                            };
                            let acceptance = FrontendTuneScanTxn::accept_worker_terminal(
                                runtime,
                                FrontendWorkerTerminalEvent::new(
                                    frontend_id,
                                    generation,
                                    kind,
                                    WorkerTerminalResult::Normal(()),
                                    true,
                                ),
                            )
                            .unwrap();
                            if expect_rejected {
                                assert!(matches!(acceptance, FrontendWorkerTerminalEventAcceptance::AcceptedFixedPowerFailure(_)));
                            } else {
                                assert_eq!(
                                    acceptance,
                                    FrontendWorkerTerminalEventAcceptance::Accepted
                                );
                            }
                            generation
                        };
                    let off_attempts = |guard: &TunerServiceRuntime| {
                        guard
                            .startup_diagnostic_snapshot()
                            .records()
                            .iter()
                            .filter(|entry| match entry {
                                StartupDiagnosticRecord::LnbBackendFailure { record } => {
                                    if prior_rejected.is_some() {
                                        assert_eq!(record.class, LnbBackendFailureClass::Rejected);
                                        assert!(matches!(
                                            record.error,
                                            HalError::OpenFailed { .. }
                                        ));
                                    }
                                    record.lnb_id == lnb_id.0
                                }
                                _ => false,
                            })
                            .count()
                    };
                    let prior_generation = prior_rejected.map(|_| {
                        let generation =
                            complete_operation(&runtime, &request, FrontendWorkerKind::Scan, true);
                        let guard = runtime.lock().unwrap();
                        assert_eq!(off_attempts(&guard), 1);
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        generation
                    });
                    let prior_generation = if new_lease.is_some() {
                        // 公開15Vを維持した状態で旧scanの正常終端がleaseのみを解放する。
                        let generation =
                            complete_operation(&runtime, &request, FrontendWorkerKind::Scan, false);
                        let mut guard = runtime.lock().unwrap();
                        assert_eq!(off_attempts(&guard), 0);
                        assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                        if !public_voltage {
                            // Host fixtureでは実デバイスのON/OFF成功を注入する。新leaseの
                            // Busy精算・継続と実際のOFF試行は本番入口で確認する。
                            reacquire_fixed_15v_after_public_off_for_test(
                                &mut guard,
                                frontend_id,
                                lnb_id,
                            );
                        }
                        Some(generation)
                    } else {
                        prior_generation
                    };
                    let mut preparation = None;
                    let prior_result = if prior_busy {
                        // 本番と同じ開始処理に置換予約を拒否させ、開始票の精算だけ遅らせる。
                        let (reaper, full) = reserve_full_reaper_for_test(&runtime, frontend_id);
                        let mut busy_request = request.clone();
                        if prior_rejected.is_some() || new_lease.is_some() {
                            busy_request.frequency = 1_087_840_000;
                        }
                        let result = ObjectMethodUseCase::execute_shared_after_live(
                            &runtime,
                            object_id,
                            object_generation,
                            AidlObjectKind::Frontend,
                            || {
                                Ok::<_, HalError>((
                                    match prior_kind {
                                        FrontendWorkerKind::Tune => {
                                            AidlMethodCall::FrontendTune(busy_request.clone())
                                        }
                                        FrontendWorkerKind::Scan => {
                                            AidlMethodCall::FrontendScan(busy_request.clone())
                                        }
                                    },
                                    busy_request.clone(),
                                ))
                            },
                            |shared, token, req| match prior_kind {
                                FrontendWorkerKind::Tune => {
                                    preparation = Some(FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                &shared, object_id, object_generation, None,
                            )?);
                                    start_frontend_backend_tune_worker(
                                        shared,
                                        object_id,
                                        object_generation,
                                        req,
                                        Arc::new(|_, _, _| panic!("unexpected tune notification")),
                                        token,
                                    )
                                }
                                FrontendWorkerKind::Scan => {
                                    let candidates = {
                                        let guard = shared.lock().unwrap();
                                        let entry = guard.query().frontend_entry_for_aidl_object(
                                            object_id,
                                            object_generation,
                                        )?;
                                        guard.scan_candidates_for_frontend_entry(
                                            entry,
                                            &req,
                                            FrontendScanMode::Auto,
                                        )?
                                    };
                                    start_frontend_backend_scan_session_worker_impl(
                                        shared,
                                        object_id,
                                        object_generation,
                                        (FrontendScanMode::Auto, req),
                                        candidates,
                                        Arc::new(|_, _, _| panic!("unexpected scan notification")),
                                        token,
                                        &mut preparation,
                                    )
                                }
                            },
                        );
                        reaper.release_replacement_reservation(full).unwrap();
                        let Err(ObjectMethodUseCaseBuildError::Runtime(
                            error @ HalError::Busy { .. },
                        )) = result
                        else {
                            panic!("expected full reaper Busy, got {result:?}");
                        };
                        Err(error)
                    } else {
                        // /dev/nullでは物理探索を実行できないため、正常な開始・終端を本番txnで注入する。
                        // それ以降は実際の開始票と解放入口を使用する。
                        preparation = Some(
                            FrontendTuneScanTxn::ensure_frontend_fixed_power_for_object(
                                &runtime,
                                object_id,
                                object_generation,
                                None,
                            )
                            .unwrap(),
                        );
                        let mut prior_request = request.clone();
                        prior_request.frequency = 1_087_840_000;
                        complete_operation(&runtime, &prior_request, prior_kind, false);
                        Ok(())
                    };
                    let preparation = preparation.unwrap();
                    assert!(matches!(
                        &preparation,
                        FrontendFixedPowerPreparation::Reserved(_)
                    ));
                    if new_lease.is_some() {
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                    }
                    let generation = prior_generation.unwrap_or_else(|| {
                        complete_operation(&runtime, &request, FrontendWorkerKind::Scan, false)
                    });
                    let (ready_tx, ready_rx) = mpsc::channel();
                    let (proceed_tx, proceed_rx) = mpsc::channel();
                    let expected_prior_result = prior_result.clone();
                    let finish = std::thread::spawn(move || {
                        if already_settled {
                            FIXED_POWER_AFTER_BEGIN_SETTLEMENT.with(|barrier| {
                                *barrier.borrow_mut() = Some((ready_tx, proceed_rx));
                            });
                        } else {
                            ready_tx.send(()).unwrap();
                            proceed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        FrontendTuneScanTxn::finish_fixed_power_after_begin(
                            preparation,
                            prior_result,
                            None,
                        )
                    });
                    // 開始票の精算前、または精算後かつ物理解放前のどちらかで停止する。
                    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let (notified, notifications) = mpsc::channel();
                    let nested_runtime = runtime.clone();
                    let nested_request = request.clone();
                    let continue_scan = || {
                        begin_auto_scan_for_test(
                            &runtime,
                            object_id,
                            object_generation,
                            request,
                            Arc::new(move |_, _, event| {
                                notified.send(event).unwrap();
                                if nested {
                                    // 外側のEND受付中に後続scan自身が正常回収され、その継続ENDへ進む。
                                    assert_eq!(
                                        complete_operation(
                                            &nested_runtime,
                                            &nested_request,
                                            FrontendWorkerKind::Scan,
                                            false,
                                        ),
                                        generation + 2
                                    );
                                    let nested_notified = notified.clone();
                                    begin_auto_scan_for_test(
                                        &nested_runtime,
                                        object_id,
                                        object_generation,
                                        nested_request.clone(),
                                        Arc::new(move |_, _, event| {
                                            nested_notified.send(event).unwrap();
                                            Ok(())
                                        }),
                                    )
                                    .unwrap();
                                }
                                Ok(())
                            }),
                        )
                        .unwrap()
                    };
                    let continuation_before_settlement =
                        !matches!(new_lease, Some(FixedPowerContinuationOrder::NoContinuation))
                            && !matches!(
                                prior_rejected,
                                Some(
                                    FixedPowerContinuationOrder::AfterSettlement
                                        | FixedPowerContinuationOrder::NoContinuation
                                )
                            );
                    let result = if continuation_before_settlement {
                        continue_scan();
                        assert_eq!(
                            off_attempts(&runtime.lock().unwrap()),
                            usize::from(
                                prior_rejected.is_some() || (already_settled && !public_voltage)
                            )
                        );
                        proceed_tx.send(()).unwrap();
                        finish.join().unwrap()
                    } else {
                        proceed_tx.send(()).unwrap();
                        let result = finish.join().unwrap();
                        assert_eq!(
                            off_attempts(&runtime.lock().unwrap()),
                            usize::from(!public_voltage)
                        );
                        if matches!(
                            prior_rejected,
                            Some(FixedPowerContinuationOrder::AfterSettlement)
                        ) {
                            continue_scan();
                        }
                        result
                    };
                    let continued = !matches!(
                        prior_rejected.or(new_lease),
                        Some(FixedPowerContinuationOrder::NoContinuation)
                    );
                    assert_eq!(
                        notifications.try_iter().collect::<Vec<_>>(),
                        vec![
                            FrontendScanNotification::End;
                            if !continued {
                                0
                            } else if nested {
                                2
                            } else {
                                1
                            }
                        ]
                    );
                    let mut guard = runtime.lock().unwrap();
                    assert_eq!(
                        off_attempts(&guard), usize::from(!public_voltage),
                        "profile={profile:?} shared={shared} public_voltage={public_voltage} already_settled={already_settled} nested={nested} prior_kind={prior_kind:?} prior_busy={prior_busy}"
                    );
                    if new_lease.is_some() && !public_voltage && !continued {
                        let error = result.unwrap_err();
                        assert_eq!(
                            error.primary_error(),
                            expected_prior_result.as_ref().unwrap_err()
                        );
                        assert!(error.cleanup_error().is_some());
                    } else {
                        assert_eq!(result, expected_prior_result,
                    "profile={profile:?} shared={shared} public_voltage={public_voltage} already_settled={already_settled} nested={nested} prior_kind={prior_kind:?} prior_busy={prior_busy}");
                    }

                    let snapshot = guard
                        .query()
                        .frontend_runtime_snapshot(frontend_id.0)
                        .unwrap();
                    let expected_generation = generation
                        + if !continued {
                            0
                        } else if nested {
                            3
                        } else {
                            1
                        };
                    assert_eq!(snapshot.generation, expected_generation);
                    assert_eq!(
                        snapshot.scan_session.unwrap().phase(),
                        if continued {
                            FrontendScanPhase::Completed
                        } else {
                            FrontendScanPhase::LockedReported
                        }
                    );
                    assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id),
                        (!public_voltage).then_some(lnb_id),
                        "profile={profile:?} shared={shared} public_voltage={public_voltage} already_settled={already_settled} nested={nested}");
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                        if public_voltage || prior_rejected.is_some() {
                            LnbRuntimeState::Open
                        } else {
                            LnbRuntimeState::Quarantined
                        }
                    );
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let mut deferred_failures = Vec::new();
                    for record in diagnostics.records() {
                        for step in record.report().outcomes() {
                            if let FrontendWorkerCleanupStepOutcome::ReleaseFixedPower {
                                operation_generation,
                                result,
                                ..
                            } = step
                            {
                                assert_eq!(
                                    record.kind(),
                                    FrontendWorkerCleanupDiagnosticKind::DeferredFixedPowerRelease
                                );
                                assert_eq!(
                                    frontend_cleanup_diagnostic_is_error(record),
                                    result.is_err()
                                );
                                assert_eq!(record.public_error(), None);
                                if result.is_err() {
                                    deferred_failures.push(*operation_generation);
                                }
                            }
                        }
                    }
                    assert_eq!(
                        deferred_failures,
                        if prior_rejected.is_some() {
                            vec![prior_generation.unwrap()]
                        } else if public_voltage {
                            vec![]
                        } else {
                            vec![expected_generation]
                        }
                    );
                    if public_voltage {
                        assert!(guard.registry().rail_has_public_voltage_demand(lnb_id));
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(lnb_id),
                            Some(LnbVoltage::Voltage15V)
                        );
                        crate::tests::apply_public_voltage_for_test(
                            &mut guard,
                            lnb_id.0,
                            LnbVoltageRequest::None,
                        );
                    } else {
                        drop(guard);
                        // 暗黙再試行は行わないが、明示stopによる既存の回復義務は残す。
                        stop_operation_for_test(
                            &runtime,
                            object_id,
                            object_generation,
                            FrontendWorkerKind::Scan,
                        )
                        .unwrap();
                        let guard = runtime.lock().unwrap();
                        assert_eq!(off_attempts(&guard), 2);
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend_id),
                            Some(lnb_id)
                        );
                        let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                        let last = diagnostics.records().last().unwrap();
                        assert_eq!(
                            last.kind(),
                            FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                        );
                        assert!(last.public_error().is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_locked_scan_does_not_continue_the_old_session() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use crate::object_method_use_case::ObjectMethodUseCaseBuildError;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;

        use maleicacid_tuner_hal2_lnb::LnbVoltage;

        for (stopped, voltage) in [
            (false, None),
            (true, None),
            (false, Some(LnbVoltageRequest::Voltage15V)),
            (false, Some(LnbVoltageRequest::Voltage11V)),
            (true, Some(LnbVoltageRequest::Voltage11V)),
        ] {
            let profile = if voltage.is_some() {
                LnbRegistryProfile::EarthPt1FixedLnb
            } else {
                LnbRegistryProfile::NoPower
            };
            let (mut service, _adapter) = frontend_power_profile_runtime(profile, false, false);
            let object = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1))
                .map(|(entry, _)| entry)
                .unwrap();
            let request = fixed_power_isdbs_request(voltage.map(|_| 0x4010));
            let generation = {
                let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                    &mut service,
                    1,
                    &request,
                );
                let mut txn = service.frontend_txn();
                txn.mark_frontend_scan_session_locked_reported(FrontendRuntimeId(1), generation)
                    .unwrap();
                generation
            };
            let lnb_id = LnbRuntimeId(10001);
            if voltage.is_some() {
                assert!(service
                    .registry_mut_for_test()
                    .retain_frontend_fixed_power_lease(FrontendRuntimeId(1), lnb_id)
                    .unwrap()
                    .is_new());
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    lnb_id.0,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            let runtime = Arc::new(Mutex::new(service));
            if let Some(voltage) = voltage {
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    FrontendRuntimeId(1),
                    generation,
                )
                .into_result()
                .unwrap();
                let mut guard = runtime.lock().unwrap();
                assert_eq!(
                    guard
                        .registry()
                        .frontend_fixed_power_lnb(FrontendRuntimeId(1)),
                    None
                );
                crate::tests::apply_public_voltage_for_test(&mut guard, lnb_id.0, voltage);
            }
            if stopped {
                stop_operation_for_test(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    FrontendWorkerKind::Scan,
                )
                .unwrap();
                assert!(
                    runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(1)
                        .unwrap()
                        .generation
                        > generation
                );
            }
            let (notified, notifications) = mpsc::channel();
            let result = begin_auto_scan_for_test(
                &runtime,
                object.object_id(),
                object.generation(),
                request.clone(),
                Arc::new(move |_, _, event| {
                    notified.send(event).unwrap();
                    Ok(())
                }),
            );
            if stopped && voltage == Some(LnbVoltageRequest::Voltage11V) {
                assert!(matches!(
                    result,
                    Err(ObjectMethodUseCaseBuildError::Runtime(
                        HalError::InvalidState { .. }
                    ))
                ));
                assert!(notifications.try_recv().is_err());
                continue;
            }
            result.unwrap();
            if stopped {
                // 実装上の停止で失効したLOCKEDでは即時ENDにならず、新世代の走査を開始する。
                // /dev/nullで物理選局は成立しないが、旧sessionの継続とは区別できる。
                let snapshot = runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(1)
                    .unwrap();
                assert_ne!(
                    snapshot.scan_session.as_ref().unwrap().phase(),
                    FrontendScanPhase::Completed
                );
                assert_eq!(
                    snapshot.scan_session.as_ref().unwrap().generation(),
                    snapshot.generation
                );
                assert_ne!(
                    notifications.try_recv().ok(),
                    Some(FrontendScanNotification::End)
                );
            } else {
                assert_eq!(
                    notifications.recv_timeout(Duration::from_secs(1)).unwrap(),
                    FrontendScanNotification::End
                );
                if let Some(voltage) = voltage {
                    let guard = runtime.lock().unwrap();
                    let snapshot = guard.query().frontend_runtime_snapshot(1).unwrap();
                    assert_eq!(snapshot.generation, generation + 1);
                    assert_eq!(
                        snapshot.scan_session.unwrap().phase(),
                        FrontendScanPhase::Completed
                    );
                    assert_eq!(
                        guard
                            .registry()
                            .frontend_fixed_power_lnb(FrontendRuntimeId(1)),
                        None
                    );
                    let expected = if voltage == LnbVoltageRequest::Voltage11V {
                        LnbVoltage::Voltage11V
                    } else {
                        LnbVoltage::Voltage15V
                    };
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(lnb_id),
                        Some(expected)
                    );
                    drop(guard);
                    if voltage == LnbVoltageRequest::Voltage11V {
                        for kind in [FrontendWorkerKind::Scan, FrontendWorkerKind::Tune] {
                            let result = match kind {
                                FrontendWorkerKind::Tune => begin_frontend_tune(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    request.clone(),
                                    Arc::new(|_, _, _| panic!("unexpected tune notification")),
                                ),
                                FrontendWorkerKind::Scan => begin_auto_scan_for_test(
                                    &runtime,
                                    object.object_id(),
                                    object.generation(),
                                    request.clone(),
                                    Arc::new(|_, _, _| panic!("unexpected scan notification")),
                                ),
                            };
                            assert!(matches!(
                                result,
                                Err(ObjectMethodUseCaseBuildError::Runtime(
                                    HalError::InvalidState { .. }
                                ))
                            ));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn aborted_replacement_reap_releases_only_proven_current_fixed_power() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::registry::{LnbRegistryProfile, LnbRuntimeId};
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::FrontendWorkerCompletion;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbElectricalState, LnbVoltage};

        for replacement_kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for (cleanup_failed, newer_generation, public_voltage) in [
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (false, false, true),
            ] {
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
                if public_voltage {
                    let prepared = registry
                        .prepare_public_lnb_voltage_apply(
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
                }
                let (started_tx, started_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                start_frontend_worker_fixture(
                    &mut service,
                    frontend_id.0,
                    FrontendWorkerKind::Tune,
                    0,
                    move |_| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        FrontendWorkerCompletion::new(
                            Ok(()),
                            if cleanup_failed {
                                Err(HalError::Unsupported("old worker cleanup failed"))
                            } else {
                                Ok(())
                            },
                        )
                    },
                )
                .unwrap();
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                service
                    .frontend_txn()
                    .fence_frontend_worker_replacement_generation(frontend_id, 1)
                    .unwrap();
                let tickets = FrontendWorkerReaperTicketGroup::new(vec![
                    (
                        FrontendWorkerKind::Tune,
                        service.frontend_txn().request_worker_stop_for_join(
                            frontend_id,
                            FrontendWorkerKind::Tune,
                            FrontendWorkerCancelReason::SupersededByNewRequest,
                        ),
                    ),
                    (
                        FrontendWorkerKind::Scan,
                        service.frontend_txn().request_worker_stop_for_join(
                            frontend_id,
                            FrontendWorkerKind::Scan,
                            FrontendWorkerCancelReason::SupersededByNewRequest,
                        ),
                    ),
                ]);
                let tickets =
                    match tickets.wait_until_deadline(Instant::now() + Duration::from_millis(1)) {
                        FrontendWorkerStopWaitOutcome::TimedOut(tickets) => tickets,
                        _ => panic!("old worker is held until release"),
                    };
                let runtime = Arc::new(Mutex::new(service));
                let sink = runtime
                    .lock()
                    .unwrap()
                    .frontend_worker_cleanup_diagnostic_sink();
                let reaper = ensure_frontend_worker_reaper(&runtime).unwrap();
                let reservation = reaper
                    .reserve_replacement(frontend_id, replacement_kind, 1)
                    .unwrap();
                transfer_frontend_replacement_wait_failure(
                    &runtime,
                    &reaper,
                    reservation,
                    FrontendWorkerCleanupTarget::object(
                        frontend_id,
                        object.object_id(),
                        object.generation(),
                    ),
                    replacement_kind,
                    1,
                    Vec::new(),
                    tickets,
                    sink,
                    Instant::now(),
                    HalError::Unsupported("replacement timed out"),
                );
                {
                    let mut guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend_id),
                        Some(lnb_id)
                    );
                    if newer_generation {
                        guard
                            .frontend_txn()
                            .fence_frontend_worker_replacement_generation(frontend_id, 2)
                            .unwrap();
                    }
                }
                if !newer_generation {
                    for requested in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                        assert_eq!(
                            reaper.pending_state(frontend_id, requested).unwrap(),
                            FrontendWorkerReaperPendingState::CleanupOnly
                        );
                        stop_operation_for_test(
                            &runtime,
                            object.object_id(),
                            object.generation(),
                            requested,
                        )
                        .unwrap();
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .query()
                                .frontend_runtime_snapshot(frontend_id.0)
                                .unwrap()
                                .generation,
                            1
                        );
                    }
                }
                release_tx.send(()).unwrap();
                reaper
                    .wait_until_frontend_released(
                        frontend_id,
                        std::time::Instant::now() + Duration::from_secs(2),
                    )
                    .unwrap();
                let guard = runtime.lock().unwrap();
                assert_eq!(
                    guard.registry().frontend_fixed_power_lnb(frontend_id),
                    if cleanup_failed || newer_generation { Some(lnb_id) } else { None },
                    "replacement_kind={replacement_kind:?}, cleanup_failed={cleanup_failed}, newer_generation={newer_generation}, public_voltage={public_voltage}"
                );
                if public_voltage {
                    assert_eq!(
                        guard
                            .registry()
                            .lnb_runtime(lnb_id)
                            .unwrap()
                            .registry_state()
                            .voltage,
                        LnbVoltage::Voltage15V
                    );
                }
            }
        }
    }

    #[test]
    fn replacement_failure_records_delayed_backend_submit_terminal() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        use maleicacid_tuner_hal2_device::BackendTuneStep;

        let frontend_id = 1_000_015;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let generation = {
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                guard.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0015,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready
            );
            guard
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap()
                .generation
        };
        let primary = HalError::Unsupported("delayed backend submit failure");
        let outcome = FrontendWorkerStopOutcome::BackendSubmitFailed {
            frontend_id: FrontendRuntimeId(frontend_id),
            kind: FrontendWorkerKind::Tune,
            generation,
            failure: FrontendBackendSubmitFailure {
                generation,
                error: primary.clone(),
                rollback_succeeded: false,
                step: Some(BackendTuneStep::ApplyChannel),
                rollback_failure: None,
            },
        };

        // Tuneの型付き終端を注入し、Scan側だけを有界期限の後まで保持する。
        // 試験自身は受理/診断を呼ばず、製品のtransferが投入する実Reaper jobへ渡す。
        let mut registry = frontend_worker_registry_with_diagnostics(Default::default());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            generation,
            move |_ctx| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
        )
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let scan_ticket = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            FrontendWorkerCancelReason::StopRequested,
        );
        let tickets = FrontendWorkerReaperTicketGroup {
            pending: vec![(FrontendWorkerKind::Scan, scan_ticket)],
            completed: vec![(FrontendWorkerKind::Tune, outcome)],
            #[cfg(test)]
            before_wait_hook: None,
        };
        let sink = runtime
            .lock()
            .unwrap()
            .frontend_worker_cleanup_diagnostic_sink();
        let reaper = FrontendWorkerReaperHandle::start(
            Arc::downgrade(&runtime),
            2,
            Duration::from_millis(20),
            sink.clone(),
        )
        .unwrap();
        let reservation = reaper
            .reserve_replacement(
                FrontendRuntimeId(frontend_id),
                FrontendWorkerKind::Tune,
                generation,
            )
            .unwrap();
        let replacement_error = HalError::Unsupported("replacement was already rejected");
        let result = transfer_frontend_replacement_wait_failure(
            &runtime,
            &reaper,
            reservation,
            FrontendWorkerCleanupTarget::frontend(FrontendRuntimeId(frontend_id)),
            FrontendWorkerKind::Tune,
            generation,
            Vec::new(),
            tickets,
            sink.clone(),
            Instant::now(),
            replacement_error.clone(),
        );
        assert_eq!(result, replacement_error);

        // 既存ReaperがScanの終了前にTuneのBackendSubmitFailedを一度受理する。
        let mut backend_observed = false;
        for _ in 0..200 {
            let backends = runtime
                .lock()
                .unwrap()
                .frontend_backend_diagnostic_snapshots()
                .unwrap();
            backend_observed = backends.iter().any(|snapshot| {
                snapshot.backend == FrontendBackendKind::LinuxDvb
                    && snapshot.records.iter().any(|record| {
                        record.generation == generation && record.primary_error == primary
                    })
            });
            if backend_observed {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            backend_observed,
            "Scan未完了中のbackend失敗受理が欠落しています"
        );
        assert!(reaper
            .has_pending_frontend(FrontendRuntimeId(frontend_id))
            .unwrap());

        release_tx.send(()).unwrap();
        reaper
            .wait_until_frontend_released(
                FrontendRuntimeId(frontend_id),
                std::time::Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        let diagnostics = sink.snapshot().unwrap();
        let completed = diagnostics
            .records()
            .iter()
            .filter(|record| {
                record.kind() == FrontendWorkerCleanupDiagnosticKind::WorkerReaperCompletion
                    && record.frontend_id() == frontend_id
            })
            .collect::<Vec<_>>();
        assert_eq!(
            completed.len(),
            1,
            "置換失敗の正規completionで一度だけ診断する"
        );
        assert_eq!(
            completed[0].public_error(),
            Some(&replacement_error),
            "backend失敗を受理した後も元の置換エラーを保持する"
        );
    }

    // 起動時のIdleではなく、実際の終端受理で状態が変わる操作世代を用意する。
    fn commit_terminal_acceptance_fixture(
        service: &mut TunerServiceRuntime,
        frontend_id: i32,
        kind: FrontendWorkerKind,
    ) -> u64 {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        match kind {
            FrontendWorkerKind::Tune => {
                crate::tests::commit_tune_for_test(service, frontend_id, request)
            }
            FrontendWorkerKind::Scan => crate::tests::commit_single_candidate_auto_scan_for_test(
                service,
                frontend_id,
                &request,
            ),
        }
    }

    fn assert_reaper_accepts_tune_before_scan(
        runtime: &SharedRuntime,
        frontend_id: i32,
        generation: u64,
        tickets: FrontendWorkerReaperTicketGroup,
        deadline: Duration,
        scan_release_tx: mpsc::Sender<()>,
    ) {
        let diagnostics = runtime
            .lock()
            .unwrap()
            .frontend_worker_cleanup_diagnostic_sink();
        let reaper = FrontendWorkerReaperHandle::start(
            Arc::downgrade(runtime),
            2,
            deadline,
            diagnostics.clone(),
        )
        .unwrap();
        let keys = tickets
            .pending
            .iter()
            .map(|(kind, _)| (FrontendRuntimeId(frontend_id), *kind))
            .collect();
        let (deadline_tx, deadline_rx) = mpsc::channel();
        let (completion_tx, completion_rx) = mpsc::channel();
        reaper
            .enqueue(FrontendWorkerReaperJob {
                caller: None,
                keys,
                tickets,
                accepted_completed: 0,
                acceptance_failure: None,
                transferred_at: Instant::now(),
                deadline_action: Some(Box::new(move |runtime, group, error| {
                    // 初回期限callbackの実受理済み結果と、同世代の操作状態を確認する。
                    let snapshot = runtime
                        .lock()
                        .unwrap()
                        .query()
                        .frontend_runtime_snapshot(frontend_id)
                        .unwrap();
                    deadline_tx
                        .send((
                            error,
                            group
                                .completed
                                .iter()
                                .map(|(kind, _)| *kind)
                                .collect::<Vec<_>>(),
                            group
                                .pending
                                .iter()
                                .map(|(kind, _)| *kind)
                                .collect::<Vec<_>>(),
                            snapshot.generation,
                            snapshot.state,
                        ))
                        .unwrap();
                })),
                completion_action: Box::new(move |_, outcomes, acceptance| {
                    completion_tx.send((outcomes, acceptance)).unwrap();
                }),
            })
            .unwrap();
        let (error, completed, pending, observed_generation, state) =
            deadline_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(error.is_none(), "初回期限でterminal受理に失敗: {error:?}");
        assert_eq!(completed, vec![FrontendWorkerKind::Tune]);
        assert_eq!(pending, vec![FrontendWorkerKind::Scan]);
        assert_eq!(observed_generation, generation);
        assert_eq!(state, FrontendRuntimeState::Failed);
        assert!(reaper
            .has_pending_frontend(FrontendRuntimeId(frontend_id))
            .unwrap());
        scan_release_tx.send(()).unwrap();
        let (outcomes, acceptance) = completion_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(acceptance.is_ok());
        assert_eq!(
            outcomes.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            vec![FrontendWorkerKind::Tune, FrontendWorkerKind::Scan]
        );
        reaper
            .wait_until_frontend_released(
                FrontendRuntimeId(frontend_id),
                std::time::Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        let snapshot = runtime
            .lock()
            .unwrap()
            .query()
            .frontend_runtime_snapshot(frontend_id)
            .unwrap();
        assert_eq!(snapshot.generation, generation);
        assert_eq!(snapshot.state, FrontendRuntimeState::Failed);
    }

    #[test]
    fn reaper_accepts_completed_ticket_while_second_worker_is_blocked() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_014;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let generation = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0014,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            commit_terminal_acceptance_fixture(&mut service, frontend_id, FrontendWorkerKind::Tune)
        };
        let mut registry = frontend_worker_registry_with_diagnostics(
            runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink(),
        );
        let (tune_started_tx, tune_started_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            generation,
            move |ctx| {
                tune_started_tx.send(native_worker_task_path()).unwrap();
                while !ctx.cancel_requested() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(HalError::Unsupported(
                    "terminal failure during partial reaper completion",
                ))
            },
        )
        .unwrap();
        let (scan_started_tx, scan_started_rx) = mpsc::channel();
        let (scan_release_tx, scan_release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            generation,
            move |_ctx| {
                scan_started_tx.send(()).unwrap();
                scan_release_rx.recv().unwrap();
                Ok(())
            },
        )
        .unwrap();
        let tune_task = tune_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        scan_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let tune = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        let scan = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            FrontendWorkerCancelReason::StopRequested,
        );
        // Scanを保留したまま、回収APIを呼ばずTuneの物理終了を確認する。
        wait_for_native_worker_exit(&tune_task);
        assert_reaper_accepts_tune_before_scan(
            &runtime,
            frontend_id,
            generation,
            FrontendWorkerReaperTicketGroup::new(vec![
                (FrontendWorkerKind::Tune, tune),
                (FrontendWorkerKind::Scan, scan),
            ]),
            Duration::from_millis(100),
            scan_release_tx,
        );
    }

    #[test]
    fn synchronous_frontend_close_rechecks_later_finished_scan_at_deadline() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_018;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let generation = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0018,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            commit_terminal_acceptance_fixture(&mut service, frontend_id, FrontendWorkerKind::Scan)
        };
        let mut registry = frontend_worker_registry_with_diagnostics(
            runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink(),
        );
        let (tune_started_tx, tune_started_rx) = mpsc::channel();
        let (tune_release_tx, tune_release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            generation,
            move |_ctx| {
                tune_started_tx.send(()).unwrap();
                let _ = tune_release_rx.recv_timeout(Duration::from_secs(4));
                Ok(())
            },
        )
        .unwrap();
        let (scan_started_tx, scan_started_rx) = mpsc::channel();
        let (scan_release_tx, scan_release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            generation,
            move |_ctx| {
                scan_started_tx.send(native_worker_task_path()).unwrap();
                let _ = scan_release_rx.recv_timeout(Duration::from_secs(4));
                Err(HalError::Unsupported("scan failed after first close poll"))
            },
        )
        .unwrap();
        tune_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let scan_task = scan_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let tune = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::FrontendClosing,
        );
        let scan = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            FrontendWorkerCancelReason::FrontendClosing,
        );
        let mut tickets = FrontendWorkerReaperTicketGroup::new(vec![
            (FrontendWorkerKind::Tune, tune),
            (FrontendWorkerKind::Scan, scan),
        ]);
        tickets.before_wait_hook = Some(Box::new(move || {
            // 初回の両未完観測後、後続Scanだけ解放し、OS上の終了を確認する。
            // 回収票へのアクセスを与えず、製品側のjoinを先行させない。
            scan_release_tx.send(()).unwrap();
            wait_for_native_worker_exit(&scan_task);
        }));
        let tickets = match tickets.wait_until_deadline(Instant::now() + Duration::from_millis(100))
        {
            FrontendWorkerStopWaitOutcome::TimedOut(tickets) => tickets,
            other => panic!(
                "Tuneが保留中なのに異なる結果: {:?}",
                match other {
                    FrontendWorkerStopWaitOutcome::Completed(_) => "Completed",
                    FrontendWorkerStopWaitOutcome::TimedOut(_) => "TimedOut",
                    FrontendWorkerStopWaitOutcome::Failed { .. } => "Failed",
                }
            ),
        };
        assert_eq!(tickets.pending.len(), 1, "未完のTune義務だけを保持する");
        assert_eq!(tickets.pending[0].0, FrontendWorkerKind::Tune);
        assert_eq!(tickets.completed.len(), 1, "同一期限でScan完了を採取する");
        assert_eq!(tickets.completed[0].0, FrontendWorkerKind::Scan);
        let snapshot = || {
            runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap()
        };
        assert_eq!(
            snapshot().state,
            FrontendRuntimeState::Scanning { generation }
        );
        accept_frontend_worker_terminal_outcomes(&runtime, &tickets.completed).unwrap();
        assert_eq!(snapshot().generation, generation);
        assert_eq!(snapshot().state, FrontendRuntimeState::Failed);

        tune_release_tx.send(()).unwrap();
        match tickets.wait_until_deadline(Instant::now() + Duration::from_secs(2)) {
            FrontendWorkerStopWaitOutcome::Completed(_) => {}
            _ => panic!("保留Tuneの回収が完了しませんでした"),
        }
    }

    #[test]
    fn later_worker_completion_during_first_wait_is_accepted_at_first_deadline() {
        let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
        let frontend_id = 1_000_017;
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let generation = {
            let mut service = runtime.lock().unwrap();
            assert_eq!(
                service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                    FrontendRuntimeId(frontend_id),
                    0x2000_0017,
                    &dvb_adapter
                )]),
                ServiceBootOutcome::Ready,
            );
            commit_terminal_acceptance_fixture(&mut service, frontend_id, FrontendWorkerKind::Tune)
        };
        let mut registry = frontend_worker_registry_with_diagnostics(
            runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink(),
        );
        let (scan_started_tx, scan_started_rx) = mpsc::channel();
        let (scan_release_tx, scan_release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            generation,
            move |_ctx| {
                scan_started_tx.send(()).unwrap();
                let _ = scan_release_rx.recv_timeout(Duration::from_secs(4));
                Ok(())
            },
        )
        .unwrap();
        let (tune_started_tx, tune_started_rx) = mpsc::channel();
        let (tune_release_tx, tune_release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            generation,
            move |_ctx| {
                tune_started_tx.send(native_worker_task_path()).unwrap();
                let _ = tune_release_rx.recv_timeout(Duration::from_secs(4));
                Err(HalError::Unsupported("late worker terminal failure"))
            },
        )
        .unwrap();
        scan_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let tune_task = tune_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        let scan = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Scan,
            FrontendWorkerCancelReason::StopRequested,
        );
        let tune = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        let mut tickets = FrontendWorkerReaperTicketGroup::new(vec![
            (FrontendWorkerKind::Scan, scan),
            (FrontendWorkerKind::Tune, tune),
        ]);
        tickets.before_wait_hook = Some(Box::new(move || {
            // 初回の両未完観測後、後続Tuneだけ解放し、OS上の終了を確認する。
            // 回収票へのアクセスを与えず、製品側のjoinを先行させない。
            tune_release_tx.send(()).unwrap();
            wait_for_native_worker_exit(&tune_task);
        }));

        assert_reaper_accepts_tune_before_scan(
            &runtime,
            frontend_id,
            generation,
            tickets,
            Duration::from_millis(100),
            scan_release_tx,
        );
    }

    #[test]
    fn frontend_reaper_deadline_observes_tls_pending_worker_before_native_join() {
        for mixed in [false, true] {
            let frontend_id = FrontendRuntimeId(1_000_019);
            let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let generation = {
                let mut service = runtime.lock().unwrap();
                assert_eq!(
                    service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                        frontend_id,
                        0x2000_0019,
                        &dvb_adapter,
                    )]),
                    ServiceBootOutcome::Ready
                );
                commit_terminal_acceptance_fixture(
                    &mut service,
                    frontend_id.0,
                    FrontendWorkerKind::Tune,
                )
            };
            let mut registry = frontend_worker_registry_with_diagnostics(Default::default());
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            start_registry_worker_fixture(
                &mut registry,
                frontend_id,
                FrontendWorkerKind::Tune,
                generation,
                move |_| {
                    TEARDOWN
                        .with(|slot| *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx)));
                    Err(HalError::Unsupported(
                        "Tune terminal failure during TLS teardown",
                    ))
                },
            )
            .unwrap();
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let mut tickets = Vec::new();
            let (scan_release_tx, scan_release_rx) = mpsc::channel();
            if mixed {
                let (started_tx, started_rx) = mpsc::channel();
                start_registry_worker_fixture(
                    &mut registry,
                    frontend_id,
                    FrontendWorkerKind::Scan,
                    generation,
                    move |_| {
                        started_tx.send(()).unwrap();
                        let _ = scan_release_rx.recv();
                        Ok(())
                    },
                )
                .unwrap();
                started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                // Scanを先頭に置き、期限直前の後続Tuneの再観測もブロックしないことを検査。
                tickets.push((
                    FrontendWorkerKind::Scan,
                    registry.request_stop_for_join(
                        frontend_id,
                        FrontendWorkerKind::Scan,
                        FrontendWorkerCancelReason::StopRequested,
                    ),
                ));
            }
            tickets.push((
                FrontendWorkerKind::Tune,
                registry.request_stop_for_join(
                    frontend_id,
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested,
                ),
            ));
            let keys: Vec<_> = tickets
                .iter()
                .map(|(kind, _)| (frontend_id, *kind))
                .collect();
            let diagnostics = runtime
                .lock()
                .unwrap()
                .frontend_worker_cleanup_diagnostic_sink();
            let deadline = Duration::from_millis(if mixed { 30 } else { 10 });
            let reaper = FrontendWorkerReaperHandle::start(
                Arc::downgrade(&runtime),
                keys.len(),
                deadline,
                diagnostics,
            )
            .unwrap();
            let (deadline_tx, deadline_rx) = mpsc::channel();
            let (completion_tx, completion_rx) = mpsc::channel();
            reaper
                .enqueue(FrontendWorkerReaperJob {
                    caller: None,
                    keys: keys.clone(),
                    tickets: FrontendWorkerReaperTicketGroup::new(tickets),
                    accepted_completed: 0,
                    acceptance_failure: None,
                    transferred_at: Instant::now(),
                    deadline_action: Some(Box::new(move |runtime, group, error| {
                        let state = runtime
                            .lock()
                            .unwrap()
                            .query()
                            .frontend_runtime_snapshot(frontend_id.0)
                            .unwrap()
                            .state;
                        deadline_tx
                            .send((error, group.completed.len(), group.pending.len(), state))
                            .unwrap();
                    })),
                    completion_action: Box::new(move |_, outcomes, acceptance| {
                        completion_tx.send((outcomes, acceptance)).unwrap();
                    }),
                })
                .unwrap();
            let observed = deadline_rx.recv_timeout(Duration::from_millis(500));
            let reserved = keys.iter().all(|key| {
                reaper.runtime.pending_value(key).unwrap()
                    == Some(FrontendWorkerReaperPendingState::CleanupOnly)
            });
            let pending = registry.has_cleanup_obligations();
            let not_completed = completion_rx.try_recv().is_err();
            release_tx.send(()).unwrap();
            if mixed {
                scan_release_tx.send(()).unwrap();
            }
            assert_eq!(
                observed.unwrap(),
                (
                    None,
                    0,
                    keys.len(),
                    FrontendRuntimeState::Tuning { generation }
                )
            );
            assert!(reserved && pending && not_completed);
            let (outcomes, acceptance) =
                completion_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(acceptance.is_ok());
            assert_eq!(outcomes.len(), keys.len());
            reaper
                .wait_until_frontend_released(
                    frontend_id,
                    std::time::Instant::now() + Duration::from_secs(2),
                )
                .unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime_snapshot(frontend_id.0)
                    .unwrap()
                    .state,
                FrontendRuntimeState::Failed
            );
        }
    }

    #[test]
    fn reaper_reports_deadline_before_accepting_late_physical_termination() {
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for fail in [false, true] {
                for late in [false, true] {
                    let frontend_id = FrontendRuntimeId(1_000_020);
                    let dvb_adapter = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let generation = {
                        let mut service = runtime.lock().unwrap();
                        assert_eq!(
                            service.boot_from_probe_results([dvb_isdbt_probe_for_test(
                                frontend_id,
                                0x2000_0020,
                                &dvb_adapter,
                            )]),
                            ServiceBootOutcome::Ready
                        );
                        commit_terminal_acceptance_fixture(&mut service, frontend_id.0, kind)
                    };
                    let diagnostics = runtime
                        .lock()
                        .unwrap()
                        .frontend_worker_cleanup_diagnostic_sink();
                    let mut registry =
                        frontend_worker_registry_with_diagnostics(diagnostics.clone());
                    let (entered_tx, entered_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    let (task_tx, task_rx) = mpsc::channel();
                    start_registry_worker_fixture(
                        &mut registry,
                        frontend_id,
                        kind,
                        generation,
                        move |_| {
                            task_tx.send(native_worker_task_path()).unwrap();
                            TEARDOWN.with(|slot| {
                                *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx))
                            });
                            if fail {
                                Err(HalError::Unsupported("期限回収試験の終了失敗"))
                            } else {
                                Ok(())
                            }
                        },
                    )
                    .unwrap();
                    let task = task_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let ticket = registry.request_stop_for_join(
                        frontend_id,
                        kind,
                        FrontendWorkerCancelReason::StopRequested,
                    );
                    let mut tickets = FrontendWorkerReaperTicketGroup::new(vec![(kind, ticket)]);
                    let transferred_at = Instant::now();
                    let budget = Duration::from_millis(100);
                    let deadline = transferred_at + budget;
                    tickets.before_wait_hook = Some(Box::new(move || {
                        if late {
                            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                        }
                        release_tx.send(()).unwrap();
                        wait_for_native_worker_exit(&task);
                        // 監督の再開だけは期限後にする。物理終了は独立のjoin監視側で確定する。
                        std::thread::sleep(
                            deadline.saturating_duration_since(Instant::now())
                                + Duration::from_millis(30),
                        );
                    }));
                    let (deadline_tx, deadline_rx) = mpsc::channel();
                    let (completion_tx, completion_rx) = mpsc::channel();
                    let job = FrontendWorkerReaperJob {
                        caller: None,
                        keys: vec![(frontend_id, kind)],
                        tickets,
                        accepted_completed: 0,
                        acceptance_failure: None,
                        transferred_at,
                        deadline_action: Some(Box::new(move |_, group, _| {
                            assert_eq!(group.pending.len(), 1);
                            deadline_tx.send(()).unwrap();
                        })),
                        completion_action: Box::new(move |_, outcomes, acceptance| {
                            completion_tx.send((outcomes, acceptance)).unwrap();
                        }),
                    };
                    let pending = job.run(&Arc::downgrade(&runtime), budget, &diagnostics);
                    if late {
                        assert_eq!(deadline_rx.try_recv(), Ok(()));
                        assert!(completion_rx.try_recv().is_err());
                        let pending = pending.expect("同じ回収票を保持する");
                        assert!(pending
                            .run(&Arc::downgrade(&runtime), budget, &diagnostics)
                            .is_none());
                    } else {
                        assert!(pending.is_none());
                    }
                    assert!(deadline_rx.try_recv().is_err());
                    let (outcomes, acceptance) = completion_rx.try_recv().unwrap();
                    assert!(acceptance.is_ok());
                    assert_eq!(outcomes.len(), 1);
                    assert_eq!(outcomes[0].0, kind);
                    assert_eq!(
                        matches!(
                            &outcomes[0].1,
                            FrontendWorkerStopOutcome::Completed { result: Err(_), .. }
                        ),
                        fail
                    );
                    assert_eq!(registry.has_cleanup_obligations(), fail);
                }
            }
        }
    }

    #[test]
    fn frontend_reaper_deadline_returns_without_abandoning_worker_cleanup() {
        let mut registry = frontend_worker_registry_with_diagnostics(Default::default());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        start_registry_worker_fixture(
            &mut registry,
            FrontendRuntimeId(43),
            FrontendWorkerKind::Tune,
            5,
            move |_ctx| {
                started_tx.send(()).unwrap();
                let _ = release_rx.recv();
                Ok(())
            },
        )
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let ticket = registry.request_stop_for_join(
            FrontendRuntimeId(43),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        );
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let diagnostics = runtime
            .lock()
            .unwrap()
            .frontend_worker_cleanup_diagnostic_sink();
        let reaper = FrontendWorkerReaperHandle::start(
            Arc::downgrade(&runtime),
            1,
            Duration::from_millis(10),
            diagnostics.clone(),
        )
        .unwrap();
        let (deadline_tx, deadline_rx) = mpsc::channel();
        let (completed_tx, completed_rx) = mpsc::channel();
        let job = FrontendWorkerReaperJob {
            caller: None,
            keys: vec![(FrontendRuntimeId(43), FrontendWorkerKind::Tune)],

            tickets: FrontendWorkerReaperTicketGroup::new(vec![(FrontendWorkerKind::Tune, ticket)]),
            accepted_completed: 0,
            acceptance_failure: None,
            transferred_at: Instant::now(),
            deadline_action: Some(Box::new(move |_, _, terminal_error| {
                deadline_tx.send(terminal_error).unwrap();
            })),
            completion_action: Box::new(move |_, outcomes, acceptance| {
                completed_tx.send((outcomes, acceptance)).unwrap();
            }),
        };
        reaper.enqueue(job).unwrap();
        assert!(deadline_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert_eq!(
            reaper
                .runtime
                .pending_value(&(FrontendRuntimeId(43), FrontendWorkerKind::Tune))
                .unwrap(),
            Some(FrontendWorkerReaperPendingState::CleanupOnly),
            "期限超過後も元の回収予約を保持する"
        );
        assert!(registry.has_cleanup_obligations());
        assert!(diagnostics.snapshot().unwrap().records().is_empty());

        release_tx.send(()).unwrap();
        let (outcomes, terminal_acceptance) =
            completed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // この低層試験は独立registryだけを生成しており、製品のFrontend runtimeは
        // 存在しない。終端受理の製品成功は別の正規入口試験で検証する。
        assert!(terminal_acceptance.is_err());
        assert_eq!(outcomes.len(), 1);
        assert!(frontend_worker_stop_failure(&outcomes[0].1).is_none());
        assert!(
            !registry.has_cleanup_obligations(),
            "試験側の再受付なしで最終回収する"
        );
        reaper
            .runtime
            .wait_until_released(
                [&(FrontendRuntimeId(43), FrontendWorkerKind::Tune)],
                std::time::Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
    }

    #[test]
    fn pending_stream_id_list_is_reobserved_within_the_same_scan_worker() {
        let mut observations = VecDeque::from([
            FrontendTmccTsidListObservation::Pending,
            FrontendTmccTsidListObservation::Pending,
            FrontendTmccTsidListObservation::Available(vec![0x4010, 0x4011]),
        ]);
        let mut wait_calls = 0;
        let result = observe_stream_id_list_with_retry(
            SCAN_STREAM_ID_OBSERVATION_ATTEMPTS,
            || Ok(observations.pop_front().expect("observation must exist")),
            || {
                wait_calls += 1;
                Ok(())
            },
            || false,
        )
        .unwrap();
        assert_eq!(result, Some(vec![0x4010, 0x4011]));
        assert_eq!(wait_calls, 2);
    }

    #[test]
    fn pending_stream_id_list_exhausts_the_budget_without_fabricating_ids() {
        let mut observations = 0;
        let mut waits = 0;
        let result = observe_stream_id_list_with_retry(
            SCAN_STREAM_ID_OBSERVATION_ATTEMPTS,
            || {
                observations += 1;
                Ok(FrontendTmccTsidListObservation::Pending)
            },
            || {
                waits += 1;
                Ok(())
            },
            || false,
        )
        .unwrap();
        assert_eq!(result, None);
        assert_eq!(observations, SCAN_STREAM_ID_OBSERVATION_ATTEMPTS);
        assert_eq!(waits, SCAN_STREAM_ID_OBSERVATION_ATTEMPTS - 1);
    }

    #[test]
    fn cancellation_during_stream_id_wait_prevents_another_read() {
        let cancelled = std::cell::Cell::new(false);
        let mut observations = 0;
        let result = observe_stream_id_list_with_retry(
            SCAN_STREAM_ID_OBSERVATION_ATTEMPTS,
            || {
                observations += 1;
                Ok(FrontendTmccTsidListObservation::Pending)
            },
            || {
                cancelled.set(true);
                Ok(())
            },
            || cancelled.get(),
        )
        .unwrap();
        assert_eq!(result, None);
        assert_eq!(observations, 1);
    }

    #[test]
    fn stream_id_read_and_wait_failures_are_not_retried_as_pending() {
        let failure = HalError::Unsupported("TMCC readback is not available");
        for fail_on_read in [true, false] {
            let mut observations = 0;
            let mut waits = 0;
            let result = observe_stream_id_list_with_retry(
                SCAN_STREAM_ID_OBSERVATION_ATTEMPTS,
                || {
                    observations += 1;
                    if fail_on_read {
                        Err(failure.clone())
                    } else {
                        Ok(FrontendTmccTsidListObservation::Pending)
                    }
                },
                || {
                    waits += 1;
                    Err(failure.clone())
                },
                || false,
            );
            assert_eq!(result, Err(failure.clone()));
            assert_eq!(observations, 1);
            assert_eq!(waits, if fail_on_read { 0 } else { 1 });
        }
    }

    #[test]
    fn locked_phase_is_committed_before_the_callback_can_reenter() {
        use maleicacid_tuner_hal2_device::FrontendRuntimeState;

        let frontend_id = 1_000_001;
        let mut service = TunerServiceRuntime::new();
        assert_eq!(
            service.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(frontend_id),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbS,
                path: "/dev/px4video0".into(),
                lnb_physical_key: maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(
                    FrontendBackendKind::Px4CharDevice,
                    "test-px4-rail".into()
                ),
                lnb_profile: Some(crate::registry::LnbRegistryProfile::Px4Device15VOnly),
                satellite_power_topology: SatellitePowerTopology::InternalFixed15V,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 1_049_480_000,
                        max_frequency_hz: 2_053_000_000,
                        min_symbol_rate: 28_860_000,
                        max_symbol_rate: 28_860_000,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0000,
                    isdbt_segment: None,
                },
            }]),
            ServiceBootOutcome::Ready,
        );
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
        let generation = service
            .frontend_txn()
            .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
            .unwrap();
        service
            .frontend_txn()
            .fence_frontend_worker_replacement_generation(
                FrontendRuntimeId(frontend_id),
                generation,
            )
            .unwrap();
        service
            .frontend_txn()
            .commit_frontend_scan_after_fence(
                FrontendRuntimeId(frontend_id),
                generation,
                (FrontendScanMode::Auto, request.clone()),
                vec![request.clone()],
            )
            .unwrap();

        let runtime = Arc::new(Mutex::new(service));
        let callback_runtime = Arc::clone(&runtime);
        let observed_phase = Arc::new(Mutex::new(None));
        let callback_phase = Arc::clone(&observed_phase);
        let notifier: FrontendScanNotifier = Arc::new(move |_, _, notification| {
            if notification == FrontendScanNotification::Locked {
                let phase = callback_runtime
                    .lock()
                    .unwrap()
                    .query()
                    .frontend_runtime(FrontendRuntimeId(frontend_id))?
                    .snapshot()
                    .scan_session
                    .map(|session| session.phase());
                *callback_phase.lock().unwrap() = phase;
            }
            Ok(())
        });
        commit_and_deliver_frontend_scan_lock(
            &runtime,
            &notifier,
            FrontendRuntimeId(frontend_id),
            generation,
            None,
        )
        .unwrap();
        assert_eq!(
            *observed_phase.lock().unwrap(),
            Some(FrontendScanPhase::LockedReported),
        );

        let next_scan_generation = {
            let mut guard = runtime.lock().unwrap();
            let mut txn = guard.frontend_txn();
            let newer = txn
                .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
                .unwrap();
            txn.fence_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id), newer)
                .unwrap();
            txn.commit_frontend_scan_after_fence(
                FrontendRuntimeId(frontend_id),
                newer,
                (FrontendScanMode::Auto, request.clone()),
                vec![request.clone()],
            )
            .unwrap();
            assert!(txn
                .advance_frontend_scan_session_after_candidate(
                    FrontendRuntimeId(frontend_id),
                    generation
                )
                .unwrap()
                .is_none());
            newer
        };
        let stale_scan_notifier: FrontendScanNotifier = Arc::new(|_, _, _| panic!("旧世代の通知"));
        commit_and_deliver_frontend_scan_lock(
            &runtime,
            &stale_scan_notifier,
            FrontendRuntimeId(frontend_id),
            generation,
            Some(vec![1]),
        )
        .unwrap();
        let tune_generation = {
            let mut guard = runtime.lock().unwrap();
            let snapshot = guard
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert_eq!(snapshot.generation, next_scan_generation);
            assert_eq!(
                snapshot.scan_session.unwrap().phase(),
                FrontendScanPhase::Running,
            );

            assert!(guard
                .frontend_txn()
                .advance_frontend_scan_session_after_candidate(
                    FrontendRuntimeId(frontend_id),
                    next_scan_generation
                )
                .unwrap()
                .is_none());
            let snapshot = guard
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap();
            assert_eq!(snapshot.state, FrontendRuntimeState::Idle);
            assert_eq!(
                snapshot.scan_session.unwrap().phase(),
                FrontendScanPhase::Completed,
            );

            crate::tests::commit_tune_for_test(&mut guard, frontend_id, request)
        };
        let stale_tune_notifier: FrontendTuneNotifier = Arc::new(|_, _, _| panic!("旧世代の通知"));
        record_frontend_tune_no_signal(
            &runtime,
            FrontendRuntimeId(frontend_id),
            generation,
            &stale_tune_notifier,
        )
        .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .query()
                .frontend_runtime_snapshot(frontend_id)
                .unwrap()
                .state,
            FrontendRuntimeState::Tuning {
                generation: tune_generation,
            },
        );
        let tune_notifier: FrontendTuneNotifier = Arc::new(|_, _, notification| {
            assert_eq!(notification, FrontendTuneNotification::NoSignal);
            Ok(())
        });
        record_frontend_tune_no_signal(
            &runtime,
            FrontendRuntimeId(frontend_id),
            tune_generation,
            &tune_notifier,
        )
        .unwrap();
        let snapshot = runtime
            .lock()
            .unwrap()
            .query()
            .frontend_runtime_snapshot(frontend_id)
            .unwrap();
        assert_eq!(snapshot.state, FrontendRuntimeState::Idle);
        assert_eq!(snapshot.signal_state, FrontendSignalState::NoSignal);
    }
}
