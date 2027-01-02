use maleicacid_tuner_hal2_common::{FrontendTuneRequest, HalError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendTuneStep {
    CapturePreviousState,
    ApplySystemMode,
    ApplyChannel,
    StartStreaming,
    ReadInitialStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendTuneRollbackStep {
    RollbackStopStreaming,
    RollbackRestorePreviousState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackendTuneRollbackFailure {
    pub step: BackendTuneRollbackStep,
    pub error: HalError,
}

#[derive(Debug)]
pub(super) struct BackendTuneFailure {
    pub step: BackendTuneStep,
    pub error: HalError,
    pub rollback_failure: Option<BackendTuneRollbackFailure>,
}

pub trait BackendTuneOps {
    type Snapshot: Clone + core::fmt::Debug + Eq + PartialEq;

    fn capture_previous_state(&mut self) -> Result<Self::Snapshot, HalError>;
    fn apply_system_mode(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError>;
    fn apply_channel(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError>;
    fn defer_streaming_start_until_lock(&self) -> bool {
        false
    }
    fn start_streaming(&mut self) -> Result<(), HalError>;
    fn read_initial_status(&mut self) -> Result<(), HalError>;
    fn rollback_stop_streaming(&mut self) -> Result<(), HalError>;
    fn rollback_restore_previous_state(
        &mut self,
        snapshot: &Self::Snapshot,
    ) -> Result<(), HalError>;
}

// 旧セッションの停止・回収は呼出し元の責務。この処理は新規に開いた機器接続へ適用する。
pub(super) fn apply_backend_tune<B: BackendTuneOps>(
    backend: &mut B,
    request: &FrontendTuneRequest,
) -> Result<(), BackendTuneFailure> {
    let snapshot = backend
        .capture_previous_state()
        .map_err(|error| BackendTuneFailure {
            step: BackendTuneStep::CapturePreviousState,
            error,
            rollback_failure: None,
        })?;
    let failure = |backend: &mut B, step, error| BackendTuneFailure {
        step,
        error,
        rollback_failure: rollback_backend_tune(backend, &snapshot),
    };
    backend
        .apply_system_mode(request)
        .map_err(|error| failure(backend, BackendTuneStep::ApplySystemMode, error))?;
    backend
        .apply_channel(request)
        .map_err(|error| failure(backend, BackendTuneStep::ApplyChannel, error))?;
    if !backend.defer_streaming_start_until_lock() {
        backend
            .start_streaming()
            .map_err(|error| failure(backend, BackendTuneStep::StartStreaming, error))?;
    }
    backend
        .read_initial_status()
        .map_err(|error| failure(backend, BackendTuneStep::ReadInitialStatus, error))
}

fn rollback_backend_tune<B: BackendTuneOps>(
    backend: &mut B,
    snapshot: &B::Snapshot,
) -> Option<BackendTuneRollbackFailure> {
    if let Err(error) = backend.rollback_stop_streaming() {
        return Some(BackendTuneRollbackFailure {
            step: BackendTuneRollbackStep::RollbackStopStreaming,
            error,
        });
    }
    backend
        .rollback_restore_previous_state(snapshot)
        .err()
        .map(|error| BackendTuneRollbackFailure {
            step: BackendTuneRollbackStep::RollbackRestorePreviousState,
            error,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{FrontendSystem, HalInternalKind, HalInvalidArgumentKind};

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Snapshot {
        tuned: bool,
    }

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
        type Snapshot = Snapshot;

        fn capture_previous_state(&mut self) -> Result<Self::Snapshot, HalError> {
            self.calls.push("capture");
            self.maybe_fail(BackendTuneStep::CapturePreviousState)?;
            Ok(Snapshot { tuned: self.tuned })
        }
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
        fn rollback_restore_previous_state(
            &mut self,
            snapshot: &Self::Snapshot,
        ) -> Result<(), HalError> {
            self.calls.push("rollback_restore");
            if self.fail_rollback == Some(BackendTuneRollbackStep::RollbackRestorePreviousState) {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "rollback restore failed",
                ));
            }
            self.tuned = snapshot.tuned;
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
    fn backend_tune_commit_executes_steps() {
        let mut backend = FakeBackend::default();
        apply_backend_tune(&mut backend, &request()).unwrap();
        assert_eq!(
            backend.calls,
            [
                "capture",
                "apply_system",
                "apply_channel",
                "start_streaming",
                "read_status"
            ]
        );
        assert!(backend.tuned);
    }

    #[test]
    fn pending_backend_commit_defers_streaming_until_lock() {
        let mut backend = FakeBackend {
            defer_streaming_start: true,
            ..Default::default()
        };
        apply_backend_tune(&mut backend, &request()).unwrap();
        assert_eq!(
            backend.calls,
            ["capture", "apply_system", "apply_channel", "read_status"]
        );
        assert!(!backend.tuned);
    }

    #[test]
    fn apply_failure_rolls_back_with_typed_steps() {
        let mut backend = FakeBackend {
            fail_step: Some(BackendTuneStep::ApplyChannel),
            ..Default::default()
        };
        let outcome = apply_backend_tune(&mut backend, &request()).unwrap_err();
        assert_eq!(outcome.step, BackendTuneStep::ApplyChannel);
        assert!(outcome.rollback_failure.is_none());
        assert_eq!(
            backend.calls,
            [
                "capture",
                "apply_system",
                "apply_channel",
                "rollback_stop",
                "rollback_restore"
            ]
        );
    }

    #[test]
    fn status_failure_after_start_stops_streaming() {
        let mut backend = FakeBackend {
            fail_step: Some(BackendTuneStep::ReadInitialStatus),
            ..Default::default()
        };
        let outcome = apply_backend_tune(&mut backend, &request()).unwrap_err();
        assert_eq!(outcome.step, BackendTuneStep::ReadInitialStatus);
        assert!(outcome.rollback_failure.is_none());
        assert_eq!(
            backend.calls,
            [
                "capture",
                "apply_system",
                "apply_channel",
                "start_streaming",
                "read_status",
                "rollback_stop",
                "rollback_restore"
            ]
        );
        assert!(!backend.tuned);
    }

    #[test]
    fn rollback_failure_is_reported_by_typed_step() {
        for (step, expected_calls) in [
            (
                BackendTuneRollbackStep::RollbackStopStreaming,
                &["capture", "apply_system", "apply_channel", "rollback_stop"][..],
            ),
            (
                BackendTuneRollbackStep::RollbackRestorePreviousState,
                &[
                    "capture",
                    "apply_system",
                    "apply_channel",
                    "rollback_stop",
                    "rollback_restore",
                ][..],
            ),
        ] {
            let mut backend = FakeBackend {
                fail_step: Some(BackendTuneStep::ApplyChannel),
                fail_rollback: Some(step),
                ..Default::default()
            };
            let outcome = apply_backend_tune(&mut backend, &request()).unwrap_err();
            assert_eq!(outcome.step, BackendTuneStep::ApplyChannel);
            assert_eq!(
                outcome.error,
                HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "fake step failure",
                )
            );
            assert_eq!(
                outcome.rollback_failure,
                Some(BackendTuneRollbackFailure {
                    step,
                    error: HalError::internal(
                        HalInternalKind::InvariantViolation,
                        match step {
                            BackendTuneRollbackStep::RollbackStopStreaming =>
                                "rollback stop failed",
                            BackendTuneRollbackStep::RollbackRestorePreviousState =>
                                "rollback restore failed",
                        },
                    ),
                })
            );
            assert_eq!(backend.calls, expected_calls);
        }
    }

    #[test]
    fn capture_failure_does_not_rollback_previous_state() {
        let mut backend = FakeBackend {
            fail_step: Some(BackendTuneStep::CapturePreviousState),
            ..Default::default()
        };
        let outcome = apply_backend_tune(&mut backend, &request()).unwrap_err();
        assert_eq!(outcome.step, BackendTuneStep::CapturePreviousState);
        assert!(outcome.rollback_failure.is_none());
        assert_eq!(backend.calls, ["capture"]);
    }
}
