mod av_sync_registry;
pub(crate) mod configure_txn;
pub(crate) mod demux;
pub(crate) mod dvr;
pub(crate) mod filter;
mod filter_producer_drain_gate {
    pub(crate) use super::queue_runtime::{
        FilterDrainBoundary, FilterDrainTxn, FilterProducerDrainGate, FilterProducerPermit,
    };
}
mod generation_boundary;
mod pcr_clock_anchor;
mod queue_runtime;
pub(crate) mod source_boundary;
#[cfg(test)]
mod transaction_contract_tests;
// runtime内の兄弟モジュールからの構築権限をホスト負例で検査する。
#[cfg(all(test, issuer_probe = "issuer_access"))]
#[path = "../../../host_ci/demux/tests/fixtures/issuer_access.rs"]
mod issuer_access_probe;
#[cfg(all(test, issuer_probe = "issuer_relation"))]
#[path = "../../../host_ci/demux/tests/fixtures/issuer_relation.rs"]
mod issuer_relation_probe;
mod watermark_classifier;

pub use configure_txn::{
    DvrConfigureOutcome, DvrConfigureReport, DvrConfigureStep, FilterConfigureOutcome,
    FilterConfigureReport, FilterConfigureStep,
};
pub use demux::{
    DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind, DemuxRuntimeQuarantineRequest,
    DemuxRuntimeState, DemuxStreamBoundaryRequest, DvrFilterLinkRequest,
    DvrQueueCleanupCommitError, DvrQueueCleanupDemuxOutcome, DvrQueueCleanupOutcome,
    DvrQueueCleanupReport, DvrQueueCleanupSkipReason, DvrQueueCleanupStep,
    DvrQueueCleanupStepOutcome, DvrRuntimeConfigureRequest, DvrRuntimeOperationRequest,
    DvrRuntimeRegistrationRequest, DvrStatusIntervalRuntimeRequest, FilterAvHandleReleaseRequest,
    FilterAvStreamTypeRuntimeRequest, FilterCallbackCompletionRejection,
    FilterCallbackDeferFailure, FilterDelayHintRuntimeRequest, FilterDelayReport,
    FilterDelayReportFailure, FilterRuntimeConfigureRequest, FilterRuntimeOperationKind,
    FilterRuntimeOperationOutcome, FilterRuntimeOperationReport, FilterRuntimeOperationRequest,
    FilterRuntimeOperationSkipReason, FilterRuntimeOperationStep,
    FilterRuntimeOperationStepOutcome, FilterRuntimeRegistrationRequest,
    FilterSourceConnectRequest, FilterSourceDisconnectRequest, PlaybackConsumeReport,
    PlaybackQueueReadTxn, QueueDescriptorQueryError, ReleaseOnlyFilterAvBacking,
    ReleaseOnlyFilterAvRetention, ValidatedPacketIngressRequest,
};
pub use dvr::{
    DvrDataFormat, DvrKind, DvrRuntimeSnapshot, DvrRuntimeState, DvrStatusEvent,
    PlaybackFlushDiagnostic, PlaybackStats, RecordDvrFilterRelationState,
};
pub use filter::{FilterRuntimeSnapshot, FilterRuntimeState, FilterStatusEvent};
pub use generation_boundary::{DemuxStreamGeneration, StreamBoundaryError, StreamBoundaryReport};
pub use queue_runtime::{
    FilterCallbackAdmission, FilterCallbackDeferOutcome, FilterCallbackEvent, FilterCallbackOrder,
    FilterCallbackOrderPlan, FilterCallbackPermit, FilterCallbackStart, QueueDescriptorExportPlan,
    QueueDescriptorExportTarget, QueueDescriptorSnapshot, QueueGrantorDescriptorSnapshot,
    QueueRuntimeError, QueueRuntimeErrorKind, QueueRuntimeLockKind,
};
pub use source_boundary::{SourceBoundaryOutcome, SourceBoundaryReport, SourceBoundaryStep};
pub use watermark_classifier::{
    WatermarkClassifier, WatermarkDecision, WatermarkPolicy, WatermarkQueueSnapshot,
};
