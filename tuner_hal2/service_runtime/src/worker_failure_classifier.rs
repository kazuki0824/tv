use maleicacid_tuner_hal2_common::{HalError, RuntimeLockKind};

use crate::boot::{
    CallbackDeliveryFailurePhase, CallbackDeliveryFailureReport, FilterCallbackFailureReport,
};
use crate::diagnostics::WorkerFailureCategory;
use crate::worker_runtime::WorkerTerminalResult;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClassifiedCallbackFailure<T = CallbackDeliveryFailureReport> {
    report: T,
    category: WorkerFailureCategory,
}

impl<T> ClassifiedCallbackFailure<T> {
    pub(crate) fn into_parts(self) -> (T, WorkerFailureCategory) {
        (self.report, self.category)
    }
}

use crate::diagnostics::ClassifiedWorkerTerminalResult;

pub struct WorkerFailureClassifier;

impl WorkerFailureClassifier {
    /// 共有cleanup reaperの失陥は複合失敗の両側を調べて検出する。
    /// 個別objectの失敗を共有reaperの失陥として誤分類しない。
    pub fn cleanup_reaper_requires_service_stop(error: &HalError) -> bool {
        match error {
            HalError::ComposedFailure {
                primary, cleanup, ..
            } => {
                Self::cleanup_reaper_requires_service_stop(primary)
                    || Self::cleanup_reaper_requires_service_stop(cleanup)
            }
            HalError::WorkerReaperUnavailable | HalError::WorkerReaperPanicked => true,
            HalError::LockPoisoned(poison) => matches!(
                poison.lock,
                RuntimeLockKind::CleanupReaperOwner
                    | RuntimeLockKind::WorkerReaperPending
                    | RuntimeLockKind::WorkerReaperReceiver
            ),
            _ => false,
        }
    }

    /// cleanup reaper ownerのenqueue境界だけでWorkerLockPoisonedを検出する。
    pub fn reaper_enqueue_worker_lock_poisoned(error: &HalError) -> bool {
        match error {
            HalError::ComposedFailure {
                primary, cleanup, ..
            } => {
                Self::reaper_enqueue_worker_lock_poisoned(primary)
                    || Self::reaper_enqueue_worker_lock_poisoned(cleanup)
            }
            HalError::WorkerLockPoisoned { .. } => true,
            _ => false,
        }
    }

    pub fn classify_terminal<T>(
        result: WorkerTerminalResult<T>,
        panic_context: &'static str,
    ) -> ClassifiedWorkerTerminalResult<T> {
        match result {
            WorkerTerminalResult::Normal(value) => ClassifiedWorkerTerminalResult::Normal(value),
            WorkerTerminalResult::StopRequested => ClassifiedWorkerTerminalResult::StopRequested,
            WorkerTerminalResult::RuntimeFailure(error) => {
                ClassifiedWorkerTerminalResult::Failure {
                    category: Self::classify_runtime_failure(&error),
                    error,
                }
            }
            WorkerTerminalResult::PanicOrJoinFailure => ClassifiedWorkerTerminalResult::Failure {
                category: Self::classify_join_failure(),
                error: HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    panic_context,
                ),
            },
        }
    }
    pub(crate) fn classify_callback(
        report: CallbackDeliveryFailureReport,
    ) -> ClassifiedCallbackFailure {
        let category = Self::classify_callback_phase(report.phase());
        ClassifiedCallbackFailure { report, category }
    }

    pub(crate) fn classify_filter_callback(
        report: FilterCallbackFailureReport,
    ) -> ClassifiedCallbackFailure<FilterCallbackFailureReport> {
        let category = Self::classify_callback_phase(report.phase);
        ClassifiedCallbackFailure { report, category }
    }

    fn classify_callback_phase(phase: CallbackDeliveryFailurePhase) -> WorkerFailureCategory {
        match phase {
            CallbackDeliveryFailurePhase::PostDeliveryCommit => {
                WorkerFailureCategory::CallbackCommit
            }
            CallbackDeliveryFailurePhase::CallbackArtifactLookup => {
                WorkerFailureCategory::CallbackArtifact
            }
            CallbackDeliveryFailurePhase::RuntimePolicySkip
            | CallbackDeliveryFailurePhase::NotifierPreflight => {
                WorkerFailureCategory::CallbackPolicy
            }
            CallbackDeliveryFailurePhase::EventConversion
            | CallbackDeliveryFailurePhase::ScanEndDelivery => {
                WorkerFailureCategory::CallbackConversion
            }
            CallbackDeliveryFailurePhase::BinderDelivery
            | CallbackDeliveryFailurePhase::PostCommitNotification => {
                WorkerFailureCategory::CallbackBinder
            }
            CallbackDeliveryFailurePhase::NotifierTerminal => {
                WorkerFailureCategory::CallbackNotifierTerminal
            }
            CallbackDeliveryFailurePhase::NotifierCleanup => WorkerFailureCategory::CallbackCleanup,
        }
    }

    pub(crate) const fn classify_join_failure() -> WorkerFailureCategory {
        WorkerFailureCategory::Join
    }

    fn classify_runtime_failure(error: &HalError) -> WorkerFailureCategory {
        match error.primary_error() {
            HalError::WorkerReaperPanicked
            | HalError::Internal {
                kind: maleicacid_tuner_hal2_common::HalInternalKind::WorkerPanicOrJoinFailure,
                ..
            } => WorkerFailureCategory::Join,
            HalError::IoctlFailed { .. } | HalError::Io { .. } => {
                WorkerFailureCategory::BackendControl
            }
            HalError::CallbackFailed { .. } => WorkerFailureCategory::CallbackBinder,
            HalError::FmqDeliveryFailed {
                kind: maleicacid_tuner_hal2_common::FmqFailureKind::EventFlagWakeFailed,
                ..
            } => WorkerFailureCategory::EventFlag,
            HalError::FmqFailed { .. } | HalError::FmqDeliveryFailed { .. } => {
                WorkerFailureCategory::Fmq
            }
            HalError::EventFlagFailed { .. } => WorkerFailureCategory::EventFlag,
            HalError::CleanupFailed { .. } | HalError::WorkerCleanupFailed { .. } => {
                WorkerFailureCategory::Cleanup
            }
            HalError::QueueEpochLockPoisoned { .. }
            | HalError::LockPoisoned(_)
            | HalError::CleanupDiagnosticLockPoisoned { .. }
            | HalError::WorkerLockPoisoned { .. }
            | HalError::WorkerReaperUnavailable
            | HalError::ServiceRuntimeLockPoisoned { .. }
            | HalError::FilterGateLockPoisoned { .. } => WorkerFailureCategory::LockPoison,
            _ => WorkerFailureCategory::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{HalInternalKind, WorkerLockKind};

    #[test]
    fn reaper_shared_failure_is_detected_through_composition() {
        use maleicacid_tuner_hal2_common::LockPoisonDiagnostic;
        let poisoned = HalError::LockPoisoned(LockPoisonDiagnostic {
            lock: RuntimeLockKind::WorkerReaperPending,
            poison_count: 1,
            counter_saturated: false,
        });
        let local = HalError::cleanup_failed("DVR", "局所的な後片付け失敗");
        let composed = HalError::composed_failure(
            "cleanup reaper",
            local.clone(),
            HalError::composed_failure("reserve", local.clone(), poisoned),
        );
        assert!(WorkerFailureClassifier::cleanup_reaper_requires_service_stop(&composed));
        assert!(!WorkerFailureClassifier::cleanup_reaper_requires_service_stop(&local));
        assert!(
            WorkerFailureClassifier::cleanup_reaper_requires_service_stop(
                &HalError::WorkerReaperUnavailable
            )
        );
        assert!(!WorkerFailureClassifier::reaper_enqueue_worker_lock_poisoned(&local));
        assert!(
            WorkerFailureClassifier::reaper_enqueue_worker_lock_poisoned(
                &HalError::WorkerLockPoisoned {
                    owner: "cleanup reaper",
                    lock: WorkerLockKind::Result,
                }
            )
        );
    }

    #[test]
    fn terminal_failure_preserves_known_domains_and_unknown_fallback() {
        let backend = HalError::IoctlFailed {
            backend: "px4",
            path: Some("/dev/px4video0".into()),
            op: "PTX_SET_CHANNEL",
            errno: 5,
        };
        let cases = [
            (HalError::WorkerReaperPanicked, WorkerFailureCategory::Join),
            (
                HalError::internal(HalInternalKind::WorkerPanicOrJoinFailure, "failure"),
                WorkerFailureCategory::Join,
            ),
            (backend, WorkerFailureCategory::BackendControl),
            (
                HalError::callback_failed("onEvent", "failure"),
                WorkerFailureCategory::CallbackBinder,
            ),
            (
                HalError::fmq_failed("write", "failure"),
                WorkerFailureCategory::Fmq,
            ),
            (
                HalError::event_flag_failed("wake", "failure"),
                WorkerFailureCategory::EventFlag,
            ),
            (
                HalError::cleanup_failed("worker", "failure"),
                WorkerFailureCategory::Cleanup,
            ),
            (
                HalError::WorkerLockPoisoned {
                    owner: "frontend",
                    lock: WorkerLockKind::Result,
                },
                WorkerFailureCategory::LockPoison,
            ),
            (
                HalError::internal(HalInternalKind::InvariantViolation, "unknown"),
                WorkerFailureCategory::Unknown,
            ),
            (
                HalError::WorkerReaperUnavailable,
                WorkerFailureCategory::LockPoison,
            ),
        ];
        for (error, category) in cases {
            assert_eq!(
                WorkerFailureClassifier::classify_terminal::<()>(
                    WorkerTerminalResult::RuntimeFailure(error.clone()),
                    "panic",
                ),
                ClassifiedWorkerTerminalResult::Failure { category, error },
            );
        }
    }

    #[test]
    fn composed_failure_keeps_primary_domain_and_cleanup_error() {
        let error = HalError::composed_failure(
            "書込みと後片付け",
            HalError::fmq_failed("write", "failure"),
            HalError::cleanup_failed("queue", "failure"),
        );
        assert_eq!(
            WorkerFailureClassifier::classify_terminal::<()>(
                WorkerTerminalResult::RuntimeFailure(error.clone()),
                "panic"
            ),
            ClassifiedWorkerTerminalResult::Failure {
                category: WorkerFailureCategory::Fmq,
                error
            },
        );
        assert!(matches!(
            WorkerFailureClassifier::classify_terminal::<()>(
                WorkerTerminalResult::PanicOrJoinFailure,
                "panic"
            ),
            ClassifiedWorkerTerminalResult::Failure {
                category: WorkerFailureCategory::Join,
                ..
            },
        ));
        assert_eq!(
            WorkerFailureClassifier::classify_terminal::<()>(
                WorkerTerminalResult::StopRequested,
                "panic"
            ),
            ClassifiedWorkerTerminalResult::StopRequested,
        );
    }
}
