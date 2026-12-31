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
    pub tune_request_sequence: u64,
    pub signal_state: FrontendSignalState,
    pub stream_id_list: Option<Vec<i32>>,
    pub tune_lock_qualified: bool,
}

#[derive(Debug)]
pub struct FrontendRuntime {
    frontend_id: i32,
    backend_kind: FrontendBackendKind,
    frontend_control_fd: FrontendControlFd,
    state: FrontendRuntimeState,
    generation: u64,
    operation_start_pending: bool,
    live_reader_descriptor: Option<FrontendLiveReaderDescriptor>,
    terminal_event_min_generation: u64,
    terminal_events: Vec<FrontendTerminalEvent>,
    terminal_events_dropped_count: u64,
    live_pump_reports: Vec<FrontendLivePumpDiagnostic>,
    live_pump_reports_dropped_count: u64,
    active_live_pump_progress: Option<Weak<FrontendLivePumpProgress>>,
    diagnostic_write_failures: Vec<FrontendDiagnosticWriteFailure>,
    diagnostic_write_failures_dropped_count: u64,
    px4_backend_failure_diagnostics: Vec<FrontendBackendFailureDiagnostic>,
    px4_backend_failure_diagnostics_dropped_count: u64,
    px4_backend_failure_diagnostic_record_failure_count: u64,
    linux_dvb_backend_failure_diagnostics: Vec<FrontendBackendFailureDiagnostic>,
    linux_dvb_backend_failure_diagnostics_dropped_count: u64,
    linux_dvb_backend_failure_diagnostic_record_failure_count: u64,
    scan_session: Option<FrontendScanSession>,
    last_error: Option<HalError>,
    active_tune_request: Option<FrontendTuneRequest>,
    tune_request_sequence: u64,
    signal_state: FrontendSignalState,
    stream_id_list: Option<Vec<i32>>,
    tune_lock_qualified: bool,
}

impl FrontendRuntime {
    pub fn new_with_frontend_control_fd(frontend_id: i32, control_fd: FrontendControlFd) -> Self {
        Self {
            frontend_id,
            backend_kind: control_fd.backend(),
            frontend_control_fd: control_fd,
            state: FrontendRuntimeState::Idle,
            generation: 0,
            operation_start_pending: false,
            live_reader_descriptor: None,
            terminal_event_min_generation: 0,
            terminal_events: Vec::new(),
            terminal_events_dropped_count: 0,
            live_pump_reports: Vec::new(),
            live_pump_reports_dropped_count: 0,
            active_live_pump_progress: None,
            diagnostic_write_failures: Vec::new(),
            diagnostic_write_failures_dropped_count: 0,
            px4_backend_failure_diagnostics: Vec::new(),
            px4_backend_failure_diagnostics_dropped_count: 0,
            px4_backend_failure_diagnostic_record_failure_count: 0,
            linux_dvb_backend_failure_diagnostics: Vec::new(),
            linux_dvb_backend_failure_diagnostics_dropped_count: 0,
            linux_dvb_backend_failure_diagnostic_record_failure_count: 0,
            scan_session: None,
            last_error: None,
            active_tune_request: None,
            tune_request_sequence: 0,
            signal_state: FrontendSignalState::Unknown,
            stream_id_list: None,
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
        self.backend_kind
    }
    pub fn state(&self) -> FrontendRuntimeState {
        self.state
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
        self.operation_start_pending = false;
        self.active_live_pump_progress = None;
        self.stream_id_list = None;
        self.tune_lock_qualified = false;
        Ok(())
    }

    pub fn live_reader_descriptor(&self) -> Option<&FrontendLiveReaderDescriptor> {
        self.live_reader_descriptor.as_ref()
    }
    pub fn terminal_event_min_generation(&self) -> u64 {
        self.terminal_event_min_generation
    }
    pub fn should_accept_terminal_event(&self, generation: u64) -> bool {
        generation >= self.terminal_event_min_generation && generation == self.generation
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
        match backend {
            FrontendBackendKind::Px4CharDevice => (
                self.px4_backend_failure_diagnostics.clone(),
                self.px4_backend_failure_diagnostics_dropped_count,
                self.px4_backend_failure_diagnostic_record_failure_count,
            ),
            FrontendBackendKind::LinuxDvb => (
                self.linux_dvb_backend_failure_diagnostics.clone(),
                self.linux_dvb_backend_failure_diagnostics_dropped_count,
                self.linux_dvb_backend_failure_diagnostic_record_failure_count,
            ),
        }
    }
    pub fn stream_id_list(&self) -> Option<&[i32]> {
        self.stream_id_list.as_deref()
    }
    pub fn active_scan_session(&self) -> Option<&FrontendScanSession> {
        self.scan_session.as_ref()
    }

    pub fn is_locked_scan_continuation(&self, request: &FrontendScanRequest) -> bool {
        self.has_locked_scan_continuation(self.generation, request)
    }

    fn has_locked_scan_continuation(
        &self,
        locked_generation: u64,
        request: &FrontendScanRequest,
    ) -> bool {
        self.state == FrontendRuntimeState::Idle
            && self.live_reader_descriptor.is_none()
            && self.active_scan_session().is_some_and(|session| {
                session.phase() == FrontendScanPhase::LockedReported
                    && session.generation() == locked_generation
                    && session.scan_request() == request
            })
    }
    pub fn snapshot(&self) -> FrontendRuntimeSnapshot {
        FrontendRuntimeSnapshot {
            state: self.state,
            generation: self.generation,
            operation_start_pending: self.operation_start_pending,
            live_reader_descriptor: self.live_reader_descriptor.clone(),
            terminal_event_min_generation: self.terminal_event_min_generation,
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
            tune_request_sequence: self.tune_request_sequence,
            signal_state: self.signal_state,
            stream_id_list: self.stream_id_list.clone(),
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
        self.signal_state = signal_state;
        if signal_state != FrontendSignalState::Locked {
            self.stream_id_list = None;
            self.tune_lock_qualified = false;
        }
    }

    pub fn record_stream_id_list(
        &mut self,
        generation: u64,
        stream_ids: Vec<i32>,
    ) -> Result<(), HalError> {
        if generation != self.generation
            || !matches!(
                self.state,
                FrontendRuntimeState::Tuning {
                    generation: current
                } | FrontendRuntimeState::Scanning {
                    generation: current
                } if current == generation
            )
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
        self.stream_id_list = Some(stream_ids);
        Ok(())
    }

    pub fn install_live_reader_for_worker_generation(
        &mut self,
        generation: u64,
        reader: FrontendLiveReaderDescriptor,
        kind: FrontendWorkerKind,
    ) -> Result<(), HalError> {
        self.commit_generation(generation)?;
        self.set_live_reader_descriptor(reader);
        match kind {
            FrontendWorkerKind::Tune => self.mark_tuning(generation),
            FrontendWorkerKind::Scan => self.mark_scanning(generation),
        }
        Ok(())
    }

    pub fn fence_for_worker_replacement(&mut self, generation: u64) -> Result<(), HalError> {
        let previous_generation = self.generation;
        let can_continue = previous_generation.checked_add(1) == Some(generation)
            && self.active_scan_session().is_some_and(|session| {
                self.has_locked_scan_continuation(previous_generation, session.scan_request())
            });
        self.commit_generation(generation)?;
        if !can_continue {
            self.discard_scan_operation();
        }
        self.terminal_event_min_generation = generation;
        self.clear_live_reader_descriptor();
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.mark_idle();
        self.operation_start_pending = true;
        Ok(())
    }

    // 終端後のIdleと開始待ちのIdleを区別し、同じ世代を再発行しない。
    fn accepts_fenced_operation_start(&self, generation: u64) -> bool {
        self.operation_start_pending
            && generation == self.generation
            && self.live_reader_descriptor.is_none()
            && self.state == FrontendRuntimeState::Idle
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

    pub fn install_live_reader_for_fenced_worker_generation(
        &mut self,
        generation: u64,
        reader: FrontendLiveReaderDescriptor,
        kind: FrontendWorkerKind,
    ) -> Result<(), HalError> {
        if !self.accepts_fenced_operation_start(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "未消費のフロントエンド開始世代が必要です",
            ));
        }
        self.set_live_reader_descriptor(reader);
        match kind {
            FrontendWorkerKind::Tune => self.mark_tuning(generation),
            FrontendWorkerKind::Scan => self.mark_scanning(generation),
        }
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
        self.mark_tuning(generation);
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
        self.mark_scanning(generation);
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
        if generation != self.generation || backend != self.backend_kind {
            let failure = FrontendDiagnosticWriteFailure::BackendFailureTargetMismatch {
                frontend_id: self.frontend_id,
                requested_generation: generation,
                runtime_generation: self.generation,
                requested_backend: backend,
                runtime_backend: self.backend_kind,
            };
            match self.backend_kind {
                FrontendBackendKind::Px4CharDevice => {
                    self.px4_backend_failure_diagnostic_record_failure_count = self
                        .px4_backend_failure_diagnostic_record_failure_count
                        .saturating_add(1);
                }
                FrontendBackendKind::LinuxDvb => {
                    self.linux_dvb_backend_failure_diagnostic_record_failure_count = self
                        .linux_dvb_backend_failure_diagnostic_record_failure_count
                        .saturating_add(1);
                }
            }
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
                self.backend_kind,
                failure.step,
                failure.error,
                failure.rollback_failure,
            );
        }
        // 回収が終わった旧試行の診断だけを保存し、現操作の世代・状態は変更しない。
        self.store_backend_failure_diagnostic(FrontendBackendFailureDiagnostic {
            frontend_id: self.frontend_id,
            generation: failure.generation,
            backend: self.backend_kind,
            step: failure.step,
            primary_error: failure.error,
            rollback_failure: failure.rollback_failure,
        });
        Ok(())
    }

    fn store_backend_failure_diagnostic(&mut self, record: FrontendBackendFailureDiagnostic) {
        match record.backend {
            FrontendBackendKind::Px4CharDevice => push_bounded(
                &mut self.px4_backend_failure_diagnostics,
                &mut self.px4_backend_failure_diagnostics_dropped_count,
                record.clone(),
            ),
            FrontendBackendKind::LinuxDvb => push_bounded(
                &mut self.linux_dvb_backend_failure_diagnostics,
                &mut self.linux_dvb_backend_failure_diagnostics_dropped_count,
                record.clone(),
            ),
        }
        #[cfg(target_os = "android")]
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

    pub fn record_backend_activation_failure_after_commit(
        &mut self,
        generation: u64,
        error: HalError,
        backend_stopped: bool,
    ) -> Result<(), HalError> {
        if generation != self.generation
            || !matches!(
                self.state,
                FrontendRuntimeState::Tuning {
                    generation: current
                } | FrontendRuntimeState::Scanning {
                    generation: current
                } if current == generation
            )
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
            || !matches!(
                self.state,
                FrontendRuntimeState::Tuning {
                    generation: current
                } if current == generation
            )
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

    pub fn commit_active_tune_request(
        &mut self,
        generation: u64,
        request: FrontendTuneRequest,
    ) -> Result<(), HalError> {
        if generation != self.generation {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "active tune request generation must match frontend runtime generation",
            ));
        }
        let next_sequence = self.tune_request_sequence.checked_add(1).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend tune request sequence exhausted",
            )
        })?;
        self.active_tune_request = Some(request);
        self.tune_request_sequence = next_sequence;
        Ok(())
    }

    pub fn commit_stable_tune_reentry(
        &mut self,
        generation: u64,
        request: &FrontendTuneRequest,
    ) -> Result<u64, HalError> {
        if !matches!(
            self.state,
            FrontendRuntimeState::Tuning {
                generation: current
            } if current == generation
        ) || self.signal_state != FrontendSignalState::Locked
            || !self.tune_lock_qualified
            || self.active_tune_request.as_ref() != Some(request)
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stable tune re-entry snapshot changed before sequence commit",
            ));
        }
        let next_sequence = self.tune_request_sequence.checked_add(1).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend tune request sequence exhausted",
            )
        })?;
        self.tune_request_sequence = next_sequence;
        Ok(next_sequence)
    }

    pub fn begin_scan_session(
        &mut self,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        if !self.accepts_fenced_operation_start(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan session requires the matching unused fenced frontend generation",
            ));
        }
        let session = FrontendScanSession::start(generation, scan_request, candidates)?;
        self.mark_scanning(generation);
        self.scan_session = Some(session);
        Ok(())
    }

    fn scan_session_for_current_operation(
        &mut self,
        generation: u64,
        allowed_phases: &[FrontendScanPhase],
    ) -> Result<&mut FrontendScanSession, HalError> {
        let accepts_generation = self.should_accept_terminal_event(generation);
        let state = self.state;
        let has_reader = self.live_reader_descriptor.is_some();
        self.scan_session
            .as_mut()
            .filter(|session| {
                accepts_generation
                    && session.generation() == generation
                    && allowed_phases.contains(&session.phase())
                    && match (state, session.phase()) {
                        (
                            FrontendRuntimeState::Scanning {
                                generation: current,
                            },
                            FrontendScanPhase::Running,
                        ) => current == generation,
                        (FrontendRuntimeState::Idle, FrontendScanPhase::LockedReported) => {
                            !has_reader
                        }
                        // 最終候補のEND確定後は配送失敗を記録できる。
                        (FrontendRuntimeState::Idle, FrontendScanPhase::Completed) => true,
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
        self.state = FrontendRuntimeState::Idle;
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
        self.state = FrontendRuntimeState::Failed;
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
        self.state = FrontendRuntimeState::Idle;
        Ok(())
    }

    pub fn advance_scan_session_after_candidate(
        &mut self,
        generation: u64,
    ) -> Result<bool, HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        let has_next = session.advance_after_candidate()?.is_some();
        self.set_signal_state(FrontendSignalState::Unknown);
        if !has_next {
            self.record_terminal_event(FrontendTerminalEvent {
                generation,
                kind: FrontendTerminalEventKind::ScanEnd,
                reason: FrontendTerminalEventReason::End,
            });
            self.state = FrontendRuntimeState::Idle;
        }
        Ok(has_next)
    }

    pub fn mark_scan_session_locked_reported(&mut self, generation: u64) -> Result<(), HalError> {
        let session =
            self.scan_session_for_current_operation(generation, &[FrontendScanPhase::Running])?;
        session.mark_locked_reported()?;
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.state = FrontendRuntimeState::Idle;
        Ok(())
    }

    pub fn complete_locked_scan_continuation(
        &mut self,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let previous_generation = self.generation;
        if previous_generation.checked_add(1) != Some(generation)
            || !self.is_locked_scan_continuation(&scan_request)
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan continuation requires a matching locked-report session",
            ));
        }
        let mut session = FrontendScanSession::start(generation, scan_request, candidates)?;
        self.cancel_scan_session(
            previous_generation,
            FrontendWorkerCancelReason::SupersededByNewRequest,
        )?;
        self.commit_generation(generation)?;
        self.mark_scanning(generation);
        session.complete();
        self.scan_session = Some(session);
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanEnd,
            reason: FrontendTerminalEventReason::End,
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.state = FrontendRuntimeState::Idle;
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
        self.operation_start_pending = false;
        session.complete();
        self.scan_session = Some(session);
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanEnd,
            reason: FrontendTerminalEventReason::End,
        });
        self.live_reader_descriptor = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.state = FrontendRuntimeState::Idle;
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
        if !matches!(
            self.state,
            FrontendRuntimeState::Tuning {
                generation: current
            } if current == generation
        ) {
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

    pub fn mark_tune_submit_rejected_after_boundary(
        &mut self,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        if !self.should_accept_terminal_event(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stale tune submission failure generation cannot be recorded",
            ));
        }
        if !matches!(
            self.state,
            FrontendRuntimeState::Tuning {
                generation: current
            } if current == generation
        ) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "tune submission failure requires the active tune generation",
            ));
        }
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::TuneFailed,
            reason: FrontendTerminalEventReason::BackendFailure,
        });
        self.live_reader_descriptor = None;
        self.active_tune_request = None;
        self.set_signal_state(FrontendSignalState::Unknown);
        self.last_error = Some(error);
        self.state = FrontendRuntimeState::Idle;
        Ok(())
    }

    pub fn mark_tune_no_signal(&mut self, generation: u64) -> Result<(), HalError> {
        if !self.should_accept_terminal_event(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stale tune no-signal generation cannot be recorded",
            ));
        }
        if !matches!(
            self.state,
            FrontendRuntimeState::Tuning {
                generation: current
            } if current == generation
        ) {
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
        self.state = FrontendRuntimeState::Idle;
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
        self.state = FrontendRuntimeState::Idle;
        Ok(())
    }

    pub fn last_terminal_event(&self) -> Option<FrontendTerminalEvent> {
        self.terminal_events.last().copied()
    }
    pub fn last_error(&self) -> Option<&HalError> {
        self.last_error.as_ref()
    }

    pub fn record_scan_cancelled(
        &mut self,
        generation: u64,
        reason: FrontendWorkerCancelReason,
    ) -> Result<(), HalError> {
        if !self.should_accept_terminal_event(generation) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "stale scan cancellation generation cannot be recorded",
            ));
        }
        if !matches!(
            self.state,
            FrontendRuntimeState::Scanning {
                generation: current
            } if current == generation
        ) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan cancellation can only be recorded for the active scan generation",
            ));
        }
        self.record_terminal_event(FrontendTerminalEvent {
            generation,
            kind: FrontendTerminalEventKind::ScanCancelled,
            reason: reason.into(),
        });
        Ok(())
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
        self.operation_start_pending = false;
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

    pub(crate) fn mark_tuning(&mut self, generation: u64) {
        self.discard_scan_operation();
        self.terminal_event_min_generation = generation;
        self.state = FrontendRuntimeState::Tuning { generation };
    }
    pub(crate) fn mark_scanning(&mut self, generation: u64) {
        self.discard_scan_operation();
        self.terminal_event_min_generation = generation;
        self.state = FrontendRuntimeState::Scanning { generation };
    }
    pub(crate) fn mark_idle(&mut self) {
        self.operation_start_pending = false;
        self.state = FrontendRuntimeState::Idle;
    }
    pub(crate) fn mark_closing(&mut self) {
        self.discard_scan_operation();
        self.state = FrontendRuntimeState::Closing;
    }
    pub(crate) fn set_live_reader_descriptor(&mut self, reader: FrontendLiveReaderDescriptor) {
        self.live_reader_descriptor = Some(reader);
    }
    pub(crate) fn clear_live_reader_descriptor(&mut self) {
        self.live_reader_descriptor = None;
    }
    pub(crate) fn mark_failed(&mut self, error: HalError) {
        self.discard_scan_operation();
        self.last_error = Some(error);
        self.state = FrontendRuntimeState::Failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::FrontendLiveReaderDescriptor;
    use crate::{FrontendScanPhase, FrontendScanTerminalReason};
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
        let generation = runtime.next_generation().unwrap();
        runtime.mark_tuning(generation);
        runtime.set_live_reader_descriptor(FrontendLiveReaderDescriptor::px4_from_control_fd(
            7,
            FrontendDevicePath::new("/dev/px4video0"),
        ));
        assert_eq!(runtime.state(), FrontendRuntimeState::Tuning { generation });
        assert!(runtime.live_reader_descriptor().is_some());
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
        runtime.mark_tuning(1);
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
        runtime.mark_tuning(3);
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
        runtime.mark_tuning(2);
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
        runtime.mark_tuning(2);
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
        runtime.mark_tuning(1);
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
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        assert!(runtime
            .record_backend_failure_diagnostic(
                1,
                FrontendBackendKind::LinuxDvb,
                HalError::IoctlFailed {
                    backend: "dvb",
                    path: Some(std::path::PathBuf::from("/dev/dvb/adapter0/frontend0")),
                    op: "FE_SET_PROPERTY",
                    errno: 5,
                },
            )
            .is_err());

        let (px4_records, _, px4_record_failures) =
            runtime.backend_failure_diagnostic_snapshot(FrontendBackendKind::Px4CharDevice);
        let (dvb_records, _, dvb_record_failures) =
            runtime.backend_failure_diagnostic_snapshot(FrontendBackendKind::LinuxDvb);
        assert!(px4_records.is_empty());
        assert!(dvb_records.is_empty());
        assert_eq!(px4_record_failures, 1);
        assert_eq!(dvb_record_failures, 0);
        assert_eq!(runtime.diagnostic_write_failures().len(), 1);
        assert_eq!(
            runtime.diagnostic_write_failures()[0],
            FrontendDiagnosticWriteFailure::BackendFailureTargetMismatch {
                frontend_id: 7,
                requested_generation: 1,
                runtime_generation: 1,
                requested_backend: FrontendBackendKind::LinuxDvb,
                runtime_backend: FrontendBackendKind::Px4CharDevice,
            }
        );
    }

    #[test]
    fn new_generation_invalidates_old_terminal_events() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_scanning(1);
        assert!(runtime.should_accept_terminal_event(1));
        runtime.commit_generation(2).unwrap();
        runtime.mark_scanning(2);
        assert!(!runtime.should_accept_terminal_event(1));
        assert!(runtime.should_accept_terminal_event(2));
    }

    #[test]
    fn new_generation_rejects_stale_signal_readback() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning(1);
        runtime.commit_generation(2).unwrap();
        runtime.mark_tuning(2);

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
        runtime.mark_tuning(1);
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

        runtime.commit_generation(2).unwrap();
        runtime.mark_scanning(2);
        runtime
            .record_signal_state(2, FrontendSignalState::Locked)
            .unwrap();
        assert!(runtime.record_stream_id_list(1, vec![0x4030]).is_err());
        runtime.record_stream_id_list(2, vec![0x4030]).unwrap();
        assert_eq!(runtime.stream_id_list(), Some(&[0x4030][..]));
        runtime.advance_scan_session_after_candidate(2).ok();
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
        runtime.commit_generation(1).unwrap();
        runtime.mark_tuning(1);
        runtime
            .commit_active_tune_request(1, request.clone())
            .unwrap();
        runtime
            .record_signal_state(1, FrontendSignalState::Locked)
            .unwrap();
        assert!(!runtime.snapshot().tune_lock_qualified);
        assert!(runtime.commit_stable_tune_reentry(1, &request).is_err());

        runtime.record_tune_lock_qualified(1).unwrap();
        assert!(runtime.snapshot().tune_lock_qualified);
        assert_eq!(runtime.commit_stable_tune_reentry(1, &request), Ok(2));

        runtime
            .record_signal_state(1, FrontendSignalState::NoSignal)
            .unwrap();
        assert!(!runtime.snapshot().tune_lock_qualified);

        runtime.commit_generation(2).unwrap();
        runtime.mark_tuning(2);
        runtime
            .record_signal_state(2, FrontendSignalState::Locked)
            .unwrap();
        assert!(runtime.record_tune_lock_qualified(1).is_err());
        assert!(!runtime.snapshot().tune_lock_qualified);
    }

    #[test]
    fn active_scan_cancel_records_terminal_diagnostic() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_scanning(1);
        runtime
            .record_scan_cancelled(1, FrontendWorkerCancelReason::StopRequested)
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
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
        runtime.mark_scanning(1);
        runtime.commit_generation(2).unwrap();
        runtime.mark_scanning(2);
        assert!(runtime
            .record_scan_cancelled(1, FrontendWorkerCancelReason::StopRequested)
            .is_err());
    }

    #[test]
    fn scan_session_requires_matching_generation() {
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.commit_generation(1).unwrap();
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
        assert!(runtime
            .begin_scan_session(
                2,
                (
                    maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                    request.clone()
                ),
                vec![request]
            )
            .is_err());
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
        runtime.mark_tuning(1);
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
                    .begin_scan_session(1, scan_request.clone(), vec![request.clone()])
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
                            runtime
                                .install_live_reader_for_fenced_worker_generation(
                                    generation, reader, kind,
                                )
                                .unwrap();
                        } else {
                            let before = runtime.snapshot();
                            assert!(runtime
                                .install_live_reader_for_fenced_worker_generation(
                                    generation,
                                    reader.clone(),
                                    kind
                                )
                                .is_err());
                            assert_eq!(runtime.snapshot(), before);
                            // 不正な状態の防御を独立に確認する試験内の注入。
                            runtime.set_live_reader_descriptor(reader);
                            match kind {
                                FrontendWorkerKind::Tune => runtime.mark_tuning(generation),
                                FrontendWorkerKind::Scan => runtime.mark_scanning(generation),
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
                let complete = |runtime: &mut FrontendRuntime, generation, request, candidates| {
                    if fenced {
                        runtime.complete_locked_scan_continuation_after_fence(
                            generation, request, candidates,
                        )
                    } else {
                        runtime.complete_locked_scan_continuation(generation, request, candidates)
                    }
                };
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
                    ] {
                        assert!(
                            complete(&mut runtime, generation, scan_request, candidates).is_err()
                        );
                        assert_eq!(runtime.snapshot(), before);
                    }
                }
                assert_eq!(
                    complete(&mut runtime, 2, scan_request.clone(), vec![request.clone()]).is_ok(),
                    valid,
                    "{fenced} {boundary:?}"
                );
                if valid {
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
        // 実際に旧継続を失った後、Idle復帰や次の世代fenceで復活しないことを照合する。
        for transition in [Boundary::Closing, Boundary::Failed, Boundary::IdleReader] {
            for restore_idle in [false, true] {
                let mut current = test_runtime(7, FrontendBackendKind::Px4CharDevice);
                current.fence_for_worker_replacement(1).unwrap();
                current
                    .begin_scan_session(1, scan_request.clone(), vec![request.clone()])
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
                        .complete_locked_scan_continuation(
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
                    .begin_scan_session(1, scan_request.clone(), vec![request.clone()])
                    .unwrap();
                runtime.mark_scan_session_locked_reported(1).unwrap();
                let reader = FrontendLiveReaderDescriptor::px4_from_control_fd(
                    7,
                    FrontendDevicePath::new("/dev/px4video0"),
                );
                if fenced_install {
                    runtime.fence_for_worker_replacement(2).unwrap();
                    runtime
                        .install_live_reader_for_fenced_worker_generation(
                            2,
                            reader,
                            FrontendWorkerKind::Tune,
                        )
                        .unwrap();
                } else {
                    runtime
                        .install_live_reader_for_worker_generation(
                            2,
                            reader,
                            FrontendWorkerKind::Tune,
                        )
                        .unwrap();
                }
                match end {
                    TuneEnd::NoSignal => runtime.mark_tune_no_signal(2).unwrap(),
                    TuneEnd::SubmitRejected => runtime
                        .mark_tune_submit_rejected_after_boundary(
                            2,
                            HalError::Unsupported("tune submission failure"),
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

    fn scan_notification_test_runtime(
        with_reader: bool,
        count: usize,
    ) -> (
        FrontendRuntime,
        FrontendScanRequest,
        Vec<FrontendTuneRequest>,
    ) {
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
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let scan_request = (
            maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
            request.clone(),
        );
        let candidates = vec![request; count];
        let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
        runtime.fence_for_worker_replacement(1).unwrap();
        if with_reader {
            runtime
                .commit_scan_after_fence(
                    1,
                    scan_notification_test_reader(),
                    scan_request.clone(),
                    candidates.clone(),
                )
                .unwrap();
        } else {
            runtime
                .begin_scan_session(1, scan_request.clone(), candidates.clone())
                .unwrap();
        }
        (runtime, scan_request, candidates)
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
                                    .install_live_reader_for_fenced_worker_generation(
                                        1,
                                        scan_notification_test_reader(),
                                        FrontendWorkerKind::Scan,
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
                            assert!(runtime
                                .install_live_reader_for_fenced_worker_generation(
                                    1,
                                    scan_notification_test_reader(),
                                    if matches!(boundary, Boundary::TuneInstall) {
                                        FrontendWorkerKind::Tune
                                    } else {
                                        FrontendWorkerKind::Scan
                                    },
                                )
                                .is_err());
                            assert_eq!(runtime.snapshot(), before);
                            runtime.fence_for_worker_replacement(2).unwrap();
                            runtime
                                .install_live_reader_for_fenced_worker_generation(
                                    2,
                                    scan_notification_test_reader(),
                                    if matches!(boundary, Boundary::TuneInstall) {
                                        FrontendWorkerKind::Tune
                                    } else {
                                        FrontendWorkerKind::Scan
                                    },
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
                            .complete_locked_scan_continuation(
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
                            assert!(runtime.advance_scan_session_after_candidate(1).unwrap());
                            assert_eq!(runtime.active_scan_session().unwrap().current_index(), 1);
                            assert!(!runtime.advance_scan_session_after_candidate(1).unwrap());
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
            assert!(!runtime.advance_scan_session_after_candidate(1).unwrap());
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
            for second_with_reader in [false, true] {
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
                                                .unwrap(),
                                            index + 1 < count
                                        );
                                    }
                                }
                                3 => runtime
                                    .cancel_scan_session(
                                        1,
                                        FrontendWorkerCancelReason::StopRequested,
                                    )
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
                                                .unwrap(),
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
                                2 => {
                                    second.0 = maleicacid_tuner_hal2_common::FrontendScanMode::Blind
                                }
                                // 外側のrequest_changeは0..3に限定され、0～2を全て処理済み。
                                _ => unreachable!(),
                            }
                            let result = if second_with_reader {
                                runtime.commit_scan_after_fence(
                                    1,
                                    scan_notification_test_reader(),
                                    second.clone(),
                                    vec![second.1.clone(); count],
                                )
                            } else {
                                runtime.begin_scan_session(
                                    1,
                                    second.clone(),
                                    vec![second.1.clone(); count],
                                )
                            };
                            assert!(
                        result.is_err(),
                        "{first_with_reader} {second_with_reader} {count} {request_change} {end}"
                    );
                            assert_eq!(runtime.snapshot(), before);
                            assert!(runtime
                                .commit_tune_after_fence(
                                    1,
                                    scan_notification_test_reader(),
                                    second.1.clone()
                                )
                                .is_err());
                            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                                assert!(runtime
                                    .install_live_reader_for_fenced_worker_generation(
                                        1,
                                        scan_notification_test_reader(),
                                        kind
                                    )
                                    .is_err());
                            }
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
                            } else if second_with_reader {
                                runtime
                                    .commit_scan_after_fence(
                                        2,
                                        scan_notification_test_reader(),
                                        second.clone(),
                                        vec![second.1.clone(); count],
                                    )
                                    .unwrap();
                            } else {
                                runtime
                                    .begin_scan_session(
                                        2,
                                        second.clone(),
                                        vec![second.1.clone(); count],
                                    )
                                    .unwrap();
                            }
                            assert_scan_notifications_rejected(&mut runtime, 1);
                            let before = runtime.snapshot();
                            assert!(runtime
                                .record_scan_cancelled(1, FrontendWorkerCancelReason::StopRequested)
                                .is_err());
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
                                        runtime.advance_scan_session_after_candidate(2).unwrap(),
                                        index + 1 < count
                                    );
                                }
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
        for with_reader in [false, true] {
            let mut runtime = test_runtime(7, FrontendBackendKind::Px4CharDevice);
            let before = runtime.snapshot();
            assert!(runtime
                .begin_scan_session(0, scan_request.clone(), candidates.clone())
                .is_err());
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
            let result = if with_reader {
                runtime.commit_scan_after_fence(
                    1,
                    scan_notification_test_reader(),
                    scan_request.clone(),
                    Vec::new(),
                )
            } else {
                runtime.begin_scan_session(1, scan_request.clone(), Vec::new())
            };
            assert!(result.is_err());
            assert_eq!(runtime.snapshot(), prepared);
            if with_reader {
                runtime
                    .commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        candidates.clone(),
                    )
                    .unwrap();
            } else {
                runtime
                    .begin_scan_session(1, scan_request.clone(), candidates.clone())
                    .unwrap();
            }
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
                .begin_scan_session(2, scan_request.clone(), candidates.clone())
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
        }
        for end in 0..8 {
            // 開始入口ごとに別の実行時状態を構築し、拒否を独立に検査する。
            for start in 0..5 {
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
                            .begin_scan_session(1, scan_request.clone(), candidates.clone())
                            .unwrap();
                        runtime
                            .record_backend_activation_failure_after_commit(
                                1,
                                HalError::Unsupported("submit"),
                                true,
                            )
                            .unwrap();
                    }
                    4..=7 => {
                        if end < 6 {
                            runtime
                                .commit_tune_after_fence(
                                    1,
                                    scan_notification_test_reader(),
                                    candidates[0].clone(),
                                )
                                .unwrap();
                        } else {
                            runtime
                                .install_live_reader_for_fenced_worker_generation(
                                    1,
                                    scan_notification_test_reader(),
                                    FrontendWorkerKind::Tune,
                                )
                                .unwrap();
                        }
                        // 両方の選局開始入口について、無信号と送信拒否を個別に検査する。
                        if end % 2 == 0 {
                            runtime.mark_tune_no_signal(1).unwrap();
                        } else {
                            runtime
                                .mark_tune_submit_rejected_after_boundary(
                                    1,
                                    HalError::Unsupported("submit"),
                                )
                                .unwrap();
                        }
                    }
                    // 外側のendは0..8に限定され、0～7を全て処理済み。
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
                    0 => runtime.begin_scan_session(1, scan_request.clone(), candidates.clone()),
                    1 => runtime.commit_scan_after_fence(
                        1,
                        scan_notification_test_reader(),
                        scan_request.clone(),
                        candidates.clone(),
                    ),
                    2 => runtime.commit_tune_after_fence(
                        1,
                        scan_notification_test_reader(),
                        candidates[0].clone(),
                    ),
                    3 | 4 => runtime.install_live_reader_for_fenced_worker_generation(
                        1,
                        scan_notification_test_reader(),
                        if start == 3 {
                            FrontendWorkerKind::Scan
                        } else {
                            FrontendWorkerKind::Tune
                        },
                    ),
                    // 外側のstartは0..5に限定され、0～4を全て処理済み。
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
                    if with_reader {
                        runtime
                            .commit_scan_after_fence(
                                1,
                                scan_notification_test_reader(),
                                scan_request.clone(),
                                candidates.clone(),
                            )
                            .unwrap();
                    } else {
                        runtime
                            .begin_scan_session(1, scan_request.clone(), candidates.clone())
                            .unwrap();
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
            .begin_scan_session(
                1,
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
