use maleicacid_tuner_hal2_common::HalError;

use crate::boot::TunerServiceRuntime;
use crate::boot::{CallbackDeliveryFailurePhase, CallbackDeliveryFailureReport};
use crate::diagnostics::WorkerFailureCategory;
use crate::worker_failure_classifier::ClassifiedCallbackFailure;
use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId};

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
        CallbackDeliveryFailureReport::Filter { .. }
        | CallbackDeliveryFailureReport::FrontendEvent { .. }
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
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    ) -> HalError {
        let category =
            crate::worker_failure_classifier::WorkerFailureClassifier::classify_callback_phase(
                phase,
            );
        let effect = filter_callback_health_effect(category);
        self.runtime.commit_filter_callback_failure_effects(
            owner_id,
            owner_generation,
            phase,
            primary,
            effect,
        )
    }

    pub(crate) fn execute(self, classified: ClassifiedCallbackFailure) -> Result<(), HalError> {
        let (report, category) = classified.into_parts();
        let health_effect = callback_health_effect(&report, category);
        self.runtime
            .commit_post_callback_failure_effects(report, health_effect)
    }
}
