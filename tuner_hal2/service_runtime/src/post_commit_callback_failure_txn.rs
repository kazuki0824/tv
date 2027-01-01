use maleicacid_tuner_hal2_common::HalError;

use crate::boot::TunerServiceRuntime;
use crate::boot::{CallbackDeliveryFailureReport, FilterCallbackFailureReport};
use crate::diagnostics::WorkerFailureCategory;
use crate::worker_failure_classifier::ClassifiedCallbackFailure;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CallbackHealthEffect {
    Preserve,
    MarkUnhealthy,
}

fn callback_health_effect(
    report: &CallbackDeliveryFailureReport,
    category: WorkerFailureCategory,
) -> CallbackHealthEffect {
    let preserve = match report {
        CallbackDeliveryFailureReport::Dvr { .. } => matches!(
            category,
            WorkerFailureCategory::CallbackArtifact
                | WorkerFailureCategory::CallbackPolicy
                | WorkerFailureCategory::CallbackCleanup
        ),
        CallbackDeliveryFailureReport::FrontendEvent { .. }
        | CallbackDeliveryFailureReport::FrontendScanEnd { .. } => {
            return filter_callback_health_effect(category);
        }
    };
    if preserve {
        CallbackHealthEffect::Preserve
    } else {
        CallbackHealthEffect::MarkUnhealthy
    }
}

fn filter_callback_health_effect(category: WorkerFailureCategory) -> CallbackHealthEffect {
    if category == WorkerFailureCategory::CallbackArtifact {
        CallbackHealthEffect::Preserve
    } else {
        CallbackHealthEffect::MarkUnhealthy
    }
}

pub(crate) struct PostCommitCallbackFailureTxn<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl<'a> PostCommitCallbackFailureTxn<'a> {
    pub(crate) fn new(runtime: &'a mut TunerServiceRuntime) -> Self {
        Self { runtime }
    }

    pub(crate) fn execute_filter(
        self,
        classified: ClassifiedCallbackFailure<FilterCallbackFailureReport>,
    ) -> HalError {
        let (report, category) = classified.into_parts();
        self.runtime.commit_filter_callback_failure_effects(
            report.owner_id,
            report.owner_generation,
            report.phase,
            report.primary,
            filter_callback_health_effect(category),
        )
    }

    pub(crate) fn execute(self, classified: ClassifiedCallbackFailure) -> Result<(), HalError> {
        let (report, category) = classified.into_parts();
        let health_effect = callback_health_effect(&report, category);
        self.runtime
            .commit_post_callback_failure_effects(report, health_effect)
    }
}
