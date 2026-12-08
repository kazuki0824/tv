use maleicacid_tuner_hal2_common::{FrontendTuneRequest, HalError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendTuneStep {
    ApplySystemMode,
    ApplyChannel,
    StartStreaming,
    ReadInitialStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendTuneRollbackStep {
    RollbackStopStreaming,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackendTuneRollbackFailure {
    pub step: BackendTuneRollbackStep,
    pub error: HalError,
}

#[derive(Debug)]
pub(super) struct BackendTuneFailure {
    pub(super) step: BackendTuneStep,
    pub(super) error: HalError,
    pub(super) rollback_failure: Option<BackendTuneRollbackFailure>,
}

pub(super) trait BackendTuneOps {
    fn apply_system_mode(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError>;
    fn apply_channel(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError>;
    fn defer_streaming_start_until_lock(&self) -> bool {
        false
    }
    fn start_streaming(&mut self) -> Result<(), HalError>;
    fn read_initial_status(&mut self) -> Result<(), HalError>;
    fn rollback_stop_streaming(&mut self) -> Result<(), HalError>;
}

// 旧セッションの停止・回収は呼出し元が行う。ここでは新しく開いた機器だけを操作する。
pub(super) fn apply_backend_tune(
    backend: &mut impl BackendTuneOps,
    request: &FrontendTuneRequest,
) -> Result<(), BackendTuneFailure> {
    let result = submit(backend, request);
    result.map_err(|(step, error)| BackendTuneFailure {
        step,
        error,
        rollback_failure: backend.rollback_stop_streaming().err().map(|error| {
            BackendTuneRollbackFailure {
                step: BackendTuneRollbackStep::RollbackStopStreaming,
                error,
            }
        }),
    })
}

fn submit(
    backend: &mut impl BackendTuneOps,
    request: &FrontendTuneRequest,
) -> Result<(), (BackendTuneStep, HalError)> {
    backend
        .apply_system_mode(request)
        .map_err(|error| (BackendTuneStep::ApplySystemMode, error))?;
    backend
        .apply_channel(request)
        .map_err(|error| (BackendTuneStep::ApplyChannel, error))?;
    if !backend.defer_streaming_start_until_lock() {
        backend
            .start_streaming()
            .map_err(|error| (BackendTuneStep::StartStreaming, error))?;
    }
    backend
        .read_initial_status()
        .map_err(|error| (BackendTuneStep::ReadInitialStatus, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{FrontendSystem, HalInternalKind, HalInvalidArgumentKind};

    #[derive(Default)]
    struct FakeBackend {
        tuned: bool,
        fail_step: Option<BackendTuneStep>,
        fail_rollback: Option<BackendTuneRollbackStep>,
        defer_streaming_start: bool,
        calls: Vec<&'static str>,
    }

    impl FakeBackend {
        fn maybe_fail(&self, step: BackendTuneStep) -> Result<(), HalError> {
            if self.fail_step == Some(step) {
                Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "fake step failure",
                ))
            } else {
                Ok(())
            }
        }
    }

    impl BackendTuneOps for FakeBackend {
        fn apply_system_mode(&mut self, _request: &FrontendTuneRequest) -> Result<(), HalError> {
            self.calls.push("apply_system");
            self.maybe_fail(BackendTuneStep::ApplySystemMode)
        }
        fn apply_channel(&mut self, _request: &FrontendTuneRequest) -> Result<(), HalError> {
            self.calls.push("apply_channel");
            self.maybe_fail(BackendTuneStep::ApplyChannel)
        }
        fn defer_streaming_start_until_lock(&self) -> bool {
            self.defer_streaming_start
        }
        fn start_streaming(&mut self) -> Result<(), HalError> {
            self.calls.push("start_streaming");
            self.maybe_fail(BackendTuneStep::StartStreaming)?;
            self.tuned = true;
            Ok(())
        }
        fn read_initial_status(&mut self) -> Result<(), HalError> {
            self.calls.push("read_status");
            self.maybe_fail(BackendTuneStep::ReadInitialStatus)
        }
        fn rollback_stop_streaming(&mut self) -> Result<(), HalError> {
            self.calls.push("rollback_stop");
            if self.fail_rollback == Some(BackendTuneRollbackStep::RollbackStopStreaming) {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "rollback stop failed",
                ));
            }
            self.tuned = false;
            Ok(())
        }
    }

    fn request() -> FrontendTuneRequest {
        FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: None,
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        }
    }

    #[test]
    fn submit_orders_mode_channel_stream_and_status() {
        let mut backend = FakeBackend::default();
        apply_backend_tune(&mut backend, &request()).unwrap();
        assert_eq!(
            backend.calls,
            [
                "apply_system",
                "apply_channel",
                "start_streaming",
                "read_status"
            ]
        );
    }

    #[test]
    fn pending_backend_defers_streaming_until_lock() {
        let mut backend = FakeBackend {
            defer_streaming_start: true,
            ..Default::default()
        };
        apply_backend_tune(&mut backend, &request()).unwrap();
        assert_eq!(
            backend.calls,
            ["apply_system", "apply_channel", "read_status"]
        );
        assert!(!backend.tuned);
    }

    #[test]
    fn status_failure_after_start_stops_streaming() {
        let mut backend = FakeBackend {
            fail_step: Some(BackendTuneStep::ReadInitialStatus),
            ..Default::default()
        };
        let failure = apply_backend_tune(&mut backend, &request()).unwrap_err();
        assert_eq!(failure.step, BackendTuneStep::ReadInitialStatus);
        assert!(failure.rollback_failure.is_none());
        assert_eq!(
            backend.calls,
            [
                "apply_system",
                "apply_channel",
                "start_streaming",
                "read_status",
                "rollback_stop"
            ]
        );
        assert!(!backend.tuned);
    }

    #[test]
    fn failed_submit_retains_both_primary_and_stop_failures() {
        let mut backend = FakeBackend {
            fail_step: Some(BackendTuneStep::ApplyChannel),
            fail_rollback: Some(BackendTuneRollbackStep::RollbackStopStreaming),
            ..Default::default()
        };
        let failure = apply_backend_tune(&mut backend, &request()).unwrap_err();
        assert_eq!(
            backend.calls,
            ["apply_system", "apply_channel", "rollback_stop"]
        );
        assert_eq!(failure.step, BackendTuneStep::ApplyChannel);
        assert_eq!(
            failure.rollback_failure.unwrap().step,
            BackendTuneRollbackStep::RollbackStopStreaming
        );
    }
}
