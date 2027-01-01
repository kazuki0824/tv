use maleicacid_tuner_hal2_common::{
    FrontendBackendKind, FrontendScanRequest, FrontendTuneRequest, HalError, HalInternalKind,
};

use std::sync::{Arc, Weak};

use super::backend_worker::{FrontendBackendSubmitFailure, FrontendControlFd};
use super::tune_txn::{BackendTuneRollbackFailure, BackendTuneStep};
use super::{
    FrontendLivePumpProgress, FrontendLivePumpProgressSnapshot, FrontendLivePumpReport,
    FrontendLiveReaderDescriptor, FrontendScanPhase, FrontendScanSession,
    FrontendWorkerCancelReason, FrontendWorkerKind,
};

const FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY: usize = 64;

fn push_bounded<T>(records: &mut Vec<T>, dropped_count: &mut u64, value: T) {
    if records.len() >= FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY {
        records.remove(0);
        *dropped_count = dropped_count.saturating_add(1);
    }
    records.push(value);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendRuntimeState {
    Idle,
    Tuning { generation: u64 },
    Scanning { generation: u64 },
    Closing,
    Failed,
}

// 現在世代はFrontendRuntime::generationだけに保持する。開始待ちIdleを状態として区別する。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontendPhase {
    Idle,
    StartPending,
    Tuning,
    Scanning,
    Closing,
    Failed,
    FailedBoundary(FrontendWorkerKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendSignalState {
    Unknown,
    NoSignal,
    SignalDetected,
    Locked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendTerminalEventKind {
    ScanEnd,
    ScanCancelled,
    TuneNoSignal,
    TuneFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendTerminalEventReason {
    End,
    NoSignal,
    StopRequested,
    SupersededByNewRequest,
    FrontendClosing,
    CallbackFailure,
    BackendFailure,
    PanicOrJoinFailure,
}

impl From<FrontendWorkerCancelReason> for FrontendTerminalEventReason {
    fn from(reason: FrontendWorkerCancelReason) -> Self {
        match reason {
            FrontendWorkerCancelReason::StopRequested => Self::StopRequested,
            FrontendWorkerCancelReason::SupersededByNewRequest => Self::SupersededByNewRequest,
            FrontendWorkerCancelReason::FrontendClosing => Self::FrontendClosing,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontendTerminalEvent {
    pub generation: u64,
    pub kind: FrontendTerminalEventKind,
    pub reason: FrontendTerminalEventReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendLivePumpTerminalReason {
    Eof,
    Cancelled,
    Stopped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendLivePumpJoinResult {
    Joined,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendLivePumpDiagnostic {
    pub generation: u64,
    pub packets_delivered: u64,
    pub packet_counter_saturated: bool,
    pub malformed_bytes: u64,
    pub malformed_byte_counter_saturated: bool,
    pub read_retries: u64,
    pub would_block_retries: u64,
    pub read_retry_counter_saturated: bool,
    pub would_block_counter_saturated: bool,
    pub stopped_by_cancel: bool,
    pub reached_eof: bool,
    pub cancel_reason: Option<FrontendWorkerCancelReason>,
    pub terminal_reason: FrontendLivePumpTerminalReason,
    pub join_result: FrontendLivePumpJoinResult,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendFailureDiagnostic {
    pub frontend_id: i32,
    pub generation: u64,
    pub backend: FrontendBackendKind,
    pub step: Option<BackendTuneStep>,
    pub primary_error: HalError,
    pub rollback_failure: Option<BackendTuneRollbackFailure>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendDiagnosticWriteFailure {
    BackendFailureTargetMismatch {
        frontend_id: i32,
        requested_generation: u64,
        runtime_generation: u64,
        requested_backend: FrontendBackendKind,
        runtime_backend: FrontendBackendKind,
    },
    LivePumpReportGenerationMismatch {
        report_generation: u64,
        runtime_generation: u64,
    },
}

impl FrontendDiagnosticWriteFailure {
    fn detail(self) -> String {
        match self {
            Self::BackendFailureTargetMismatch {
                frontend_id,
                requested_generation,
                runtime_generation,
                requested_backend,
                runtime_backend,
            } => format!(
                "backend失敗診断の対象が不一致です: frontend={frontend_id} generation={requested_generation} runtime_generation={runtime_generation} backend={requested_backend:?} runtime_backend={runtime_backend:?}"
            ),
            Self::LivePumpReportGenerationMismatch {
                report_generation,
                runtime_generation,
            } => format!(
                "DiagnosticWriteFailed: live pump report世代が不一致です: report={report_generation} runtime={runtime_generation}"
            ),
        }
    }
}

impl FrontendLivePumpDiagnostic {
    pub fn from_report(
        generation: u64,
        report: FrontendLivePumpReport,
        cancel_reason: Option<FrontendWorkerCancelReason>,
    ) -> Self {
        let terminal_reason = if report.reached_eof {
            FrontendLivePumpTerminalReason::Eof
        } else if report.stopped_by_cancel {
            FrontendLivePumpTerminalReason::Cancelled
        } else {
            FrontendLivePumpTerminalReason::Stopped
        };
        Self {
            generation,
            packets_delivered: report.packets_delivered,
            packet_counter_saturated: report.packet_counter_saturated,
            malformed_bytes: report.malformed_bytes,
            malformed_byte_counter_saturated: report.malformed_byte_counter_saturated,
            read_retries: report.read_retries,
            would_block_retries: report.would_block_retries,
            would_block_counter_saturated: report.would_block_counter_saturated,
            read_retry_counter_saturated: report.read_retry_counter_saturated,
            stopped_by_cancel: report.stopped_by_cancel,
            reached_eof: report.reached_eof,
            cancel_reason,
            terminal_reason,
            join_result: FrontendLivePumpJoinResult::Joined,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendRuntimeSnapshot {
    pub state: FrontendRuntimeState,
    pub generation: u64,
    operation_start_pending: bool,
    pub live_reader_descriptor: Option<FrontendLiveReaderDescriptor>,
    pub terminal_event_min_generation: u64,
    pub terminal_events: Vec<FrontendTerminalEvent>,
    pub terminal_events_dropped_count: u64,
    pub live_pump_reports: Vec<FrontendLivePumpDiagnostic>,
    pub live_pump_reports_dropped_count: u64,
    pub active_live_pump_progress: Option<FrontendLivePumpProgressSnapshot>,
    pub diagnostic_write_failures: Vec<FrontendDiagnosticWriteFailure>,
    pub diagnostic_write_failures_dropped_count: u64,
    pub scan_session: Option<FrontendScanSession>,
    pub last_error: Option<HalError>,
    pub active_tune_request: Option<FrontendTuneRequest>,
    pub signal_state: FrontendSignalState,
    pub stream_id_list: Option<Vec<i32>>,
    pub tune_lock_qualified: bool,
}

// 未確定の探索とロック喪失後を区別し、一覧と別の状態を重複保持しない。
#[derive(Debug)]
enum StreamIdListState {
    Pending,
    LockLost,
    Committed(Vec<i32>),
}

#[derive(Debug)]
pub struct FrontendRuntime {
    frontend_id: i32,
    frontend_control_fd: FrontendControlFd,
    phase: FrontendPhase,
    generation: u64,
    live_reader_descriptor: Option<FrontendLiveReaderDescriptor>,
    terminal_events: Vec<FrontendTerminalEvent>,
    terminal_events_dropped_count: u64,
    live_pump_reports: Vec<FrontendLivePumpDiagnostic>,
    live_pump_reports_dropped_count: u64,
    active_live_pump_progress: Option<Weak<FrontendLivePumpProgress>>,
    diagnostic_write_failures: Vec<FrontendDiagnosticWriteFailure>,
    diagnostic_write_failures_dropped_count: u64,
    // frontendのbackendは保持FDの不変値であり、診断も自身のbackendにだけ帰属する。
    backend_failure_diagnostics: Vec<FrontendBackendFailureDiagnostic>,
    backend_failure_diagnostics_dropped_count: u64,
    backend_failure_diagnostic_record_failure_count: u64,
    scan_session: Option<FrontendScanSession>,
    last_error: Option<HalError>,
    active_tune_request: Option<FrontendTuneRequest>,
    signal_state: FrontendSignalState,
    stream_id_list: StreamIdListState,
    tune_lock_qualified: bool,
}

impl FrontendRuntime {
    pub fn new_with_frontend_control_fd(frontend_id: i32, control_fd: FrontendControlFd) -> Self {
        Self {
            frontend_id,
            frontend_control_fd: control_fd,
            phase: FrontendPhase::Idle,
            generation: 0,
            live_reader_descriptor: None,
            terminal_events: Vec::new(),
            terminal_events_dropped_count: 0,
            live_pump_reports: Vec::new(),
            live_pump_reports_dropped_count: 0,
            active_live_pump_progress: None,
            diagnostic_write_failures: Vec::new(),
            diagnostic_write_failures_dropped_count: 0,
            backend_failure_diagnostics: Vec::new(),
            backend_failure_diagnostics_dropped_count: 0,
            backend_failure_diagnostic_record_failure_count: 0,
            scan_session: None,
            last_error: None,
            active_tune_request: None,
            signal_state: FrontendSignalState::Unknown,
            stream_id_list: StreamIdListState::Pending,
            tune_lock_qualified: false,
        }
    }

    pub fn frontend_control_fd(&self) -> FrontendControlFd {
        self.frontend_control_fd.clone()
    }

    pub fn frontend_id(&self) -> i32 {
        self.frontend_id
    }
    pub fn backend_kind(&self) -> FrontendBackendKind {
        self.frontend_control_fd.backend()
    }
    pub fn state(&self) -> FrontendRuntimeState {
        match self.phase {
            FrontendPhase::Idle | FrontendPhase::StartPending => FrontendRuntimeState::Idle,
            FrontendPhase::Tuning => FrontendRuntimeState::Tuning {
                generation: self.generation,
            },
            FrontendPhase::Scanning => FrontendRuntimeState::Scanning {
                generation: self.generation,
            },
            FrontendPhase::Closing => FrontendRuntimeState::Closing,
            FrontendPhase::Failed | FrontendPhase::FailedBoundary(_) => {
                FrontendRuntimeState::Failed
            }
        }
    }
    pub fn signal_state(&self) -> FrontendSignalState {
        self.signal_state
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn checked_next_generation(&self) -> Result<u64, HalError> {
        self.generation
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend operation generation exhausted",
                )
            })
    }

    pub(crate) fn commit_generation(&mut self, generation: u64) -> Result<(), HalError> {
        if generation <= self.generation {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend operation generation must monotonically advance",
            ));
        }
        self.generation = generation;
        if self.phase == FrontendPhase::StartPending {
            self.phase = FrontendPhase::Idle;
        }
        self.active_live_pump_progress = None;
        self.stream_id_list = StreamIdListState::Pending;
        self.tune_lock_qualified = false;
        Ok(())
    }

    pub fn live_reader_descriptor(&self) -> Option<&FrontendLiveReaderDescriptor> {
        self.live_reader_descriptor.as_ref()
    }
    pub fn should_accept_terminal_event(&self, generation: u64) -> bool {
        generation == self.generation
    }
    pub fn terminal_events(&self) -> &[FrontendTerminalEvent] {
        &self.terminal_events
    }
    pub fn terminal_events_dropped_count(&self) -> u64 {
        self.terminal_events_dropped_count
    }
    pub fn live_pump_reports(&self) -> &[FrontendLivePumpDiagnostic] {
        &self.live_pump_reports
    }
    pub fn live_pump_reports_dropped_count(&self) -> u64 {
        self.live_pump_reports_dropped_count
    }
    pub fn diagnostic_write_failures(&self) -> &[FrontendDiagnosticWriteFailure] {
        &self.diagnostic_write_failures
    }
    pub fn diagnostic_write_failures_dropped_count(&self) -> u64 {
        self.diagnostic_write_failures_dropped_count
    }
    pub fn backend_failure_diagnostic_snapshot(
        &self,
        backend: FrontendBackendKind,
    ) -> (Vec<FrontendBackendFailureDiagnostic>, u64, u64) {
        if backend == self.backend_kind() {
            (
                self.backend_failure_diagnostics.clone(),
                self.backend_failure_diagnostics_dropped_count,
                self.backend_failure_diagnostic_record_failure_count,
            )
        } else {
            (Vec::new(), 0, 0)
        }
    }
    pub fn stream_id_list(&self) -> Option<&[i32]> {
        match &self.stream_id_list {
            StreamIdListState::Committed(ids) => Some(ids),
            StreamIdListState::Pending | StreamIdListState::LockLost => None,
        }
    }
    pub fn stream_id_list_pending(&self) -> bool {
        matches!(self.stream_id_list, StreamIdListState::Pending)
    }
    pub fn active_scan_session(&self) -> Option<&FrontendScanSession> {
        self.scan_session.as_ref()
    }

    pub fn stable_locked_tune_generation(&self, request: &FrontendTuneRequest) -> Option<u64> {
        match self.phase {
            FrontendPhase::Tuning
                if self.signal_state == FrontendSignalState::Locked
                    && self.tune_lock_qualified
                    && self.active_tune_request.as_ref() == Some(request) =>
            {
                Some(self.generation)
            }
            _ => None,
        }
    }

    pub fn is_locked_scan_continuation(&self, request: &FrontendScanRequest) -> bool {
        self.has_locked_scan_continuation(self.generation, request)
    }

    fn has_locked_scan_continuation(
        &self,
        locked_generation: u64,
        request: &FrontendScanRequest,
    ) -> bool {
        self.locked_scan_continuation_request(locked_generation) == Some(request)
    }

    fn locked_scan_continuation_request(
        &self,
        locked_generation: u64,
    ) -> Option<&FrontendScanRequest> {
        if self.state() != FrontendRuntimeState::Idle || self.live_reader_descriptor.is_some() {
            return None;
        }
        self.active_scan_session()
            .filter(|session| {
                session.phase() == FrontendScanPhase::LockedReported
                    && session.generation() == locked_generation
            })
            .map(|session| session.scan_request())
    }
    pub fn snapshot(&self) -> FrontendRuntimeSnapshot {
        FrontendRuntimeSnapshot {
            state: self.state(),
            generation: self.generation,
            operation_start_pending: self.phase == FrontendPhase::StartPending,
            live_reader_descriptor: self.live_reader_descriptor.clone(),
            terminal_event_min_generation: self.generation,
            terminal_events: self.terminal_events.clone(),
            terminal_events_dropped_count: self.terminal_events_dropped_count,
            live_pump_reports: self.live_pump_reports.clone(),
            live_pump_reports_dropped_count: self.live_pump_reports_dropped_count,
            active_live_pump_progress: self
                .active_live_pump_progress
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|progress| progress.snapshot()),
            diagnostic_write_failures: self.diagnostic_write_failures.clone(),
            diagnostic_write_failures_dropped_count: self.diagnostic_write_failures_dropped_count,
            scan_session: self.scan_session.clone(),
            last_error: self.last_error.clone(),
            active_tune_request: self.active_tune_request.clone(),
            signal_state: self.signal_state,
            stream_id_list: self.stream_id_list().map(<[i32]>::to_vec),
            tune_lock_qualified: self.tune_lock_qualified,
        }
    }

    fn record_terminal_event(&mut self, event: FrontendTerminalEvent) {
        push_bounded(
            &mut self.terminal_events,
            &mut self.terminal_events_dropped_count,
            event,
        );
    }

    fn set_signal_state(&mut self, signal_state: FrontendSignalState) {
        if signal_state != FrontendSignalState::Locked {
            self.stream_id_list = if signal_state != FrontendSignalState::Unknown
                && (self.signal_state == FrontendSignalState::Locked
                    || matches!(self.stream_id_list, StreamIdListState::LockLost))
            {
                StreamIdListState::LockLost
            } else {
                StreamIdListState::Pending
            };
            self.tune_lock_qualified = false;
        } else if matches!(self.stream_id_list, StreamIdListState::LockLost) {
            self.stream_id_list = StreamIdListState::Pending;
        }
        self.signal_state = signal_state;
    }

    pub fn record_stream_id_list(
        &mut self,
        generation: u64,
        stream_ids: Vec<i32>,
    ) -> Result<(), HalError> {
        if generation != self.generation
            || !matches!(self.phase, FrontendPhase::Tuning | FrontendPhase::Scanning)
            || self.signal_state != FrontendSignalState::Locked
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stream-id list requires the current locked frontend generation",
            ));
        }
        if stream_ids.is_empty() || stream_ids.iter().any(|id| !(1..=0xffff).contains(id)) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "TMCC stream-id list must contain nonzero 16-bit values",
            ));
        }
        self.stream_id_list = StreamIdListState::Committed(stream_ids);
        Ok(())
    }

    pub fn fence_for_worker_replacement(&mut self, generation: u64) -> Result<(), HalError> {
        let previous_generation = self.generation;
        let can_continue = previous_generation.checked_add(1) == Some(generation)
            && self
                .locked_scan_continuation_request(previous_generation)
                .is_some();
        self.commit_generation(generation)?;
        if !can_continue {
            self.discard_scan_operation();
        }
        self.clear_live_reader_descriptor();
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.phase = FrontendPhase::StartPending;
        Ok(())
    }

    // 終端後のIdleと開始待ちのIdleを区別し、同じ世代を再発行しない。
    fn accepts_fenced_operation_start(&self, generation: u64) -> bool {
        self.phase == FrontendPhase::StartPending
            && generation == self.generation
            && self.live_reader_descriptor.is_none()
    }

    pub fn mark_worker_stop_pending_failure(
        &mut self,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        if generation != self.generation || self.live_reader_descriptor.is_some() {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "worker-stop failure requires the matching fenced frontend generation",
            ));
        }
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.mark_failed(error);
        Ok(())
    }

    pub fn commit_tune_after_fence(
        &mut self,
        generation: u64,
        reader: FrontendLiveReaderDescriptor,
        request: FrontendTuneRequest,
    ) -> Result<(), HalError> {
        if !self.accepts_fenced_operation_start(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "tune commit requires the matching unused fenced frontend generation",
            ));
        }
        self.live_reader_descriptor = Some(reader);
        self.active_tune_request = Some(request);
        self.scan_session = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.last_error = None;
        self.mark_tuning();
        Ok(())
    }

    pub fn commit_scan_after_fence(
        &mut self,
        generation: u64,
        reader: FrontendLiveReaderDescriptor,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        if !self.accepts_fenced_operation_start(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan commit requires the matching unused fenced frontend generation",
            ));
        }
        let session = FrontendScanSession::start(generation, scan_request, candidates)?;
        self.live_reader_descriptor = Some(reader);
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.last_error = None;
        self.mark_scanning();
        self.scan_session = Some(session);
        Ok(())
    }

    pub fn record_backend_failure_diagnostic(
        &mut self,
        generation: u64,
        backend: FrontendBackendKind,
        error: HalError,
    ) -> Result<(), HalError> {
        self.record_backend_failure_diagnostic_context(generation, backend, None, error, None)
    }

    pub fn record_backend_failure_diagnostic_context(
        &mut self,
        generation: u64,
        backend: FrontendBackendKind,
        step: Option<BackendTuneStep>,
        primary_error: HalError,
        rollback_failure: Option<BackendTuneRollbackFailure>,
    ) -> Result<(), HalError> {
        if generation != self.generation || backend != self.backend_kind() {
            let failure = FrontendDiagnosticWriteFailure::BackendFailureTargetMismatch {
                frontend_id: self.frontend_id,
                requested_generation: generation,
                runtime_generation: self.generation,
                requested_backend: backend,
                runtime_backend: self.backend_kind(),
            };
            self.backend_failure_diagnostic_record_failure_count = self
                .backend_failure_diagnostic_record_failure_count
                .saturating_add(1);
            push_bounded(
                &mut self.diagnostic_write_failures,
                &mut self.diagnostic_write_failures_dropped_count,
                failure,
            );
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                failure.detail(),
            ));
        }

        let record = FrontendBackendFailureDiagnostic {
            frontend_id: self.frontend_id,
            generation,
            backend,
            step,
            primary_error,
            rollback_failure,
        };
        self.store_backend_failure_diagnostic(record);
        Ok(())
    }

    pub fn record_completed_backend_submit_failure(
        &mut self,
        failure: FrontendBackendSubmitFailure,
    ) -> Result<(), HalError> {
        if failure.generation > self.generation {
            return self.record_backend_failure_diagnostic_context(
                failure.generation,
                self.backend_kind(),
                failure.step,
                failure.error,
                failure.rollback_failure,
            );
        }
        // 回収が終わった旧試行の診断だけを保存し、現操作の世代・状態は変更しない。
        self.store_backend_failure_diagnostic(FrontendBackendFailureDiagnostic {
            frontend_id: self.frontend_id,
            generation: failure.generation,
            backend: self.backend_kind(),
            step: failure.step,
            primary_error: failure.error,
            rollback_failure: failure.rollback_failure,
        });
        Ok(())
    }

    fn store_backend_failure_diagnostic(&mut self, record: FrontendBackendFailureDiagnostic) {
        push_bounded(
            &mut self.backend_failure_diagnostics,
            &mut self.backend_failure_diagnostics_dropped_count,
            record,
        );
        #[cfg(target_os = "android")]
        if let Some(record) = self.backend_failure_diagnostics.last() {
            log::error!(
            "frontend backend失敗: frontend_id={} generation={} backend={:?} step={:?} primary_error={:?} rollback_failure={:?}",
            record.frontend_id,
            record.generation,
            record.backend,
            record.step,
            record.primary_error,
            record.rollback_failure
            );
        }
    }

    pub fn record_backend_activation_failure_after_commit(
        &mut self,
        generation: u64,
        error: HalError,
        backend_stopped: bool,
    ) -> Result<(), HalError> {
        if generation != self.generation
            || !matches!(self.phase, FrontendPhase::Tuning | FrontendPhase::Scanning)
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "backend activation failure requires the committed frontend generation",
            ));
        }
        self.live_reader_descriptor = None;
        self.active_tune_request = None;
        self.scan_session = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        if backend_stopped {
            self.last_error = Some(error);
            self.mark_idle();
        } else {
            self.mark_failed(error);
        }
        Ok(())
    }

    pub fn clear_live_reader_and_mark_idle(&mut self) {
        self.discard_scan_operation();
        self.clear_live_reader_descriptor();
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.mark_idle();
    }

    pub fn mark_stop_boundary_failed(&mut self, kind: FrontendWorkerKind, error: HalError) {
        // 世代遮断済みの停止ではIdle成功を公開せず元の境界失敗を保持する。
        self.mark_failed(error);
        self.phase = FrontendPhase::FailedBoundary(kind);
    }

    pub fn stop_boundary_failure(&self) -> Option<(FrontendWorkerKind, &HalError)> {
        match self.phase {
            FrontendPhase::FailedBoundary(kind) => {
                self.last_error.as_ref().map(|error| (kind, error))
            }
            _ => None,
        }
    }

    pub fn clear_live_reader_and_mark_closing(&mut self) {
        self.clear_live_reader_descriptor();
        self.set_signal_state(FrontendSignalState::Unknown);
        self.mark_closing();
    }

    pub fn record_signal_state(
        &mut self,
        generation: u64,
        signal_state: FrontendSignalState,
    ) -> Result<(), HalError> {
        if generation != self.generation {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend signal state generation must match frontend runtime generation",
            ));
        }
        self.set_signal_state(signal_state);
        Ok(())
    }

    pub fn record_tune_lock_qualified(&mut self, generation: u64) -> Result<(), HalError> {
        if generation != self.generation
            || !matches!(self.phase, FrontendPhase::Tuning)
            || self.signal_state != FrontendSignalState::Locked
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "tune lock qualification requires the current locked tune generation",
            ));
        }
        self.tune_lock_qualified = true;
        Ok(())
    }

    pub fn record_live_pump_progress(
        &mut self,
        generation: u64,
        progress: Arc<FrontendLivePumpProgress>,
    ) -> Result<(), HalError> {
        if generation < self.generation {
            // 正常な再選局競合: 旧世代の診断を新世代の失敗へ昇格させない。
            return Ok(());
        }
        if generation > self.generation {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "live pump progress generation is in the future",
            ));
        }
        // 停止・START失敗では既存pump ownerの解放だけで診断参照も消える。
        self.active_live_pump_progress = Some(Arc::downgrade(&progress));
        Ok(())
    }

    pub fn record_live_pump_report(
        &mut self,
        generation: u64,
        report: FrontendLivePumpReport,
        cancel_reason: Option<FrontendWorkerCancelReason>,
    ) -> Result<(), HalError> {
        // ワーカー置換で世代を進めた後に旧ワーカーのライブ搬送終了報告が到着し得る。
        // 旧世代の診断は現世代の状態へ反映せず破棄する。
        if generation < self.generation {
            return Ok(());
        }
        if generation > self.generation {
            let failure = FrontendDiagnosticWriteFailure::LivePumpReportGenerationMismatch {
                report_generation: generation,
                runtime_generation: self.generation,
            };
            push_bounded(
                &mut self.diagnostic_write_failures,
                &mut self.diagnostic_write_failures_dropped_count,
                failure,
            );
            let error = HalError::internal(HalInternalKind::InvariantViolation, failure.detail());
            self.last_error = Some(error.clone());
            return Err(error);
        }
        self.active_live_pump_progress = None;
        push_bounded(
            &mut self.live_pump_reports,
            &mut self.live_pump_reports_dropped_count,
            FrontendLivePumpDiagnostic::from_report(generation, report, cancel_reason),
        );
        Ok(())
    }

    fn scan_session_for_current_operation(
        &mut self,
        generation: u64,
        allowed_phases: &[FrontendScanPhase],
    ) -> Result<&mut FrontendScanSession, HalError> {
        let accepts_generation = self.should_accept_terminal_event(generation);
        let state = self.phase;
        let has_reader = self.live_reader_descriptor.is_some();
        self.scan_session
            .as_mut()
            .filter(|session| {
                accepts_generation
                    && session.generation() == generation
                    && allowed_phases.contains(&session.phase())
                    && match (state, session.phase()) {
                        (FrontendPhase::Scanning, FrontendScanPhase::Running) => true,
                        (
                            FrontendPhase::Idle | FrontendPhase::StartPending,
                            FrontendScanPhase::LockedReported,
                        ) => !has_reader,
                        // 最終候補のEND確定後は配送失敗を記録できる。
                        (
                            FrontendPhase::Idle | FrontendPhase::StartPending,
                            FrontendScanPhase::Completed,
                        ) => true,
                        _ => false,
                    }
            })
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "走査の世代・状態・段階が現在の操作と一致しません",
                )
            })
    }

    pub fn cancel_scan_session(
        &mut self,
        generation: u64,
        reason: FrontendWorkerCancelReason,
    ) -> Result<(), HalError> {
        let session = self.scan_session_for_current_operation(
            generation,
            &[
                FrontendScanPhase::Running,
                FrontendScanPhase::LockedReported,
            ],
        )?;
        session.cancel(reason);
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanCancelled,
            reason: reason.into(),
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn mark_scan_session_backend_failed(&mut self, generation: u64) -> Result<(), HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        session.fail_backend();
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.last_error = Some(HalError::internal(
            HalInternalKind::InvariantViolation,
            "scan backend failure",
        ));
        self.phase = FrontendPhase::Failed;
        Ok(())
    }

    pub fn mark_scan_submit_rejected_after_boundary(
        &mut self,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        session.fail_backend();
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanEnd,
            reason: FrontendTerminalEventReason::BackendFailure,
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.last_error = Some(error);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn advance_scan_session_after_candidate(
        &mut self,
        generation: u64,
    ) -> Result<Option<FrontendTuneRequest>, HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        let next = session.advance_after_candidate()?.cloned();
        self.set_signal_state(FrontendSignalState::Unknown);
        if next.is_none() {
            self.record_terminal_event(FrontendTerminalEvent {
                generation,
                kind: FrontendTerminalEventKind::ScanEnd,
                reason: FrontendTerminalEventReason::End,
            });
            self.phase = FrontendPhase::Idle;
        }
        Ok(next)
    }

    pub fn mark_scan_session_locked_reported(&mut self, generation: u64) -> Result<(), HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        session.mark_locked_reported()?;
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn complete_locked_scan_continuation_after_fence(
        &mut self,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        if !self.accepts_fenced_operation_start(generation)
            || !generation
                .checked_sub(1)
                .is_some_and(|previous_generation| {
                    self.has_locked_scan_continuation(previous_generation, &scan_request)
                })
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "fenced scan continuation requires the matching locked-report session",
            ));
        }
        let mut session = FrontendScanSession::start(generation, scan_request, candidates)?;
        session.complete();
        self.scan_session = Some(session);
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanEnd,
            reason: FrontendTerminalEventReason::End,
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn mark_tune_worker_failed(
        &mut self,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        if !self.should_accept_terminal_event(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stale tune failure generation cannot be recorded",
            ));
        }
        if !matches!(self.phase, FrontendPhase::Tuning) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "tune failure can only be recorded for the active tune generation",
            ));
        }
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::TuneFailed,
            reason: FrontendTerminalEventReason::BackendFailure,
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.mark_failed(error);
        Ok(())
    }

    pub fn mark_tune_no_signal(&mut self, generation: u64) -> Result<(), HalError> {
        if !self.should_accept_terminal_event(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stale tune no-signal generation cannot be recorded",
            ));
        }
        if !matches!(self.phase, FrontendPhase::Tuning) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "tune no-signal requires the active tune generation",
            ));
        }
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::TuneNoSignal,
            reason: FrontendTerminalEventReason::NoSignal,
        });
        self.live_reader_descriptor = None;
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::NoSignal);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn mark_scan_session_callback_failed(&mut self, generation: u64) -> Result<(), HalError> {
        let session = self.scan_session_for_current_operation(
            generation,
            &[
                FrontendScanPhase::Running,
                FrontendScanPhase::LockedReported,
                FrontendScanPhase::Completed,
            ],
        )?;
        session.fail_callback();
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanEnd,
            reason: FrontendTerminalEventReason::CallbackFailure,
        });
        self.last_error = Some(HalError::callback_failed(
            "IFrontendCallback.onScanMessage",
            "scan callback delivery failed",
        ));
        self.set_signal_state(FrontendSignalState::Unknown);
        self.phase = FrontendPhase::Idle;
        Ok(())
    }

    pub fn last_terminal_event(&self) -> Option<FrontendTerminalEvent> {
        self.terminal_events.last().copied()
    }
    pub fn last_error(&self) -> Option<&HalError> {
        self.last_error.as_ref()
    }

    #[cfg(test)]
    fn next_generation(&mut self) -> Result<u64, HalError> {
        let next = self.checked_next_generation()?;
        self.generation = next;
        Ok(next)
    }

    // 旧操作の遅延通知が状態を再確定しないよう、操作を失効させる。
    // 取消し・失敗の履歴と旧世代の完了履歴、確定済みの終端事象は保持する。
    fn discard_scan_operation(&mut self) {
        if self.phase == FrontendPhase::StartPending {
            self.phase = FrontendPhase::Idle;
        }
        if self.active_scan_session().is_some_and(|session| {
            matches!(
                session.phase(),
                FrontendScanPhase::Running | FrontendScanPhase::LockedReported
            ) || (session.generation() == self.generation
                && session.phase() == FrontendScanPhase::Completed)
        }) {
            self.scan_session = None;
        }
    }

    fn mark_tuning(&mut self) {
        self.discard_scan_operation();
        self.phase = FrontendPhase::Tuning;
    }
    fn mark_scanning(&mut self) {
        self.discard_scan_operation();
        self.phase = FrontendPhase::Scanning;
    }
    pub(crate) fn mark_idle(&mut self) {
        self.phase = FrontendPhase::Idle;
    }
    pub(crate) fn mark_closing(&mut self) {
        self.discard_scan_operation();
        self.phase = FrontendPhase::Closing;
    }
    pub(crate) fn clear_live_reader_descriptor(&mut self) {
        self.live_reader_descriptor = None;
    }
    pub(crate) fn mark_failed(&mut self, error: HalError) {
        self.discard_scan_operation();
        self.last_error = Some(error);
        self.phase = FrontendPhase::Failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::FrontendLiveReaderDescriptor;
    use crate::{FrontendScanPhase, FrontendScanTerminalReason, FrontendWorkerKind};
    use maleicacid_tuner_hal2_common::FrontendDevicePath;

    fn test_runtime(frontend_id: i32, backend: FrontendBackendKind) -> FrontendRuntime {
        FrontendRuntime::new_with_frontend_control_fd(
            frontend_id,
            FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/test-frontend")),
        )
    }

    #[test]
    fn runtime_owns_backend_kind_generation_and_reader() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        assert_eq!(runtime.backend_kind(), FrontendBackendKind::Px4CharDevice);
        let generation = runtime.checked_next_generation().unwrap();
        runtime.fence_for_worker_replacement(generation).unwrap();
        runtime
            .commit_tune_after_fence(
                generation,
                scan_notification_test_reader(),
                test_tune_request(),
            )
            .unwrap();
        assert_eq!(runtime.state(), FrontendRuntimeState::Tuning { generation });
        assert!(runtime.live_reader_descriptor().is_some());
    }

    #[test]
    fn stop_boundary_failure_belongs_to_failed_operation_until_next_boundary() {
        let error = HalError::Unsupported("demux boundary failure");
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for close in [false, true] {
                let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                runtime.fence_for_worker_replacement(1).unwrap();
                runtime.mark_stop_boundary_failed(kind, error.clone());
                assert_eq!(runtime.state(), FrontendRuntimeState::Failed);
                assert_eq!(runtime.stop_boundary_failure(), Some((kind, &error)));
                if close {
                    runtime.clear_live_reader_and_mark_closing();
                    assert_eq!(runtime.state(), FrontendRuntimeState::Closing);
                } else {
                    runtime.fence_for_worker_replacement(2).unwrap();
                    assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
                }
                assert_eq!(runtime.stop_boundary_failure(), None);
            }
        }
    }

    #[test]
    fn frontend_generation_overflow_is_error_not_saturated() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.generation = u64::MAX;
        assert!(runtime.next_generation().is_err());
        assert_eq!(runtime.generation(), u64::MAX);
        assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
    }

    #[test]
    fn checked_next_generation_does_not_commit_state() {
        let runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        assert_eq!(runtime.checked_next_generation().unwrap(), 1);
        assert_eq!(runtime.generation(), 0);
        assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
    }

    #[test]
    fn live_pump_diagnostic_retains_saturation_and_retry_counters() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        let before = runtime.snapshot();
        runtime
            .record_live_pump_report(
                runtime.generation(),
                FrontendLivePumpReport {
                    malformed_bytes: u64::MAX,
                    malformed_byte_counter_saturated: true,
                    read_retries: u64::MAX,
                    read_retry_counter_saturated: true,
                    ..FrontendLivePumpReport::default()
                },
                None,
            )
            .unwrap();
        let snapshot = runtime.snapshot();
        let diagnostic = &snapshot.live_pump_reports[0];
        assert_eq!(diagnostic.generation, before.generation);
        assert_eq!(diagnostic.malformed_bytes, u64::MAX);
        assert!(diagnostic.malformed_byte_counter_saturated);
        assert_eq!(diagnostic.read_retries, u64::MAX);
        assert!(diagnostic.read_retry_counter_saturated);
        assert_eq!(snapshot.state, before.state);
        assert_eq!(snapshot.last_error, before.last_error);
    }

    #[test]
    fn live_pump_report_is_recorded_as_frontend_diagnostic() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning();
        runtime
            .record_live_pump_report(
                1,
                FrontendLivePumpReport {
                    packets_delivered: 3,
                    malformed_bytes: 2,
                    malformed_byte_counter_saturated: false,
                    read_retries: 0,
                    would_block_retries: 0,
                    packet_counter_saturated: false,
                    would_block_counter_saturated: false,
                    read_retry_counter_saturated: false,
                    stopped_by_cancel: false,
                    reached_eof: true,
                },
                None,
            )
            .unwrap();
        let report = &runtime.live_pump_reports()[0];
        assert_eq!(report.packets_delivered, 3);
        assert_eq!(report.malformed_bytes, 2);
        assert_eq!(report.cancel_reason, None);
        assert_eq!(report.terminal_reason, FrontendLivePumpTerminalReason::Eof);
        assert_eq!(report.join_result, FrontendLivePumpJoinResult::Joined);
    }

    #[test]
    fn live_pump_report_records_cancel_reason_and_malformed_count() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(3).unwrap();
        runtime.mark_tuning();
        runtime
            .record_live_pump_report(
                3,
                FrontendLivePumpReport {
                    packets_delivered: 5,
                    malformed_bytes: 9,
                    malformed_byte_counter_saturated: false,
                    read_retries: 0,
                    would_block_retries: 0,
                    packet_counter_saturated: false,
                    would_block_counter_saturated: false,
                    read_retry_counter_saturated: false,
                    stopped_by_cancel: true,
                    reached_eof: false,
                },
                Some(FrontendWorkerCancelReason::SupersededByNewRequest),
            )
            .unwrap();
        let report = &runtime.live_pump_reports()[0];
        assert_eq!(report.packets_delivered, 5);
        assert_eq!(report.malformed_bytes, 9);
        assert_eq!(
            report.cancel_reason,
            Some(FrontendWorkerCancelReason::SupersededByNewRequest)
        );
        assert_eq!(
            report.terminal_reason,
            FrontendLivePumpTerminalReason::Cancelled
        );
    }

    #[test]
    fn stale_live_pump_report_is_discarded_without_mutating_current_generation() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(2).unwrap();
        runtime.mark_tuning();
        let before = runtime.snapshot();
        runtime
            .record_live_pump_report(
                1,
                FrontendLivePumpReport {
                    packets_delivered: 0,
                    malformed_bytes: 4,
                    malformed_byte_counter_saturated: false,
                    read_retries: 0,
                    would_block_retries: 0,
                    packet_counter_saturated: false,
                    would_block_counter_saturated: false,
                    read_retry_counter_saturated: false,
                    stopped_by_cancel: true,
                    reached_eof: false,
                },
                Some(FrontendWorkerCancelReason::SupersededByNewRequest),
            )
            .unwrap();
        assert_eq!(runtime.snapshot(), before);
    }

    #[test]
    fn future_live_pump_report_write_failure_is_diagnostic_not_silent() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(2).unwrap();
        runtime.mark_tuning();
        let result = runtime.record_live_pump_report(
            3,
            FrontendLivePumpReport {
                packets_delivered: 0,
                malformed_bytes: 4,
                malformed_byte_counter_saturated: false,
                read_retries: 0,
                would_block_retries: 0,
                packet_counter_saturated: false,
                would_block_counter_saturated: false,
                read_retry_counter_saturated: false,
                stopped_by_cancel: true,
                reached_eof: false,
            },
            Some(FrontendWorkerCancelReason::StopRequested),
        );
        assert!(result.is_err());
        assert_eq!(
            runtime.diagnostic_write_failures(),
            &[
                FrontendDiagnosticWriteFailure::LivePumpReportGenerationMismatch {
                    report_generation: 3,
                    runtime_generation: 2,
                }
            ]
        );
        assert!(matches!(
            runtime.last_error(),
            Some(HalError::Internal { .. })
        ));
    }

    #[test]
    fn frontend_runtime_diagnostic_histories_are_bounded() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning();
        for _ in 0..(FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY + 3) {
            runtime
                .record_live_pump_report(
                    1,
                    FrontendLivePumpReport {
                        packets_delivered: 1,
                        malformed_bytes: 0,
                        malformed_byte_counter_saturated: false,
                        read_retries: 0,
                        would_block_retries: 0,
                        packet_counter_saturated: false,
                        would_block_counter_saturated: false,
                        read_retry_counter_saturated: false,
                        stopped_by_cancel: false,
                        reached_eof: true,
                    },
                    None,
                )
                .unwrap();
        }
        assert_eq!(
            runtime.live_pump_reports().len(),
            FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY
        );
        assert_eq!(runtime.live_pump_reports_dropped_count(), 3);
    }

    #[test]
    fn backend_failure_diagnostic_is_backend_scoped_and_preserves_error() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        let error = HalError::IoctlFailed {
            backend: "px4",
            path: Some(std::path::PathBuf::from("/dev/px4video0")),
            op: "PTX_SET_CHANNEL",
            errno: 5,
        };
        runtime
            .record_backend_failure_diagnostic(1, FrontendBackendKind::Px4CharDevice, error.clone())
            .unwrap();

        let (px4_records, px4_dropped, px4_record_failures) =
            runtime.backend_failure_diagnostic_snapshot(FrontendBackendKind::Px4CharDevice);
        assert_eq!(
            px4_records,
            vec![FrontendBackendFailureDiagnostic {
                frontend_id: 7,
                generation: 1,
                backend: FrontendBackendKind::Px4CharDevice,
                step: None,
                primary_error: error,
                rollback_failure: None,
            }]
        );
        assert_eq!(px4_dropped, 0);
        assert_eq!(px4_record_failures, 0);

        let (dvb_records, dvb_dropped, dvb_record_failures) =
            runtime.backend_failure_diagnostic_snapshot(FrontendBackendKind::LinuxDvb);
        assert!(dvb_records.is_empty());
        assert_eq!(dvb_dropped, 0);
        assert_eq!(dvb_record_failures, 0);
    }

    #[test]
    fn backend_failure_diagnostics_are_bounded() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        for errno in 0..(FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY + 3) {
            runtime
                .record_backend_failure_diagnostic(
                    1,
                    FrontendBackendKind::Px4CharDevice,
                    HalError::IoctlFailed {
                        backend: "px4",
                        path: Some(std::path::PathBuf::from("/dev/px4video0")),
                        op: "PTX_SET_CHANNEL",
                        errno: errno as i32,
                    },
                )
                .unwrap();
        }

        let (records, dropped, record_failures) =
            runtime.backend_failure_diagnostic_snapshot(FrontendBackendKind::Px4CharDevice);
        assert_eq!(records.len(), FRONTEND_RUNTIME_DIAGNOSTIC_CAPACITY);
        assert_eq!(dropped, 3);
        assert_eq!(record_failures, 0);
    }

    #[test]
    fn backend_failure_diagnostic_preserves_primary_and_rollback_context() {
        for (frontend_id, backend, path, op) in [
            (
                7,
                FrontendBackendKind::Px4CharDevice,
                "/dev/px4video0",
                "PTX_SET_CHANNEL",
            ),
            (
                8,
                FrontendBackendKind::LinuxDvb,
                "/dev/dvb/adapter0/frontend0",
                "FE_SET_PROPERTY",
            ),
        ] {
            let mut runtime = test_runtime(frontend_id, backend);
            runtime.commit_generation(1).unwrap();
            let primary_error = HalError::IoctlFailed {
                backend: if backend == FrontendBackendKind::Px4CharDevice {
                    "px4"
                } else {
                    "dvb"
                },
                path: Some(std::path::PathBuf::from(path)),
                op,
                errno: 5,
            };
            let rollback_failure = BackendTuneRollbackFailure {
                step: crate::BackendTuneRollbackStep::RollbackRestorePreviousState,
                error: HalError::IoctlFailed {
                    backend: if backend == FrontendBackendKind::Px4CharDevice {
                        "px4"
                    } else {
                        "dvb"
                    },
                    path: Some(std::path::PathBuf::from(path)),
                    op: "rollback",
                    errno: 16,
                },
            };
            runtime
                .record_backend_failure_diagnostic_context(
                    1,
                    backend,
                    Some(BackendTuneStep::ApplyChannel),
                    primary_error.clone(),
                    Some(rollback_failure.clone()),
                )
                .unwrap();
            let (records, _, _) = runtime.backend_failure_diagnostic_snapshot(backend);
            assert_eq!(records[0].frontend_id, frontend_id);
            assert_eq!(records[0].step, Some(BackendTuneStep::ApplyChannel));
            assert_eq!(records[0].primary_error, primary_error);
            assert_eq!(records[0].rollback_failure, Some(rollback_failure));
            let other_backend = match backend {
                FrontendBackendKind::LinuxDvb => FrontendBackendKind::Px4CharDevice,
                FrontendBackendKind::Px4CharDevice => FrontendBackendKind::LinuxDvb,
            };
            assert_eq!(
                runtime.backend_failure_diagnostic_snapshot(other_backend),
                (Vec::new(), 0, 0)
            );
        }
    }

    #[test]
    fn delayed_submit_diagnostic_preserves_old_generation_without_changing_current_state() {
        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            let mut runtime = test_runtime(7, backend);
            runtime.commit_generation(2).unwrap();
            let before = runtime.snapshot();
            let failure = FrontendBackendSubmitFailure {
                generation: 1,
                error: HalError::cleanup_failed("submit", "primary"),
                rollback_succeeded: false,
                step: Some(BackendTuneStep::ApplyChannel),
                rollback_failure: Some(BackendTuneRollbackFailure {
                    step: crate::BackendTuneRollbackStep::RollbackRestorePreviousState,
                    error: HalError::cleanup_failed("rollback", "secondary"),
                }),
            };
            runtime
                .record_completed_backend_submit_failure(failure.clone())
                .unwrap();
            let (records, dropped, record_failures) =
                runtime.backend_failure_diagnostic_snapshot(backend);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].generation, 1);
            assert_eq!(records[0].step, failure.step);
            assert_eq!(records[0].primary_error, failure.error);
            assert_eq!(records[0].rollback_failure, failure.rollback_failure);
            assert_eq!((dropped, record_failures), (0, 0));
            assert_eq!(runtime.snapshot(), before);
            assert!(runtime
                .record_completed_backend_submit_failure(FrontendBackendSubmitFailure {
                    generation: 3,
                    ..failure
                })
                .is_err());
            let (records, _, record_failures) =
                runtime.backend_failure_diagnostic_snapshot(backend);
            assert_eq!(records.len(), 1);
            assert_eq!(record_failures, 1);
            let mut expected = before;
            expected.diagnostic_write_failures.push(
                FrontendDiagnosticWriteFailure::BackendFailureTargetMismatch {
                    frontend_id: 7,
                    requested_generation: 3,
                    runtime_generation: 2,
                    requested_backend: backend,
                    runtime_backend: backend,
                },
            );
            assert_eq!(runtime.snapshot(), expected);
        }
    }

    #[test]
    fn backend_failure_diagnostic_mismatch_does_not_cross_namespaces() {
        use FrontendBackendKind::{LinuxDvb, Px4CharDevice};
        for (backend, other_backend, other_name, other_path, other_op) in [
            (
                Px4CharDevice,
                LinuxDvb,
                "dvb",
                "/dev/dvb/adapter0/frontend0",
                "FE_SET_PROPERTY",
            ),
            (
                LinuxDvb,
                Px4CharDevice,
                "px4",
                "/dev/px4video0",
                "PTX_SET_CHANNEL",
            ),
        ] {
            let mut runtime = test_runtime(7, backend);
            runtime.commit_generation(1).unwrap();
            assert!(runtime
                .record_backend_failure_diagnostic(
                    1,
                    other_backend,
                    HalError::IoctlFailed {
                        backend: other_name,
                        path: Some(std::path::PathBuf::from(other_path)),
                        op: other_op,
                        errno: 5,
                    },
                )
                .is_err());
            let (records, dropped, record_failures) =
                runtime.backend_failure_diagnostic_snapshot(backend);
            assert!(records.is_empty());
            assert_eq!((dropped, record_failures), (0, 1));
            assert_eq!(
                runtime.backend_failure_diagnostic_snapshot(other_backend),
                (Vec::new(), 0, 0)
            );
            assert_eq!(
                runtime.diagnostic_write_failures(),
                &[
                    FrontendDiagnosticWriteFailure::BackendFailureTargetMismatch {
                        frontend_id: 7,
                        requested_generation: 1,
                        runtime_generation: 1,
                        requested_backend: other_backend,
                        runtime_backend: backend,
                    }
                ]
            );
        }
    }

    #[test]
    fn new_generation_invalidates_old_terminal_events() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        let request = test_tune_request();
        let scan_request = (
            maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
            request.clone(),
        );
        assert_eq!(runtime.generation(), 0);
        runtime.fence_for_worker_replacement(1).unwrap();
        assert_eq!(runtime.generation(), 1);
        runtime
            .commit_scan_after_fence(
                1,
                scan_notification_test_reader(),
                scan_request.clone(),
                vec![request.clone()],
            )
            .unwrap();
        assert!(runtime.should_accept_terminal_event(1));
        runtime.fence_for_worker_replacement(3).unwrap();
        assert_eq!(runtime.generation(), 3);
        assert_eq!(runtime.snapshot().terminal_event_min_generation, 3);
        assert!(!runtime.should_accept_terminal_event(1));
        assert!(!runtime.should_accept_terminal_event(2));
        assert!(!runtime.should_accept_terminal_event(4));
        assert!(runtime.should_accept_terminal_event(3));
        runtime
            .commit_scan_after_fence(
                3,
                scan_notification_test_reader(),
                scan_request,
                vec![request],
            )
            .unwrap();
        assert_eq!(runtime.generation(), 3);
        assert!(runtime.should_accept_terminal_event(3));
    }

    #[test]
    fn new_generation_rejects_stale_signal_readback() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning();
        runtime.commit_generation(2).unwrap();
        runtime.mark_tuning();

        assert!(runtime
            .record_signal_state(1, FrontendSignalState::Locked)
            .is_err());
        assert_eq!(
            runtime.snapshot().signal_state,
            FrontendSignalState::Unknown
        );
    }

    #[test]
    fn stream_id_list_is_generation_bound_and_cleared_on_lock_loss() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning();
        assert!(runtime.record_stream_id_list(1, vec![0x4010]).is_err());
        runtime
            .record_signal_state(1, FrontendSignalState::Locked)
            .unwrap();
        runtime
            .record_stream_id_list(1, vec![0x4010, 0x4011])
            .unwrap();
        assert_eq!(runtime.stream_id_list(), Some(&[0x4010, 0x4011][..]));
        runtime
            .record_signal_state(1, FrontendSignalState::NoSignal)
            .unwrap();
        assert_eq!(runtime.stream_id_list(), None);

        let first = FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: None,
            symbol_rate: Some(28_860_000),
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let second = FrontendTuneRequest {
            frequency: 1_087_840_000,
            ..first.clone()
        };
        runtime.fence_for_worker_replacement(2).unwrap();
        runtime
            .commit_scan_after_fence(
                2,
                scan_notification_test_reader(),
                (
                    maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                    first.clone(),
                ),
                vec![first, second.clone()],
            )
            .unwrap();
        assert_eq!(runtime.stream_id_list(), None);
        assert!(runtime.stream_id_list_pending());
        runtime
            .record_signal_state(2, FrontendSignalState::Locked)
            .unwrap();
        assert!(runtime.record_stream_id_list(1, vec![0x4030]).is_err());
        runtime.record_stream_id_list(2, vec![0x4030]).unwrap();
        assert_eq!(runtime.stream_id_list(), Some(&[0x4030][..]));
        assert!(!runtime.stream_id_list_pending());
        assert_eq!(
            runtime.advance_scan_session_after_candidate(2).unwrap(),
            Some(second)
        );
        assert_eq!(runtime.stream_id_list(), None);
        assert!(runtime.stream_id_list_pending());
    }

    #[test]
    fn tune_lock_qualification_is_generation_bound_and_cleared_on_lock_loss() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        let request = FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Required(
                    true,
                ),
        };
        runtime.fence_for_worker_replacement(1).unwrap();
        runtime
            .commit_tune_after_fence(1, scan_notification_test_reader(), request.clone())
            .unwrap();
        runtime
            .record_signal_state(1, FrontendSignalState::Locked)
            .unwrap();
        assert!(!runtime.snapshot().tune_lock_qualified);

        runtime.record_tune_lock_qualified(1).unwrap();
        assert!(runtime.snapshot().tune_lock_qualified);

        runtime
            .record_signal_state(1, FrontendSignalState::NoSignal)
            .unwrap();
        assert!(!runtime.snapshot().tune_lock_qualified);

        runtime.fence_for_worker_replacement(2).unwrap();
        runtime
            .commit_tune_after_fence(2, scan_notification_test_reader(), request)
            .unwrap();
        runtime
            .record_signal_state(2, FrontendSignalState::Locked)
            .unwrap();
        assert!(runtime.record_tune_lock_qualified(1).is_err());
        assert!(!runtime.snapshot().tune_lock_qualified);
    }

    #[test]
    fn active_scan_cancel_records_terminal_diagnostic() {
        let (mut runtime, _, _) = scan_notification_test_runtime(true, 1);
        runtime
            .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
            .unwrap();
        assert_eq!(
            runtime.last_terminal_event(),
            Some(FrontendTerminalEvent {
                generation: 1,
                kind: FrontendTerminalEventKind::ScanCancelled,
                reason: FrontendTerminalEventReason::StopRequested,
            }),
        );
    }

    #[test]
    fn stale_scan_cancel_is_rejected() {
        let (mut runtime, scan_request, candidates) = scan_notification_test_runtime(true, 1);
        runtime.fence_for_worker_replacement(2).unwrap();
        runtime
            .commit_scan_after_fence(2, scan_notification_test_reader(), scan_request, candidates)
            .unwrap();
        let before = runtime.snapshot();
        assert!(runtime
            .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
    }

    #[test]
    fn scan_session_requires_matching_generation() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.fence_for_worker_replacement(1).unwrap();
        let request = maleicacid_tuner_hal2_common::FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let before = runtime.snapshot();
        assert!(runtime
            .commit_scan_after_fence(
                2,
                scan_notification_test_reader(),
                (
                    maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                    request.clone()
                ),
                vec![request.clone()]
            )
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        runtime
            .commit_scan_after_fence(
                1,
                scan_notification_test_reader(),
                (
                    maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                    request.clone(),
                ),
                vec![request],
            )
            .unwrap();
        assert_eq!(
            runtime.state(),
            FrontendRuntimeState::Scanning { generation: 1 }
        );
    }

    #[test]
    fn stale_live_pump_registration_does_not_fail_or_replace_new_generation() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.commit_generation(2).unwrap();
        let old = Arc::new(FrontendLivePumpProgress::default());
        assert!(runtime.record_live_pump_progress(1, old).is_ok());
        assert_eq!(runtime.snapshot().active_live_pump_progress, None);
        let current = Arc::new(FrontendLivePumpProgress::default());
        runtime
            .record_live_pump_progress(2, Arc::clone(&current))
            .unwrap();
        assert_eq!(
            runtime.snapshot().active_live_pump_progress,
            Some(current.snapshot())
        );
        assert!(runtime.record_live_pump_progress(3, current).is_err());
    }

    #[test]
    fn prepared_progress_reference_does_not_outlive_its_pump_owner() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        let prepared = Arc::new(FrontendLivePumpProgress::default());
        runtime
            .record_live_pump_progress(1, Arc::clone(&prepared))
            .unwrap();
        assert!(runtime.snapshot().active_live_pump_progress.is_some());
        drop(prepared);
        assert_eq!(runtime.snapshot().active_live_pump_progress, None);
    }

    #[test]
    fn live_pump_progress_is_visible_only_for_current_generation() {
        use std::sync::Arc;

        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        let progress = Arc::new(FrontendLivePumpProgress::default());
        runtime
            .record_live_pump_progress(1, Arc::clone(&progress))
            .unwrap();
        assert_eq!(
            runtime.snapshot().active_live_pump_progress,
            Some(FrontendLivePumpProgressSnapshot::default())
        );
        runtime.commit_generation(2).unwrap();
        assert_eq!(runtime.snapshot().active_live_pump_progress, None);
        assert!(runtime.record_live_pump_progress(1, progress).is_ok());
        assert_eq!(runtime.snapshot().active_live_pump_progress, None);
    }

    #[test]
    fn active_tune_failure_records_terminal_and_failed_state() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning();
        runtime
            .mark_tune_worker_failed(
                1,
                HalError::internal(HalInternalKind::InvariantViolation, "backend failed"),
            )
            .unwrap();
        assert_eq!(runtime.state(), FrontendRuntimeState::Failed);
        assert_eq!(
            runtime.last_terminal_event(),
            Some(FrontendTerminalEvent {
                generation: 1,
                kind: FrontendTerminalEventKind::TuneFailed,
                reason: FrontendTerminalEventReason::BackendFailure,
            }),
        );
    }

    #[test]
    fn locked_scan_continuation_requires_idle_without_live_reader_before_and_after_fence() {
        let request = maleicacid_tuner_hal2_common::FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let scan_request = (
            maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
            request.clone(),
        );
        let different_frequency = maleicacid_tuner_hal2_common::FrontendTuneRequest {
            frequency: 479_142_857,
            ..request.clone()
        };
        let different_auto = (
            maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
            different_frequency.clone(),
        );
        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            Valid,
            Closing,
            Failed,
            TuneReader,
            ScanReader,
            IdleReader,
        }

        for fenced in [false, true] {
            for boundary in [
                Boundary::Valid,
                Boundary::Closing,
                Boundary::Failed,
                Boundary::TuneReader,
                Boundary::ScanReader,
                Boundary::IdleReader,
            ] {
                let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                runtime.fence_for_worker_replacement(1).unwrap();
                runtime
                    .commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        vec![request.clone()],
                    )
                    .unwrap();
                runtime.mark_scan_session_locked_reported(1).unwrap();
                let generation = if fenced {
                    runtime.fence_for_worker_replacement(2).unwrap();
                    2
                } else {
                    1
                };
                match boundary {
                    Boundary::Valid => {}
                    Boundary::Closing => runtime.clear_live_reader_and_mark_closing(),
                    Boundary::Failed => runtime
                        .mark_worker_stop_pending_failure(
                            generation,
                            HalError::Unsupported("worker cleanup failure"),
                        )
                        .unwrap(),
                    Boundary::TuneReader | Boundary::ScanReader | Boundary::IdleReader => {
                        let reader = scan_notification_test_reader();
                        let kind = if matches!(boundary, Boundary::ScanReader) {
                            FrontendWorkerKind::Scan
                        } else {
                            FrontendWorkerKind::Tune
                        };
                        if fenced {
                            commit_test_worker(
                                &mut runtime,
                                generation,
                                reader,
                                kind,
                                &scan_request,
                                std::slice::from_ref(&request),
                            )
                            .unwrap();
                        } else {
                            let before = runtime.snapshot();
                            assert!(commit_test_worker(
                                &mut runtime,
                                generation,
                                reader.clone(),
                                kind,
                                &scan_request,
                                std::slice::from_ref(&request)
                            )
                            .is_err());
                            assert_eq!(runtime.snapshot(), before);
                            // 不正な状態の防御を独立に確認する試験内の注入。
                            runtime.live_reader_descriptor = Some(reader);
                            match kind {
                                FrontendWorkerKind::Tune => runtime.mark_tuning(),
                                FrontendWorkerKind::Scan => runtime.mark_scanning(),
                            }
                        }
                        if matches!(boundary, Boundary::IdleReader) {
                            // 状態とreaderを独立に検査するため、試験内だけで旧状態を再現する。
                            runtime.mark_idle();
                            let mut locked = FrontendScanSession::start(
                                1,
                                scan_request.clone(),
                                vec![request.clone()],
                            )
                            .unwrap();
                            locked.mark_locked_reported().unwrap();
                            runtime.scan_session = Some(locked);
                        }
                    }
                }
                let valid = matches!(boundary, Boundary::Valid);
                assert_eq!(
                    runtime.is_locked_scan_continuation(&scan_request),
                    !fenced && valid,
                    "{fenced} {boundary:?}"
                );
                let before = runtime.snapshot();
                let complete = FrontendRuntime::complete_locked_scan_continuation_after_fence;
                if valid {
                    let different_mode = (
                        maleicacid_tuner_hal2_common::FrontendScanMode::Blind,
                        request.clone(),
                    );
                    for (generation, scan_request, candidates) in [
                        (0, scan_request.clone(), vec![request.clone()]),
                        (1, scan_request.clone(), vec![request.clone()]),
                        (3, scan_request.clone(), vec![request.clone()]),
                        (2, scan_request.clone(), vec![]),
                        (2, different_mode, vec![request.clone()]),
                        (2, different_auto.clone(), vec![different_frequency.clone()]),
                    ] {
                        assert!(
                            complete(&mut runtime, generation, scan_request, candidates).is_err()
                        );
                        assert_eq!(runtime.snapshot(), before);
                    }
                }
                assert_eq!(
                    complete(&mut runtime, 2, scan_request.clone(), vec![request.clone()]).is_ok(),
                    fenced && valid,
                    "{fenced} {boundary:?}"
                );
                if fenced && valid {
                    assert_eq!(runtime.generation(), 2);
                    assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
                    assert_eq!(
                        runtime.active_scan_session().unwrap().phase(),
                        FrontendScanPhase::Completed
                    );
                    assert_eq!(
                        runtime
                            .terminal_events()
                            .iter()
                            .filter(|event| {
                                event.generation == 2
                                    && event.kind == FrontendTerminalEventKind::ScanEnd
                                    && event.reason == FrontendTerminalEventReason::End
                            })
                            .count(),
                        1
                    );
                    let completed = runtime.snapshot();
                    assert!(
                        complete(&mut runtime, 2, scan_request.clone(), vec![request.clone()])
                            .is_err()
                    );
                    assert_eq!(runtime.snapshot(), completed);
                } else {
                    assert_eq!(runtime.snapshot(), before);
                }
            }
        }
        for backend in [
            FrontendBackendKind::Px4CharDevice,
            FrontendBackendKind::LinuxDvb,
        ] {
            let mut runtime = test_runtime(7, backend);
            runtime.fence_for_worker_replacement(1).unwrap();
            runtime
                .commit_scan_after_fence(
                    1,
                    scan_notification_test_reader(),
                    scan_request.clone(),
                    vec![request.clone()],
                )
                .unwrap();
            runtime.mark_scan_session_locked_reported(1).unwrap();
            assert!(!runtime.is_locked_scan_continuation(&different_auto));
            runtime.fence_for_worker_replacement(2).unwrap();
            let before = runtime.snapshot();
            assert!(runtime
                .complete_locked_scan_continuation_after_fence(
                    2,
                    different_auto.clone(),
                    vec![different_frequency.clone()],
                )
                .is_err());
            assert_eq!(runtime.snapshot(), before);
            runtime
                .commit_scan_after_fence(
                    2,
                    scan_notification_test_reader(),
                    different_auto.clone(),
                    vec![different_frequency.clone()],
                )
                .unwrap();
            assert_eq!(
                runtime.state(),
                FrontendRuntimeState::Scanning { generation: 2 }
            );
            assert_eq!(
                runtime.active_scan_session().unwrap().scan_request(),
                &different_auto
            );
        }
        // 実際に旧継続を失った後、Idle復帰や次の世代fenceで復活しないことを照合する。
        for transition in [Boundary::Closing, Boundary::Failed, Boundary::IdleReader] {
            for restore_idle in [false, true] {
                let mut current = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                current.fence_for_worker_replacement(1).unwrap();
                current
                    .commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        vec![request.clone()],
                    )
                    .unwrap();
                current.mark_scan_session_locked_reported(1).unwrap();
                match transition {
                    Boundary::Closing => current.clear_live_reader_and_mark_closing(),
                    Boundary::Failed => current
                        .mark_worker_stop_pending_failure(
                            1,
                            HalError::Unsupported("worker cleanup failure"),
                        )
                        .unwrap(),
                    _ => current.clear_live_reader_and_mark_idle(),
                }
                if restore_idle {
                    current.clear_live_reader_and_mark_idle();
                    let before = current.snapshot();
                    assert!(!current.is_locked_scan_continuation(&scan_request));
                    assert!(current
                        .complete_locked_scan_continuation_after_fence(
                            2,
                            scan_request.clone(),
                            vec![request.clone()]
                        )
                        .is_err());
                    assert_eq!(current.snapshot(), before);
                }
                current.fence_for_worker_replacement(2).unwrap();
                let before = current.snapshot();
                assert!(
                    current
                        .complete_locked_scan_continuation_after_fence(
                            2,
                            scan_request.clone(),
                            vec![request.clone()]
                        )
                        .is_err(),
                    "{transition:?} {restore_idle}"
                );
                assert_eq!(current.snapshot(), before);
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum TuneEnd {
            NoSignal,
            SubmitRejected,
            Stop,
        }
        for fenced_install in [false, true] {
            for end in [TuneEnd::NoSignal, TuneEnd::SubmitRejected, TuneEnd::Stop] {
                let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                runtime.fence_for_worker_replacement(1).unwrap();
                runtime
                    .commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        vec![request.clone()],
                    )
                    .unwrap();
                runtime.mark_scan_session_locked_reported(1).unwrap();
                let reader = FrontendLiveReaderDescriptor::px4_from_control_fd(
                    7,
                    FrontendDevicePath::new("/dev/px4video0"),
                );
                if !fenced_install {
                    let before = runtime.snapshot();
                    assert!(runtime
                        .commit_tune_after_fence(2, reader.clone(), request.clone())
                        .is_err());
                    assert_eq!(runtime.snapshot(), before);
                }
                runtime.fence_for_worker_replacement(2).unwrap();
                runtime
                    .commit_tune_after_fence(2, reader, request.clone())
                    .unwrap();
                match end {
                    TuneEnd::NoSignal => runtime.mark_tune_no_signal(2).unwrap(),
                    TuneEnd::SubmitRejected => runtime
                        .record_backend_activation_failure_after_commit(
                            2,
                            HalError::Unsupported("tune submission failure"),
                            true,
                        )
                        .unwrap(),
                    TuneEnd::Stop => runtime.clear_live_reader_and_mark_idle(),
                }
                let before = runtime.snapshot();
                assert!(
                    runtime
                        .complete_locked_scan_continuation_after_fence(
                            2,
                            scan_request.clone(),
                            vec![request.clone()]
                        )
                        .is_err(),
                    "{fenced_install} {end:?}"
                );
                assert_eq!(runtime.snapshot(), before);
            }
        }
    }

    fn test_tune_request() -> FrontendTuneRequest {
        FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        }
    }

    fn scan_notification_test_runtime(
        with_reader: bool,
        count: usize,
    ) -> (
        FrontendRuntime,
        FrontendScanRequest,
        Vec<FrontendTuneRequest>,
    ) {
        let request = test_tune_request();
        let scan_request = (
            maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
            request.clone(),
        );
        let candidates = vec![request; count];
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.fence_for_worker_replacement(1).unwrap();
        runtime
            .commit_scan_after_fence(
                1,
                scan_notification_test_reader(),
                scan_request.clone(),
                candidates.clone(),
            )
            .unwrap();
        if !with_reader {
            // 読取り記述子が欠けた場合の防御を試験内で独立に検査する。
            runtime.clear_live_reader_descriptor();
        }
        (runtime, scan_request, candidates)
    }

    #[test]
    fn scan_advance_returns_the_next_owned_candidate_in_order() {
        for count in [1, 2, 3, 16] {
            let first = test_tune_request();
            let scan_request = (
                maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                first.clone(),
            );
            let candidates: Vec<_> = (0..count)
                .map(|index| {
                    let mut candidate = first.clone();
                    candidate.frequency += 6_000_000 * index;
                    candidate
                })
                .collect();
            let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
            runtime.fence_for_worker_replacement(1).unwrap();
            runtime
                .commit_scan_after_fence(
                    1,
                    scan_notification_test_reader(),
                    scan_request,
                    candidates.clone(),
                )
                .unwrap();
            for expected in candidates.iter().skip(1) {
                assert_eq!(
                    runtime
                        .advance_scan_session_after_candidate(1)
                        .unwrap()
                        .as_ref(),
                    Some(expected)
                );
            }
            assert_eq!(
                runtime.advance_scan_session_after_candidate(1).unwrap(),
                None
            );
            assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
            assert!(runtime.advance_scan_session_after_candidate(1).is_err());
        }
    }

    fn commit_test_worker(
        runtime: &mut FrontendRuntime,
        generation: u64,
        reader: FrontendLiveReaderDescriptor,
        kind: FrontendWorkerKind,
        scan_request: &FrontendScanRequest,
        candidates: &[FrontendTuneRequest],
    ) -> Result<(), HalError> {
        match kind {
            FrontendWorkerKind::Tune => {
                runtime.commit_tune_after_fence(generation, reader, scan_request.1.clone())
            }
            FrontendWorkerKind::Scan => runtime.commit_scan_after_fence(
                generation,
                reader,
                scan_request.clone(),
                candidates.to_vec(),
            ),
        }
    }

    fn scan_notification_test_reader() -> FrontendLiveReaderDescriptor {
        FrontendLiveReaderDescriptor::px4_from_control_fd(
            7,
            FrontendDevicePath::new("/dev/px4video0"),
        )
    }

    fn assert_scan_progress_notifications_rejected(runtime: &mut FrontendRuntime, generation: u64) {
        let before = runtime.snapshot();
        assert!(runtime
            .mark_scan_session_locked_reported(generation)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        assert!(runtime
            .advance_scan_session_after_candidate(generation)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        assert!(runtime
            .mark_scan_submit_rejected_after_boundary(generation, HalError::Unsupported("走査拒否"))
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        assert!(runtime
            .mark_scan_session_backend_failed(generation)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
    }

    fn assert_scan_notifications_rejected(runtime: &mut FrontendRuntime, generation: u64) {
        assert_scan_progress_notifications_rejected(runtime, generation);
        let before = runtime.snapshot();
        assert!(runtime
            .mark_scan_session_callback_failed(generation)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        assert!(runtime
            .cancel_scan_session(generation, FrontendWorkerCancelReason::StopRequested)
            .is_err());
        assert_eq!(runtime.snapshot(), before);
    }

    #[test]
    fn expired_running_scan_cannot_be_revived_by_late_notifications() {
        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            Closing,
            Idle,
            Failed,
            ClosingThenIdle,
            FailedThenIdle,
            TuneInstall,
            ScanInstall,
            ClosingThenScanInstall,
            Fence,
        }
        for with_reader in [false, true] {
            for count in [1, 2] {
                for boundary in [
                    Boundary::Closing,
                    Boundary::Idle,
                    Boundary::Failed,
                    Boundary::ClosingThenIdle,
                    Boundary::FailedThenIdle,
                    Boundary::TuneInstall,
                    Boundary::ScanInstall,
                    Boundary::ClosingThenScanInstall,
                    Boundary::Fence,
                ] {
                    let (mut runtime, scan_request, candidates) =
                        scan_notification_test_runtime(with_reader, count);
                    match boundary {
                        Boundary::Closing
                        | Boundary::ClosingThenIdle
                        | Boundary::ClosingThenScanInstall => {
                            runtime.clear_live_reader_and_mark_closing();
                            if matches!(boundary, Boundary::ClosingThenIdle) {
                                runtime.clear_live_reader_and_mark_idle();
                            } else if matches!(boundary, Boundary::ClosingThenScanInstall) {
                                let before = runtime.snapshot();
                                assert!(runtime
                                    .commit_scan_after_fence(
                                        1,
                                        scan_notification_test_reader(),
                                        scan_request.clone(),
                                        candidates.clone()
                                    )
                                    .is_err());
                                assert_eq!(runtime.snapshot(), before);
                            }
                        }
                        Boundary::Idle => runtime.clear_live_reader_and_mark_idle(),
                        Boundary::Failed | Boundary::FailedThenIdle => {
                            if with_reader {
                                runtime.clear_live_reader_and_mark_idle();
                            }
                            runtime
                                .mark_worker_stop_pending_failure(
                                    1,
                                    HalError::Unsupported("停止失敗"),
                                )
                                .unwrap();
                            if matches!(boundary, Boundary::FailedThenIdle) {
                                runtime.clear_live_reader_and_mark_idle();
                            }
                        }
                        Boundary::TuneInstall | Boundary::ScanInstall => {
                            let before = runtime.snapshot();
                            assert!(commit_test_worker(
                                &mut runtime,
                                1,
                                scan_notification_test_reader(),
                                if matches!(boundary, Boundary::TuneInstall) {
                                    FrontendWorkerKind::Tune
                                } else {
                                    FrontendWorkerKind::Scan
                                },
                                &scan_request,
                                &candidates
                            )
                            .is_err());
                            assert_eq!(runtime.snapshot(), before);
                            runtime.fence_for_worker_replacement(2).unwrap();
                            commit_test_worker(
                                &mut runtime,
                                2,
                                scan_notification_test_reader(),
                                if matches!(boundary, Boundary::TuneInstall) {
                                    FrontendWorkerKind::Tune
                                } else {
                                    FrontendWorkerKind::Scan
                                },
                                &scan_request,
                                &candidates,
                            )
                            .unwrap();
                        }
                        Boundary::Fence => runtime.fence_for_worker_replacement(2).unwrap(),
                    }
                    assert_scan_notifications_rejected(&mut runtime, 1);
                    assert!(
                        !runtime.is_locked_scan_continuation(&scan_request),
                        "{boundary:?}"
                    );
                    let before = runtime.snapshot();
                    if runtime.generation() == 1 {
                        assert!(runtime
                            .complete_locked_scan_continuation_after_fence(
                                2,
                                scan_request.clone(),
                                candidates.clone()
                            )
                            .is_err());
                        assert_eq!(runtime.snapshot(), before);
                        runtime.fence_for_worker_replacement(2).unwrap();
                    }
                    let before = runtime.snapshot();
                    assert!(runtime
                        .complete_locked_scan_continuation_after_fence(2, scan_request, candidates)
                        .is_err());
                    assert_eq!(runtime.snapshot(), before);
                }
            }
        }
    }

    #[test]
    fn terminal_scan_notifications_only_apply_to_the_current_operation_and_phase() {
        for with_reader in [false, true] {
            for phase in [
                FrontendScanPhase::Running,
                FrontendScanPhase::LockedReported,
                FrontendScanPhase::Completed,
                FrontendScanPhase::Cancelled,
                FrontendScanPhase::FailedBackend,
                FrontendScanPhase::FailedCallback,
            ] {
                // 正規の受付と失効後の同じ通知を同じ開始経路で比較する。
                for invalidated in [false, true] {
                    let (mut runtime, _, _) = scan_notification_test_runtime(with_reader, 2);
                    match phase {
                        FrontendScanPhase::Running => {}
                        FrontendScanPhase::LockedReported => {
                            runtime.mark_scan_session_locked_reported(1).unwrap()
                        }
                        FrontendScanPhase::Completed => {
                            assert!(runtime
                                .advance_scan_session_after_candidate(1)
                                .unwrap()
                                .is_some());
                            assert_eq!(runtime.active_scan_session().unwrap().current_index(), 1);
                            assert!(runtime
                                .advance_scan_session_after_candidate(1)
                                .unwrap()
                                .is_none());
                        }
                        FrontendScanPhase::Cancelled => runtime
                            .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
                            .unwrap(),
                        FrontendScanPhase::FailedBackend => runtime
                            .mark_scan_submit_rejected_after_boundary(
                                1,
                                HalError::Unsupported("走査拒否"),
                            )
                            .unwrap(),
                        FrontendScanPhase::FailedCallback => {
                            runtime.mark_scan_session_callback_failed(1).unwrap()
                        }
                        _ => panic!("試験対象外の走査段階"),
                    }
                    assert_eq!(runtime.active_scan_session().unwrap().phase(), phase);
                    let before = runtime.snapshot();
                    if invalidated {
                        runtime.clear_live_reader_and_mark_closing();
                        assert_scan_notifications_rejected(&mut runtime, 1);
                        runtime.clear_live_reader_and_mark_idle();
                        assert_scan_notifications_rejected(&mut runtime, 1);
                        assert_eq!(runtime.terminal_events(), before.terminal_events);
                        if matches!(
                            phase,
                            FrontendScanPhase::Cancelled
                                | FrontendScanPhase::FailedBackend
                                | FrontendScanPhase::FailedCallback
                        ) {
                            assert_eq!(runtime.active_scan_session().unwrap().phase(), phase);
                        }
                    } else if matches!(
                        phase,
                        FrontendScanPhase::Running
                            | FrontendScanPhase::LockedReported
                            | FrontendScanPhase::Completed
                    ) {
                        if phase != FrontendScanPhase::Running {
                            assert_scan_progress_notifications_rejected(&mut runtime, 1);
                        }
                        if phase == FrontendScanPhase::Completed {
                            assert!(runtime
                                .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
                                .is_err());
                            assert_eq!(runtime.snapshot(), before);
                        }
                        runtime.mark_scan_session_callback_failed(1).unwrap();
                        assert_eq!(
                            runtime.active_scan_session().unwrap().phase(),
                            FrontendScanPhase::FailedCallback
                        );
                        assert_eq!(
                            runtime.terminal_events().len(),
                            before.terminal_events.len() + 1
                        );
                        assert_eq!(
                            runtime.last_terminal_event(),
                            Some(FrontendTerminalEvent {
                                generation: 1,
                                kind: FrontendTerminalEventKind::ScanEnd,
                                reason: FrontendTerminalEventReason::CallbackFailure,
                            })
                        );
                        assert_scan_notifications_rejected(&mut runtime, 1);
                    } else {
                        assert_scan_notifications_rejected(&mut runtime, 1);
                    }
                }
            }
            let (mut runtime, _, _) = scan_notification_test_runtime(with_reader, 1);
            assert!(runtime
                .advance_scan_session_after_candidate(1)
                .unwrap()
                .is_none());
            runtime.fence_for_worker_replacement(2).unwrap();
            assert_eq!(
                runtime.active_scan_session().unwrap().phase(),
                FrontendScanPhase::Completed
            );
            assert_scan_notifications_rejected(&mut runtime, 1);

            let (mut runtime, _, _) = scan_notification_test_runtime(with_reader, 1);
            runtime.mark_scan_session_backend_failed(1).unwrap();
            assert_eq!(runtime.state(), FrontendRuntimeState::Failed);
            assert_scan_notifications_rejected(&mut runtime, 1);

            let (mut runtime, _, _) = scan_notification_test_runtime(with_reader, 1);
            runtime.mark_scan_session_locked_reported(1).unwrap();
            runtime
                .cancel_scan_session(1, FrontendWorkerCancelReason::FrontendClosing)
                .unwrap();
            assert_eq!(
                runtime.active_scan_session().unwrap().phase(),
                FrontendScanPhase::Cancelled
            );
            assert_scan_notifications_rejected(&mut runtime, 1);
        }
    }

    #[test]
    fn scan_start_uses_each_fenced_generation_once() {
        for first_with_reader in [false, true] {
            for count in [1, 2] {
                for request_change in 0..3 {
                    for end in 0..15 {
                        let (mut runtime, scan_request, _) =
                            scan_notification_test_runtime(first_with_reader, count);
                        match end {
                            0 => {} // 実行中
                            1 => runtime.mark_scan_session_locked_reported(1).unwrap(),
                            2 => {
                                for index in 0..count {
                                    assert_eq!(
                                        runtime
                                            .advance_scan_session_after_candidate(1)
                                            .unwrap()
                                            .is_some(),
                                        index + 1 < count
                                    );
                                }
                            }
                            3 => runtime
                                .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
                                .unwrap(),
                            4 => runtime.mark_scan_session_backend_failed(1).unwrap(),
                            5 => runtime
                                .mark_scan_submit_rejected_after_boundary(
                                    1,
                                    HalError::Unsupported("submit"),
                                )
                                .unwrap(),
                            6 => runtime.mark_scan_session_callback_failed(1).unwrap(),
                            7 => runtime.clear_live_reader_and_mark_closing(),
                            8 => runtime.clear_live_reader_and_mark_idle(),
                            9 | 10 => runtime
                                .record_backend_activation_failure_after_commit(
                                    1,
                                    HalError::Unsupported("activate"),
                                    end == 9,
                                )
                                .unwrap(),
                            11 => {
                                runtime.clear_live_reader_and_mark_closing();
                                runtime.clear_live_reader_and_mark_idle();
                            }
                            12 => {
                                runtime.mark_scan_session_backend_failed(1).unwrap();
                                runtime.clear_live_reader_and_mark_idle();
                            }
                            13 => {
                                for index in 0..count {
                                    assert_eq!(
                                        runtime
                                            .advance_scan_session_after_candidate(1)
                                            .unwrap()
                                            .is_some(),
                                        index + 1 < count
                                    );
                                }
                                runtime.clear_live_reader_and_mark_idle();
                            }
                            14 => {
                                runtime.mark_scan_session_callback_failed(1).unwrap();
                                runtime.clear_live_reader_and_mark_idle();
                            }
                            // 外側のendは0..15に限定され、0～14を全て処理済み。
                            _ => unreachable!(),
                        }
                        // 終端後のIdleでも、開始済みの同じ世代は別要求に再利用できない。
                        let before = runtime.snapshot();
                        let mut second = scan_request.clone();
                        match request_change {
                            0 => {}
                            1 => second.1.frequency += 6_000_000,
                            2 => second.0 = maleicacid_tuner_hal2_common::FrontendScanMode::Blind,
                            // 外側のrequest_changeは0..3に限定され、0～2を全て処理済み。
                            _ => unreachable!(),
                        }
                        let result = runtime.commit_scan_after_fence(
                            1,
                            scan_notification_test_reader(),
                            second.clone(),
                            vec![second.1.clone(); count],
                        );
                        assert!(
                            result.is_err(),
                            "{first_with_reader} {count} {request_change} {end}"
                        );
                        assert_eq!(runtime.snapshot(), before);
                        assert!(runtime
                            .commit_tune_after_fence(
                                1,
                                scan_notification_test_reader(),
                                second.1.clone()
                            )
                            .is_err());
                        assert_eq!(runtime.snapshot(), before);
                        // 正規の次世代で異なる要求を確定し、旧通知をすべて棄却する。
                        runtime.fence_for_worker_replacement(2).unwrap();
                        let same_locked_continuation = end == 1 && request_change == 0;
                        if same_locked_continuation {
                            runtime
                                .complete_locked_scan_continuation_after_fence(
                                    2,
                                    second.clone(),
                                    vec![second.1.clone(); count],
                                )
                                .unwrap();
                        } else {
                            runtime
                                .commit_scan_after_fence(
                                    2,
                                    scan_notification_test_reader(),
                                    second.clone(),
                                    vec![second.1.clone(); count],
                                )
                                .unwrap();
                        }
                        assert_scan_notifications_rejected(&mut runtime, 1);
                        let before = runtime.snapshot();
                        assert!(runtime
                            .record_signal_state(1, FrontendSignalState::Locked)
                            .is_err());
                        assert_eq!(runtime.snapshot(), before);
                        if same_locked_continuation {
                            assert_eq!(
                                runtime
                                    .terminal_events()
                                    .iter()
                                    .filter(|event| event.generation == 2
                                        && event.kind == FrontendTerminalEventKind::ScanEnd)
                                    .count(),
                                1
                            );
                        } else {
                            for index in 0..count {
                                assert_eq!(
                                    runtime
                                        .advance_scan_session_after_candidate(2)
                                        .unwrap()
                                        .is_some(),
                                    index + 1 < count
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fenced_start_validation_failure_does_not_consume_but_other_boundaries_do() {
        let (_, scan_request, candidates) = scan_notification_test_runtime(false, 1);
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        let before = runtime.snapshot();
        assert!(runtime
            .commit_scan_after_fence(
                0,
                scan_notification_test_reader(),
                scan_request.clone(),
                candidates.clone()
            )
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        runtime.fence_for_worker_replacement(1).unwrap();
        let prepared = runtime.snapshot();
        let result = runtime.commit_scan_after_fence(
            1,
            scan_notification_test_reader(),
            scan_request.clone(),
            Vec::new(),
        );
        assert!(result.is_err());
        assert_eq!(runtime.snapshot(), prepared);
        runtime
            .commit_scan_after_fence(
                1,
                scan_notification_test_reader(),
                scan_request.clone(),
                candidates.clone(),
            )
            .unwrap();
        runtime.mark_scan_session_locked_reported(1).unwrap();
        runtime.fence_for_worker_replacement(2).unwrap();
        let before = runtime.snapshot();
        assert!(runtime
            .complete_locked_scan_continuation_after_fence(2, scan_request.clone(), Vec::new())
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        runtime
            .complete_locked_scan_continuation_after_fence(
                2,
                scan_request.clone(),
                candidates.clone(),
            )
            .unwrap();
        assert_eq!(
            runtime
                .terminal_events()
                .iter()
                .filter(|event| event.generation == 2
                    && event.kind == FrontendTerminalEventKind::ScanEnd)
                .count(),
            1
        );
        let before = runtime.snapshot();
        assert!(runtime
            .complete_locked_scan_continuation_after_fence(
                2,
                scan_request.clone(),
                candidates.clone()
            )
            .is_err());
        assert!(runtime
            .commit_scan_after_fence(
                2,
                scan_notification_test_reader(),
                scan_request.clone(),
                candidates.clone()
            )
            .is_err());
        assert_eq!(runtime.snapshot(), before);
        for end in 0..6 {
            // 開始入口ごとに別の実行時状態を構築し、拒否を独立に検査する。
            for start in 0..2 {
                let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                runtime.fence_for_worker_replacement(1).unwrap();
                match end {
                    0 => runtime.clear_live_reader_and_mark_closing(),
                    1 => runtime.clear_live_reader_and_mark_idle(),
                    2 => runtime
                        .mark_worker_stop_pending_failure(1, HalError::Unsupported("stop"))
                        .unwrap(),
                    3 => {
                        runtime
                            .commit_scan_after_fence(
                                1,
                                scan_notification_test_reader(),
                                scan_request.clone(),
                                candidates.clone(),
                            )
                            .unwrap();
                        runtime
                            .record_backend_activation_failure_after_commit(
                                1,
                                HalError::Unsupported("submit"),
                                true,
                            )
                            .unwrap();
                    }
                    4..=5 => {
                        runtime
                            .commit_tune_after_fence(
                                1,
                                scan_notification_test_reader(),
                                candidates[0].clone(),
                            )
                            .unwrap();
                        // 選局開始後の無信号と送信拒否を個別に検査する。
                        if end % 2 == 0 {
                            runtime.mark_tune_no_signal(1).unwrap();
                        } else {
                            runtime
                                .record_backend_activation_failure_after_commit(
                                    1,
                                    HalError::Unsupported("submit"),
                                    true,
                                )
                                .unwrap();
                        }
                    }
                    // 外側のendは0..6に限定され、0～5を全て処理済み。
                    _ => unreachable!(),
                }
                // 閉鎖・停止失敗後にIdleへ戻す対照だけを残す。既にIdleの終端では
                // 検査前に開始待ちを再度消去せず、終端処理そのものの消費を検査する。
                if end == 0 || end == 2 {
                    runtime.clear_live_reader_and_mark_idle();
                }
                assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
                assert!(runtime.live_reader_descriptor().is_none());
                let before = runtime.snapshot();
                let result = match start {
                    0 => runtime.commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        candidates.clone(),
                    ),
                    1 => runtime.commit_tune_after_fence(
                        1,
                        scan_notification_test_reader(),
                        candidates[0].clone(),
                    ),
                    // 外側のstartは0..2に限定され、0～1を全て処理済み。
                    _ => unreachable!(),
                };
                assert!(result.is_err(), "end={end} start={start}");
                assert_eq!(runtime.snapshot(), before, "end={end} start={start}");
                runtime.fence_for_worker_replacement(2).unwrap();
                runtime
                    .commit_scan_after_fence(
                        2,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        candidates.clone(),
                    )
                    .unwrap();
            }
        }
    }

    #[test]
    fn backend_activation_failure_requires_current_committed_operation() {
        let (_, scan_request, candidates) = scan_notification_test_runtime(false, 1);
        let error = HalError::Unsupported("submit");
        for backend_stopped in [false, true] {
            for with_reader in [false, true] {
                for end in 0..5 {
                    let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                    runtime.fence_for_worker_replacement(1).unwrap();
                    let fenced = runtime.snapshot();
                    assert!(runtime
                        .record_backend_activation_failure_after_commit(
                            1,
                            error.clone(),
                            backend_stopped,
                        )
                        .is_err());
                    assert_eq!(runtime.snapshot(), fenced);
                    runtime
                        .commit_scan_after_fence(
                            1,
                            scan_notification_test_reader(),
                            scan_request.clone(),
                            candidates.clone(),
                        )
                        .unwrap();
                    if !with_reader {
                        // 読取り記述子が欠けた場合も、確定済み操作の失敗を検査する。
                        runtime.clear_live_reader_descriptor();
                    }
                    match end {
                        0 => {}
                        1 => runtime.mark_scan_session_locked_reported(1).unwrap(),
                        2 => runtime.clear_live_reader_and_mark_closing(),
                        3 => runtime.clear_live_reader_and_mark_idle(),
                        4 => {
                            runtime
                                .record_backend_activation_failure_after_commit(
                                    1,
                                    error.clone(),
                                    false,
                                )
                                .unwrap();
                        }
                        // 外側のendは0..5に限定され、0～4を全て処理済み。
                        _ => unreachable!(),
                    }
                    let before = runtime.snapshot();
                    for stale_generation in [0, 2] {
                        assert!(runtime
                            .record_backend_activation_failure_after_commit(
                                stale_generation,
                                error.clone(),
                                backend_stopped,
                            )
                            .is_err());
                        assert_eq!(runtime.snapshot(), before);
                    }
                    let result = runtime.record_backend_activation_failure_after_commit(
                        1,
                        error.clone(),
                        backend_stopped,
                    );
                    if end == 0 {
                        result.unwrap();
                        assert_eq!(
                            runtime.state(),
                            if backend_stopped {
                                FrontendRuntimeState::Idle
                            } else {
                                FrontendRuntimeState::Failed
                            }
                        );
                        assert!(runtime.live_reader_descriptor().is_none());
                    } else {
                        assert!(result.is_err(), "end={end}");
                        assert_eq!(runtime.snapshot(), before);
                        if end == 1 {
                            assert!(runtime.is_locked_scan_continuation(&scan_request));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn scan_session_cancel_records_terminal_and_idles() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.fence_for_worker_replacement(1).unwrap();
        let request = maleicacid_tuner_hal2_common::FrontendTuneRequest {
            system: maleicacid_tuner_hal2_common::FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        runtime
            .commit_scan_after_fence(
                1,
                scan_notification_test_reader(),
                (
                    maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                    request.clone(),
                ),
                vec![request],
            )
            .unwrap();
        runtime
            .cancel_scan_session(1, FrontendWorkerCancelReason::StopRequested)
            .unwrap();
        assert_eq!(runtime.state(), FrontendRuntimeState::Idle);
        assert_eq!(
            runtime.active_scan_session().unwrap().phase(),
            FrontendScanPhase::Cancelled
        );
        assert_eq!(
            runtime.active_scan_session().unwrap().terminal_reason(),
            Some(FrontendScanTerminalReason::StopRequested)
        );
        assert_eq!(runtime.last_terminal_event().unwrap().generation, 1);
    }
}
