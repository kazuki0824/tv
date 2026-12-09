//! frontend scan session所有。
//!
use maleicacid_tuner_hal2_common::{FrontendScanRequest, HalError, HalInternalKind};

use super::FrontendWorkerCancelReason;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendScanPhase {
    Running,
    LockedReported,
    Completed,
    Cancelled,
    FailedBackend,
    FailedCallback,
    FailedPanic,
}

impl FrontendScanPhase {
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }

    pub const fn is_failed(self) -> bool {
        matches!(
            self,
            Self::FailedBackend | Self::FailedCallback | Self::FailedPanic
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendScanTerminalReason {
    End,
    StopRequested,
    SupersededByNewRequest,
    FrontendClosing,
    BackendFailure,
    CallbackFailure,
    PanicOrJoinFailure,
}

impl From<FrontendWorkerCancelReason> for FrontendScanTerminalReason {
    fn from(reason: FrontendWorkerCancelReason) -> Self {
        match reason {
            FrontendWorkerCancelReason::StopRequested => Self::StopRequested,
            FrontendWorkerCancelReason::SupersededByNewRequest => Self::SupersededByNewRequest,
            FrontendWorkerCancelReason::FrontendClosing => Self::FrontendClosing,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendScanSession {
    generation: u64,
    scan_request: FrontendScanRequest,
    phase: FrontendScanPhase,
    terminal_reason: Option<FrontendScanTerminalReason>,
}

impl FrontendScanSession {
    pub fn start(generation: u64, scan_request: FrontendScanRequest) -> Result<Self, HalError> {
        if generation == 0 {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan session generation must be non-zero",
            ));
        }
        Ok(Self {
            generation,
            scan_request,
            phase: FrontendScanPhase::Running,
            terminal_reason: None,
        })
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }
    pub fn scan_request(&self) -> &FrontendScanRequest {
        &self.scan_request
    }
    pub const fn phase(&self) -> FrontendScanPhase {
        self.phase
    }
    pub const fn terminal_reason(&self) -> Option<FrontendScanTerminalReason> {
        self.terminal_reason
    }
    pub fn cancel(&mut self, reason: FrontendWorkerCancelReason) {
        if self.phase.is_failed() {
            return;
        }
        self.phase = FrontendScanPhase::Cancelled;
        self.terminal_reason = Some(reason.into());
    }

    pub fn mark_locked_reported(&mut self) -> Result<(), HalError> {
        self.ensure_running()?;
        self.phase = FrontendScanPhase::LockedReported;
        self.terminal_reason = None;
        Ok(())
    }

    pub fn fail_backend(&mut self) {
        self.phase = FrontendScanPhase::FailedBackend;
        self.terminal_reason = Some(FrontendScanTerminalReason::BackendFailure);
    }

    pub fn fail_callback(&mut self) {
        self.phase = FrontendScanPhase::FailedCallback;
        self.terminal_reason = Some(FrontendScanTerminalReason::CallbackFailure);
    }

    pub fn fail_panic_or_join(&mut self) {
        self.phase = FrontendScanPhase::FailedPanic;
        self.terminal_reason = Some(FrontendScanTerminalReason::PanicOrJoinFailure);
    }

    pub fn complete(&mut self) {
        if self.phase.is_failed() {
            return;
        }
        self.phase = FrontendScanPhase::Completed;
        self.terminal_reason = Some(FrontendScanTerminalReason::End);
    }

    pub(super) fn ensure_running(&self) -> Result<(), HalError> {
        if self.phase != FrontendScanPhase::Running {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "scan session is not running",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{FrontendScanMode, FrontendSystem, FrontendTuneRequest};

    fn request(frequency: u64) -> FrontendTuneRequest {
        FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency,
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

    #[test]
    fn one_explicit_request_records_one_scan_end_for_its_generation() {
        use crate::runtime::{FrontendRuntime, FrontendTerminalEventKind};
        use maleicacid_tuner_hal2_common::FrontendBackendKind;

        let mut runtime = FrontendRuntime::new(7, FrontendBackendKind::Px4CharDevice);
        let generation = runtime.checked_next_generation().unwrap();
        runtime.fence_for_worker_replacement(generation).unwrap();
        let mut rf = request(473_142_857);
        rf.end_frequency = Some(479_142_857);
        let scan_request = (
            FrontendScanMode::Auto,
            rf.normalized_for_non_blind_operation(),
        );
        assert_eq!(scan_request.1.end_frequency, None);
        runtime
            .begin_scan_session(generation, scan_request.clone())
            .unwrap();
        assert!(runtime.complete_scan_session(generation + 1).is_err());
        runtime.complete_scan_session(generation).unwrap();
        assert!(runtime.complete_scan_session(generation).is_err());
        let snapshot = runtime.snapshot();
        let session = snapshot.scan_session.unwrap();
        assert_eq!(session.scan_request(), &scan_request);
        assert_eq!(session.phase(), FrontendScanPhase::Completed);
        assert_eq!(snapshot.terminal_events.len(), 1);
        assert_eq!(
            snapshot.terminal_events[0].kind,
            FrontendTerminalEventKind::ScanEnd
        );
    }

    #[test]
    fn cancellation_preserves_reason() {
        let mut session =
            FrontendScanSession::start(5, (FrontendScanMode::Auto, request(473_142_857))).unwrap();
        session.cancel(FrontendWorkerCancelReason::SupersededByNewRequest);
        assert_eq!(session.phase(), FrontendScanPhase::Cancelled);
        assert_eq!(
            session.terminal_reason(),
            Some(FrontendScanTerminalReason::SupersededByNewRequest)
        );
    }

    #[test]
    fn failed_phase_is_not_overwritten_by_cancel_or_complete() {
        let mut session =
            FrontendScanSession::start(6, (FrontendScanMode::Auto, request(473_142_857))).unwrap();
        session.fail_backend();
        session.cancel(FrontendWorkerCancelReason::StopRequested);
        session.complete();
        assert_eq!(session.phase(), FrontendScanPhase::FailedBackend);
        assert_eq!(
            session.terminal_reason(),
            Some(FrontendScanTerminalReason::BackendFailure)
        );
    }

    #[test]
    fn locked_reported_waits_for_a_new_scan_continuation() {
        let mut session =
            FrontendScanSession::start(7, (FrontendScanMode::Auto, request(473_142_857))).unwrap();
        session.mark_locked_reported().unwrap();
        assert_eq!(session.phase(), FrontendScanPhase::LockedReported);
        assert_eq!(session.terminal_reason(), None);
    }
}
