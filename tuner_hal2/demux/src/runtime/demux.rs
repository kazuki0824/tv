use std::cell::Cell;
#[cfg(test)]
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use maleicacid_tuner_hal2_common::{FirstErrorCollector, FmqFailureKind, TS_PACKET_SIZE};
use maleicacid_tuner_hal2_control_core::{FmqDeliveryAction, FmqDeliveryTxn, FmqObjectKind};

use crate::av::{
    AvDataId, AvDataIdAllocator, AvDataIdState, AvFilterReleaseState, AvFlowDiagnosticSnapshot,
    AvHandleReleaseDescriptor, AvHandleReleaseInput, AvHandleReleaseKind, AvHandleReleaseOutcome,
    AvHandleReleaseTxn, AvPayloadDeliveryOutcome, AvSharedBacking, AvSharedHandleExport,
};
use crate::config::{AvStreamTypeConfig, FilterDelayHint, FilterDelayReadiness, OpenFilterRequest};
#[cfg(test)]
use crate::config::{ConfigInputPid, FilterOpenType};
use crate::packet_pipeline::{
    FilterPipelineConfig, PacketPipeline, PipelineBoundaryReason, PipelineDeliveryAction,
    PipelineDiagnostic, PipelineDiagnosticCounters, PipelineFilterView, PipelineGeneratedEvent,
    PipelineInputKind, PipelineOpenKind, PipelineReport, PipelineResetReport,
    RecordIndexCommitMode,
};
use crate::TsInputOrigin;

use super::av_sync_registry::AvSyncRegistry;
use super::dvr::{
    DvrDataFormat, DvrKind, DvrRuntime, DvrRuntimeSnapshot, DvrRuntimeState, DvrStatusEvent,
    RecordDvrFilterRelationState,
};
use super::filter::{
    FilterRuntime, FilterRuntimeSnapshot, FilterRuntimeState, FilterSource, FilterStatusEvent,
};
use super::filter_producer_drain_gate::{
    FilterDrainBoundary, FilterDrainTxn, FilterProducerDrainGate, FilterProducerPermit,
};
use super::generation_boundary::DemuxStreamGeneration;
use super::pcr_clock_anchor::{
    PcrClockAnchorStore, PcrObservationOutcome, PreparedPcrInvalidation,
};
use super::queue_runtime::{
    DvrQueueDrainStep, DvrRollbackQueuePosition, FilterCallbackAdmission,
    FilterCallbackDeferOutcome, FilterCallbackEvent, FilterCallbackOrder, FilterCallbackOrderPlan,
    FilterCallbackPermit, FilterCallbackStart, FilterRollbackDeliveryPosition,
    QueueDescriptorExportPlan, QueueDescriptorExportTarget, QueueEpochDrainTxn, QueueRuntime,
    QueueRuntimeError, QueueRuntimeErrorKind,
};
use super::source_boundary::{
    apply_filter_source_boundary_change, connect_filter_source_boundary_change,
    PreparedSourceRelationMutation, SourceBoundaryReport, SourceBoundaryTxn,
};
mod filter_delay_delivery;
pub use filter_delay_delivery::{FilterDelayReport, FilterDelayReportFailure};
#[cfg(test)]
mod gate_poison_tests;
const TUNER_EVENT_DATA_READY: u32 = 1 << 0;
#[cfg(test)]
pub(crate) const TEST_PENDING_FILTER_EVENT_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecordDvrMirrorWriteOutcome {
    Written,
    WakePending,
    Overflow,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FilterQueuePayloadError {
    Overflow(DemuxRuntimeError),
    Runtime(DemuxRuntimeError),
}

impl FilterQueuePayloadError {
    fn runtime_error(self) -> DemuxRuntimeError {
        match self {
            Self::Overflow(error) | Self::Runtime(error) => error,
        }
    }

    const fn is_overflow(&self) -> bool {
        matches!(self, Self::Overflow(_))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemuxRuntimeState {
    Open,
    Closing,
    CleanupFailed,
    Closed,
    Failed,
    Quarantined,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemuxRuntimeErrorKind {
    FilterMissing,
    DvrMissing,
    QueueMissing,
    InvalidState,
    InvalidDvrFilter,
    UnsupportedDvrOperation,
    SourceLifecycle,
    SinkLifecycle,
    InvalidSourceSubtype,
    InvalidSinkSubtype,
    SelfReference,
    PidMismatch,
    PipelineFailed,
    GenerationExhausted,
    QueueRuntimeFailure,
    QueueCapacityExceeded,
    QueueRuntimeFailureWithContext(QueueRuntimeError),
    QueueRuntimeFailureWithRollback {
        primary: QueueRuntimeError,
        rollback: QueueRuntimeError,
    },
    FmqDeliveryFailed(FmqFailureKind),
    FmqDeliveryRollbackFailed {
        delivery: FmqFailureKind,
        rollback: QueueRuntimeError,
    },
    AvBackingFailure,
    /// 配送順序投影と未配送AV割当回収の双方が失敗した。Noneはgate未登録。
    CallbackProjectionAvCleanupFailed {
        projection: Option<QueueRuntimeError>,
    },
    SourceBoundaryRollbackFailed,
    RelationCommitUnknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemuxRuntimeError {
    pub kind: DemuxRuntimeErrorKind,
    pub id: Option<i32>,
    isolation_failure: Option<Box<DemuxRuntimeError>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterRuntimeOperationKind {
    Stop,
    Flush,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterRuntimeOperationStep {
    ValidateState,
    PipelineStop,
    PipelineFlush,
    QueueClear,
    PendingEventDiscard,
    PipelineRollback,
    MirrorQueueClear,
    QueuedPayloadClear,
    PcrAnchorInvalidate,
    ProducerDrainPrepare,
    ProducerDrainCommit,
    SourceGenerationPrepare,
    SourceGenerationRefresh,
    MarkStopped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterRuntimeOperationSkipReason {
    QueueNotPresent,
    QueueClearFailed,
    FilterMissingForOptionalFlush,
    AlreadyStoppedOrConfigured,
    OpenStateNoop,
    StopPreservesQueue,
    NoSourceDownstreams,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterRuntimeOperationStepOutcome {
    Succeeded(FilterRuntimeOperationStep),
    Failed {
        step: FilterRuntimeOperationStep,
        error: DemuxRuntimeErrorKind,
    },
    Skipped {
        step: FilterRuntimeOperationStep,
        reason: FilterRuntimeOperationSkipReason,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilterRuntimeOperationOutcome {
    Committed,
    Noop,
    Isolated {
        failed_step: FilterRuntimeOperationStep,
        cleanup_error: Option<DemuxRuntimeError>,
    },
    Failed {
        failed_step: FilterRuntimeOperationStep,
    },
    RolledBack {
        failed_step: FilterRuntimeOperationStep,
        rollback_step: FilterRuntimeOperationStep,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterRuntimeOperationReport {
    operation: FilterRuntimeOperationKind,
    filter_id: i32,
    steps: Vec<FilterRuntimeOperationStepOutcome>,
    outcome: Option<FilterRuntimeOperationOutcome>,
}

impl FilterRuntimeOperationReport {
    pub fn new(operation: FilterRuntimeOperationKind, filter_id: i32) -> Self {
        Self {
            operation,
            filter_id,
            steps: Vec::new(),
            outcome: None,
        }
    }

    pub fn succeeded(&mut self, step: FilterRuntimeOperationStep) {
        self.steps
            .push(FilterRuntimeOperationStepOutcome::Succeeded(step));
    }

    pub fn failed(&mut self, step: FilterRuntimeOperationStep, error: DemuxRuntimeErrorKind) {
        self.steps
            .push(FilterRuntimeOperationStepOutcome::Failed { step, error });
    }

    pub fn skipped(
        &mut self,
        step: FilterRuntimeOperationStep,
        reason: FilterRuntimeOperationSkipReason,
    ) {
        self.steps
            .push(FilterRuntimeOperationStepOutcome::Skipped { step, reason });
    }

    pub fn finish(&mut self, outcome: FilterRuntimeOperationOutcome) {
        self.outcome = Some(outcome);
    }

    pub const fn operation(&self) -> FilterRuntimeOperationKind {
        self.operation
    }

    pub const fn filter_id(&self) -> i32 {
        self.filter_id
    }

    pub fn steps(&self) -> &[FilterRuntimeOperationStepOutcome] {
        &self.steps
    }

    pub fn outcome(&self) -> Option<FilterRuntimeOperationOutcome> {
        self.outcome.clone()
    }
}

// stream境界の準備・確定を行うDemuxだけが構築・更新できる。
#[must_use = "a prepared stream boundary must be committed or explicitly abandoned"]
#[derive(Debug)]
pub(super) struct PreparedStreamBoundary {
    reason: PipelineBoundaryReason,
    expected_generation: u64,
    next_generation: DemuxStreamGeneration,
    reset: PipelineResetReport,
    prepared_pipeline: PacketPipeline,
    filter_queue_ids: Vec<i32>,
    filter_drains: Vec<(i32, FilterDrainTxn)>,
    pcr_invalidation: PreparedPcrInvalidation,
}

/// Filter queue cleanup の Demux 内部の call-local plan。
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
struct FilterQueueCleanupPlan {
    filter_id: i32,
    queue_present: bool,
    generation: u64,
    next_source_generation: Option<u64>,
    drain: FilterDrainTxn,
}

/// producer drain commit 済みであることを示す one-shot token。
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
struct CommittedFilterQueueCleanup {
    filter_id: i32,
    source_generation: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrQueueCleanupStep {
    Prepare,
    QueueClear,
    QueueEpochCommit,
    QueueRollback,
    RuntimeStateCommit,
    PlaybackPipelineReset,
    PcrAnchorInvalidate,
    RecordIndexReset,
    PlaybackResidualDiscard,
    PlaybackDiscardDiagnosticCommit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrQueueCleanupCommitError {
    failed_step: DvrQueueCleanupStep,
    error: DemuxRuntimeError,
    isolated: bool,
    rollback: Option<Result<(), DemuxRuntimeErrorKind>>,
}

impl DvrQueueCleanupCommitError {
    const fn new(
        failed_step: DvrQueueCleanupStep,
        error: DemuxRuntimeError,
        isolated: bool,
        rollback: Option<Result<(), DemuxRuntimeErrorKind>>,
    ) -> Self {
        Self {
            failed_step,
            error,
            isolated,
            rollback,
        }
    }

    const fn prepare_failed(error: DemuxRuntimeError, isolated: bool) -> Self {
        Self::new(DvrQueueCleanupStep::Prepare, error, isolated, None)
    }

    pub const fn failed_step(&self) -> DvrQueueCleanupStep {
        self.failed_step
    }

    pub fn error(self) -> DemuxRuntimeError {
        self.error
    }

    pub const fn outcome(&self) -> DvrQueueCleanupOutcome {
        if self.isolated {
            DvrQueueCleanupOutcome::Isolated {
                failed_step: self.failed_step,
            }
        } else {
            DvrQueueCleanupOutcome::Failed {
                failed_step: self.failed_step,
            }
        }
    }

    /// Noneは取消し未実行、Someは実際の取消しの成否を示す。
    pub const fn rollback_result(&self) -> Option<Result<(), DemuxRuntimeErrorKind>> {
        self.rollback
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrQueueCleanupSkipReason {
    PlaybackOnly,
    RecordOnly,
    NoRetainedPlaybackBytes,
    PrerequisiteFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrQueueCleanupStepOutcome {
    Succeeded(DvrQueueCleanupStep),
    Failed {
        step: DvrQueueCleanupStep,
        error: DemuxRuntimeErrorKind,
    },
    Skipped {
        step: DvrQueueCleanupStep,
        reason: DvrQueueCleanupSkipReason,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrQueueCleanupOutcome {
    Committed,
    Isolated { failed_step: DvrQueueCleanupStep },
    Failed { failed_step: DvrQueueCleanupStep },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrQueueCleanupReport {
    dvr_id: i32,
    steps: Vec<DvrQueueCleanupStepOutcome>,
    outcome: Option<DvrQueueCleanupOutcome>,
}

impl DvrQueueCleanupReport {
    pub fn new(dvr_id: i32) -> Self {
        Self {
            dvr_id,
            steps: Vec::new(),
            outcome: None,
        }
    }

    pub fn succeeded(&mut self, step: DvrQueueCleanupStep) {
        self.steps.push(DvrQueueCleanupStepOutcome::Succeeded(step));
    }

    pub fn failed(&mut self, step: DvrQueueCleanupStep, error: DemuxRuntimeErrorKind) {
        self.steps
            .push(DvrQueueCleanupStepOutcome::Failed { step, error });
    }

    pub fn skipped(&mut self, step: DvrQueueCleanupStep, reason: DvrQueueCleanupSkipReason) {
        self.steps
            .push(DvrQueueCleanupStepOutcome::Skipped { step, reason });
    }

    pub fn finish(&mut self, outcome: DvrQueueCleanupOutcome) {
        self.outcome = Some(outcome);
    }

    pub const fn dvr_id(&self) -> i32 {
        self.dvr_id
    }

    pub fn steps(&self) -> &[DvrQueueCleanupStepOutcome] {
        &self.steps
    }

    pub const fn outcome(&self) -> Option<DvrQueueCleanupOutcome> {
        self.outcome
    }
}

/// QueueEpochProtocol が発行する Demux 内部の call-local DVR cleanup plan。
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
struct DvrQueueCleanupPlan {
    dvr_id: i32,
    kind: DvrKind,
    next_playback_generation: Option<u64>,
    attached_record_filters: Vec<i32>,
    playback_coordinates: Option<(u64, u64)>,
    drain: QueueEpochDrainTxn,
}

/// queue epoch commit 済みであることを示す one-shot cleanup token。
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
struct CommittedDvrQueueCleanup {
    dvr_id: i32,
    kind: DvrKind,
    next_playback_generation: Option<u64>,
    attached_record_filters: Vec<i32>,
    playback_coordinates: Option<(u64, u64)>,
    queue_dropped_bytes: usize,
}

impl CommittedDvrQueueCleanup {
    const fn is_playback(&self) -> bool {
        matches!(self.kind, DvrKind::Playback)
    }
}

/// DVR cleanup の各 Demux phase の観測結果。再使用可能な変更権限ではない。
pub struct DvrQueueCleanupDemuxOutcome {
    pub kind: DvrKind,
    pub runtime_state_result: Result<(), DemuxRuntimeError>,
    pub playback_pipeline_reset: bool,
    pub playback_pcr_invalidated: bool,
    pub record_index_reset: Result<bool, DemuxRuntimeError>,
}

impl DemuxRuntimeError {
    pub const fn new(kind: DemuxRuntimeErrorKind, id: Option<i32>) -> Self {
        Self {
            kind,
            id,
            isolation_failure: None,
        }
    }

    /// 主因の型・対象を保持し、実際の回収・隔離後片付け失敗のみ追加する。
    /// 呼出し元で実行済みの結果値を合成するだけで、隔離や資源変更の権限は持たない。
    pub fn with_isolation_result(mut self, isolation: Result<(), Self>) -> Self {
        if let Err(error) = isolation {
            if self.isolation_failure.is_none() {
                self.isolation_failure = Some(Box::new(error));
            }
        }
        self
    }

    pub const fn primary_error(&self) -> Self {
        Self::new(self.kind, self.id)
    }

    pub fn isolation_error(&self) -> Option<&Self> {
        self.isolation_failure.as_deref()
    }

    pub const fn filter_missing(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::FilterMissing, Some(filter_id))
    }
    pub const fn dvr_missing(dvr_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::DvrMissing, Some(dvr_id))
    }
    pub const fn queue_missing(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::QueueMissing, Some(filter_id))
    }
    pub const fn invalid_state(id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::InvalidState, Some(id))
    }
    pub const fn invalid_dvr_filter(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::InvalidDvrFilter, Some(filter_id))
    }
    pub const fn unsupported_dvr_operation(dvr_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::UnsupportedDvrOperation, Some(dvr_id))
    }
    pub const fn source_lifecycle(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::SourceLifecycle, Some(filter_id))
    }
    pub const fn sink_lifecycle(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::SinkLifecycle, Some(filter_id))
    }
    pub const fn invalid_source_subtype(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::InvalidSourceSubtype, Some(filter_id))
    }
    pub const fn invalid_sink_subtype(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::InvalidSinkSubtype, Some(filter_id))
    }
    pub const fn self_reference(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::SelfReference, Some(filter_id))
    }
    pub const fn pid_mismatch(filter_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::PidMismatch, Some(filter_id))
    }
    pub const fn pipeline_failed() -> Self {
        Self::new(DemuxRuntimeErrorKind::PipelineFailed, None)
    }
    pub const fn generation_exhausted(id: Option<i32>) -> Self {
        Self::new(DemuxRuntimeErrorKind::GenerationExhausted, id)
    }
    pub const fn queue_runtime_failure(id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::QueueRuntimeFailure, Some(id))
    }
    pub const fn queue_runtime_error(id: i32, error: QueueRuntimeError) -> Self {
        match error.kind {
            QueueRuntimeErrorKind::GateLockPoisoned { .. }
            | QueueRuntimeErrorKind::EpochLockPoisoned(_)
            | QueueRuntimeErrorKind::ReadAvailabilityFailed => Self::new(
                DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(error),
                Some(id),
            ),
            _ => Self::queue_runtime_failure(id),
        }
    }
    pub const fn fmq_delivery_failure(id: i32, failure: FmqFailureKind) -> Self {
        Self::new(DemuxRuntimeErrorKind::FmqDeliveryFailed(failure), Some(id))
    }
    pub const fn fmq_delivery_rollback_failed(
        id: i32,
        delivery: FmqFailureKind,
        rollback: QueueRuntimeError,
    ) -> Self {
        Self::new(
            DemuxRuntimeErrorKind::FmqDeliveryRollbackFailed { delivery, rollback },
            Some(id),
        )
    }
    pub const fn av_backing_failure(id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::AvBackingFailure, Some(id))
    }
    pub const fn source_boundary_rollback_failed(filter_id: i32) -> Self {
        Self::new(
            DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed,
            Some(filter_id),
        )
    }
    pub const fn relation_commit_unknown(dvr_id: i32) -> Self {
        Self::new(DemuxRuntimeErrorKind::RelationCommitUnknown, Some(dvr_id))
    }
}

pub fn next_generation(current: u64) -> Result<u64, DemuxRuntimeError> {
    current
        .checked_add(1)
        .ok_or(DemuxRuntimeError::generation_exhausted(None))
}

fn av_payload_delivery_outcome_diagnostic(
    outcome: AvPayloadDeliveryOutcome,
    pid: crate::packet_pipeline::PacketPid,
    filter_id: i32,
) -> Option<crate::packet_pipeline::PipelineDiagnostic> {
    match outcome {
        AvPayloadDeliveryOutcome::Delivered(_) => None,
        AvPayloadDeliveryOutcome::PayloadEmpty => {
            Some(crate::packet_pipeline::PipelineDiagnostic::av_payload_empty(pid, filter_id))
        }
        AvPayloadDeliveryOutcome::DataIdExhausted => {
            Some(crate::packet_pipeline::PipelineDiagnostic::av_data_id_exhausted(pid, filter_id))
        }
    }
}

#[derive(Clone, Debug)]
pub struct DemuxRuntimeSnapshot {
    state: DemuxRuntimeState,
    stream_boundary_generation: u64,
    pipeline: PacketPipeline,
    filters: BTreeMap<i32, FilterRuntime>,
    dvrs: BTreeMap<i32, DvrRuntime>,
    filter_producer_gates: BTreeMap<i32, FilterProducerDrainGate>,
    filter_queue_runtimes: BTreeMap<i32, QueueRuntime>,
    dvr_queue_runtimes: BTreeMap<i32, QueueRuntime>,
    pcr_clock_anchor_store: PcrClockAnchorStore,
    av_sync_registry: AvSyncRegistry,
    #[cfg(test)]
    filter_queue_mirror: BTreeMap<i32, VecDeque<Vec<u8>>>,
}

#[derive(Clone, Debug)]
struct DemuxRollbackIdentity(Arc<()>);

impl PartialEq for DemuxRollbackIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for DemuxRollbackIdentity {}

#[derive(Debug)]
struct DemuxRollbackEntry {
    identity: DemuxRollbackIdentity,
    snapshot: DemuxRuntimeSnapshot,
    delivery_positions: BTreeMap<i32, FilterRollbackDeliveryPosition>,
    dvr_positions: BTreeMap<i32, DvrRollbackQueuePosition>,
    incompatible_dvr_status: Cell<Option<i32>>,
}

/// 発行済みの復元票は複製できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackToken;
/// fn duplicate(token: DemuxRuntimeRollbackToken) { let _ = token.clone(); }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackToken;
/// fn require_copy<T: Copy>() {}
/// require_copy::<DemuxRuntimeRollbackToken>();
/// ```
#[derive(Debug, Eq, PartialEq)]
#[must_use = "復元票は復元または確定で消費する必要があります"]
pub struct DemuxRuntimeRollbackToken {
    identity: DemuxRollbackIdentity,
    demux_id: i32,
    token_id: u64,
    generation: u64,
}

impl DemuxRuntimeRollbackToken {
    pub const fn demux_id(&self) -> i32 {
        self.demux_id
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    // 試験で発行回数を比較する値。別ownerで同じ番号となる場合もある。
    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub const fn sequence(&self) -> u64 {
        self.token_id
    }

    const fn new(
        identity: DemuxRollbackIdentity,
        demux_id: i32,
        token_id: u64,
        generation: u64,
    ) -> Self {
        Self {
            identity,
            demux_id,
            token_id,
            generation,
        }
    }
}

/// 受理されなかった完了操作では元の配送権限を呼出し元へ返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackPermit};
/// fn discard(runtime: &mut DemuxRuntime, permit: FilterCallbackPermit) {
///     runtime.commit_callback_delivery(1, permit).unwrap_err();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackPermit};
/// fn discard(runtime: &DemuxRuntime, permit: FilterCallbackPermit) {
///     runtime.fail_callback_before_call(1, permit).unwrap_err();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_demux::FilterCallbackCompletionRejection;
/// fn discard(rejection: FilterCallbackCompletionRejection) {
///     let _error = rejection.error;
/// }
/// ```
#[must_use = "拒否されたcallback配送権限は発行元で処理してください"]
#[derive(Debug)]
pub struct FilterCallbackCompletionRejection {
    error: DemuxRuntimeError,
    pub permit: FilterCallbackPermit,
}

impl FilterCallbackCompletionRejection {
    /// 配送権限を保持したまま失敗理由を参照する。
    pub fn error(&self) -> &DemuxRuntimeError {
        &self.error
    }
}

/// 保留拒否時に未配送の順序票を発行元へ返す。
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackOrder};
/// fn discard(demux: &mut DemuxRuntime, order: FilterCallbackOrder) {
///     let _error = demux.defer_filter_callback_order(order).unwrap_err().0;
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_demux::FilterCallbackDeferFailure;
/// fn discard(failure: FilterCallbackDeferFailure) {
///     let _error = failure.error;
/// }
/// ```
#[derive(Debug)]
#[must_use = "保留拒否時の順序票は配送または回収する必要があります"]
pub struct FilterCallbackDeferFailure {
    error: DemuxRuntimeError,
    order: FilterCallbackOrder,
}

impl FilterCallbackDeferFailure {
    pub fn error(&self) -> &DemuxRuntimeError {
        &self.error
    }

    #[must_use = "返却された順序票は配送または回収する必要があります"]
    pub fn into_parts(self) -> (DemuxRuntimeError, FilterCallbackOrder) {
        (self.error, self.order)
    }
}

/// 拒否結果に含まれる復元票は発行元へ返す必要がある。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, DemuxRuntimeRollbackToken, DemuxRuntimeRollbackRestoreRequest};
/// fn reject(receiver: &mut DemuxRuntime, token: DemuxRuntimeRollbackToken) {
///     receiver.restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token)).unwrap_err();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, DemuxRuntimeRollbackToken, DemuxRuntimeRollbackCommitRequest};
/// fn reject(receiver: &mut DemuxRuntime, token: DemuxRuntimeRollbackToken) {
///     receiver.commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(token)).unwrap_err();
/// }
/// ```
/// ```compile_fail,E0599
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, DemuxRuntimeRollbackToken, DemuxRuntimeRollbackRestoreRequest};
/// fn reject(receiver: &mut DemuxRuntime, token: DemuxRuntimeRollbackToken) {
///     receiver.restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token)).unwrap_err().into_issuer_failure();
/// }
/// ```
/// ```compile_fail,E0599
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, DemuxRuntimeRollbackToken, DemuxRuntimeRollbackCommitRequest};
/// fn reject(receiver: &mut DemuxRuntime, token: DemuxRuntimeRollbackToken) {
///     receiver.commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(token)).unwrap_err().into_issuer_failure();
/// }
/// ```
#[derive(Debug)]
#[must_use = "拒否された復元票は発行元へ返す必要があります"]
pub enum DemuxRuntimeRollbackFailure {
    Rejected {
        error: DemuxRuntimeError,
        token: Box<DemuxRuntimeRollbackToken>,
    },
    Failed(DemuxRuntimeError),
}

impl DemuxRuntimeRollbackFailure {
    /// 未消費の復元票を保持したまま診断を参照する。
    pub fn error(&self) -> &DemuxRuntimeError {
        match self {
            Self::Rejected { error, .. } | Self::Failed(error) => error,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DemuxRuntimeRollbackTokenPrepareRequest {
    demux_id: i32,
}

impl DemuxRuntimeRollbackTokenPrepareRequest {
    pub const fn new(demux_id: i32) -> Self {
        Self { demux_id }
    }
}

/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntimeRollbackRestoreRequest, DemuxRuntimeRollbackToken};
/// fn discard(token: DemuxRuntimeRollbackToken) { DemuxRuntimeRollbackRestoreRequest::new(token); }
/// ```
#[derive(Debug)]
#[must_use = "復元票を復元要求で消費する必要があります"]
pub struct DemuxRuntimeRollbackRestoreRequest {
    token: DemuxRuntimeRollbackToken,
}

impl DemuxRuntimeRollbackRestoreRequest {
    pub const fn new(token: DemuxRuntimeRollbackToken) -> Self {
        Self { token }
    }
}

/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntimeRollbackCommitRequest, DemuxRuntimeRollbackToken};
/// fn discard(token: DemuxRuntimeRollbackToken) { DemuxRuntimeRollbackCommitRequest::new(token); }
/// ```
#[derive(Debug)]
#[must_use = "復元票を確定要求で消費する必要があります"]
pub struct DemuxRuntimeRollbackCommitRequest {
    token: DemuxRuntimeRollbackToken,
}

impl DemuxRuntimeRollbackCommitRequest {
    pub const fn new(token: DemuxRuntimeRollbackToken) -> Self {
        Self { token }
    }
}

impl DemuxRuntimeSnapshot {
    pub fn generation(&self) -> u64 {
        self.stream_boundary_generation
    }
}

#[derive(Debug)]
pub struct FilterRuntimeRegistrationRequest<'a> {
    filter_id: i32,
    request: &'a OpenFilterRequest,
    pending_event_capacity: usize,
}

impl<'a> FilterRuntimeRegistrationRequest<'a> {
    pub const fn new(
        filter_id: i32,
        request: &'a OpenFilterRequest,
        pending_event_capacity: usize,
    ) -> Self {
        Self {
            filter_id,
            request,
            pending_event_capacity,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrRuntimeRegistrationRequest {
    dvr_id: i32,
    kind: DvrKind,
    buffer_size: i32,
    callback_present: bool,
}

impl DvrRuntimeRegistrationRequest {
    pub const fn new(dvr_id: i32, kind: DvrKind, buffer_size: i32, callback_present: bool) -> Self {
        Self {
            dvr_id,
            kind,
            buffer_size,
            callback_present,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FilterRuntimeConfigureRequest {
    filter_id: i32,
    config: crate::config::FilterConfig,
}

impl FilterRuntimeConfigureRequest {
    pub fn new(filter_id: i32, config: crate::config::FilterConfig) -> Self {
        Self { filter_id, config }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrRuntimeConfigureRequest {
    dvr_id: i32,
}

impl DvrRuntimeConfigureRequest {
    pub const fn new(dvr_id: i32) -> Self {
        Self { dvr_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrStatusReportingRequest {
    dvr_id: i32,
    status_mask: i32,
    low_threshold_bytes: usize,
    high_threshold_bytes: usize,
    data_format: DvrDataFormat,
    packet_size: i64,
}

impl DvrStatusReportingRequest {
    pub const fn new(
        dvr_id: i32,
        status_mask: i32,
        low_threshold_bytes: usize,
        high_threshold_bytes: usize,
        data_format: DvrDataFormat,
        packet_size: i64,
    ) -> Self {
        Self {
            dvr_id,
            status_mask,
            low_threshold_bytes,
            high_threshold_bytes,
            data_format,
            packet_size,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DemuxStreamBoundaryRequest {
    reason: PipelineBoundaryReason,
}

impl DemuxStreamBoundaryRequest {
    pub const fn new(reason: PipelineBoundaryReason) -> Self {
        Self { reason }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterRuntimeOperationRequest {
    filter_id: i32,
}

impl FilterRuntimeOperationRequest {
    pub const fn new(filter_id: i32) -> Self {
        Self { filter_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrRuntimeOperationRequest {
    dvr_id: i32,
}

impl DvrRuntimeOperationRequest {
    pub const fn new(dvr_id: i32) -> Self {
        Self { dvr_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterAvHandleReleaseRequest {
    filter_id: i32,
    descriptor: AvHandleReleaseDescriptor,
    av_data_id: i64,
}

impl FilterAvHandleReleaseRequest {
    pub const fn new(
        filter_id: i32,
        descriptor: AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Self {
        Self {
            filter_id,
            descriptor,
            av_data_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterAvStreamTypeRuntimeRequest {
    filter_id: i32,
    config: AvStreamTypeConfig,
}

impl FilterAvStreamTypeRuntimeRequest {
    pub const fn new(filter_id: i32, config: AvStreamTypeConfig) -> Self {
        Self { filter_id, config }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterDelayHintRuntimeRequest {
    filter_id: i32,
    hint: FilterDelayHint,
}

impl FilterDelayHintRuntimeRequest {
    pub const fn new(filter_id: i32, hint: FilterDelayHint) -> Self {
        Self { filter_id, hint }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrFilterLinkRequest {
    dvr_id: i32,
    filter_id: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecordDvrFilterRelationOperation {
    Attach,
    Detach,
    RemoveFilter,
}

#[derive(Debug)]
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
struct PreparedDvrFilterRelation {
    dvr_id: i32,
    filter_id: i32,
    operation: RecordDvrFilterRelationOperation,
    next_generation: u64,
    next_filters: BTreeSet<i32>,
    changed: bool,
    #[cfg(test)]
    commit_fault: Option<RecordDvrFilterRelationCommitFault>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecordDvrFilterRelationCommitFault {
    RejectBeforeCommit,
    UnknownAfterApply,
}

// 関係集合・世代・隔離状態の正本。DemuxRuntimeの排他的借用で準備、境界、確定する。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RecordDvrFilterRelationTxn {
    filters: BTreeSet<i32>,
    generation: u64,
    state: RecordDvrFilterRelationState,
}

impl RecordDvrFilterRelationTxn {
    pub(super) fn new() -> Self {
        Self {
            filters: BTreeSet::new(),
            generation: 0,
            state: RecordDvrFilterRelationState::Healthy,
        }
    }

    pub(super) fn filters(&self) -> &BTreeSet<i32> {
        &self.filters
    }
    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }
    pub(super) const fn state(&self) -> RecordDvrFilterRelationState {
        self.state
    }

    fn prepare(
        &mut self,
        dvr_id: i32,
        filter_id: i32,
        operation: RecordDvrFilterRelationOperation,
    ) -> Result<PreparedDvrFilterRelation, DemuxRuntimeError> {
        let mut next_filters = self.filters.clone();
        let changed = if operation == RecordDvrFilterRelationOperation::Attach {
            next_filters.insert(filter_id)
        } else {
            next_filters.remove(&filter_id)
        };
        let next_generation = if changed {
            match self.generation.checked_add(1) {
                Some(next) => next,
                None => {
                    self.state = RecordDvrFilterRelationState::Quarantined;
                    return Err(DemuxRuntimeError::generation_exhausted(Some(dvr_id)));
                }
            }
        } else {
            self.generation
        };
        Ok(PreparedDvrFilterRelation {
            dvr_id,
            filter_id,
            operation,
            next_generation,
            next_filters,
            changed,
            #[cfg(test)]
            commit_fault: None,
        })
    }

    fn commit(&mut self, prepared: PreparedDvrFilterRelation) -> Result<(), DemuxRuntimeError> {
        self.filters = prepared.next_filters;
        self.generation = prepared.next_generation;
        #[cfg(test)]
        if prepared.commit_fault == Some(RecordDvrFilterRelationCommitFault::UnknownAfterApply) {
            self.state = RecordDvrFilterRelationState::Quarantined;
            return Err(DemuxRuntimeError::relation_commit_unknown(prepared.dvr_id));
        }
        Ok(())
    }

    pub(super) fn restore(
        &mut self,
        filters: BTreeSet<i32>,
        generation: u64,
        state: RecordDvrFilterRelationState,
    ) {
        self.filters = filters;
        self.generation = generation;
        self.state = state;
    }
}

impl DvrFilterLinkRequest {
    pub const fn new(dvr_id: i32, filter_id: i32) -> Self {
        Self { dvr_id, filter_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrStatusIntervalRuntimeRequest {
    dvr_id: i32,
    interval_ms: u64,
}

impl DvrStatusIntervalRuntimeRequest {
    pub const fn new(dvr_id: i32, interval_ms: u64) -> Self {
        Self {
            dvr_id,
            interval_ms,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterSourceDisconnectRequest {
    sink_filter_id: i32,
}

impl FilterSourceDisconnectRequest {
    pub const fn new(sink_filter_id: i32) -> Self {
        Self { sink_filter_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterSourceConnectRequest {
    sink_filter_id: i32,
    source_filter_id: i32,
}

impl FilterSourceConnectRequest {
    pub const fn new(sink_filter_id: i32, source_filter_id: i32) -> Self {
        Self {
            sink_filter_id,
            source_filter_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DemuxRuntimeQuarantineRequest;

impl DemuxRuntimeQuarantineRequest {
    pub const fn new() -> Self {
        Self
    }
}

// 1入力内でのみ共有するRaw伝播の訪問先と、最初の全走査で得た候補。
#[derive(Default)]
struct RawInputPropagation {
    visited: BTreeSet<i32>,
    downstream_candidates: BTreeMap<(i32, u64), Vec<i32>>,
}

#[cfg(test)]
thread_local! {
    static RAW_DOWNSTREAM_CANDIDATE_INSERTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug)]
pub struct ValidatedPacketIngressRequest<'a> {
    validated: &'a crate::packet_pipeline::ValidatedTsPacket<'a>,
    origin: TsInputOrigin,
    input_observation: Option<crate::PacketHeaderObservation>,
}

impl<'a> ValidatedPacketIngressRequest<'a> {
    pub const fn new(
        validated: &'a crate::packet_pipeline::ValidatedTsPacket<'a>,
        origin: TsInputOrigin,
    ) -> Self {
        Self {
            validated,
            origin,
            input_observation: None,
        }
    }

    pub fn with_input_observation(mut self, input: crate::PacketHeaderObservation) -> Self {
        self.input_observation = Some(input);
        self
    }
}

/// Filterの登録解除後の割当て保持結果。保持物がある場合はその所有権を呼出し元へ返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, DemuxRuntimeError};
/// fn discard(runtime: &mut DemuxRuntime) -> Result<(), DemuxRuntimeError> {
///     runtime.take_filter_av_backing_for_release_only(7)?;
///     Ok(())
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(runtime: &mut DemuxRuntime) {
///     runtime.take_filter_av_backing_for_release_only(7).unwrap();
/// }
/// ```
#[derive(Debug)]
#[must_use = "保持された解放専用AV backingを正規の所有者へ渡してください"]
pub enum ReleaseOnlyFilterAvRetention {
    NotRetained,
    Retained(ReleaseOnlyFilterAvBacking),
}

#[cfg(test)]
impl ReleaseOnlyFilterAvRetention {
    #[track_caller]
    fn expect_retained(self) -> ReleaseOnlyFilterAvBacking {
        match self {
            Self::Retained(backing) => backing,
            Self::NotRetained => panic!("解放専用AV backingが期待されます"),
        }
    }
}

/// Filterの登録解除後も保持する割当てと、その実際のcallback発行元。
/// 外部から別のgate・backingの組を構成できない。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, ReleaseOnlyFilterAvBacking};
/// fn discard(runtime: &mut DemuxRuntime, backing: ReleaseOnlyFilterAvBacking) {
///     runtime.restore_filter_av_backing_after_failed_remove(backing).unwrap_err();
/// }
/// ```
#[derive(Debug)]
#[must_use = "解放専用AV backingを保持・復元するか、解放完了または最終参照終了後に明示的に破棄してください"]
pub struct ReleaseOnlyFilterAvBacking {
    filter_id: i32,
    gate: FilterProducerDrainGate,
    backing: AvSharedBacking,
}

impl ReleaseOnlyFilterAvBacking {
    pub fn discard_owned_undelivered_media(
        &mut self,
        order: &FilterCallbackOrder,
    ) -> Result<(), DemuxRuntimeError> {
        if order.filter_id() != self.filter_id {
            return Ok(());
        }
        let FilterCallbackEvent::Media(descriptor) = order.event() else {
            return Ok(());
        };
        // 退役済み通知は保持中の割当てがなければ既存の失効通知として扱う。
        if !matches!(
            self.backing
                .classify_release(AvHandleReleaseDescriptor::Empty, descriptor.data_id),
            AvHandleReleaseOutcome::AllocationReleased { .. }
        ) {
            return Ok(());
        }
        reclaim_owned_undelivered_media(&self.gate, Some(&mut self.backing), order)
    }

    pub fn apply_release_after_close(
        &mut self,
        descriptor: AvHandleReleaseDescriptor,
        data_id: AvDataId,
    ) -> AvHandleReleaseOutcome {
        self.backing.apply_release_after_close(descriptor, data_id)
    }

    pub fn release_is_complete(&self) -> bool {
        self.backing.release_is_complete()
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn diagnostic_snapshot(&self) -> AvFlowDiagnosticSnapshot {
        self.backing.diagnostic_snapshot()
    }

    #[cfg(test)]
    fn active_allocation_count(&self) -> usize {
        self.backing.active_allocation_count()
    }
}

fn reclaim_owned_undelivered_media(
    gate: &FilterProducerDrainGate,
    backing: Option<&mut AvSharedBacking>,
    order: &FilterCallbackOrder,
) -> Result<(), DemuxRuntimeError> {
    let filter_id = order.filter_id();
    if gate
        .reclaim_owned_undelivered_media(order, backing)
        .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?
    {
        Ok(())
    } else {
        Err(DemuxRuntimeError::av_backing_failure(filter_id))
    }
}

#[derive(Debug)]
pub struct DemuxRuntime {
    demux_id: i32,
    state: DemuxRuntimeState,
    stream_boundary: super::generation_boundary::StreamBoundaryTxn,
    pipeline: PacketPipeline,
    filters: BTreeMap<i32, FilterRuntime>,
    dvrs: BTreeMap<i32, DvrRuntime>,
    filter_producer_gates: BTreeMap<i32, FilterProducerDrainGate>,
    deferred_callback_filters: BTreeSet<i32>,
    #[cfg(test)]
    filter_queue_mirror: BTreeMap<i32, VecDeque<Vec<u8>>>,
    filter_queue_runtimes: BTreeMap<i32, QueueRuntime>,
    dvr_queue_runtimes: BTreeMap<i32, QueueRuntime>,
    filter_av_backings: BTreeMap<i32, AvSharedBacking>,
    av_data_id_allocator: Arc<AvDataIdAllocator>,
    pcr_clock_anchor_store: PcrClockAnchorStore,
    av_sync_registry: AvSyncRegistry,
    rollback_snapshots: BTreeMap<u64, DemuxRollbackEntry>,
    next_rollback_token_id: u64,
    #[cfg(test)]
    next_record_relation_commit_fault: Option<RecordDvrFilterRelationCommitFault>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct PlaybackConsumeReport {
    pub bytes_read: usize,
    pub completed_packets: usize,
    pub malformed_packets: usize,
    pub malformed_bytes: usize,
    pub dropped_bytes: usize,
    pub packet_reports: Vec<PipelineReport>,
}

#[derive(Debug)]
pub struct PlaybackQueueReadTxn {
    dvr_id: i32,
    token: Option<super::queue_runtime::QueueEpochToken>,
    origin: TsInputOrigin,
    read_limit: usize,
}

impl PlaybackQueueReadTxn {
    pub const fn origin(&self) -> TsInputOrigin {
        self.origin
    }

    pub const fn read_limit(&self) -> usize {
        self.read_limit
    }
}

#[derive(Debug)]
pub enum QueueDescriptorQueryError {
    FilterMissing(i32),
    DvrMissing(i32),
    InvalidState(i32),
    Unavailable(i32),
    RuntimeMissing(i32),
    Runtime(QueueRuntimeError),
}

// 1回のRaw境界操作の完了記録。Filterの状態・関係・世代の正本にはしない。
#[derive(Default)]
pub(super) struct RawBoundaryProgress {
    cleared_queues: BTreeSet<i32>,
    committed_relations: BTreeSet<i32>,
    isolated_filters: BTreeSet<i32>,
}

impl RawBoundaryProgress {
    pub(super) fn relation_processed(&self, filter_id: i32) -> bool {
        self.committed_relations.contains(&filter_id) || self.isolated_filters.contains(&filter_id)
    }

    pub(super) fn record_relation_commit(&mut self, filter_id: i32) {
        self.committed_relations.insert(filter_id);
    }

    fn queue_processed(&self, filter_id: i32) -> bool {
        self.cleared_queues.contains(&filter_id) || self.isolated_filters.contains(&filter_id)
    }
}

impl DemuxRuntime {
    fn register_av_sync_pcr_filter(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let prepared = self
            .av_sync_registry
            .prepare_register_pcr_filter(filter_id)
            .map_err(|_| DemuxRuntimeError::invalid_state(filter_id))?;
        self.av_sync_registry.commit(prepared);
        Ok(())
    }

    fn register_av_sync_media_filter(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let prepared = self
            .av_sync_registry
            .prepare_register_media_filter(filter_id)
            .map_err(|_| DemuxRuntimeError::invalid_state(filter_id))?;
        self.av_sync_registry.commit(prepared);
        Ok(())
    }

    fn unregister_av_sync_filter(&mut self, filter_id: i32) {
        let prepared = self.av_sync_registry.prepare_unregister_filter(filter_id);
        self.av_sync_registry.commit(prepared);
    }

    pub fn av_sync_hw_id_for_media_filter(&self, filter_id: i32) -> Option<i32> {
        self.av_sync_registry.hw_sync_id_for_media_filter(filter_id)
    }

    pub fn pcr_filter_id_for_av_sync_hw_id(&self, hw_id: i32) -> Option<i32> {
        self.av_sync_registry.pcr_filter_id_for_hw_sync_id(hw_id)
    }

    pub fn pcr_clock_time_90khz(&self, filter_id: i32) -> Option<u64> {
        let filter = self.filters.get(&filter_id)?;
        self.pcr_clock_anchor_store
            .current_time_90khz(filter_id, filter.generation())
    }

    #[cfg(test)]
    pub(crate) fn pcr_anchor_observation_for_test(&self, filter_id: i32) -> Option<(u64, u64)> {
        self.pcr_clock_anchor_store.observation_for_test(filter_id)
    }

    fn invalidate_pcr_clock_anchor(&mut self, filter_id: i32) {
        let prepared = self
            .pcr_clock_anchor_store
            .prepare_invalidate_filter(filter_id);
        self.pcr_clock_anchor_store.commit_invalidation(prepared);
    }

    fn invalidate_pcr_clock_anchors_after_filter_stop(&mut self, filter_id: i32) {
        self.invalidate_pcr_clock_anchor(filter_id);
        if !self
            .filters
            .get(&filter_id)
            .is_some_and(|filter| filter.open_kind() == PipelineOpenKind::Raw)
        {
            return;
        }
        let mut downstream = self.source_filter_downstream_ids(filter_id);
        while let Some(sink_id) = downstream.pop() {
            match self.filters.get(&sink_id).map(FilterRuntime::open_kind) {
                Some(PipelineOpenKind::Pcr) => self.invalidate_pcr_clock_anchor(sink_id),
                Some(PipelineOpenKind::Raw) => {
                    downstream.extend(self.source_filter_downstream_ids(sink_id));
                }
                _ => {}
            }
        }
    }

    // Rawの出力originは上流の入力世代を直接保持しない。境界確定時は既存の
    // source relationを辿り、同じ枝に属する子の連続性・組立・時計だけを失効させる。
    fn reset_raw_output_origins(
        &mut self,
        source_filter_id: i32,
        source_filter_generation: u64,
        filter_generation_boundary: bool,
    ) -> Vec<(i32, i32)> {
        let mut boundary_sinks = Vec::new();
        let mut sources = vec![(source_filter_id, source_filter_generation)];
        while let Some((source_filter_id, source_filter_generation)) = sources.pop() {
            let origin = TsInputOrigin::SourceFilter {
                source_filter_id,
                source_filter_generation,
            };
            self.pipeline.reset_origin(origin);
            for sink_id in self.source_filter_downstream_ids(source_filter_id) {
                let Some(sink) = self.filters.get_mut(&sink_id) else {
                    continue;
                };
                sink.reset_av_timestamp_association_for_origin(origin);
                sink.reset_section_delivery_state_for_origin(origin);
                match sink.open_kind() {
                    PipelineOpenKind::Raw => sources.push((sink_id, sink.generation())),
                    PipelineOpenKind::Pcr => self.invalidate_pcr_clock_anchor(sink_id),
                    PipelineOpenKind::Record if filter_generation_boundary => {
                        // 明示Filter世代境界では未配送索引も失効。録画済みTSの比較値と出力位置は保持する。
                        self.pipeline.reset_record_input_boundary(sink_id);
                    }
                    _ => {}
                }
                if filter_generation_boundary {
                    boundary_sinks.push((source_filter_id, sink_id));
                }
            }
        }
        boundary_sinks
    }

    fn reset_raw_filter_boundary(
        &mut self,
        filter_id: i32,
        generation: u64,
        direct_downstreams_reset_separately: bool,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        let mut primary_failures = FirstErrorCollector::new();
        let mut isolation_failures = FirstErrorCollector::new();
        for (source, sink) in self.reset_raw_output_origins(filter_id, generation, true) {
            if (!direct_downstreams_reset_separately || source != filter_id)
                && !progress.queue_processed(sink)
            {
                if let Err(error) = self.clear_existing_filter_queue_in_boundary(sink, progress) {
                    // 最初の主因は維持し、別枝で発生した最初の実隔離失敗も失わない。
                    primary_failures.push_error(error.primary_error());
                    if let Some(isolation) = error.isolation_failure {
                        isolation_failures.push_error(*isolation);
                    }
                }
            }
        }
        primary_failures
            .into_result()
            .map_err(|error| error.with_isolation_result(isolation_failures.into_result()))
    }

    fn reset_playback_input_origin(&mut self, origin: TsInputOrigin) {
        self.pipeline.reset_origin(origin);
        for filter in self.filters.values_mut() {
            filter.reset_av_timestamp_association_for_origin(origin);
            filter.reset_section_delivery_state_for_origin(origin);
        }
        // 直結Rawはplaybackとfrontendで出力originを共有する。実際に対象入力を観測した枝だけを失効する。
        let direct_raw_sources: Vec<_> = self
            .filters
            .values()
            .filter_map(|filter| {
                let view = filter.pipeline_view();
                let output = TsInputOrigin::SourceFilter {
                    source_filter_id: view.filter_id,
                    source_filter_generation: filter.generation(),
                };
                (view.open_kind == PipelineOpenKind::Raw
                    && view.source_filter.is_none()
                    && self.pipeline.raw_output_upstream_origin(output) == Some(origin))
                .then_some((view.filter_id, filter.generation()))
            })
            .collect();
        for (filter_id, generation) in direct_raw_sources {
            self.reset_raw_output_origins(filter_id, generation, false);
        }
    }

    fn invalidate_all_pcr_clock_anchors(&mut self) {
        let prepared = self.pcr_clock_anchor_store.prepare_invalidate_all();
        self.pcr_clock_anchor_store.commit_invalidation(prepared);
    }

    fn observe_pcr_clock(
        &mut self,
        validated: &crate::packet_pipeline::ValidatedTsPacket<'_>,
        delivery_filters: &[PipelineFilterView],
        suppression_reasons: &[crate::packet_pipeline::PipelineAssemblySuppressionReason],
        diagnostics: &mut Vec<PipelineDiagnostic>,
    ) {
        use crate::packet_pipeline::PipelineAssemblySuppressionReason as Suppression;

        let view = validated.view();
        // 配送対象として選択済みのPCR Filterだけを見る。PCRは下流のRaw入力元にならない。
        let targets = delivery_filters
            .iter()
            .filter(|filter| filter.open_kind == PipelineOpenKind::Pcr)
            .map(|filter| filter.filter_id);
        let repeated = suppression_reasons.iter().any(|reason| {
            matches!(
                reason,
                Suppression::DuplicatePacket | Suppression::DuplicatePacketPcrUpdated
            )
        });
        if view.discontinuity_indicator() && !repeated {
            for filter_id in targets {
                self.invalidate_pcr_clock_anchor(filter_id);
            }
            return;
        }
        if suppression_reasons.iter().any(|reason| {
            matches!(
                reason,
                Suppression::TransportErrorIndicator
                    | Suppression::DuplicatePacket
                    | Suppression::ContinuityCounterCollision
            )
        }) {
            return;
        }
        let Some(raw_pcr_base_33) = view.pcr_base_90khz() else {
            return;
        };
        for filter_id in targets {
            let Some(generation) = self.filters.get(&filter_id).map(FilterRuntime::generation)
            else {
                continue;
            };
            match self
                .pcr_clock_anchor_store
                .observe(filter_id, generation, raw_pcr_base_33, false)
            {
                PcrObservationOutcome::Observed
                | PcrObservationOutcome::Invalidated
                | PcrObservationOutcome::ClockUnavailable => {}
                PcrObservationOutcome::StaleGeneration => {
                    if let Err(error) = self.quarantine_filter_runtime(filter_id) {
                        diagnostics.push(PipelineDiagnostic::FilterQuarantineFailure {
                            pid: validated.pid(),
                            filter_id,
                            error,
                        });
                    }
                }
            }
        }
    }

    pub fn new(demux_id: i32, generation: u64) -> Self {
        Self::new_with_av_data_id_allocator(
            demux_id,
            generation,
            Arc::new(AvDataIdAllocator::default()),
        )
    }

    pub fn new_with_av_data_id_allocator(
        demux_id: i32,
        generation: u64,
        av_data_id_allocator: Arc<AvDataIdAllocator>,
    ) -> Self {
        Self {
            demux_id,
            state: DemuxRuntimeState::Open,
            stream_boundary: super::generation_boundary::StreamBoundaryTxn::new(generation),
            pipeline: PacketPipeline::default(),
            filters: BTreeMap::new(),
            dvrs: BTreeMap::new(),
            filter_producer_gates: BTreeMap::new(),
            deferred_callback_filters: BTreeSet::new(),
            #[cfg(test)]
            filter_queue_mirror: BTreeMap::new(),
            filter_queue_runtimes: BTreeMap::new(),
            dvr_queue_runtimes: BTreeMap::new(),
            filter_av_backings: BTreeMap::new(),
            av_data_id_allocator,
            pcr_clock_anchor_store: PcrClockAnchorStore::default(),
            av_sync_registry: AvSyncRegistry::default(),
            rollback_snapshots: BTreeMap::new(),
            next_rollback_token_id: 1,
            #[cfg(test)]
            next_record_relation_commit_fault: None,
        }
    }
    pub fn demux_id(&self) -> i32 {
        self.demux_id
    }
    pub fn state(&self) -> DemuxRuntimeState {
        self.state
    }
    pub fn generation(&self) -> u64 {
        self.stream_boundary.generation()
    }
    #[cfg(test)]
    pub(crate) fn pipeline(&self) -> &PacketPipeline {
        &self.pipeline
    }
    #[cfg(test)]
    pub(crate) fn pipeline_mut(&mut self) -> &mut PacketPipeline {
        &mut self.pipeline
    }
    pub(crate) fn filter(&self, filter_id: i32) -> Option<&FilterRuntime> {
        self.filters.get(&filter_id)
    }
    #[cfg(test)]
    pub(crate) fn filter_mut(&mut self, filter_id: i32) -> Option<&mut FilterRuntime> {
        self.filters.get_mut(&filter_id)
    }
    pub(crate) fn dvr(&self, dvr_id: i32) -> Option<&DvrRuntime> {
        self.dvrs.get(&dvr_id)
    }
    #[cfg(test)]
    pub(crate) fn dvr_mut(&mut self, dvr_id: i32) -> Option<&mut DvrRuntime> {
        self.dvrs.get_mut(&dvr_id)
    }
    pub fn mark_dvr_callback_unhealthy_from_typed_request(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.mark_dvr_callback_unhealthy(request.dvr_id)
    }

    pub(crate) fn mark_dvr_callback_unhealthy(
        &mut self,
        dvr_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        dvr.mark_callback_unhealthy();
        Ok(())
    }
    pub fn mark_filter_callback_unhealthy_from_typed_request(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.mark_filter_callback_unhealthy(request.filter_id)
    }

    pub(crate) fn mark_filter_callback_unhealthy(
        &mut self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        filter.mark_callback_unhealthy();
        Ok(())
    }

    pub fn export_filter_av_shared_handle_from_typed_request(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> Result<AvSharedHandleExport, DemuxRuntimeError> {
        self.export_filter_av_shared_handle(request.filter_id)
    }

    pub(crate) fn export_filter_av_shared_handle(
        &mut self,
        filter_id: i32,
    ) -> Result<AvSharedHandleExport, DemuxRuntimeError> {
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        if filter.state().is_closed_or_failed() || !filter.av_backing_present() {
            return Err(DemuxRuntimeError::invalid_state(filter_id));
        }
        self.filter_av_backings
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::av_backing_failure(filter_id))?
            .export_handle()
            .map_err(|_| DemuxRuntimeError::av_backing_failure(filter_id))
    }

    /// 使用中data IDを所有するbackingから診断snapshotを読み取る。
    pub fn av_flow_diagnostic_snapshot(&self, filter_id: i32) -> Option<AvFlowDiagnosticSnapshot> {
        self.filter_av_backings
            .get(&filter_id)
            .map(AvSharedBacking::diagnostic_snapshot)
    }

    /// 既存AV backingごとの閾値通過をpacket report単位で一度だけ消費する。
    pub fn take_av_flow_delivery_samples(
        &mut self,
    ) -> Vec<(i32, u64, u64, AvFlowDiagnosticSnapshot)> {
        self.filter_av_backings
            .iter_mut()
            .filter_map(|(filter_id, backing)| {
                backing
                    .take_delivery_sample()
                    .map(|(previous, threshold, snapshot)| {
                        (*filter_id, previous, threshold, snapshot)
                    })
            })
            .collect()
    }

    /// reportごとに枯渇閾値の通過を一度だけ取得する。
    pub fn take_av_flow_shortage_samples(
        &mut self,
    ) -> Vec<(i32, u64, u64, AvFlowDiagnosticSnapshot)> {
        self.filter_av_backings
            .iter_mut()
            .filter_map(|(filter_id, backing)| {
                backing
                    .take_shortage_sample()
                    .map(|(previous, threshold, snapshot)| {
                        (*filter_id, previous, threshold, snapshot)
                    })
            })
            .collect()
    }

    pub fn release_filter_av_handle_from_typed_request(
        &mut self,
        request: FilterAvHandleReleaseRequest,
    ) -> Result<AvHandleReleaseOutcome, DemuxRuntimeError> {
        self.release_filter_av_handle(request.filter_id, request.descriptor, request.av_data_id)
    }

    pub(crate) fn release_filter_av_handle(
        &mut self,
        filter_id: i32,
        descriptor: AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Result<AvHandleReleaseOutcome, DemuxRuntimeError> {
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let filter_state = if filter.state().is_closed_or_failed() {
            AvFilterReleaseState::Closed
        } else if filter.av_backing_present() {
            AvFilterReleaseState::OpenAv
        } else {
            AvFilterReleaseState::OpenNonAv
        };
        let data_id = AvDataId(av_data_id);
        if let Some(backing) = self.filter_av_backings.get_mut(&filter_id) {
            return Ok(backing.apply_release(descriptor, data_id));
        }
        if filter_state == AvFilterReleaseState::OpenAv {
            return Err(DemuxRuntimeError::av_backing_failure(filter_id));
        }
        let fallback_outcome = AvHandleReleaseTxn::classify(AvHandleReleaseInput {
            handle_kind: match descriptor {
                AvHandleReleaseDescriptor::Empty => AvHandleReleaseKind::Empty,
                AvHandleReleaseDescriptor::File(_) => AvHandleReleaseKind::UnknownFile,
            },
            data_id,
            data_id_state: AvDataIdState::Unknown,
        });
        Ok(fallback_outcome)
    }

    pub fn take_filter_av_backing_for_release_only(
        &mut self,
        filter_id: i32,
    ) -> Result<ReleaseOnlyFilterAvRetention, DemuxRuntimeError> {
        self.close_filter_producer_gate(filter_id)?;
        let std::collections::btree_map::Entry::Occupied(entry) =
            self.filter_av_backings.entry(filter_id)
        else {
            return Ok(ReleaseOnlyFilterAvRetention::NotRetained);
        };
        let gate = self
            .filter_producer_gates
            .get(&filter_id)
            .cloned()
            .ok_or(DemuxRuntimeError::av_backing_failure(filter_id))?;
        Ok(ReleaseOnlyFilterAvRetention::Retained(
            ReleaseOnlyFilterAvBacking {
                filter_id,
                gate,
                backing: entry.remove(),
            },
        ))
    }

    pub fn restore_filter_av_backing_after_failed_remove(
        &mut self,
        backing: ReleaseOnlyFilterAvBacking,
    ) -> Result<(), Box<ReleaseOnlyFilterAvBacking>> {
        let filter_id = backing.filter_id;
        if self.filter_av_backings.contains_key(&filter_id)
            || !self
                .filter_producer_gates
                .get(&filter_id)
                .is_some_and(|gate| gate.same_owner(&backing.gate))
        {
            return Err(Box::new(backing));
        }
        self.filter_av_backings.insert(filter_id, backing.backing);
        Ok(())
    }

    pub fn snapshot(&self) -> DemuxRuntimeSnapshot {
        DemuxRuntimeSnapshot {
            state: self.state,
            stream_boundary_generation: self.stream_boundary.generation(),
            pipeline: self.pipeline.clone(),
            filters: self.filters.clone(),
            dvrs: self.dvrs.clone(),
            filter_producer_gates: self.filter_producer_gates.clone(),
            filter_queue_runtimes: self.filter_queue_runtimes.clone(),
            dvr_queue_runtimes: self.dvr_queue_runtimes.clone(),
            pcr_clock_anchor_store: self.pcr_clock_anchor_store.clone(),
            av_sync_registry: self.av_sync_registry.clone(),
            #[cfg(test)]
            filter_queue_mirror: self.filter_queue_mirror.clone(),
        }
    }

    pub fn rollback_token_from_typed_request(
        &mut self,
        request: DemuxRuntimeRollbackTokenPrepareRequest,
    ) -> Result<DemuxRuntimeRollbackToken, DemuxRuntimeError> {
        if request.demux_id != self.demux_id {
            return Err(DemuxRuntimeError::invalid_state(request.demux_id));
        }
        let delivery_positions = self
            .filter_producer_gates
            .iter()
            .map(|(id, gate)| {
                gate.rollback_delivery_position()
                    .map(|position| (*id, position))
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let dvr_positions = self
            .dvrs
            .iter()
            .map(|(id, dvr)| {
                let position = self
                    .dvr_queue_runtimes
                    .get(id)
                    .ok_or_else(|| DemuxRuntimeError::queue_missing(*id))?
                    .rollback_dvr_position()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
                if !dvr.state().is_closed_or_failed() && !position.is_open() {
                    return Err(DemuxRuntimeError::invalid_state(*id));
                }
                Ok((*id, position))
            })
            .collect::<Result<BTreeMap<_, _>, DemuxRuntimeError>>()?;
        let token_id = self.next_rollback_token_id;
        self.next_rollback_token_id = self
            .next_rollback_token_id
            .checked_add(1)
            .ok_or(DemuxRuntimeError::generation_exhausted(Some(self.demux_id)))?;
        let snapshot = self.snapshot();
        let generation = snapshot.generation();
        let identity = DemuxRollbackIdentity(Arc::new(()));
        self.rollback_snapshots.insert(
            token_id,
            DemuxRollbackEntry {
                identity: identity.clone(),
                snapshot,
                delivery_positions,
                dvr_positions,
                incompatible_dvr_status: Cell::new(None),
            },
        );
        Ok(DemuxRuntimeRollbackToken::new(
            identity,
            self.demux_id,
            token_id,
            generation,
        ))
    }

    pub fn restore_from_rollback_request(
        &mut self,
        request: DemuxRuntimeRollbackRestoreRequest,
    ) -> Result<(), DemuxRuntimeRollbackFailure> {
        self.restore_from_rollback_token(request.token)
    }

    pub fn commit_rollback_request(
        &mut self,
        request: DemuxRuntimeRollbackCommitRequest,
    ) -> Result<(), DemuxRuntimeRollbackFailure> {
        self.take_rollback_snapshot(request.token).map(|_| ())
    }

    fn take_rollback_snapshot(
        &mut self,
        token: DemuxRuntimeRollbackToken,
    ) -> Result<DemuxRollbackEntry, DemuxRuntimeRollbackFailure> {
        if token.demux_id != self.demux_id {
            return Err(DemuxRuntimeRollbackFailure::Rejected {
                error: DemuxRuntimeError::invalid_state(token.demux_id),
                token: Box::new(token),
            });
        }
        // 数値IDが一致しても別Demuxの票は消費しない。発行元で再試行できる。
        let valid = self
            .rollback_snapshots
            .get(&token.token_id)
            .is_some_and(|entry| {
                entry.identity == token.identity && entry.snapshot.generation() == token.generation
            });
        if !valid {
            return Err(DemuxRuntimeRollbackFailure::Rejected {
                error: DemuxRuntimeError::invalid_state(self.demux_id),
                token: Box::new(token),
            });
        }
        self.rollback_snapshots
            .remove(&token.token_id)
            .ok_or(DemuxRuntimeRollbackFailure::Failed(
                DemuxRuntimeError::invalid_state(self.demux_id),
            ))
    }

    pub(crate) fn restore_from_rollback_token(
        &mut self,
        token: DemuxRuntimeRollbackToken,
    ) -> Result<(), DemuxRuntimeRollbackFailure> {
        let entry = self.take_rollback_snapshot(token)?;
        if let Some(id) = entry.incompatible_dvr_status.get() {
            return Err(DemuxRuntimeRollbackFailure::Failed(
                DemuxRuntimeError::invalid_state(id),
            ));
        }
        self.restore(
            entry.snapshot,
            &entry.delivery_positions,
            &entry.dvr_positions,
        )
        .map_err(DemuxRuntimeRollbackFailure::Failed)?;
        self.rollback_snapshots.clear();
        Ok(())
    }

    // DVRのconfigureでは論理世代を変更するため、単純なgeneration比較は未確定操作の
    // 巻き戻しまで拒否する。保存時に固定したqueue ownerと確定epochで判定する。
    fn validate_dvr_rollback_positions(
        &self,
        snapshot: &DemuxRuntimeSnapshot,
        positions: &BTreeMap<i32, DvrRollbackQueuePosition>,
    ) -> Result<(), DemuxRuntimeError> {
        for (id, saved) in &snapshot.dvrs {
            let (Some(current), Some(queue), Some(saved_position)) = (
                self.dvrs.get(id),
                self.dvr_queue_runtimes.get(id),
                positions.get(id),
            ) else {
                return Err(DemuxRuntimeError::invalid_state(*id));
            };
            if current.kind() != saved.kind()
                || (current.is_callback_unhealthy() && !saved.is_callback_unhealthy())
                // 関係の隔離は世代枯渇やcommit不明による確定障害であり、復元で解除しない。
                || (current.record_filter_relation_state() == RecordDvrFilterRelationState::Quarantined
                    && saved.record_filter_relation_state() != RecordDvrFilterRelationState::Quarantined)
                || (current.state().is_closed_or_failed() && !saved.state().is_closed_or_failed())
            {
                return Err(DemuxRuntimeError::invalid_state(*id));
            }
            let position = queue
                .rollback_dvr_position()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
            if !saved_position.same_lifetime_epoch(&position)
                || (!saved.state().is_closed_or_failed() && !position.is_open())
            {
                return Err(DemuxRuntimeError::invalid_state(*id));
            }
        }
        Ok(())
    }

    fn restore(
        &mut self,
        mut snapshot: DemuxRuntimeSnapshot,
        delivery_positions: &BTreeMap<i32, FilterRollbackDeliveryPosition>,
        dvr_positions: &BTreeMap<i32, DvrRollbackQueuePosition>,
    ) -> Result<(), DemuxRuntimeError> {
        // 確定済みDemux入力境界と障害による隔離は戻せない。
        // 子ownerが存在しない場合も隔離の事実を保持する。
        if snapshot.stream_boundary_generation != self.generation()
            || (self.state == DemuxRuntimeState::Quarantined
                && snapshot.state != DemuxRuntimeState::Quarantined)
        {
            return Err(DemuxRuntimeError::invalid_state(self.demux_id));
        }
        self.validate_dvr_rollback_positions(&snapshot, dvr_positions)?;
        for (id, saved) in &mut snapshot.dvrs {
            let current = self
                .dvrs
                .get(id)
                .ok_or_else(|| DemuxRuntimeError::invalid_state(*id))?;
            saved.reconcile_delivery_for_rollback(current);
        }

        // snapshotのgateは現行のArcを共有する。rollbackでは古い索引の複製を戻さず、
        // 現在の保留所有状態から派生索引を再構築する。
        let mut deferred_callback_filters = BTreeSet::new();
        for (filter_id, gate) in &snapshot.filter_producer_gates {
            match gate
                .deferred_callbacks_for_rollback()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*filter_id, error))?
            {
                Some(true) => {
                    deferred_callback_filters.insert(*filter_id);
                }
                None if snapshot
                    .filters
                    .get(filter_id)
                    .is_some_and(|saved| !saved.state().is_closed_or_failed()) =>
                {
                    return Err(DemuxRuntimeError::invalid_state(*filter_id));
                }
                _ => {}
            }
        }
        // 同じ生存Filterの配送確定は外部作用なのでsnapshotで取り消さない。
        // startId採番まで変化した古い票や、除去済みおよび同じIDの別ownerは復元しない。
        let mut incompatible_queued_payload = false;
        for (filter_id, saved) in &mut snapshot.filters {
            let (Some(current), Some(current_gate), Some(saved_gate)) = (
                self.filters.get(filter_id),
                self.filter_producer_gates.get(filter_id),
                snapshot.filter_producer_gates.get(filter_id),
            ) else {
                return Err(DemuxRuntimeError::invalid_state(*filter_id));
            };
            // 配送状態を現行値で照合する前に、保存時点からのpayload差分を判定する。
            incompatible_queued_payload |=
                saved.has_incompatible_queued_payload_for_rollback(current);
            if !current_gate.same_owner(saved_gate)
                || (current.is_callback_unhealthy() && !saved.is_callback_unhealthy())
                || (current.state().is_closed_or_failed() && !saved.state().is_closed_or_failed())
                || !saved.reconcile_callback_start_for_rollback(current)
                || !saved.reconcile_pending_delivery_for_rollback(current)
            {
                return Err(DemuxRuntimeError::invalid_state(*filter_id));
            }
        }
        // 同じ入力世代・Filter設定では、共有gate/FMQと現在の再送・組立履歴を一緒に保持する。
        // 異なる世代・関係・設定の履歴に復元する場合は、受理済みの新しいデータと混在させない。
        // 新規Open ownerには入力履歴がない。既存ownerの履歴とは独立して除去できる。
        // Open以外へ遷移したownerや実データのあるqueueは新規割当として巻き戻さない。
        for (id, current) in self
            .filters
            .iter()
            .filter(|(id, _)| !snapshot.filters.contains_key(id))
        {
            let position = self
                .filter_producer_gates
                .get(id)
                .ok_or_else(|| DemuxRuntimeError::invalid_state(*id))?
                .rollback_delivery_position()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
            if current.state() != FilterRuntimeState::Open
                || current.is_callback_unhealthy()
                || current.has_queued_payload()
                || position.changed_since(None)
            {
                return Err(DemuxRuntimeError::invalid_state(*id));
            }
        }
        for (id, current) in self
            .dvrs
            .iter()
            .filter(|(id, _)| !snapshot.dvrs.contains_key(id))
        {
            if current.state() != DvrRuntimeState::Open
                || current.is_callback_unhealthy()
                || current.record_filter_relation_state() != RecordDvrFilterRelationState::Healthy
                || !current.attached_record_filters().is_empty()
                || self
                    .dvr_queue_runtimes
                    .get(id)
                    .is_some_and(|queue| queue.available_to_read() != Ok(0))
            {
                return Err(DemuxRuntimeError::invalid_state(*id));
            }
        }
        let same_packet_owners = snapshot.filters.iter().all(|(id, saved)| {
            self.filters
                .get(id)
                .is_some_and(|current| saved.same_packet_history_owner(current))
        }) && snapshot.dvrs.iter().all(|(id, saved)| {
            self.dvrs.get(id).is_some_and(|current| {
                saved.kind() == current.kind()
                    && saved.record_filter_relation_generation()
                        == current.record_filter_relation_generation()
            })
        });
        if !same_packet_owners {
            // 最終CC/TSが同じでも周回後や不連続後の組立内容は変わり得る。
            // 旧設定を戻す場合は組立・再送・録画解析・resync等の実際の状態が一致する必要がある。
            if !self
                .pipeline
                .same_input_history_for_rollback(&snapshot.pipeline)
                || self.pcr_clock_anchor_store != snapshot.pcr_clock_anchor_store
                || incompatible_queued_payload
            {
                return Err(DemuxRuntimeError::invalid_state(self.demux_id));
            }
            // CCは周回して同じ値に戻り得る。既存の順序発行位置と録画済みbyte位置も照合する。
            for (id, gate) in &self.filter_producer_gates {
                let position = gate
                    .rollback_delivery_position()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
                if position.changed_since(delivery_positions.get(id)) {
                    return Err(DemuxRuntimeError::invalid_state(*id));
                }
            }
        }
        // 拒否し得る検証が完了した後で、同じ入力ownerの履歴を現行Filterから移す。
        // 直後に置換するFilterから未完AV等のpayloadを複製しない。
        for (id, saved) in &mut snapshot.filters {
            if let Some(current) = self.filters.get_mut(id) {
                if saved.same_packet_history_owner(current) {
                    saved.preserve_input_history_for_rollback(current);
                }
            }
        }
        let mut filter_av_backings = std::mem::take(&mut self.filter_av_backings);
        filter_av_backings.retain(|filter_id, _| {
            snapshot
                .filters
                .get(filter_id)
                .is_some_and(|filter| matches!(filter.open_kind(), PipelineOpenKind::Av))
        });

        self.state = snapshot.state;
        self.stream_boundary
            .restore(snapshot.stream_boundary_generation);
        if !same_packet_owners {
            self.pipeline.restore_for_rollback(snapshot.pipeline);
            self.pcr_clock_anchor_store = snapshot.pcr_clock_anchor_store;
        }
        self.filters = snapshot.filters;
        self.dvrs = snapshot.dvrs;
        self.filter_producer_gates = snapshot.filter_producer_gates;
        self.deferred_callback_filters = deferred_callback_filters;
        #[cfg(test)]
        {
            // 保存時と同じ実FMQは現行の読書き履歴を維持するため、試験用コピーも戻さない。
            for (id, saved_queue) in &snapshot.filter_queue_runtimes {
                if self
                    .filter_queue_runtimes
                    .get(id)
                    .is_some_and(|current| current.same_fmq_for_test(saved_queue))
                {
                    if let Some(current) = self.filter_queue_mirror.remove(id) {
                        snapshot.filter_queue_mirror.insert(*id, current);
                    } else {
                        snapshot.filter_queue_mirror.remove(id);
                    }
                }
            }
            self.filter_queue_mirror = snapshot.filter_queue_mirror;
        }
        self.filter_queue_runtimes = snapshot.filter_queue_runtimes;
        self.dvr_queue_runtimes = snapshot.dvr_queue_runtimes;
        self.filter_av_backings = filter_av_backings;
        self.av_sync_registry = snapshot.av_sync_registry;
        Ok(())
    }

    fn register_filter_with_pending_event_capacity(
        &mut self,
        filter: FilterRuntime,
        pending_event_capacity: usize,
    ) -> Result<(), DemuxRuntimeError> {
        if filter.state().is_closed_or_failed() {
            return Err(DemuxRuntimeError::invalid_state(filter.filter_id()));
        }
        let filter_id = filter.filter_id();
        if self.filters.contains_key(&filter_id) {
            return Err(DemuxRuntimeError::invalid_state(filter_id));
        }
        let gate = FilterProducerDrainGate::new(pending_event_capacity)
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?;
        self.filter_queue_runtimes.remove(&filter_id);
        #[cfg(test)]
        {
            self.filter_queue_mirror.remove(&filter_id);
        }
        self.filter_av_backings.remove(&filter_id);
        self.invalidate_pcr_clock_anchor(filter_id);
        self.unregister_av_sync_filter(filter_id);
        let has_av_backing = matches!(filter.open_kind(), PipelineOpenKind::Av);
        let has_pcr_sync_id = matches!(filter.open_kind(), PipelineOpenKind::Pcr)
            && matches!(
                filter.state(),
                FilterRuntimeState::Configured
                    | FilterRuntimeState::Started
                    | FilterRuntimeState::Stopped
            );
        let has_media_sync_relation = matches!(filter.open_kind(), PipelineOpenKind::Av)
            && matches!(
                filter.state(),
                FilterRuntimeState::Configured
                    | FilterRuntimeState::Started
                    | FilterRuntimeState::Stopped
            );
        self.filters.insert(filter_id, filter);
        self.filter_producer_gates.insert(filter_id, gate);
        if has_pcr_sync_id {
            self.register_av_sync_pcr_filter(filter_id)?;
        } else if has_media_sync_relation {
            self.register_av_sync_media_filter(filter_id)?;
        }
        if has_av_backing {
            self.filter_av_backings.insert(
                filter_id,
                AvSharedBacking::with_data_id_allocator(Arc::clone(&self.av_data_id_allocator)),
            );
        }
        #[cfg(test)]
        {
            if self
                .filters
                .get(&filter_id)
                .is_some_and(FilterRuntime::queue_present)
            {
                self.filter_queue_mirror.entry(filter_id).or_default();
            }
        }
        self.rebuild_filter_queue_runtime(filter_id)?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn register_filter(
        &mut self,
        filter: FilterRuntime,
    ) -> Result<(), DemuxRuntimeError> {
        self.register_filter_with_pending_event_capacity(filter, TEST_PENDING_FILTER_EVENT_CAPACITY)
    }

    pub fn register_filter_from_typed_request(
        &mut self,
        request: FilterRuntimeRegistrationRequest<'_>,
    ) -> Result<(), DemuxRuntimeError> {
        self.register_filter_with_pending_event_capacity(
            FilterRuntime::new_open_request(request.filter_id, self.generation(), request.request),
            request.pending_event_capacity,
        )
    }

    #[cfg(test)]
    pub(crate) fn register_filter_from_open_request(
        &mut self,
        filter_id: i32,
        request: &OpenFilterRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.register_filter(FilterRuntime::new_open_request(
            filter_id,
            self.generation(),
            request,
        ))
    }

    pub fn remove_filter_from_typed_request(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> Result<FilterRuntimeSnapshot, DemuxRuntimeError> {
        self.remove_filter(request.filter_id)
    }

    pub(crate) fn remove_filter(
        &mut self,
        filter_id: i32,
    ) -> Result<FilterRuntimeSnapshot, DemuxRuntimeError> {
        let source_generation = self
            .filters
            .get(&filter_id)
            .map(FilterRuntime::generation)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let had_downstreams = !self.source_filter_downstream_ids(filter_id).is_empty();
        self.disconnect_source_filter_downstreams(filter_id)?;
        let output = TsInputOrigin::SourceFilter {
            source_filter_id: filter_id,
            source_filter_generation: source_generation,
        };
        if had_downstreams || self.pipeline.raw_output_upstream_origin(output).is_some() {
            self.pipeline.reset_origin(output);
        }
        self.pipeline
            .remove_filter(filter_id)
            .map_err(|_| DemuxRuntimeError::pipeline_failed())?;
        self.close_filter_producer_gate(filter_id)?;
        for dvr_id in self.attached_record_dvr_ids_for_filter(filter_id) {
            let result = self.apply_dvr_filter_relation(
                DvrFilterLinkRequest::new(dvr_id, filter_id),
                RecordDvrFilterRelationOperation::RemoveFilter,
            );
            if let Err(error) = result {
                return Err(error.with_isolation_result(self.quarantine_filter_runtime(filter_id)));
            }
        }
        self.filter_producer_gates.remove(&filter_id);
        self.filter_queue_runtimes.remove(&filter_id);
        #[cfg(test)]
        {
            self.filter_queue_mirror.remove(&filter_id);
        }
        self.filter_av_backings.remove(&filter_id);
        self.invalidate_pcr_clock_anchor(filter_id);
        self.unregister_av_sync_filter(filter_id);
        self.filters
            .remove(&filter_id)
            .map(|filter| filter.snapshot())
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))
    }

    pub(crate) fn register_dvr(&mut self, dvr: DvrRuntime) -> Result<(), DemuxRuntimeError> {
        if dvr.state().is_closed_or_failed() {
            return Err(DemuxRuntimeError::invalid_state(dvr.dvr_id()));
        }
        let dvr_id = dvr.dvr_id();
        self.dvr_queue_runtimes.remove(&dvr_id);
        self.dvrs.insert(dvr_id, dvr);
        self.rebuild_dvr_queue_runtime(dvr_id)?;
        Ok(())
    }

    pub fn register_dvr_from_typed_request(
        &mut self,
        request: DvrRuntimeRegistrationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.register_dvr_from_open_request(
            request.dvr_id,
            request.kind,
            request.buffer_size,
            request.callback_present,
        )
    }

    pub(crate) fn register_dvr_from_open_request(
        &mut self,
        dvr_id: i32,
        kind: DvrKind,
        buffer_size: i32,
        callback_present: bool,
    ) -> Result<(), DemuxRuntimeError> {
        self.register_dvr(DvrRuntime::new_open_request(
            dvr_id,
            kind,
            self.generation(),
            buffer_size,
            callback_present,
        ))
    }

    pub fn remove_dvr_from_typed_request(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.remove_dvr(request.dvr_id)
    }

    pub(crate) fn remove_dvr(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let kind = self
            .dvrs
            .get(&dvr_id)
            .map(DvrRuntime::kind)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        let playback_coordinates = if kind == DvrKind::Playback {
            Some(
                self.dvr_queue_runtimes
                    .get(&dvr_id)
                    .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?
                    .playback_coordinates()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?,
            )
        } else {
            None
        };
        if let Some(queue) = self.dvr_queue_runtimes.get(&dvr_id) {
            queue
                .close_dvr_protocol()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        }
        if kind == DvrKind::Record {
            let attached = self
                .dvrs
                .get(&dvr_id)
                .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
                .attached_record_filters()
                .iter()
                .copied()
                .collect::<Vec<_>>();
            self.clear_record_output_boundaries(&attached)?;
        }
        self.dvr_queue_runtimes.remove(&dvr_id);
        self.dvrs.remove(&dvr_id);
        if let Some((queue_identity, queue_epoch)) = playback_coordinates {
            self.reset_playback_input_origin(TsInputOrigin::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            });
            self.invalidate_all_pcr_clock_anchors();
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn create_filter_queue(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let mut snapshot = filter.snapshot();
        snapshot.queue_present = true;
        filter.restore(snapshot);
        #[cfg(test)]
        {
            self.filter_queue_mirror.entry(filter_id).or_default();
        }
        self.rebuild_filter_queue_runtime(filter_id)?;
        Ok(())
    }

    pub fn queue_exists(&self, filter_id: i32) -> bool {
        self.filters
            .get(&filter_id)
            .is_some_and(FilterRuntime::queue_present)
    }

    pub(super) fn validate_filter_delivery_boundary(
        &self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        if !self.filter_producer_gates.contains_key(&filter_id) {
            return Err(DemuxRuntimeError::queue_runtime_failure(filter_id));
        }
        if filter.has_filter_fmq() {
            if !filter.queue_present() || !self.filter_queue_runtimes.contains_key(&filter_id) {
                return Err(DemuxRuntimeError::queue_missing(filter_id));
            }
            if !self
                .filter_queue_runtimes
                .get(&filter_id)
                .is_some_and(|queue| queue.capacity_matches_buffer_size(filter.buffer_size()))
            {
                return Err(DemuxRuntimeError::queue_runtime_failure(filter_id));
            }
        }
        if filter.open_kind() == PipelineOpenKind::Av
            && !self.filter_av_backings.contains_key(&filter_id)
        {
            return Err(DemuxRuntimeError::av_backing_failure(filter_id));
        }
        if filter.open_kind() == PipelineOpenKind::Record
            && self
                .attached_record_dvr_ids_for_filter(filter_id)
                .iter()
                .any(|dvr_id| !self.dvr_queue_runtimes.contains_key(dvr_id))
        {
            return Err(DemuxRuntimeError::queue_runtime_failure(filter_id));
        }
        Ok(())
    }

    fn begin_filter_output_boundary_drain(
        &self,
        filter_id: i32,
    ) -> Result<Option<FilterDrainTxn>, DemuxRuntimeError> {
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let failed = filter.state() == FilterRuntimeState::Failed;
        let gate = self
            .filter_producer_gates
            .get(&filter_id)
            .cloned()
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let result = (|| {
            // 隔離済みFilterの確定済み排出は再開しない。閉鎖だけでは排出完了と扱わない。
            if failed && gate.is_closed_and_drained()? {
                return Ok(None);
            }
            gate.begin_drain(FilterDrainBoundary::Reconfigure).map(Some)
        })();
        result.map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }

    fn clear_record_output_boundary(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        // 録画TSはDVRへ書く。Filter側の未配送通知だけを失効し、累積録画位置は維持する。
        let drain = self
            .begin_filter_output_boundary_drain(filter_id)
            .map_err(|error| {
                error.with_isolation_result(self.quarantine_filter_runtime(filter_id))
            })?;
        if let Some(drain) = drain {
            if let Err(error) = drain.commit() {
                return Err(DemuxRuntimeError::queue_runtime_error(filter_id, error)
                    .with_isolation_result(self.quarantine_filter_runtime(filter_id)));
            }
        }
        self.deferred_callback_filters.remove(&filter_id);
        self.filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .clear_queued_payload_state();
        self.pipeline.clear_record_index_parser(filter_id);
        Ok(())
    }

    fn clear_record_output_boundaries(
        &mut self,
        filter_ids: &[i32],
    ) -> Result<(), DemuxRuntimeError> {
        let mut primary_failures = FirstErrorCollector::new();
        let mut isolation_failures = FirstErrorCollector::new();
        for filter_id in filter_ids {
            if let Err(error) = self.clear_record_output_boundary(*filter_id) {
                primary_failures.push_error(error.primary_error());
                if let Some(isolation) = error.isolation_failure {
                    isolation_failures.push_error(*isolation);
                }
            }
        }
        primary_failures
            .into_result()
            .map_err(|error| error.with_isolation_result(isolation_failures.into_result()))
    }

    #[cfg(test)]
    pub(crate) fn clear_existing_filter_queue(
        &mut self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.clear_existing_filter_queue_in_boundary(filter_id, &mut RawBoundaryProgress::default())
    }

    fn clear_existing_filter_queue_in_boundary(
        &mut self,
        filter_id: i32,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        self.validate_filter_delivery_boundary(filter_id)?;
        match self.clear_validated_filter_queue(filter_id) {
            Ok(()) => {
                progress.cleared_queues.insert(filter_id);
                Ok(())
            }
            Err(error) => Err(error.with_isolation_result(
                self.quarantine_filter_runtime_in_boundary(filter_id, progress),
            )),
        }
    }

    // このキュー処理の隔離は呼出元のtransactionが一度だけ実行する。
    fn clear_validated_filter_queue(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let queue_present = self
            .filters
            .get(&filter_id)
            .is_some_and(FilterRuntime::queue_present);
        let mut drain = self.begin_filter_output_boundary_drain(filter_id)?;
        if queue_present && self.clear_filter_queue_runtime(filter_id).is_err() {
            drop(drain);
            return Err(DemuxRuntimeError::queue_runtime_failure(filter_id));
        }
        if let Some(active_drain) = drain.as_mut() {
            if let Err(error) = self.discard_filter_drain_events(filter_id, active_drain) {
                // 呼出元がgateを閉鎖するより先に、未確定drain予約を取り消す。
                drop(drain);
                return Err(error);
            }
        }
        #[cfg(test)]
        {
            if let Some(queue) = self.filter_queue_mirror.get_mut(&filter_id) {
                queue.clear();
            }
        }
        if let Some(filter) = self.filters.get_mut(&filter_id) {
            filter.clear_queued_payload_state();
            filter.reset_section_delivery_state();
            filter.reset_av_timestamp_association();
        }
        if let Some(drain) = drain {
            if let Err(error) = drain.commit() {
                return Err(DemuxRuntimeError::queue_runtime_error(filter_id, error));
            }
        }
        Ok(())
    }

    pub(super) fn apply_filter_source_stream_boundary(
        &mut self,
        filter_id: i32,
        progress: &mut RawBoundaryProgress,
    ) -> Result<PipelineResetReport, DemuxRuntimeError> {
        let prepared = self
            .stream_boundary
            .prepare_filter_source_boundary(filter_id);
        let filter_id = self
            .stream_boundary
            .consume_filter_source_boundary(prepared)
            .ok_or(DemuxRuntimeError::invalid_state(self.demux_id))?;
        // SourceBoundaryTxnが検証と失敗時の隔離を所有する。
        self.clear_validated_filter_queue(filter_id)?;
        progress.cleared_queues.insert(filter_id);
        self.reset_filter_source_boundary(filter_id, progress)
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn rollback_snapshot_count_for_test(&self) -> usize {
        self.rollback_snapshots.len()
    }

    #[cfg(all(not(target_os = "android"), any(test, feature = "test-playback-fmq")))]
    pub fn fail_next_dvr_clear_for_test(&self, dvr_id: i32) {
        self.dvr_queue_runtimes
            .get(&dvr_id)
            .expect("試験用DVR FMQが存在すること")
            .fail_next_clear_for_test();
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn poison_dvr_epoch_for_test(&self, dvr_id: i32) {
        self.dvr_queue_runtimes
            .get(&dvr_id)
            .expect("試験用DVR FMQが存在すること")
            .poison_dvr_epoch_for_test();
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn poison_filter_producer_gate_for_test(&self, filter_id: i32) {
        self.filter_producer_gates
            .get(&filter_id)
            .expect("試験用FilterのGateが存在すること")
            .poison_data_lock_for_test();
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn close_filter_producer_gate_for_test(&self, filter_id: i32) {
        self.filter_producer_gates
            .get(&filter_id)
            .expect("record FilterのGateが存在すること")
            .close()
            .expect("試験でGateを閉じられること");
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub(crate) fn fail_next_filter_wakes_for_test(&self, filter_id: i32, count: usize) {
        self.filter_queue_runtimes
            .get(&filter_id)
            .expect("試験用Filter FMQが存在すること")
            .fail_next_wakes_for_test(count);
    }

    #[cfg(test)]
    pub(crate) fn enqueue_filter_queue_payload(
        &mut self,
        filter_id: i32,
        payload: Vec<u8>,
    ) -> Result<(), DemuxRuntimeError> {
        self.preflight_filter_queue_payload(filter_id, payload.len())
            .map_err(FilterQueuePayloadError::runtime_error)?;
        let gate = self
            .filter_producer_gates
            .get(&filter_id)
            .cloned()
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let mut permit = gate
            .begin_producer()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        self.enqueue_filter_queue_payload_with_permit(filter_id, payload, &mut permit)
            .map(|_| ())
            .map_err(FilterQueuePayloadError::runtime_error)?;
        permit
            .commit()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }

    fn preflight_filter_queue_payload(
        &self,
        filter_id: i32,
        payload_len: usize,
    ) -> Result<(), FilterQueuePayloadError> {
        if !self.filters.contains_key(&filter_id) {
            return Err(FilterQueuePayloadError::Runtime(
                DemuxRuntimeError::filter_missing(filter_id),
            ));
        }
        let queue = self.filter_queue_runtimes.get(&filter_id).ok_or_else(|| {
            FilterQueuePayloadError::Runtime(DemuxRuntimeError::queue_missing(filter_id))
        })?;
        queue
            .retry_pending_wake(TUNER_EVENT_DATA_READY)
            .map_err(|_| {
                FilterQueuePayloadError::Runtime(DemuxRuntimeError::fmq_delivery_failure(
                    filter_id,
                    FmqFailureKind::EventFlagWakeFailed,
                ))
            })?;
        let available = queue.available_to_write().map_err(|error| {
            FilterQueuePayloadError::Runtime(DemuxRuntimeError::queue_runtime_error(
                filter_id, error,
            ))
        })?;
        if available < payload_len {
            return Err(FilterQueuePayloadError::Overflow(DemuxRuntimeError::new(
                DemuxRuntimeErrorKind::QueueCapacityExceeded,
                Some(filter_id),
            )));
        }
        Ok(())
    }

    fn enqueue_filter_queue_payload_with_permit(
        &mut self,
        filter_id: i32,
        payload: Vec<u8>,
        _permit: &mut FilterProducerPermit,
    ) -> Result<bool, FilterQueuePayloadError> {
        let Some(queue) = self.filter_queue_runtimes.get(&filter_id) else {
            return Err(FilterQueuePayloadError::Runtime(
                DemuxRuntimeError::queue_missing(filter_id),
            ));
        };
        let result = FmqDeliveryTxn::new(FmqObjectKind::Filter).commit_payload(
            payload.len(),
            queue
                .write_checked(&payload)
                .map_err(|_| FmqFailureKind::WriteFailed),
            || {
                queue
                    .wake(TUNER_EVENT_DATA_READY)
                    .map_err(|_| FmqFailureKind::EventFlagWakeFailed)
            },
        );
        match result.action {
            FmqDeliveryAction::Continue | FmqDeliveryAction::WakePending => {
                #[cfg(test)]
                {
                    self.filter_queue_mirror
                        .entry(filter_id)
                        .or_default()
                        .push_back(payload);
                }
                if let Some(filter) = self.filters.get_mut(&filter_id) {
                    filter.note_payload_queued(result.bytes);
                }
                Ok(matches!(result.action, FmqDeliveryAction::WakePending))
            }
            FmqDeliveryAction::Overflow => {
                Err(FilterQueuePayloadError::Overflow(DemuxRuntimeError::new(
                    DemuxRuntimeErrorKind::QueueCapacityExceeded,
                    Some(filter_id),
                )))
            }
            FmqDeliveryAction::RuntimeFailed(failure) => {
                if let Some(filter) = self.filters.get_mut(&filter_id) {
                    filter.mark_failed();
                }
                Err(FilterQueuePayloadError::Runtime(
                    DemuxRuntimeError::fmq_delivery_failure(filter_id, failure),
                ))
            }
        }
    }

    fn committed_filter_status_events(
        &mut self,
        filter_id: i32,
    ) -> Result<Vec<PipelineGeneratedEvent>, DemuxRuntimeError> {
        let uses_filter_fmq_for_payload = self
            .filters
            .get(&filter_id)
            .ok_or_else(|| DemuxRuntimeError::filter_missing(filter_id))?
            .uses_filter_fmq_for_payload();
        if !uses_filter_fmq_for_payload {
            return Ok(Vec::new());
        }
        let queue = self
            .filter_queue_runtimes
            .get(&filter_id)
            .ok_or_else(|| DemuxRuntimeError::queue_missing(filter_id))?;
        let capacity_bytes = queue.capacity_bytes();
        let readable_bytes = queue
            .availability_snapshot()
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?
            .readable_bytes;
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or_else(|| DemuxRuntimeError::filter_missing(filter_id))?;
        let mut events = vec![PipelineGeneratedEvent::FilterStatus {
            filter_id,
            status: FilterStatusEvent::DataReady,
        }];
        if let Some(status) = filter.classify_watermark_transition(capacity_bytes, readable_bytes) {
            events.push(PipelineGeneratedEvent::FilterStatus { filter_id, status });
        }
        Ok(events)
    }

    #[cfg(test)]
    pub(crate) fn filter_delivery_readiness_for_test(
        &self,
        filter_id: i32,
    ) -> Result<FilterDelayReadiness, DemuxRuntimeError> {
        self.filters
            .get(&filter_id)
            .map(FilterRuntime::delivery_readiness)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))
    }

    #[cfg(test)]
    pub(crate) fn drain_filter_queue_for_delivery_for_test(
        &mut self,
        filter_id: i32,
    ) -> Result<Vec<Vec<u8>>, DemuxRuntimeError> {
        let readiness = self.filter_delivery_readiness_for_test(filter_id)?;
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        if !filter.state().is_started() || readiness != FilterDelayReadiness::Ready {
            return Ok(Vec::new());
        }
        let queue = self
            .filter_queue_runtimes
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::queue_missing(filter_id))?;
        let available = queue
            .available_to_read()
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?;
        if available == 0 {
            return Ok(Vec::new());
        }
        let mut drained = vec![0u8; available];
        let read = queue
            .read_into(&mut drained)
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?;
        drained.truncate(read);
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        filter.clear_queued_payload_state();
        #[cfg(test)]
        {
            if let Some(queue) = self.filter_queue_mirror.get_mut(&filter_id) {
                let drained = queue.drain(..).collect();
                return Ok(drained);
            }
        }
        Ok(vec![drained])
    }

    #[cfg(all(not(target_os = "android"), any(test, feature = "test-playback-fmq")))]
    pub fn fail_filter_fmq_write_on_attempt_for_test(
        &self,
        filter_id: i32,
        attempt: usize,
    ) -> Result<(), DemuxRuntimeError> {
        self.filter_queue_runtimes
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::queue_missing(filter_id))?
            .fail_write_on_attempt_for_test(attempt);
        Ok(())
    }

    // 実FMQのread pointerを進める試験用読取り。mirrorではない。
    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn read_filter_fmq_bytes_for_test(
        &self,
        filter_id: i32,
    ) -> Result<Vec<u8>, DemuxRuntimeError> {
        let queue = self
            .filter_queue_runtimes
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::queue_missing(filter_id))?;
        let available = queue
            .available_to_read()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        let mut bytes = vec![0; available];
        let read = queue
            .read_into(&mut bytes)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        bytes.truncate(read);
        Ok(bytes)
    }

    #[cfg(test)]
    pub(crate) fn snapshot_filter_queue_bytes_for_test(&self, filter_id: i32) -> Option<Vec<u8>> {
        let queue = self.filter_queue_mirror.get(&filter_id)?;
        let mut out = Vec::new();
        for payload in queue {
            out.extend_from_slice(payload);
        }
        Some(out)
    }

    #[cfg(test)]
    pub(crate) fn export_filter_av_shared_handle_for_test(
        &mut self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.filter_av_backings
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::av_backing_failure(filter_id))?
            .export_handle()
            .map_err(|_| DemuxRuntimeError::av_backing_failure(filter_id))?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn allocate_filter_av_payload_for_test(
        &mut self,
        filter_id: i32,
        data_length: usize,
    ) -> Result<AvPayloadDeliveryOutcome, DemuxRuntimeError> {
        self.filter_av_backings
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::av_backing_failure(filter_id))
            .map(|backing| backing.allocate_payload(data_length))
    }

    #[cfg(test)]
    pub(crate) fn filter_av_active_allocation_count_for_test(
        &self,
        filter_id: i32,
    ) -> Option<usize> {
        self.filter_av_backings
            .get(&filter_id)
            .map(AvSharedBacking::active_allocation_count)
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn remove_filter_av_backing_for_test(&mut self, filter_id: i32) -> bool {
        self.filter_av_backings.remove(&filter_id).is_some()
    }

    pub(super) fn filter_runtime(
        &self,
        filter_id: i32,
    ) -> Result<&FilterRuntime, DemuxRuntimeError> {
        self.filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))
    }

    pub fn filter_snapshot(
        &self,
        filter_id: i32,
    ) -> Result<FilterRuntimeSnapshot, DemuxRuntimeError> {
        self.filter_runtime(filter_id).map(FilterRuntime::snapshot)
    }

    pub fn dvr_snapshot(&self, dvr_id: i32) -> Result<DvrRuntimeSnapshot, DemuxRuntimeError> {
        self.dvrs
            .get(&dvr_id)
            .map(DvrRuntime::snapshot)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))
    }

    pub fn has_started_playback_dvr(&self) -> bool {
        self.dvrs.values().any(|dvr| {
            dvr.kind() == DvrKind::Playback && dvr.state() == super::dvr::DvrRuntimeState::Started
        })
    }

    pub(crate) fn restore_dvr_snapshot(
        &mut self,
        dvr_id: i32,
        snapshot: DvrRuntimeSnapshot,
    ) -> Result<(), DemuxRuntimeError> {
        self.dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
            .restore(snapshot);
        self.rebuild_dvr_queue_runtime(dvr_id)?;
        Ok(())
    }

    pub fn configure_dvr_status_reporting_from_typed_request(
        &mut self,
        request: DvrStatusReportingRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.configure_dvr_status_reporting(
            request.dvr_id,
            request.status_mask,
            request.low_threshold_bytes,
            request.high_threshold_bytes,
            request.data_format,
            request.packet_size,
        )
    }

    pub(crate) fn configure_dvr_status_reporting(
        &mut self,
        dvr_id: i32,
        status_mask: i32,
        low_threshold_bytes: usize,
        high_threshold_bytes: usize,
        data_format: DvrDataFormat,
        packet_size: i64,
    ) -> Result<(), DemuxRuntimeError> {
        self.dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
            .configure_settings(
                status_mask,
                low_threshold_bytes,
                high_threshold_bytes,
                data_format,
                packet_size,
            );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn configure_filter_runtime(
        &mut self,
        filter_id: i32,
        config: FilterPipelineConfig,
    ) -> Result<(), DemuxRuntimeError> {
        self.configure_filter_runtime_with_pes_stream_id(filter_id, config, None)
    }

    #[cfg(test)]
    pub(crate) fn configure_filter_runtime_with_pes_stream_id(
        &mut self,
        filter_id: i32,
        config: FilterPipelineConfig,
        pes_stream_id: Option<i32>,
    ) -> Result<(), DemuxRuntimeError> {
        let section_config = self
            .filters
            .get(&filter_id)
            .is_some_and(|filter| filter.open_kind() == PipelineOpenKind::Section)
            .then(crate::config::SectionRuntimeConfig::match_all_repeat);
        self.configure_filter_runtime_with_full_config(
            filter_id,
            config,
            pes_stream_id,
            section_config,
        )
    }

    pub(crate) fn configure_filter_runtime_with_full_config(
        &mut self,
        filter_id: i32,
        config: FilterPipelineConfig,
        pes_stream_id: Option<i32>,
        section_config: Option<crate::config::SectionRuntimeConfig>,
    ) -> Result<(), DemuxRuntimeError> {
        // 設定処理の下位工程では対象を隔離しない。失敗をここで一度だけ処理する。
        let mut progress = RawBoundaryProgress::default();
        self.apply_filter_runtime_config(
            filter_id,
            config,
            pes_stream_id,
            section_config,
            &mut progress,
        )
        .map_err(|error| {
            if self.filters.contains_key(&filter_id) {
                error.with_isolation_result(
                    self.quarantine_filter_runtime_in_boundary(filter_id, &mut progress),
                )
            } else {
                error
            }
        })
    }

    fn apply_filter_runtime_config(
        &mut self,
        filter_id: i32,
        config: FilterPipelineConfig,
        pes_stream_id: Option<i32>,
        section_config: Option<crate::config::SectionRuntimeConfig>,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        let (
            current_generation,
            queue_present,
            av_backing_present,
            is_pcr_filter,
            is_media_filter,
            has_downstreams,
        ) = {
            let filter = self
                .filters
                .get(&filter_id)
                .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
            let queue_present = filter.has_filter_fmq() && filter.buffer_size() > 0;
            if queue_present
                && !self
                    .filter_queue_runtimes
                    .get(&filter_id)
                    .is_some_and(|queue| queue.capacity_matches_buffer_size(filter.buffer_size()))
            {
                return Err(DemuxRuntimeError::queue_missing(filter_id));
            }
            (
                filter.generation(),
                queue_present,
                matches!(filter.open_kind(), PipelineOpenKind::Av),
                matches!(filter.open_kind(), PipelineOpenKind::Pcr),
                matches!(filter.open_kind(), PipelineOpenKind::Av),
                !self.source_filter_downstream_ids(filter_id).is_empty(),
            )
        };
        let next = match next_generation(current_generation) {
            Ok(next) => next,
            Err(_) => {
                return Err(DemuxRuntimeError::generation_exhausted(Some(filter_id)));
            }
        };
        if av_backing_present && !self.filter_av_backings.contains_key(&filter_id) {
            return Err(DemuxRuntimeError::av_backing_failure(filter_id));
        }
        let gate = self
            .filter_producer_gates
            .get(&filter_id)
            .cloned()
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let mut drain = gate
            .begin_drain(FilterDrainBoundary::Reconfigure)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        if queue_present
            && self
                .filter_queue_runtimes
                .get(&filter_id)
                .ok_or(DemuxRuntimeError::queue_missing(filter_id))?
                .clear_contents()
                .is_err()
        {
            drop(drain);
            return Err(DemuxRuntimeError::queue_runtime_failure(filter_id));
        }
        if let Err(error) = self.discard_filter_drain_events(filter_id, &mut drain) {
            drop(drain);
            return Err(error);
        }
        if self
            .pipeline
            .configure_filter(filter_id, config.clone())
            .is_err()
        {
            drop(drain);
            return Err(DemuxRuntimeError::pipeline_failed());
        }
        let Some(filter) = self.filters.get_mut(&filter_id) else {
            drop(drain);
            return Err(DemuxRuntimeError::filter_missing(filter_id));
        };
        filter.configure_with_generation(next, config, pes_stream_id);
        filter.set_section_runtime_config(section_config);
        filter.clear_queued_payload_state();
        #[cfg(test)]
        {
            if self
                .filters
                .get(&filter_id)
                .is_some_and(FilterRuntime::queue_present)
            {
                self.filter_queue_mirror.entry(filter_id).or_default();
            } else {
                self.filter_queue_mirror.remove(&filter_id);
            }
        }
        if !av_backing_present {
            self.filter_av_backings.remove(&filter_id);
        }
        if let Err(error) = drain.commit() {
            return Err(DemuxRuntimeError::queue_runtime_error(filter_id, error));
        }
        let old_output = TsInputOrigin::SourceFilter {
            source_filter_id: filter_id,
            source_filter_generation: current_generation,
        };
        if has_downstreams
            || self
                .pipeline
                .raw_output_upstream_origin(old_output)
                .is_some()
        {
            self.reset_raw_filter_boundary(filter_id, current_generation, true, progress)?;
        }
        self.refresh_source_filter_downstreams(filter_id, next, progress)?;
        self.unregister_av_sync_filter(filter_id);
        if is_pcr_filter {
            self.register_av_sync_pcr_filter(filter_id)?;
        } else if is_media_filter {
            self.register_av_sync_media_filter(filter_id)?;
        }
        self.invalidate_pcr_clock_anchor(filter_id);
        Ok(())
    }

    pub fn configure_filter_runtime_with_typed_request(
        &mut self,
        request: FilterRuntimeConfigureRequest,
    ) -> (
        super::configure_txn::FilterConfigureReport,
        Result<super::configure_txn::FilterConfigureOutcome, DemuxRuntimeError>,
    ) {
        super::configure_txn::configure_filter_runtime(self, request.filter_id, request.config)
    }

    pub(super) fn schedule_filter_start_id_after_reconfigure(
        &mut self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .schedule_start_id_after_reconfigure()
            .map_err(|_| DemuxRuntimeError::generation_exhausted(Some(filter_id)))
    }

    pub fn pending_filter_start_id(
        &self,
        filter_id: i32,
    ) -> Result<Option<i32>, DemuxRuntimeError> {
        Ok(self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .pending_start_id())
    }

    #[cfg(test)]
    pub(crate) fn filter_delivery_generation(
        &self,
        filter_id: i32,
    ) -> Result<u64, DemuxRuntimeError> {
        self.filter_producer_gates
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .delivery_generation()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }

    pub(crate) fn active_filter_callback_start_id(
        &self,
        filter_id: i32,
    ) -> Result<Option<i32>, DemuxRuntimeError> {
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        Ok(filter.callback_start_id())
    }

    #[cfg(test)]
    pub(crate) fn is_filter_callback_order_current(
        &self,
        filter_id: i32,
        order: &FilterCallbackOrder,
    ) -> Result<bool, DemuxRuntimeError> {
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(false);
        };
        gate.is_callback_order_current(order)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }

    /// 順序票の発行元を照合する。旧世代の未配送Media回収も同じownerに限る。
    pub fn owns_filter_callback_order(&self, order: &FilterCallbackOrder) -> bool {
        self.filter_producer_gates
            .get(&order.filter_id())
            .is_some_and(|gate| gate.owns_callback_order(order))
    }

    /// 未配送Mediaを実際の順序票発行元でのみ回収する。
    pub fn discard_owned_undelivered_media(
        &mut self,
        order: &FilterCallbackOrder,
    ) -> Result<(), DemuxRuntimeError> {
        let filter_id = order.filter_id();
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(());
        };
        reclaim_owned_undelivered_media(gate, self.filter_av_backings.get_mut(&filter_id), order)
    }

    pub fn project_filter_callback_start(
        &self,
        order: &FilterCallbackOrder,
    ) -> Result<Option<FilterCallbackStart>, DemuxRuntimeError> {
        let filter_id = order.filter_id();
        let Some(start_id) = self.active_filter_callback_start_id(filter_id)? else {
            return Ok(None);
        };
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(None);
        };
        gate.project_callback_start(order, start_id)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }
    pub fn filter_callback_admission(
        &self,
        order: &FilterCallbackOrder,
    ) -> Result<Option<FilterCallbackAdmission>, DemuxRuntimeError> {
        let filter_id = order.filter_id();
        if self.pending_filter_start_id(filter_id)?.is_some() {
            return Ok(None);
        }
        Ok(self
            .filter_producer_gates
            .get(&filter_id)
            .and_then(|gate| gate.callback_admission(order)))
    }
    pub fn filter_start_callback_admission(
        &self,
        start: &FilterCallbackStart,
    ) -> Result<Option<FilterCallbackAdmission>, DemuxRuntimeError> {
        let filter_id = start.filter_id();
        if self.active_filter_callback_start_id(filter_id)? != Some(start.start_id()) {
            return Ok(None);
        }
        Ok(self
            .filter_producer_gates
            .get(&filter_id)
            .and_then(|gate| gate.callback_start_admission(start)))
    }
    /// serviceが保持する同一ロック内でFilterの予約状態を読み、gateの現行票を
    /// 一度だけ照合して計画する。待機後の受理・開始時の再照合は別の正規入口で行う。
    pub fn plan_filter_callback_order(
        &self,
        order: &FilterCallbackOrder,
    ) -> Result<FilterCallbackOrderPlan, DemuxRuntimeError> {
        let filter_id = order.filter_id();
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(FilterCallbackOrderPlan::Stale);
        };
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let active_start_id = filter.callback_start_id();
        let prepared = filter.pending_start_id().is_some() && active_start_id.is_none();
        gate.plan_callback_order(order, prepared, active_start_id)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }
    pub fn defer_filter_callback_order(
        &mut self,
        order: FilterCallbackOrder,
    ) -> Result<FilterCallbackDeferOutcome, Box<FilterCallbackDeferFailure>> {
        let filter_id = order.filter_id();
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(FilterCallbackDeferOutcome::Unconsumed(order));
        };
        match gate.defer_callback_order(order) {
            Ok(FilterCallbackDeferOutcome::Deferred) => {
                self.deferred_callback_filters.insert(filter_id);
                Ok(FilterCallbackDeferOutcome::Deferred)
            }
            Ok(FilterCallbackDeferOutcome::Unconsumed(order)) => {
                Ok(FilterCallbackDeferOutcome::Unconsumed(order))
            }
            Err(failure) => {
                let (error, order) = *failure;
                Err(Box::new(FilterCallbackDeferFailure {
                    error: DemuxRuntimeError::queue_runtime_error(filter_id, error),
                    order,
                }))
            }
        }
    }

    pub fn filter_callback_delivery_ready(
        &self,
        filter_id: i32,
        permit: &FilterCallbackPermit,
    ) -> Result<bool, DemuxRuntimeError> {
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(false);
        };
        if !gate.owns_callback_permit(permit) {
            return Ok(false);
        }
        Ok(permit
            .is_current()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?
            && match permit.start_id() {
                Some(id) => self.active_filter_callback_start_id(filter_id)? == Some(id),
                None => self.pending_filter_start_id(filter_id)?.is_none(),
            })
    }

    pub fn begin_callback_delivery_call(
        &self,
        filter_id: i32,
        permit: &mut FilterCallbackPermit,
        orders: &[&FilterCallbackOrder],
    ) -> Result<bool, DemuxRuntimeError> {
        if !self.filter_callback_delivery_ready(filter_id, permit)? {
            return Ok(false);
        }
        if permit.started() {
            return Err(DemuxRuntimeError::invalid_state(filter_id));
        }
        permit
            .mark_started_with_orders(orders)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
    }

    /// Binder開始前に失敗したMediaはまだクライアント所有でない。
    /// startIdや長さ通知は従来どおり後続通知の遮断権限を確定する。
    pub fn fail_callback_before_call(
        &self,
        filter_id: i32,
        mut permit: FilterCallbackPermit,
    ) -> Result<bool, FilterCallbackCompletionRejection> {
        // gate不在でも発行元を証明できないため、配送票を消費しない。
        if !self.owns_callback_completion(filter_id, &permit) || permit.started() {
            return Err(FilterCallbackCompletionRejection {
                error: DemuxRuntimeError::invalid_state(filter_id),
                permit,
            });
        }
        let result = if permit.is_media() {
            self.filter_callback_delivery_ready(filter_id, &permit)
        } else {
            self.begin_callback_delivery_call(filter_id, &mut permit, &[])
        };
        result.map_err(|error| FilterCallbackCompletionRejection { error, permit })
    }

    fn owns_callback_completion(&self, filter_id: i32, permit: &FilterCallbackPermit) -> bool {
        self.filter_producer_gates
            .get(&filter_id)
            .is_some_and(|gate| gate.owns_callback_permit(permit))
    }

    pub fn commit_callback_delivery(
        &mut self,
        filter_id: i32,
        mut permit: FilterCallbackPermit,
    ) -> Result<(), FilterCallbackCompletionRejection> {
        if !self.owns_callback_completion(filter_id, &permit) || !permit.started() {
            return Err(FilterCallbackCompletionRejection {
                error: DemuxRuntimeError::invalid_state(filter_id),
                permit,
            });
        }
        let Some(start_id) = permit.start_id() else {
            permit.mark_committed();
            return Ok(());
        };
        // callback開始後のflushでは既に配送を開始したIDを消費する。
        // 復元でPreparedへ戻っても開始済みの同じIDを消費する。
        // 別のreconfigureで置換された予約IDは消費しない。
        if let Some(filter) = self.filters.get_mut(&filter_id) {
            filter.commit_delivered_start_id(start_id);
        }
        permit.mark_committed();
        Ok(())
    }

    pub(crate) fn validate_callback_delivery_for_same_configure(
        &self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.filter_producer_gates
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))
            .and_then(|gate| {
                gate.validate_same_configure()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))
            })
    }

    #[cfg(test)]
    pub fn commit_pending_filter_start_id(
        &mut self,
        filter_id: i32,
        expected_start_id: i32,
    ) -> Result<bool, DemuxRuntimeError> {
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        Ok(filter.callback_start_id() == Some(expected_start_id)
            && filter.commit_delivered_start_id(expected_start_id))
    }

    pub fn start_filter_runtime_from_typed_request(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.start_filter_runtime(request.filter_id)
    }

    pub(crate) fn start_filter_runtime(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let filter = self.filter_runtime(filter_id)?;
        match filter.state() {
            FilterRuntimeState::Configured | FilterRuntimeState::Stopped => {
                if filter.queue_present() && !self.filter_queue_runtimes.contains_key(&filter_id) {
                    return Err(DemuxRuntimeError::queue_missing(filter_id));
                }
                self.pipeline
                    .start_filter(filter_id)
                    .map_err(|_| DemuxRuntimeError::pipeline_failed())?;
                let filter = self
                    .filters
                    .get_mut(&filter_id)
                    .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
                filter.mark_started();
                Ok(())
            }
            FilterRuntimeState::Started => Ok(()),
            FilterRuntimeState::Open => Err(DemuxRuntimeError::invalid_state(filter_id)),
            FilterRuntimeState::Closing
            | FilterRuntimeState::CleanupFailed
            | FilterRuntimeState::Closed
            | FilterRuntimeState::Failed => Err(DemuxRuntimeError::sink_lifecycle(filter_id)),
        }
    }

    pub fn stop_filter_runtime_with_typed_request(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> (FilterRuntimeOperationReport, Result<(), DemuxRuntimeError>) {
        self.stop_filter_runtime_report(request.filter_id)
    }

    #[cfg(test)]
    pub(crate) fn stop_filter_runtime(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        self.stop_filter_runtime_report(filter_id).1
    }

    fn stop_filter_runtime_report(
        &mut self,
        filter_id: i32,
    ) -> (FilterRuntimeOperationReport, Result<(), DemuxRuntimeError>) {
        let mut report =
            FilterRuntimeOperationReport::new(FilterRuntimeOperationKind::Stop, filter_id);
        let state = match self.filter_runtime(filter_id) {
            Ok(filter) => {
                report.succeeded(FilterRuntimeOperationStep::ValidateState);
                filter.state()
            }
            Err(error) => {
                report.failed(FilterRuntimeOperationStep::ValidateState, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Failed {
                    failed_step: FilterRuntimeOperationStep::ValidateState,
                });
                return (report, Err(error));
            }
        };
        match state {
            FilterRuntimeState::Started => {
                if let Err(_error) = self.pipeline.stop_filter(filter_id) {
                    let error = DemuxRuntimeError::pipeline_failed();
                    report.failed(FilterRuntimeOperationStep::PipelineStop, error.kind);
                    report.finish(FilterRuntimeOperationOutcome::Failed {
                        failed_step: FilterRuntimeOperationStep::PipelineStop,
                    });
                    return (report, Err(error));
                }
                report.succeeded(FilterRuntimeOperationStep::PipelineStop);
                report.skipped(
                    FilterRuntimeOperationStep::QueueClear,
                    FilterRuntimeOperationSkipReason::StopPreservesQueue,
                );
                report.skipped(
                    FilterRuntimeOperationStep::MirrorQueueClear,
                    FilterRuntimeOperationSkipReason::StopPreservesQueue,
                );
                let filter = match self.filters.get_mut(&filter_id) {
                    Some(filter) => filter,
                    None => {
                        let error = DemuxRuntimeError::filter_missing(filter_id);
                        report.failed(FilterRuntimeOperationStep::QueuedPayloadClear, error.kind);
                        report.finish(FilterRuntimeOperationOutcome::Failed {
                            failed_step: FilterRuntimeOperationStep::QueuedPayloadClear,
                        });
                        return (report, Err(error));
                    }
                };
                report.skipped(
                    FilterRuntimeOperationStep::QueuedPayloadClear,
                    FilterRuntimeOperationSkipReason::StopPreservesQueue,
                );
                filter.mark_stopped();
                self.invalidate_pcr_clock_anchors_after_filter_stop(filter_id);
                report.succeeded(FilterRuntimeOperationStep::MarkStopped);
                report.finish(FilterRuntimeOperationOutcome::Committed);
                (report, Ok(()))
            }
            FilterRuntimeState::Configured | FilterRuntimeState::Stopped => {
                report.skipped(
                    FilterRuntimeOperationStep::PipelineStop,
                    FilterRuntimeOperationSkipReason::AlreadyStoppedOrConfigured,
                );
                report.finish(FilterRuntimeOperationOutcome::Noop);
                (report, Ok(()))
            }
            FilterRuntimeState::Open => {
                report.skipped(
                    FilterRuntimeOperationStep::PipelineStop,
                    FilterRuntimeOperationSkipReason::OpenStateNoop,
                );
                report.finish(FilterRuntimeOperationOutcome::Noop);
                (report, Ok(()))
            }
            FilterRuntimeState::Closing
            | FilterRuntimeState::CleanupFailed
            | FilterRuntimeState::Closed
            | FilterRuntimeState::Failed => {
                let error = DemuxRuntimeError::sink_lifecycle(filter_id);
                report.failed(FilterRuntimeOperationStep::ValidateState, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Failed {
                    failed_step: FilterRuntimeOperationStep::ValidateState,
                });
                (report, Err(error))
            }
        }
    }

    fn prepare_filter_queue_cleanup(
        &mut self,
        request: FilterRuntimeOperationRequest,
        report: &mut FilterRuntimeOperationReport,
    ) -> Result<FilterQueueCleanupPlan, DemuxRuntimeError> {
        let filter_id = request.filter_id;
        let (queue_present, generation) = self
            .filter_runtime(filter_id)
            .and_then(|filter| match filter.state() {
                FilterRuntimeState::Configured
                | FilterRuntimeState::Started
                | FilterRuntimeState::Stopped => Ok((filter.queue_present(), filter.generation())),
                FilterRuntimeState::Open => Err(DemuxRuntimeError::invalid_state(filter_id)),
                FilterRuntimeState::Closing
                | FilterRuntimeState::CleanupFailed
                | FilterRuntimeState::Closed
                | FilterRuntimeState::Failed => Err(DemuxRuntimeError::sink_lifecycle(filter_id)),
            })
            .inspect_err(|error| {
                report.failed(FilterRuntimeOperationStep::ValidateState, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Failed {
                    failed_step: FilterRuntimeOperationStep::ValidateState,
                });
            })?;
        report.succeeded(FilterRuntimeOperationStep::ValidateState);
        let next_source_generation = if self.source_filter_downstream_ids(filter_id).is_empty() {
            None
        } else {
            match next_generation(generation) {
                Ok(next) => {
                    report.succeeded(FilterRuntimeOperationStep::SourceGenerationPrepare);
                    Some(next)
                }
                Err(_) => {
                    let error = DemuxRuntimeError::generation_exhausted(Some(filter_id))
                        .with_isolation_result(self.quarantine_filter_runtime(filter_id));
                    report.failed(
                        FilterRuntimeOperationStep::SourceGenerationPrepare,
                        error.kind,
                    );
                    report.finish(FilterRuntimeOperationOutcome::Isolated {
                        failed_step: FilterRuntimeOperationStep::SourceGenerationPrepare,
                        cleanup_error: error.isolation_error().cloned(),
                    });
                    return Err(error);
                }
            }
        };
        let gate = self
            .filter_producer_gates
            .get(&filter_id)
            .cloned()
            .ok_or_else(|| {
                let error = DemuxRuntimeError::filter_missing(filter_id)
                    .with_isolation_result(self.quarantine_filter_runtime(filter_id));
                report.failed(FilterRuntimeOperationStep::ProducerDrainPrepare, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                    cleanup_error: error.isolation_error().cloned(),
                });
                error
            })?;
        let drain = match gate.begin_drain(FilterDrainBoundary::Flush) {
            Ok(drain) => {
                report.succeeded(FilterRuntimeOperationStep::ProducerDrainPrepare);
                drain
            }
            Err(error) => {
                let error = DemuxRuntimeError::queue_runtime_error(filter_id, error)
                    .with_isolation_result(self.quarantine_filter_runtime(filter_id));
                report.failed(FilterRuntimeOperationStep::ProducerDrainPrepare, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                    cleanup_error: error.isolation_error().cloned(),
                });
                return Err(error);
            }
        };
        Ok(FilterQueueCleanupPlan {
            filter_id,
            queue_present,
            generation,
            next_source_generation,
            drain,
        })
    }

    fn flush_filter_pipeline_for_queue_cleanup(&mut self, plan: &FilterQueueCleanupPlan) {
        self.pipeline.clear_filter_state_after_flush(plan.filter_id);
    }

    fn clear_filter_fmq_for_queue_cleanup(
        &mut self,
        plan: &FilterQueueCleanupPlan,
    ) -> Result<bool, DemuxRuntimeError> {
        if !plan.queue_present {
            return Ok(false);
        }
        self.clear_filter_queue_runtime(plan.filter_id)?;
        Ok(true)
    }

    fn discard_filter_pending_events_for_queue_cleanup(
        &mut self,
        mut plan: FilterQueueCleanupPlan,
    ) -> Result<FilterQueueCleanupPlan, DemuxRuntimeError> {
        let filter_id = plan.filter_id;
        if let Err(error) = self.discard_filter_drain_events(filter_id, &mut plan.drain) {
            // 排出に失敗したplanは隔離前に取り消す。元の失敗をそのまま返す。
            drop(plan);
            return Err(error.with_isolation_result(self.quarantine_filter_runtime(filter_id)));
        }
        Ok(plan)
    }

    fn clear_filter_payload_state_for_queue_cleanup(
        &mut self,
        plan: &FilterQueueCleanupPlan,
    ) -> bool {
        #[cfg(test)]
        if let Some(queue) = self.filter_queue_mirror.get_mut(&plan.filter_id) {
            queue.clear();
        }
        if let Some(filter) = self.filters.get_mut(&plan.filter_id) {
            filter.clear_queued_payload_state();
            filter.reset_section_delivery_state();
            filter.reset_av_timestamp_association();
            true
        } else {
            false
        }
    }

    fn invalidate_filter_pcr_for_queue_cleanup(&mut self, plan: &FilterQueueCleanupPlan) {
        self.invalidate_pcr_clock_anchor(plan.filter_id);
    }

    fn commit_filter_producer_drain_for_queue_cleanup(
        &mut self,
        plan: FilterQueueCleanupPlan,
    ) -> Result<CommittedFilterQueueCleanup, DemuxRuntimeError> {
        let FilterQueueCleanupPlan {
            filter_id,
            generation,
            next_source_generation,
            drain,
            ..
        } = plan;
        if let Err(error) = drain.commit() {
            return Err(DemuxRuntimeError::queue_runtime_error(filter_id, error)
                .with_isolation_result(self.quarantine_filter_runtime(filter_id)));
        }
        Ok(CommittedFilterQueueCleanup {
            filter_id,
            source_generation: next_source_generation
                .map(|next_generation| (generation, next_generation)),
        })
    }

    fn refresh_filter_source_generation_for_queue_cleanup(
        &mut self,
        committed: CommittedFilterQueueCleanup,
    ) -> Result<bool, DemuxRuntimeError> {
        let Some((previous_generation, next_generation)) = committed.source_generation else {
            return Ok(false);
        };
        let mut progress = RawBoundaryProgress::default();
        if let Err(error) = self.reset_raw_filter_boundary(
            committed.filter_id,
            previous_generation,
            true,
            &mut progress,
        ) {
            return Err(error.with_isolation_result(
                self.quarantine_filter_runtime_in_boundary(committed.filter_id, &mut progress),
            ));
        }
        let Some(source_filter) = self.filters.get_mut(&committed.filter_id) else {
            return Err(DemuxRuntimeError::filter_missing(committed.filter_id));
        };
        source_filter.set_generation(next_generation);
        if let Err(error) = self.refresh_source_filter_downstreams(
            committed.filter_id,
            next_generation,
            &mut progress,
        ) {
            return Err(error.with_isolation_result(
                self.quarantine_filter_runtime_in_boundary(committed.filter_id, &mut progress),
            ));
        }
        Ok(true)
    }

    /// Filter cleanup の排出開始から下流の世代確定までを同一の排他的借用に閉じる。
    /// QueueCleanupUseCase は各phaseの観測結果から現在のobject操作の診断を構成する。
    pub fn execute_filter_queue_cleanup(
        &mut self,
        request: FilterRuntimeOperationRequest,
    ) -> (FilterRuntimeOperationReport, Result<(), DemuxRuntimeError>) {
        let filter_id = request.filter_id;
        let mut report =
            FilterRuntimeOperationReport::new(FilterRuntimeOperationKind::Flush, filter_id);
        let plan = match self.prepare_filter_queue_cleanup(request, &mut report) {
            Ok(plan) => plan,
            Err(error) => return (report, Err(error)),
        };

        let plan = match self.prepare_filter_queue_cleanup_commit(plan, &mut report) {
            Ok(plan) => plan,
            Err(error) => return (report, Err(error)),
        };
        self.commit_filter_queue_cleanup(plan, report)
    }

    fn prepare_filter_queue_cleanup_commit(
        &mut self,
        plan: FilterQueueCleanupPlan,
        report: &mut FilterRuntimeOperationReport,
    ) -> Result<FilterQueueCleanupPlan, DemuxRuntimeError> {
        let filter_id = plan.filter_id;
        self.flush_filter_pipeline_for_queue_cleanup(&plan);
        report.succeeded(FilterRuntimeOperationStep::PipelineFlush);

        match self.clear_filter_fmq_for_queue_cleanup(&plan) {
            Ok(true) => report.succeeded(FilterRuntimeOperationStep::QueueClear),
            Ok(false) => report.skipped(
                FilterRuntimeOperationStep::QueueClear,
                FilterRuntimeOperationSkipReason::QueueNotPresent,
            ),
            Err(error) => {
                // planのdrain取消しはgate閉鎖より先。実際の取消し不整合はDropで検出する。
                drop(plan);
                let error = error.with_isolation_result(self.quarantine_filter_runtime(filter_id));
                report.failed(FilterRuntimeOperationStep::QueueClear, error.kind);
                report.skipped(
                    FilterRuntimeOperationStep::QueuedPayloadClear,
                    FilterRuntimeOperationSkipReason::QueueClearFailed,
                );
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::QueueClear,
                    cleanup_error: error.isolation_error().cloned(),
                });
                return Err(error);
            }
        }

        let plan = match self.discard_filter_pending_events_for_queue_cleanup(plan) {
            Ok(plan) => plan,
            Err(error) => {
                report.failed(FilterRuntimeOperationStep::PendingEventDiscard, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::PendingEventDiscard,
                    cleanup_error: error.isolation_error().cloned(),
                });
                return Err(error);
            }
        };
        report.succeeded(FilterRuntimeOperationStep::PendingEventDiscard);

        if self.clear_filter_payload_state_for_queue_cleanup(&plan) {
            report.succeeded(FilterRuntimeOperationStep::QueuedPayloadClear);
        } else {
            report.skipped(
                FilterRuntimeOperationStep::QueuedPayloadClear,
                FilterRuntimeOperationSkipReason::FilterMissingForOptionalFlush,
            );
        }

        self.invalidate_filter_pcr_for_queue_cleanup(&plan);
        report.succeeded(FilterRuntimeOperationStep::PcrAnchorInvalidate);

        Ok(plan)
    }

    fn commit_filter_queue_cleanup(
        &mut self,
        plan: FilterQueueCleanupPlan,
        mut report: FilterRuntimeOperationReport,
    ) -> (FilterRuntimeOperationReport, Result<(), DemuxRuntimeError>) {
        let committed = match self.commit_filter_producer_drain_for_queue_cleanup(plan) {
            Ok(committed) => {
                report.succeeded(FilterRuntimeOperationStep::ProducerDrainCommit);
                committed
            }
            Err(error) => {
                report.failed(FilterRuntimeOperationStep::ProducerDrainCommit, error.kind);
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::ProducerDrainCommit,
                    cleanup_error: error.isolation_error().cloned(),
                });
                return (report, Err(error));
            }
        };
        match self.refresh_filter_source_generation_for_queue_cleanup(committed) {
            Ok(true) => report.succeeded(FilterRuntimeOperationStep::SourceGenerationRefresh),
            Ok(false) => report.skipped(
                FilterRuntimeOperationStep::SourceGenerationRefresh,
                FilterRuntimeOperationSkipReason::NoSourceDownstreams,
            ),
            Err(error) => {
                report.failed(
                    FilterRuntimeOperationStep::SourceGenerationRefresh,
                    error.kind,
                );
                report.finish(FilterRuntimeOperationOutcome::Isolated {
                    failed_step: FilterRuntimeOperationStep::SourceGenerationRefresh,
                    cleanup_error: error.isolation_error().cloned(),
                });
                return (report, Err(error));
            }
        }
        report.finish(FilterRuntimeOperationOutcome::Committed);
        (report, Ok(()))
    }

    #[cfg(test)]
    pub(crate) fn flush_filter_runtime(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        self.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(filter_id))
            .1
    }

    pub fn configure_filter_av_stream_type_from_typed_request(
        &mut self,
        request: FilterAvStreamTypeRuntimeRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.configure_filter_av_stream_type(request.filter_id, request.config)
    }

    pub(crate) fn configure_filter_av_stream_type(
        &mut self,
        filter_id: i32,
        config: AvStreamTypeConfig,
    ) -> Result<(), DemuxRuntimeError> {
        self.filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .set_av_stream_type_hint(config);
        Ok(())
    }

    pub fn set_filter_delay_hint_from_typed_request(
        &mut self,
        request: FilterDelayHintRuntimeRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.set_filter_delay_hint(request.filter_id, request.hint)
    }

    pub(crate) fn set_filter_delay_hint(
        &mut self,
        filter_id: i32,
        hint: FilterDelayHint,
    ) -> Result<(), DemuxRuntimeError> {
        self.filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .set_delay_hint(hint);
        Ok(())
    }

    pub(crate) fn configure_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let next = {
            let dvr = self
                .dvrs
                .get(&dvr_id)
                .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
            let next = match next_generation(dvr.generation()) {
                Ok(next) => next,
                Err(_) => {
                    return Err(DemuxRuntimeError::generation_exhausted(Some(dvr_id))
                        .with_isolation_result(self.quarantine()));
                }
            };
            if !self
                .dvr_queue_runtimes
                .get(&dvr_id)
                .is_some_and(|queue| queue.capacity_matches_buffer_size(dvr.buffer_size()))
            {
                return Err(DemuxRuntimeError::queue_missing(dvr_id));
            }
            next
        };
        #[cfg(test)]
        let playback_processing_buffer = {
            let dvr = self
                .dvrs
                .get(&dvr_id)
                .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
            let mut buffer = Vec::new();
            if dvr.kind() == DvrKind::Playback {
                let buffer_size = usize::try_from(dvr.buffer_size())
                    .map_err(|_| DemuxRuntimeError::queue_runtime_failure(dvr_id))?;
                buffer
                    .try_reserve_exact(buffer_size)
                    .map_err(|_| DemuxRuntimeError::queue_runtime_failure(dvr_id))?;
                buffer.resize(buffer_size, 0);
            }
            buffer
        };
        let dvr = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        dvr.configure_with_generation(next);
        #[cfg(test)]
        dvr.install_test_playback_processing_buffer(playback_processing_buffer);
        Ok(())
    }

    pub fn configure_dvr_runtime_with_typed_request(
        &mut self,
        request: DvrRuntimeConfigureRequest,
    ) -> (
        super::configure_txn::DvrConfigureReport,
        Result<super::configure_txn::DvrConfigureOutcome, DemuxRuntimeError>,
    ) {
        super::configure_txn::configure_dvr_runtime(self, request.dvr_id)
    }

    #[cfg(test)]
    pub(crate) fn attach_dvr_filter(
        &mut self,
        dvr_id: i32,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(dvr_id, filter_id))
    }

    pub fn attach_dvr_filter_from_typed_request(
        &mut self,
        request: DvrFilterLinkRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.apply_dvr_filter_relation(request, RecordDvrFilterRelationOperation::Attach)
    }

    fn apply_dvr_filter_relation(
        &mut self,
        request: DvrFilterLinkRequest,
        operation: RecordDvrFilterRelationOperation,
    ) -> Result<(), DemuxRuntimeError> {
        let prepared = self.prepare_dvr_filter_relation(request, operation)?;
        self.commit_prepared_dvr_filter_relation(prepared)
    }

    fn prepare_dvr_filter_relation(
        &mut self,
        request: DvrFilterLinkRequest,
        operation: RecordDvrFilterRelationOperation,
    ) -> Result<PreparedDvrFilterRelation, DemuxRuntimeError> {
        let dvr_id = request.dvr_id;
        let filter_id = request.filter_id;
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        if dvr.kind() != DvrKind::Record {
            return Err(DemuxRuntimeError::unsupported_dvr_operation(dvr_id));
        }
        // Filter削除は閉鎖済みproducerの寿命後片付けであり、公開attach/detachではない。
        // 隔離済みrelationでも参照を除去できるが、隔離状態そのものは変更しない。
        let removing_filter = operation == RecordDvrFilterRelationOperation::RemoveFilter;
        if !removing_filter
            && dvr.record_filter_relation_state() != RecordDvrFilterRelationState::Healthy
        {
            return Err(DemuxRuntimeError::invalid_state(dvr_id));
        }
        let filter = self
            .filters
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        if !removing_filter && filter.state().is_closed_or_failed() {
            return Err(DemuxRuntimeError::invalid_state(filter_id));
        }
        if filter.open_kind() != PipelineOpenKind::Record {
            return Err(DemuxRuntimeError::invalid_dvr_filter(filter_id));
        }
        if operation == RecordDvrFilterRelationOperation::Attach
            && self.dvrs.iter().any(|(other_dvr_id, other_dvr)| {
                *other_dvr_id != dvr_id
                    && other_dvr.kind() == DvrKind::Record
                    && other_dvr.attached_record_filters().contains(&filter_id)
            })
        {
            return Err(DemuxRuntimeError::unsupported_dvr_operation(dvr_id));
        }
        if !removing_filter {
            match dvr.state() {
                super::dvr::DvrRuntimeState::Open
                | super::dvr::DvrRuntimeState::Configured
                | super::dvr::DvrRuntimeState::Started
                | super::dvr::DvrRuntimeState::Stopped => {}
                super::dvr::DvrRuntimeState::Closing
                | super::dvr::DvrRuntimeState::CleanupFailed
                | super::dvr::DvrRuntimeState::Closed
                | super::dvr::DvrRuntimeState::Failed => {
                    return Err(DemuxRuntimeError::invalid_state(dvr_id));
                }
            }
        }
        let prepared = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
            .record_filter_relation_mut()
            .prepare(dvr_id, filter_id, operation)?;
        #[cfg(test)]
        let prepared = {
            let mut prepared = prepared;
            if prepared.changed {
                prepared.commit_fault = self.next_record_relation_commit_fault.take();
            }
            prepared
        };
        Ok(prepared)
    }

    #[cfg(test)]
    pub(crate) fn detach_dvr_filter(
        &mut self,
        dvr_id: i32,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.detach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(dvr_id, filter_id))
    }

    pub fn detach_dvr_filter_from_typed_request(
        &mut self,
        request: DvrFilterLinkRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.apply_dvr_filter_relation(request, RecordDvrFilterRelationOperation::Detach)
    }

    fn commit_prepared_dvr_filter_relation(
        &mut self,
        prepared: PreparedDvrFilterRelation,
    ) -> Result<(), DemuxRuntimeError> {
        let dvr_id = prepared.dvr_id;
        let filter_id = prepared.filter_id;
        let changed = prepared.changed;
        #[cfg(test)]
        let commit_fault = prepared.commit_fault;
        if !changed {
            return Ok(());
        }
        #[cfg(test)]
        if commit_fault == Some(RecordDvrFilterRelationCommitFault::RejectBeforeCommit) {
            return Err(DemuxRuntimeError::pipeline_failed());
        }
        if prepared.operation != RecordDvrFilterRelationOperation::RemoveFilter {
            self.clear_record_output_boundary(filter_id)?;
        }
        let dvr = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        dvr.record_filter_relation_mut().commit(prepared)
    }

    #[cfg(test)]
    pub(crate) fn inject_next_record_filter_relation_commit_fault(
        &mut self,
        fault: RecordDvrFilterRelationCommitFault,
    ) {
        self.next_record_relation_commit_fault = Some(fault);
    }

    pub fn start_dvr_runtime_from_typed_request(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.start_dvr_runtime(request.dvr_id)
    }

    pub(crate) fn start_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let snapshot = self.dvr_snapshot(dvr_id)?;
        match snapshot.state {
            super::dvr::DvrRuntimeState::Configured | super::dvr::DvrRuntimeState::Stopped => {
                if snapshot.callback_unhealthy {
                    return Err(DemuxRuntimeError::invalid_state(dvr_id));
                }
                if snapshot.queue_present && !self.dvr_queue_runtimes.contains_key(&dvr_id) {
                    return Err(DemuxRuntimeError::queue_missing(dvr_id));
                }
                let dvr = self
                    .dvrs
                    .get_mut(&dvr_id)
                    .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
                dvr.mark_started();
                Ok(())
            }
            super::dvr::DvrRuntimeState::Started => Ok(()),
            super::dvr::DvrRuntimeState::Open => Err(DemuxRuntimeError::invalid_state(dvr_id)),
            super::dvr::DvrRuntimeState::Closing
            | super::dvr::DvrRuntimeState::CleanupFailed
            | super::dvr::DvrRuntimeState::Closed
            | super::dvr::DvrRuntimeState::Failed => Err(DemuxRuntimeError::invalid_state(dvr_id)),
        }
    }

    pub fn dvr_status_event(
        &self,
        dvr_id: i32,
    ) -> Result<Option<DvrStatusEvent>, DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        if matches!(dvr.state(), super::dvr::DvrRuntimeState::Open)
            || dvr.state().is_closed_or_failed()
        {
            return Err(DemuxRuntimeError::invalid_state(dvr_id));
        }
        let queue = self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?;
        let availability = queue
            .availability_snapshot()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        // 対象DVRの復元票がある場合は、statusを消費する前にqueueの生存位置を確認する。
        // lock障害で受付票へ反映できないstatusを先に消費してはならない。
        let rollback_position = self
            .rollback_snapshots
            .values()
            .any(|entry| entry.dvr_positions.contains_key(&dvr_id))
            .then(|| queue.rollback_dvr_position())
            .transpose()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        let Some(observation) = dvr
            .observe_status_for_snapshot(availability.readable_bytes, availability.writable_bytes)
        else {
            return Ok(None);
        };
        // configureで消去される現行値を復元時に比較しても、受付済みか未観測かは識別できない。
        if let Some(position) = rollback_position {
            for entry in self.rollback_snapshots.values() {
                if let (Some(saved), Some(saved_position)) = (
                    entry.snapshot.dvrs.get(&dvr_id),
                    entry.dvr_positions.get(&dvr_id),
                ) {
                    if saved_position.same_queue_epoch(&position)
                        && entry.incompatible_dvr_status.get().is_none()
                        && !saved.retain_status_observation_for_rollback(dvr, &observation)
                    {
                        entry.incompatible_dvr_status.set(Some(dvr_id));
                    }
                }
            }
        }
        Ok(observation.event())
    }

    pub fn stop_dvr_runtime_from_typed_request(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.stop_dvr_runtime(request.dvr_id)
    }

    pub(crate) fn stop_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let state = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        match state.state() {
            super::dvr::DvrRuntimeState::Started => {
                let dvr = self
                    .dvrs
                    .get_mut(&dvr_id)
                    .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
                dvr.mark_stopped();
                Ok(())
            }
            super::dvr::DvrRuntimeState::Configured | super::dvr::DvrRuntimeState::Stopped => {
                Ok(())
            }
            super::dvr::DvrRuntimeState::Open => Ok(()),
            super::dvr::DvrRuntimeState::Closing
            | super::dvr::DvrRuntimeState::CleanupFailed
            | super::dvr::DvrRuntimeState::Closed
            | super::dvr::DvrRuntimeState::Failed => Err(DemuxRuntimeError::invalid_state(dvr_id)),
        }
    }

    fn prepare_dvr_queue_cleanup(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<DvrQueueCleanupPlan, DvrQueueCleanupCommitError> {
        let dvr_id = request.dvr_id;
        let (state, kind, generation, attached_record_filters) = {
            let dvr = self.dvrs.get(&dvr_id).ok_or_else(|| {
                DvrQueueCleanupCommitError::prepare_failed(
                    DemuxRuntimeError::dvr_missing(dvr_id),
                    false,
                )
            })?;
            (
                dvr.state(),
                dvr.kind(),
                dvr.generation(),
                dvr.attached_record_filters()
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
            )
        };
        match state {
            super::dvr::DvrRuntimeState::Configured
            | super::dvr::DvrRuntimeState::Started
            | super::dvr::DvrRuntimeState::Stopped => {
                if kind == DvrKind::Record && state == super::dvr::DvrRuntimeState::Started {
                    return Err(DvrQueueCleanupCommitError::prepare_failed(
                        DemuxRuntimeError::invalid_state(dvr_id),
                        false,
                    ));
                }
                let next_playback_generation = if kind == DvrKind::Playback {
                    match next_generation(generation) {
                        Ok(next) => Some(next),
                        Err(_) => {
                            return Err(DvrQueueCleanupCommitError::prepare_failed(
                                DemuxRuntimeError::generation_exhausted(Some(dvr_id))
                                    .with_isolation_result(self.quarantine_dvr_runtime(dvr_id)),
                                true,
                            ));
                        }
                    }
                } else {
                    None
                };
                let playback_coordinates = if kind == DvrKind::Playback {
                    match self
                        .dvr_queue_runtimes
                        .get(&dvr_id)
                        .ok_or_else(|| {
                            DvrQueueCleanupCommitError::prepare_failed(
                                DemuxRuntimeError::queue_missing(dvr_id),
                                false,
                            )
                        })?
                        .playback_coordinates()
                    {
                        Ok(coordinates) => Some(coordinates),
                        Err(error) => {
                            return Err(DvrQueueCleanupCommitError::prepare_failed(
                                DemuxRuntimeError::queue_runtime_error(dvr_id, error)
                                    .with_isolation_result(self.quarantine_dvr_runtime(dvr_id)),
                                true,
                            ));
                        }
                    }
                } else {
                    None
                };
                let drain = match self
                    .dvr_queue_runtimes
                    .get(&dvr_id)
                    .ok_or_else(|| {
                        DvrQueueCleanupCommitError::prepare_failed(
                            DemuxRuntimeError::queue_missing(dvr_id),
                            false,
                        )
                    })?
                    .begin_dvr_drain()
                {
                    Ok(drain) => drain,
                    Err(error) => {
                        return Err(DvrQueueCleanupCommitError::prepare_failed(
                            DemuxRuntimeError::queue_runtime_error(dvr_id, error)
                                .with_isolation_result(self.quarantine_dvr_runtime(dvr_id)),
                            true,
                        ));
                    }
                };
                Ok(DvrQueueCleanupPlan {
                    dvr_id,
                    kind,
                    next_playback_generation,
                    attached_record_filters,
                    playback_coordinates,
                    drain,
                })
            }
            super::dvr::DvrRuntimeState::Open => Err(DvrQueueCleanupCommitError::prepare_failed(
                DemuxRuntimeError::invalid_state(dvr_id),
                false,
            )),
            super::dvr::DvrRuntimeState::Closing
            | super::dvr::DvrRuntimeState::CleanupFailed
            | super::dvr::DvrRuntimeState::Closed
            | super::dvr::DvrRuntimeState::Failed => {
                Err(DvrQueueCleanupCommitError::prepare_failed(
                    DemuxRuntimeError::invalid_state(dvr_id),
                    false,
                ))
            }
        }
    }

    fn commit_dvr_queue_boundary_for_queue_cleanup(
        &mut self,
        plan: DvrQueueCleanupPlan,
    ) -> Result<CommittedDvrQueueCleanup, DvrQueueCleanupCommitError> {
        let DvrQueueCleanupPlan {
            dvr_id,
            kind,
            next_playback_generation,
            attached_record_filters,
            playback_coordinates,
            drain,
        } = plan;
        let Some(queue) = self.dvr_queue_runtimes.get(&dvr_id) else {
            return Err(DvrQueueCleanupCommitError::new(
                DvrQueueCleanupStep::QueueClear,
                DemuxRuntimeError::queue_missing(dvr_id)
                    .with_isolation_result(self.quarantine_dvr_runtime(dvr_id)),
                true,
                None,
            ));
        };
        let queue_commit_result = queue.commit_dvr_drain_with_queue_clear(drain);
        let queue_dropped_bytes = match queue_commit_result {
            Ok(dropped_bytes) => dropped_bytes,
            Err(error) => {
                let step = match error.step {
                    DvrQueueDrainStep::QueueClear => DvrQueueCleanupStep::QueueClear,
                    DvrQueueDrainStep::EpochCommit => DvrQueueCleanupStep::QueueEpochCommit,
                };
                let isolated =
                    error.step == DvrQueueDrainStep::EpochCommit || error.rollback.is_some();
                let isolation = if isolated {
                    self.quarantine_dvr_runtime(dvr_id)
                } else {
                    Ok(())
                };
                let rollback_result = error.rollback.map_or(Ok(()), |rollback| {
                    Err(DemuxRuntimeError::queue_runtime_error(dvr_id, rollback).kind)
                });
                let primary = match error.rollback {
                    Some(rollback) => DemuxRuntimeError::new(
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback {
                            primary: error.primary,
                            rollback,
                        },
                        Some(dvr_id),
                    ),
                    None => DemuxRuntimeError::queue_runtime_error(dvr_id, error.primary),
                };
                return Err(DvrQueueCleanupCommitError::new(
                    step,
                    primary.with_isolation_result(isolation),
                    isolated,
                    Some(rollback_result),
                ));
            }
        };
        Ok(CommittedDvrQueueCleanup {
            dvr_id,
            kind,
            next_playback_generation,
            attached_record_filters,
            playback_coordinates,
            queue_dropped_bytes,
        })
    }

    fn commit_dvr_runtime_state_for_queue_cleanup(
        &mut self,
        committed: &CommittedDvrQueueCleanup,
    ) -> Result<(), DemuxRuntimeError> {
        let Some(dvr) = self.dvrs.get_mut(&committed.dvr_id) else {
            return Err(DemuxRuntimeError::dvr_missing(committed.dvr_id)
                .with_isolation_result(self.quarantine_dvr_runtime(committed.dvr_id)));
        };
        if committed.kind == DvrKind::Playback {
            #[cfg(test)]
            let assembler_dropped_bytes = dvr.drain_playback_completion_for_boundary();
            #[cfg(not(test))]
            let assembler_dropped_bytes = 0;
            dvr.reset_playback_stats_after_flush(
                committed
                    .queue_dropped_bytes
                    .saturating_add(assembler_dropped_bytes),
            );
            if let Some(next) = committed.next_playback_generation {
                dvr.set_generation(next);
            }
        } else {
            dvr.clear_pending_overflow();
        }
        Ok(())
    }

    fn reset_dvr_playback_pipeline_for_queue_cleanup(
        &mut self,
        committed: &CommittedDvrQueueCleanup,
    ) -> bool {
        let Some((queue_identity, queue_epoch)) = committed.playback_coordinates else {
            return false;
        };
        let origin = TsInputOrigin::PlaybackDvr {
            dvr_id: committed.dvr_id,
            queue_identity,
            queue_epoch,
        };
        self.reset_playback_input_origin(origin);
        true
    }

    fn invalidate_dvr_playback_pcr_for_queue_cleanup(
        &mut self,
        committed: &CommittedDvrQueueCleanup,
    ) -> bool {
        if !committed.is_playback() {
            return false;
        }
        self.invalidate_all_pcr_clock_anchors();
        true
    }

    fn reset_dvr_record_index_for_queue_cleanup(
        &mut self,
        committed: &CommittedDvrQueueCleanup,
    ) -> Result<bool, DemuxRuntimeError> {
        if committed.kind != DvrKind::Record {
            return Ok(false);
        }
        self.clear_record_output_boundaries(&committed.attached_record_filters)?;
        Ok(true)
    }

    /// Demux 内の全 cleanup phase を同じ排他的借用の中で完結させる。
    /// QueueCleanupUseCase は返された各 phase の結果と外部 residual の cleanup を集約する。
    pub fn execute_dvr_queue_cleanup(
        &mut self,
        request: DvrRuntimeOperationRequest,
    ) -> Result<DvrQueueCleanupDemuxOutcome, DvrQueueCleanupCommitError> {
        let plan = self.prepare_dvr_queue_cleanup(request)?;
        let committed = self.commit_dvr_queue_boundary_for_queue_cleanup(plan)?;
        Ok(self.finish_committed_dvr_queue_cleanup(committed))
    }

    fn finish_committed_dvr_queue_cleanup(
        &mut self,
        committed: CommittedDvrQueueCleanup,
    ) -> DvrQueueCleanupDemuxOutcome {
        let runtime_state_result = self.commit_dvr_runtime_state_for_queue_cleanup(&committed);
        let playback_pipeline_reset =
            self.reset_dvr_playback_pipeline_for_queue_cleanup(&committed);
        let playback_pcr_invalidated =
            self.invalidate_dvr_playback_pcr_for_queue_cleanup(&committed);
        let record_index_reset = self.reset_dvr_record_index_for_queue_cleanup(&committed);
        DvrQueueCleanupDemuxOutcome {
            kind: committed.kind,
            runtime_state_result,
            playback_pipeline_reset,
            playback_pcr_invalidated,
            record_index_reset,
        }
    }

    #[cfg(test)]
    pub(crate) fn flush_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let outcome = self
            .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(dvr_id))
            .map_err(DvrQueueCleanupCommitError::error)?;
        outcome.runtime_state_result?;
        outcome.record_index_reset?;
        Ok(())
    }

    pub fn set_dvr_status_check_interval_from_typed_request(
        &mut self,
        request: DvrStatusIntervalRuntimeRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.set_dvr_status_check_interval(request.dvr_id, request.interval_ms)
    }

    pub(crate) fn set_dvr_status_check_interval(
        &mut self,
        dvr_id: i32,
        interval_ms: u64,
    ) -> Result<(), DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        match dvr.state() {
            super::dvr::DvrRuntimeState::Open
            | super::dvr::DvrRuntimeState::Configured
            | super::dvr::DvrRuntimeState::Started
            | super::dvr::DvrRuntimeState::Stopped => {
                dvr.set_status_check_interval_ms(interval_ms);
                Ok(())
            }
            super::dvr::DvrRuntimeState::Closing
            | super::dvr::DvrRuntimeState::CleanupFailed
            | super::dvr::DvrRuntimeState::Closed
            | super::dvr::DvrRuntimeState::Failed => Err(DemuxRuntimeError::invalid_state(dvr_id)),
        }
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn write_playback_dvr_queue_bytes_for_test(
        &mut self,
        dvr_id: i32,
        data: &[u8],
    ) -> Result<usize, DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        match dvr.state() {
            super::dvr::DvrRuntimeState::Configured
            | super::dvr::DvrRuntimeState::Started
            | super::dvr::DvrRuntimeState::Stopped => {
                if dvr.kind() != DvrKind::Playback {
                    return Err(DemuxRuntimeError::invalid_state(dvr_id));
                }
            }
            _ => return Err(DemuxRuntimeError::invalid_state(dvr_id)),
        }
        let Some(queue) = self.dvr_queue_runtimes.get(&dvr_id) else {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.mark_failed();
            }
            return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
        };
        if queue.retry_pending_wake(TUNER_EVENT_DATA_READY).is_err() {
            return Ok(0);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let available = match queue.available_to_write() {
            Ok(available) => available,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        if available < data.len() {
            return Ok(0);
        }
        let transaction = queue
            .begin_dvr_write(data.len())
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        let result = FmqDeliveryTxn::new(FmqObjectKind::DvrPlayback).commit_payload(
            data.len(),
            queue
                .write_checked(data)
                .map_err(|_| FmqFailureKind::WriteFailed),
            || {
                queue
                    .wake(TUNER_EVENT_DATA_READY)
                    .map_err(|_| FmqFailureKind::EventFlagWakeFailed)
            },
        );
        match result.action {
            FmqDeliveryAction::Continue | FmqDeliveryAction::WakePending => {
                transaction
                    .commit()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
                Ok(result.bytes)
            }
            FmqDeliveryAction::Overflow => {
                transaction
                    .abort()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
                Ok(0)
            }
            FmqDeliveryAction::RuntimeFailed(failure) => {
                let abort_result = transaction.abort();
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                match abort_result {
                    Ok(()) => Err(DemuxRuntimeError::fmq_delivery_failure(dvr_id, failure)),
                    Err(rollback) => Err(DemuxRuntimeError::fmq_delivery_rollback_failed(
                        dvr_id, failure, rollback,
                    )),
                }
            }
        }
    }

    pub fn begin_playback_queue_read(
        &mut self,
        dvr_id: i32,
        max_bytes: usize,
    ) -> Result<Option<PlaybackQueueReadTxn>, DemuxRuntimeError> {
        if max_bytes == 0 {
            return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
        }
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        if dvr.kind() != DvrKind::Playback || dvr.state() != super::dvr::DvrRuntimeState::Started {
            return Ok(None);
        }
        let has_started_output = self.filters.values().any(|filter| {
            let view = filter.pipeline_view();
            view.started && view.source_filter.is_none()
        });
        if !has_started_output {
            return Ok(None);
        }
        let available = match self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?
            .available_to_read()
        {
            Ok(available) => available,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        let read_limit = available.min(max_bytes);
        if read_limit == 0 {
            return Ok(None);
        }
        let token = match self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?
            .begin_dvr_read(read_limit)
        {
            Ok(token) => token,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        let (queue_identity, queue_epoch) = match token.playback_coordinates() {
            Ok(coordinates) => coordinates,
            Err(primary) => {
                if let Err(rollback) = token.abort() {
                    return Err(DemuxRuntimeError::new(
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback {
                            primary,
                            rollback,
                        },
                        Some(dvr_id),
                    )
                    .with_isolation_result(self.quarantine_dvr_runtime(dvr_id)));
                }
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
            }
        };
        Ok(Some(PlaybackQueueReadTxn {
            dvr_id,
            token: Some(token),
            origin: TsInputOrigin::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            },
            read_limit,
        }))
    }

    pub fn read_playback_queue(
        &mut self,
        txn: &PlaybackQueueReadTxn,
        destination: &mut [u8],
    ) -> Result<usize, DemuxRuntimeError> {
        if destination.is_empty() || destination.len() > txn.read_limit || txn.token.is_none() {
            return Err(DemuxRuntimeError::queue_runtime_failure(txn.dvr_id));
        }
        match self
            .dvr_queue_runtimes
            .get(&txn.dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(txn.dvr_id))?
            .read_into(destination)
        {
            Ok(read) => Ok(read),
            Err(_) => {
                if let Some(dvr) = self.dvrs.get_mut(&txn.dvr_id) {
                    dvr.mark_failed();
                }
                Err(DemuxRuntimeError::queue_runtime_failure(txn.dvr_id))
            }
        }
    }

    pub fn abort_playback_queue_read(
        &mut self,
        mut txn: PlaybackQueueReadTxn,
    ) -> Result<(), DemuxRuntimeError> {
        let token = txn
            .token
            .take()
            .ok_or(DemuxRuntimeError::queue_runtime_failure(txn.dvr_id))?;
        token.abort().map_err(|_| {
            if let Some(dvr) = self.dvrs.get_mut(&txn.dvr_id) {
                dvr.mark_failed();
            }
            DemuxRuntimeError::queue_runtime_failure(txn.dvr_id)
        })
    }

    pub fn commit_playback_queue_read(
        &mut self,
        mut txn: PlaybackQueueReadTxn,
    ) -> Result<TsInputOrigin, DemuxRuntimeError> {
        let token = txn
            .token
            .take()
            .ok_or(DemuxRuntimeError::queue_runtime_failure(txn.dvr_id))?;
        token.commit().map_err(|_| {
            if let Some(dvr) = self.dvrs.get_mut(&txn.dvr_id) {
                dvr.mark_failed();
            }
            DemuxRuntimeError::queue_runtime_failure(txn.dvr_id)
        })?;
        Ok(txn.origin)
    }

    pub fn inject_playback_packet(
        &mut self,
        packet: &crate::packet_pipeline::ValidatedTsPacket<'_>,
        origin: TsInputOrigin,
    ) -> PipelineReport {
        self.push_validated_ts_packet_ingress(packet, origin, None)
    }

    pub fn note_malformed_playback_packet(
        &mut self,
        reason: crate::packet_pipeline::TsPacketValidationError,
    ) -> PipelineReport {
        self.pipeline.note_malformed_ts_packet();
        PacketPipeline::malformed_ts_packet_report(reason)
    }

    pub fn note_playback_consume_result(
        &mut self,
        dvr_id: i32,
        injected_packets: usize,
        malformed_packets: usize,
        malformed_bytes: usize,
    ) -> Result<super::dvr::PlaybackStats, DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        dvr.note_playback_consume(injected_packets, malformed_packets, malformed_bytes);
        Ok(dvr.playback_stats())
    }

    pub fn note_playback_consume_boundary_discard(
        &mut self,
        dvr_id: i32,
        dropped_bytes: usize,
    ) -> Result<(), DemuxRuntimeError> {
        self.dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
            .augment_playback_flush_diagnostic(dropped_bytes);
        Ok(())
    }

    #[cfg(test)]
    fn consume_playback_dvr_queue(
        &mut self,
        dvr_id: i32,
    ) -> Result<PlaybackConsumeReport, DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        if dvr.kind() != DvrKind::Playback || dvr.state() != super::dvr::DvrRuntimeState::Started {
            return Ok(PlaybackConsumeReport::default());
        }
        let has_started_output = self.filters.values().any(|filter| {
            let view = filter.pipeline_view();
            view.started && view.source_filter.is_none()
        });
        if !has_started_output {
            return Ok(PlaybackConsumeReport::default());
        }
        let queue = self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?;
        let available = match queue.available_to_read() {
            Ok(available) => available,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        if available == 0 {
            return Ok(PlaybackConsumeReport::default());
        }
        let mut payload = self
            .dvrs
            .get_mut(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?
            .take_playback_processing_buffer();
        let read_limit = available.min(payload.len());
        if read_limit == 0 {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.restore_playback_processing_buffer(payload);
                dvr.mark_failed();
            }
            return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
        }
        let transaction = match queue.begin_dvr_read(read_limit) {
            Ok(transaction) => transaction,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.restore_playback_processing_buffer(payload);
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        let (queue_identity, queue_epoch) = match transaction.playback_coordinates() {
            Ok(coordinates) => coordinates,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.restore_playback_processing_buffer(payload);
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        let read = match queue.read_into(&mut payload[..read_limit]) {
            Ok(read) => read,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.restore_playback_processing_buffer(payload);
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        if read == 0 {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.restore_playback_processing_buffer(payload);
                dvr.mark_failed();
            }
            return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
        }
        if let Err(error) = transaction.commit() {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.restore_playback_processing_buffer(payload);
                dvr.mark_failed();
            }
            return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
        }
        let drain = {
            let dvr = self
                .dvrs
                .get_mut(&dvr_id)
                .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
            let drain = dvr.push_playback_bytes(&payload[..read]);
            dvr.restore_playback_processing_buffer(payload);
            drain
        };
        let mut packet_reports = Vec::with_capacity(drain.packets.len());
        let mut injected_packets = 0usize;
        let mut malformed_packets = 0usize;
        for packet in &drain.packets {
            let report = match crate::packet_pipeline::ValidatedTsPacket::validate(packet) {
                Ok(validated) => {
                    injected_packets = injected_packets.saturating_add(1);
                    self.push_validated_ts_packet_ingress(
                        &validated,
                        TsInputOrigin::PlaybackDvr {
                            dvr_id,
                            queue_identity,
                            queue_epoch,
                        },
                        None,
                    )
                }
                Err(reason) => {
                    malformed_packets = malformed_packets.saturating_add(1);
                    self.pipeline.note_malformed_ts_packet();
                    crate::packet_pipeline::PacketPipeline::malformed_ts_packet_report(reason)
                }
            };
            packet_reports.push(report);
        }
        let dropped_bytes = drain
            .malformed_bytes
            .saturating_add(malformed_packets.saturating_mul(TS_PACKET_SIZE));
        let playback_stats = {
            let dvr = self
                .dvrs
                .get_mut(&dvr_id)
                .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
            dvr.note_playback_consume(injected_packets, malformed_packets, drain.malformed_bytes);
            dvr.playback_stats()
        };
        if dropped_bytes > 0 {
            eprintln!(
                "maleicacid-tuner-hal2-dvr-playback-diagnostic: dvr_id={} malformed_packets={} malformed_bytes={} dropped_bytes={} total_dropped_bytes={}",
                dvr_id,
                malformed_packets,
                drain.malformed_bytes,
                dropped_bytes,
                playback_stats.dropped_bytes,
            );
        }
        Ok(PlaybackConsumeReport {
            bytes_read: read,
            completed_packets: drain.packets.len(),
            malformed_packets,
            malformed_bytes: drain.malformed_bytes,
            dropped_bytes,
            packet_reports,
        })
    }

    #[cfg(test)]
    pub(crate) fn consume_playback_dvr_queue_for_test(
        &mut self,
        dvr_id: i32,
    ) -> Result<PlaybackConsumeReport, DemuxRuntimeError> {
        self.consume_playback_dvr_queue(dvr_id)
    }

    pub fn disconnect_filter_source_from_typed_request(
        &mut self,
        request: FilterSourceDisconnectRequest,
    ) -> (SourceBoundaryReport, Result<(), DemuxRuntimeError>) {
        self.disconnect_filter_source(request.sink_filter_id)
    }

    pub(crate) fn disconnect_filter_source(
        &mut self,
        sink_filter_id: i32,
    ) -> (SourceBoundaryReport, Result<(), DemuxRuntimeError>) {
        let (source_boundary, outcome) =
            apply_filter_source_boundary_change(self, sink_filter_id, None);
        let result = outcome.map(|_| ());
        (source_boundary, result)
    }

    // Filterの格納先を把握するDemuxだけが対象を借用し、関係の確定は所有型で行う。
    pub(super) fn commit_source_relation(
        &mut self,
        sink_filter_id: i32,
        prepared: PreparedSourceRelationMutation,
        next_source: FilterSource,
    ) -> Result<(), DemuxRuntimeError> {
        let committed = self
            .filters
            .get_mut(&sink_filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(sink_filter_id))?
            .commit_source_boundary(prepared, next_source);
        if committed {
            Ok(())
        } else {
            Err(DemuxRuntimeError::invalid_state(sink_filter_id))
        }
    }

    pub(super) fn reset_filter_source_boundary(
        &mut self,
        sink_filter_id: i32,
        progress: &mut RawBoundaryProgress,
    ) -> Result<PipelineResetReport, DemuxRuntimeError> {
        if !self.filters.contains_key(&sink_filter_id) {
            return Err(DemuxRuntimeError::filter_missing(sink_filter_id));
        }
        self.pipeline
            .clear_filter_state_for_source_boundary(sink_filter_id);
        self.invalidate_pcr_clock_anchor(sink_filter_id);
        if let Some(filter) = self.filters.get(&sink_filter_id) {
            if filter.open_kind() == PipelineOpenKind::Raw {
                self.reset_raw_filter_boundary(
                    sink_filter_id,
                    filter.generation(),
                    false,
                    progress,
                )?;
            }
        }
        Ok(PipelineResetReport {
            cleared: true,
            residual_packets: 0,
            residual_malformed_bytes: 0,
        })
    }

    fn source_filter_downstream_ids(&self, source_filter_id: i32) -> Vec<i32> {
        self.filters
            .values()
            .filter_map(|filter| {
                filter
                    .pipeline_view()
                    .source_filter
                    .is_some_and(|(stored_source_filter_id, _)| {
                        stored_source_filter_id == source_filter_id
                    })
                    .then_some(filter.filter_id())
            })
            .collect()
    }

    pub(super) fn validate_source_filter_reconfigure(
        &self,
        source_filter_id: i32,
        next_tpid: Option<i32>,
    ) -> Result<(), DemuxRuntimeError> {
        for sink_filter_id in self.source_filter_downstream_ids(source_filter_id) {
            let sink = self.filter_runtime(sink_filter_id)?;
            if sink.tpid().is_some() && next_tpid.is_some() && sink.tpid() != next_tpid {
                return Err(DemuxRuntimeError::pid_mismatch(source_filter_id));
            }
        }
        Ok(())
    }

    pub(super) fn source_connection_would_cycle(
        &self,
        sink_filter_id: i32,
        source_filter_id: i32,
    ) -> bool {
        let mut current = source_filter_id;
        let mut visited = BTreeSet::new();
        loop {
            if current == sink_filter_id || !visited.insert(current) {
                return true;
            }
            let Ok(filter) = self.filter_runtime(current) else {
                return false;
            };
            match filter.source() {
                FilterSource::DemuxInput => return false,
                FilterSource::SourceFilter {
                    source_filter_id, ..
                } => current = source_filter_id,
            }
        }
    }

    // 物理・解析境界だけを確定する。接続と関係世代の確定はSourceBoundaryTxnに限定する。
    pub(super) fn reset_connected_source_output_boundary(
        &mut self,
        sink_filter_id: i32,
        disconnect: bool,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        let queue_present = self.filter_runtime(sink_filter_id)?.queue_present();
        let drain = if progress.queue_processed(sink_filter_id) {
            None
        } else {
            let mut drain = self.begin_filter_output_boundary_drain(sink_filter_id)?;
            if queue_present {
                self.clear_filter_queue_runtime(sink_filter_id)?;
            }
            if let Some(drain) = drain.as_mut() {
                self.discard_filter_drain_events(sink_filter_id, drain)?;
            }
            drain
        };
        self.pipeline
            .clear_filter_state_for_source_boundary(sink_filter_id);
        #[cfg(test)]
        if let Some(queue) = self.filter_queue_mirror.get_mut(&sink_filter_id) {
            queue.clear();
        }
        let filter = self
            .filters
            .get_mut(&sink_filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(sink_filter_id))?;
        filter.clear_queued_payload_state();
        filter.reset_section_delivery_state();
        filter.reset_av_timestamp_association();
        let generation = filter.generation();
        let detached_raw = disconnect && filter.open_kind() == PipelineOpenKind::Raw;
        self.invalidate_pcr_clock_anchor(sink_filter_id);
        if let Some(drain) = drain {
            drain
                .commit()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(sink_filter_id, error))?;
        }
        progress.cleared_queues.insert(sink_filter_id);
        if detached_raw {
            self.reset_raw_filter_boundary(sink_filter_id, generation, false, progress)?;
        }
        Ok(())
    }

    fn refresh_source_filter_downstreams(
        &mut self,
        source_filter_id: i32,
        source_filter_generation: u64,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        // configure/flushの失敗時は上流の隔離が下流を含めて処理する。
        for sink_filter_id in self.source_filter_downstream_ids(source_filter_id) {
            SourceBoundaryTxn::reset_existing_connection(
                self,
                sink_filter_id,
                source_filter_id,
                Some(source_filter_generation),
                progress,
            )?;
        }
        Ok(())
    }

    fn disconnect_source_filter_downstreams(
        &mut self,
        source_filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        let mut progress = RawBoundaryProgress::default();
        for sink_filter_id in self.source_filter_downstream_ids(source_filter_id) {
            if let Err(error) = SourceBoundaryTxn::reset_existing_connection(
                self,
                sink_filter_id,
                source_filter_id,
                None,
                &mut progress,
            ) {
                return Err(error.with_isolation_result(
                    self.quarantine_filter_runtime_in_boundary(sink_filter_id, &mut progress),
                ));
            }
        }
        Ok(())
    }

    pub fn set_filter_source_non_null_from_typed_request(
        &mut self,
        request: FilterSourceConnectRequest,
    ) -> (
        SourceBoundaryReport,
        Result<PipelineResetReport, DemuxRuntimeError>,
    ) {
        self.set_filter_source_non_null(request.sink_filter_id, request.source_filter_id)
    }

    pub(crate) fn set_filter_source_non_null(
        &mut self,
        sink_filter_id: i32,
        source_filter_id: i32,
    ) -> (
        SourceBoundaryReport,
        Result<PipelineResetReport, DemuxRuntimeError>,
    ) {
        let (source_boundary, outcome) =
            connect_filter_source_boundary_change(self, sink_filter_id, source_filter_id);
        let result = outcome.map(|_| source_boundary.reset_report().cloned().unwrap_or_default());
        (source_boundary, result)
    }

    pub(super) fn prepare_stream_boundary(
        &mut self,
        reason: PipelineBoundaryReason,
    ) -> Result<PreparedStreamBoundary, DemuxRuntimeError> {
        if self.state != DemuxRuntimeState::Open {
            return Err(DemuxRuntimeError::invalid_state(self.demux_id));
        }
        let next = match self.stream_boundary.prepare_next_generation() {
            Some(next) => next,
            None => {
                return Err(DemuxRuntimeError::generation_exhausted(Some(self.demux_id))
                    .with_isolation_result(self.quarantine()));
            }
        };
        let filter_queue_ids: Vec<i32> = self
            .filters
            .values()
            .filter(|filter| filter.queue_present())
            .map(FilterRuntime::filter_id)
            .collect();
        if filter_queue_ids
            .iter()
            .any(|filter_id| !self.filter_queue_runtimes.contains_key(filter_id))
        {
            return Err(DemuxRuntimeError::queue_runtime_failure(self.demux_id));
        }
        let mut prepared_pipeline = self.pipeline.clone();
        let reset = prepared_pipeline.reset_boundary();
        let pcr_invalidation = self.pcr_clock_anchor_store.prepare_invalidate_all();
        let mut filter_drains = Vec::with_capacity(self.filter_producer_gates.len());
        for (filter_id, gate) in &self.filter_producer_gates {
            match gate.begin_drain(FilterDrainBoundary::Reconfigure) {
                Ok(drain) => filter_drains.push((*filter_id, drain)),
                Err(error) => {
                    return Err(DemuxRuntimeError::queue_runtime_error(*filter_id, error))
                }
            }
        }
        Ok(PreparedStreamBoundary {
            reason,
            expected_generation: self.stream_boundary.generation(),
            next_generation: next,
            reset,
            prepared_pipeline,
            filter_queue_ids,
            filter_drains,
            pcr_invalidation,
        })
    }

    fn commit_stream_boundary(
        &mut self,
        prepared: PreparedStreamBoundary,
    ) -> Result<super::generation_boundary::StreamBoundaryReport, DemuxRuntimeError> {
        if self.state != DemuxRuntimeState::Open {
            return Err(DemuxRuntimeError::invalid_state(self.demux_id));
        }
        if !self
            .stream_boundary
            .commit_prepared_generation(prepared.expected_generation, prepared.next_generation)
        {
            return Err(DemuxRuntimeError::invalid_state(self.demux_id));
        }
        self.pipeline = prepared.prepared_pipeline;
        for filter in self.filters.values_mut() {
            filter.clear_queued_payload_state();
            filter.reset_section_delivery_state();
            filter.reset_av_timestamp_association();
        }
        self.pcr_clock_anchor_store
            .commit_invalidation(prepared.pcr_invalidation);

        let mut failures = FirstErrorCollector::new();
        let mut pending_events = Vec::new();
        for (filter_id, drain) in prepared.filter_drains {
            match drain.commit_and_take_pending_events() {
                Ok(events) => {
                    self.deferred_callback_filters.remove(&filter_id);
                    pending_events.push((filter_id, events));
                }
                Err(error) => {
                    failures.push_error(DemuxRuntimeError::queue_runtime_error(filter_id, error));
                    break;
                }
            }
        }
        if !failures.has_error() {
            for filter_id in &prepared.filter_queue_ids {
                if self
                    .filter_queue_runtimes
                    .get(filter_id)
                    .and_then(|queue| queue.clear_contents().err())
                    .is_some()
                {
                    failures.push_error(DemuxRuntimeError::queue_runtime_failure(*filter_id));
                    break;
                }
            }
        }
        // 排出済みの通知はgateに戻らない。後段の確定/clearが失敗しても回収する。
        let mut cleanup_failures = FirstErrorCollector::new();
        for (filter_id, events) in pending_events {
            if let Err(error) = self.discard_undelivered_filter_events(filter_id, events) {
                if failures.has_error() {
                    cleanup_failures.push_error(error);
                } else {
                    failures.push_error(error);
                }
            }
        }
        if let Err(error) = failures.into_result() {
            // 未確定gateの通知は全体隔離で回収する。先行の回収失敗があれば優先する。
            cleanup_failures.push_result(self.quarantine());
            return Err(error.with_isolation_result(cleanup_failures.into_result()));
        }
        #[cfg(test)]
        for queue in self.filter_queue_mirror.values_mut() {
            queue.clear();
        }
        Ok(super::generation_boundary::StreamBoundaryReport {
            reason: prepared.reason,
            reset: prepared.reset,
            next_generation: prepared.next_generation,
        })
    }

    /// Stream boundary の準備済みpipelineとdrain権限を外部に渡さず、同じDemuxで消費する。
    pub fn apply_stream_boundary_from_typed_request(
        &mut self,
        request: DemuxStreamBoundaryRequest,
    ) -> Result<
        super::generation_boundary::StreamBoundaryReport,
        super::generation_boundary::StreamBoundaryError,
    > {
        use super::generation_boundary::StreamBoundaryError;
        let prepared = self
            .prepare_stream_boundary(request.reason)
            .map_err(StreamBoundaryError::Prepare)?;
        self.commit_stream_boundary(prepared)
            .map_err(StreamBoundaryError::Commit)
    }

    #[cfg(test)]
    pub(crate) fn apply_stream_boundary(
        &mut self,
        reason: PipelineBoundaryReason,
    ) -> Result<super::generation_boundary::StreamBoundaryReport, DemuxRuntimeError> {
        self.apply_stream_boundary_from_typed_request(DemuxStreamBoundaryRequest::new(reason))
            .map_err(super::generation_boundary::StreamBoundaryError::error)
    }

    /// 旧frontendの世代を遮断した後、未解除の接続から古い出力が残らないことを照合する。
    pub fn old_stream_outputs_fenced(&self) -> Result<bool, DemuxRuntimeError> {
        if self.filters.is_empty() && self.dvrs.is_empty() {
            return Ok(self.filter_producer_gates.is_empty()
                && self.filter_queue_runtimes.is_empty()
                && self.dvr_queue_runtimes.is_empty());
        }
        if self.state != DemuxRuntimeState::Quarantined {
            return Ok(false);
        }
        let mut fenced = self.filters.iter().all(|(id, filter)| {
            self.filter_producer_gates.contains_key(id)
                && (!filter.queue_present() || self.filter_queue_runtimes.contains_key(id))
        }) && self
            .dvrs
            .iter()
            .all(|(id, dvr)| dvr.buffer_size() <= 0 || self.dvr_queue_runtimes.contains_key(id));
        for (id, gate) in &self.filter_producer_gates {
            fenced &= gate
                .is_closed_and_drained()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
        }
        for (id, queue) in &self.filter_queue_runtimes {
            fenced &= queue
                .available_to_read()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?
                == 0;
        }
        for (id, queue) in &self.dvr_queue_runtimes {
            fenced &= queue
                .dvr_protocol_closed_and_drained()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?;
            fenced &= queue
                .available_to_read()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(*id, error))?
                == 0;
        }
        Ok(fenced)
    }

    pub fn quarantine_runtime_from_typed_request(
        &mut self,
        _request: DemuxRuntimeQuarantineRequest,
    ) -> Result<(), DemuxRuntimeError> {
        self.quarantine()
    }

    pub(crate) fn quarantine(&mut self) -> Result<(), DemuxRuntimeError> {
        self.state = DemuxRuntimeState::Quarantined;
        let mut failures = FirstErrorCollector::new();
        self.invalidate_all_pcr_clock_anchors();
        for filter_id in self
            .filter_producer_gates
            .keys()
            .copied()
            .collect::<Vec<_>>()
        {
            failures.push_result(self.close_filter_producer_gate(filter_id));
        }
        for (dvr_id, queue) in &self.dvr_queue_runtimes {
            failures.push_result(
                queue
                    .close_dvr_protocol()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(*dvr_id, error)),
            );
        }
        for filter in self.filters.values_mut() {
            filter.mark_failed();
        }
        for dvr in self.dvrs.values_mut() {
            dvr.mark_failed();
        }
        failures.into_result()
    }

    /// 局所隔離を続行し、実際の後片付けで発生した最初の失敗を返す。
    pub(crate) fn quarantine_filter_runtime(
        &mut self,
        filter_id: i32,
    ) -> Result<(), DemuxRuntimeError> {
        self.quarantine_filter_runtime_in_boundary(filter_id, &mut RawBoundaryProgress::default())
    }

    pub(super) fn quarantine_filter_runtime_in_boundary(
        &mut self,
        filter_id: i32,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        // 同じ操作で開始済みの隔離は再実行しない。初回の結果は呼出元が保持する。
        if !progress.isolated_filters.insert(filter_id) {
            return Ok(());
        }
        let downstream_ids = self.source_filter_downstream_ids(filter_id);
        let source_generation = self.filters.get(&filter_id).map(FilterRuntime::generation);
        let mut failures = FirstErrorCollector::new();
        if let Err(error) = self.close_filter_producer_gate(filter_id) {
            failures.push_error(error);
            self.state = DemuxRuntimeState::Quarantined;
        }
        if let Some(filter) = self.filters.get_mut(&filter_id) {
            filter.mark_failed();
        }
        if !downstream_ids.is_empty() {
            if let Some(source_generation) = source_generation {
                if let Err(error) =
                    self.reset_raw_filter_boundary(filter_id, source_generation, true, progress)
                {
                    failures.push_error(error);
                    self.state = DemuxRuntimeState::Quarantined;
                }
            }
        }
        self.invalidate_pcr_clock_anchor(filter_id);
        if let Some(source_generation) = source_generation {
            for sink_filter_id in downstream_ids {
                if let Err(error) = SourceBoundaryTxn::reset_existing_connection(
                    self,
                    sink_filter_id,
                    filter_id,
                    Some(source_generation),
                    progress,
                ) {
                    failures.push_error(error);
                    failures.push_result(
                        self.quarantine_filter_runtime_in_boundary(sink_filter_id, progress),
                    );
                }
            }
        }
        failures.into_result()
    }

    pub(crate) fn quarantine_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let playback_coordinates = self.dvrs.get(&dvr_id).and_then(|dvr| {
            (dvr.kind() == DvrKind::Playback)
                .then(|| {
                    self.dvr_queue_runtimes
                        .get(&dvr_id)
                        .and_then(|queue| queue.playback_coordinates().ok())
                })
                .flatten()
        });
        let result = self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .map_or(Ok(()), |queue| {
                queue
                    .close_dvr_protocol()
                    .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))
            });
        if result.is_err() {
            self.state = DemuxRuntimeState::Quarantined;
        }
        if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
            dvr.mark_failed();
        }
        if let Some((queue_identity, queue_epoch)) = playback_coordinates {
            let origin = TsInputOrigin::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            };
            self.reset_playback_input_origin(origin);
            self.invalidate_all_pcr_clock_anchors();
        }
        result
    }

    fn close_filter_producer_gate(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        self.deferred_callback_filters.remove(&filter_id);
        let Some(gate) = self.filter_producer_gates.get(&filter_id) else {
            return Ok(());
        };
        let pending = gate
            .close()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        self.discard_undelivered_filter_events(filter_id, pending)
    }

    fn discard_filter_drain_events(
        &mut self,
        filter_id: i32,
        drain: &mut FilterDrainTxn,
    ) -> Result<(), DemuxRuntimeError> {
        let events = drain
            .take_pending_events()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        self.deferred_callback_filters.remove(&filter_id);
        self.discard_undelivered_filter_events(filter_id, events)
    }

    fn discard_undelivered_filter_events(
        &mut self,
        filter_id: i32,
        events: Vec<PipelineGeneratedEvent>,
    ) -> Result<(), DemuxRuntimeError> {
        let mut failures = FirstErrorCollector::new();
        for event in events {
            if let PipelineGeneratedEvent::AvMedia { descriptor, .. } = event {
                failures.push_result(
                    self.discard_undelivered_filter_data_id(filter_id, descriptor.data_id),
                );
            }
        }
        failures.into_result()
    }

    fn discard_undelivered_filter_data_id(
        &mut self,
        filter_id: i32,
        data_id: AvDataId,
    ) -> Result<(), DemuxRuntimeError> {
        if self
            .filter_av_backings
            .get_mut(&filter_id)
            .is_some_and(|backing| backing.discard_undelivered_data_id(data_id))
        {
            Ok(())
        } else {
            Err(DemuxRuntimeError::av_backing_failure(filter_id))
        }
    }

    pub const fn pipeline_diagnostic_counters(&self) -> PipelineDiagnosticCounters {
        self.pipeline.diagnostic_counters()
    }

    #[cfg(test)]
    pub(crate) fn push_ts_packet_from_origin(
        &mut self,
        packet: &[u8],
        origin: TsInputOrigin,
    ) -> PipelineReport {
        let validated = match crate::packet_pipeline::ValidatedTsPacket::validate(packet) {
            Ok(validated) => validated,
            Err(reason) => {
                self.pipeline.note_malformed_ts_packet();
                return crate::packet_pipeline::PacketPipeline::malformed_ts_packet_report(reason);
            }
        };
        self.push_validated_ts_packet_ingress(&validated, origin, None)
    }

    pub fn push_validated_ts_packet_from_typed_request(
        &mut self,
        request: ValidatedPacketIngressRequest<'_>,
    ) -> PipelineReport {
        self.push_validated_ts_packet_ingress(
            request.validated,
            request.origin,
            request.input_observation,
        )
    }

    #[cfg(test)]
    pub(crate) fn take_raw_downstream_candidate_inserts_for_test() -> usize {
        RAW_DOWNSTREAM_CANDIDATE_INSERTS.with(|count| count.replace(0))
    }

    fn push_validated_ts_packet_ingress(
        &mut self,
        validated: &crate::packet_pipeline::ValidatedTsPacket<'_>,
        origin: TsInputOrigin,
        input_observation: Option<crate::PacketHeaderObservation>,
    ) -> PipelineReport {
        let pid = validated.pid();
        let mut deferred = Vec::new();
        let deferred_errors = self.collect_deferred_filter_callbacks(pid, &mut deferred);
        let mut raw_propagation = RawInputPropagation::default();
        let mut record_index_plan = BTreeMap::new();
        let mut report = self.push_validated_ts_packet_from_origin_inner(
            validated,
            origin,
            &mut raw_propagation,
            input_observation,
            true,
            &mut record_index_plan,
        );
        report.callback_orders = deferred;
        report.diagnostics.extend(deferred_errors);
        if report.accepted_packets == 0 {
            return report;
        }
        // 同じ入力packetから直結・Raw経由で得た全Recordをまとめ、DVRへ一回だけ書く。
        report.diagnostics.extend(self.mirror_record_dvr_packets(
            validated,
            &report.delivery_actions,
            pid,
            &record_index_plan,
            &mut report.generated_events,
        ));
        report
            .diagnostics
            .extend(self.collect_ready_filter_events(pid, &mut report.generated_events));
        for event in &report.generated_events {
            if let Err((id, error)) =
                self.project_committed_filter_callback(event, &mut report.callback_orders)
            {
                report
                    .diagnostics
                    .push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid, id, error,
                    ));
            }
        }
        report
    }

    fn push_validated_ts_packet_from_origin_inner(
        &mut self,
        validated: &crate::packet_pipeline::ValidatedTsPacket<'_>,
        origin: TsInputOrigin,
        raw_propagation: &mut RawInputPropagation,
        input_observation: Option<crate::PacketHeaderObservation>,
        forwarded: bool,
        record_index_plan: &mut BTreeMap<i32, (TsInputOrigin, RecordIndexCommitMode)>,
    ) -> PipelineReport {
        let packet = validated.packet_bytes();
        let kind = match origin {
            TsInputOrigin::Frontend {
                frontend_generation,
            } => PipelineInputKind::Frontend {
                frontend_generation,
            },
            TsInputOrigin::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            } => PipelineInputKind::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            },
            TsInputOrigin::SourceFilter {
                source_filter_id,
                source_filter_generation,
            } => PipelineInputKind::SourceFilter {
                source_filter_id,
                source_filter_generation,
            },
        };
        let (mut report, record_mode, recoverable_missed_payload) = self
            .pipeline
            .accept_validated_ts_packet(validated, kind, forwarded);
        if report.accepted_packets == 0 {
            return report;
        }
        // 停止したfilterへ届かなかった入力も、入力元の連続性判定には反映する。
        // 実際に失われたpayload/不連続境界だけを対象の未完成状態から除く。
        let repeated = report.assembly_suppression_reasons.iter().any(|reason| {
                matches!(
                    reason,
                    crate::packet_pipeline::PipelineAssemblySuppressionReason::DuplicatePacket |
                    crate::packet_pipeline::PipelineAssemblySuppressionReason::DuplicatePacketPcrUpdated
                )
            });
        let missed_payload = validated.view().transport_error_indicator()
            || ((validated.view().payload().is_some() || validated.discontinuity_indicator())
                && !repeated);
        let mut raw_sources = Vec::new();
        // 再帰は訪問先登録後だけ到達する。入力の初回走査で全下流候補を記録する。
        let collect_raw_downstreams = raw_propagation.visited.is_empty();
        let mut delivery_filters = Vec::new();
        let pipeline = &mut self.pipeline;
        let mut observe_filter = |filter_id: i32,
                                  filter: &mut FilterRuntime,
                                  view: PipelineFilterView| {
            if !view.matches_packet_pid_from_origin(validated.pid(), origin) {
                return;
            }
            let selected_for_delivery = forwarded && view.started;
            if selected_for_delivery {
                delivery_filters.push(view);
            }
            // 直結Sectionのtargetは実際に対象PIDの入力元が切り替わった時点で失効する。
            filter.reset_section_delivery_state_on_input_switch(origin);
            let misses_current = missed_payload
                && (filter.state() == FilterRuntimeState::Stopped
                    || (!forwarded && filter.state().is_started()));
            match filter.open_kind() {
                PipelineOpenKind::Section | PipelineOpenKind::Pes | PipelineOpenKind::Av => {
                    // 再送候補を失効させる次の同PID入力で初めて旧欠落を確定する。
                    if !repeated
                        && pipeline.expire_missed_assembly_for_filter(
                            origin,
                            validated.pid(),
                            filter_id,
                        )
                    {
                        filter.reset_av_timestamp_association_for_origin(origin);
                    }
                    if misses_current
                        && !(recoverable_missed_payload
                            && validated.view().scrambling_control() == 0
                            && pipeline.defer_missed_assembly_for_filter(
                                origin,
                                validated.pid(),
                                filter_id,
                            ))
                    {
                        pipeline.discard_assembly_for_filter(origin, validated.pid(), filter_id);
                        filter.reset_av_timestamp_association_for_origin(origin);
                    }
                }
                PipelineOpenKind::Raw
                    if filter.state().is_started()
                        || filter.state() == FilterRuntimeState::Stopped =>
                {
                    raw_sources.push((filter_id, filter.generation(), selected_for_delivery));
                }
                PipelineOpenKind::Record if forwarded => {
                    // 録画索引の連続性判断は入力元のpreflightで確定する。
                    record_index_plan.insert(filter_id, (origin, record_mode));
                }
                PipelineOpenKind::Record if misses_current && !forwarded => {
                    report
                        .diagnostics
                        .extend(pipeline.note_uncommitted_record_input(
                            filter_id,
                            validated.pid(),
                            origin,
                            record_mode == RecordIndexCommitMode::ParseAtConfirmedPusi,
                            recoverable_missed_payload,
                        ));
                }
                _ => {}
            }
        };
        if collect_raw_downstreams {
            for (&filter_id, filter) in &mut self.filters {
                let view = filter.pipeline_view();
                if let Some(source) = view.source_filter {
                    raw_propagation
                        .downstream_candidates
                        .entry(source)
                        .or_default()
                        .push(filter_id);
                    #[cfg(test)]
                    RAW_DOWNSTREAM_CANDIDATE_INSERTS.with(|count| count.set(count.get() + 1));
                }
                observe_filter(filter_id, filter, view);
            }
        } else if let TsInputOrigin::SourceFilter {
            source_filter_id,
            source_filter_generation,
        } = origin
        {
            // 同じ入力の再帰は接続先だけを現在の状態・世代で再確認する。
            if let Some(children) = raw_propagation
                .downstream_candidates
                .get(&(source_filter_id, source_filter_generation))
            {
                for &filter_id in children {
                    if let Some(filter) = self.filters.get_mut(&filter_id) {
                        let view = filter.pipeline_view();
                        observe_filter(filter_id, filter, view);
                    }
                }
            }
        }
        if !forwarded {
            // 時計基準は上流のstop確定時に失効済み。未配送のPCRは観測しない。
            // 観測だけの下流originについて配送の診断やeventは公開しない。
            let mut skipped = PipelineReport::default();
            // 今回の未配送入力ではなく、既録画PESを終端で検査した解析診断だけを返す。
            skipped
                .diagnostics
                .extend(report.diagnostics.into_iter().filter(|diagnostic| {
                    matches!(
                        diagnostic,
                        PipelineDiagnostic::RecordIndexPesHeaderRejected { .. }
                    )
                }));
            self.propagate_raw_source_input(
                ValidatedPacketIngressRequest {
                    validated,
                    origin,
                    input_observation,
                },
                &raw_sources,
                raw_propagation,
                &mut skipped,
                record_index_plan,
            );
            return skipped;
        }
        self.observe_pcr_clock(
            validated,
            &delivery_filters,
            &report.assembly_suppression_reasons,
            &mut report.diagnostics,
        );
        let downstream = self
            .pipeline
            .plan_and_assemble_selected_ts_packet_report_after_preflight(
                validated,
                origin,
                &delivery_filters,
                &report.assembly_suppression_reasons,
                input_observation,
            );
        report.dropped_packets = report
            .dropped_packets
            .saturating_add(downstream.dropped_packets);
        report.malformed_packets = report
            .malformed_packets
            .saturating_add(downstream.malformed_packets);
        report.drop_reasons.extend(downstream.drop_reasons);
        report
            .assembly_suppression_reasons
            .extend(downstream.assembly_suppression_reasons);
        report.delivery_actions.extend(downstream.delivery_actions);
        report.generated_events.extend(downstream.generated_events);
        report.generated_events.retain(|event| match event {
            PipelineGeneratedEvent::PesPacketReady {
                filter_id, packet, ..
            } => self
                .filters
                .get(filter_id)
                .is_some_and(|filter| filter.accepts_pes_stream_id(packet.stream_id)),
            _ => true,
        });
        report.diagnostics.extend(downstream.diagnostics);
        self.mark_filters_failed_for_generation_overflow(&report.diagnostics);
        self.reset_av_timestamp_associations_after_packet_gap(
            validated.pid(),
            origin,
            &report.diagnostics,
        );
        let generated_events = std::mem::take(&mut report.generated_events);
        for event in generated_events {
            let (filter_id, pid, packet) = match event {
                PipelineGeneratedEvent::PesAssemblyGap { filter_id } => {
                    if let Some(filter) = self.filters.get_mut(&filter_id) {
                        filter.reset_av_timestamp_association_for_origin(origin);
                    }
                    continue;
                }
                PipelineGeneratedEvent::PesPacketReady {
                    filter_id,
                    pid,
                    packet,
                    ..
                } if self
                    .filters
                    .get(&filter_id)
                    .is_some_and(|filter| filter.open_kind() == PipelineOpenKind::Av) =>
                {
                    (filter_id, pid, packet)
                }
                event => {
                    report.generated_events.push(event);
                    continue;
                }
            };
            let Some(filter) = self.filters.get_mut(&filter_id) else {
                continue;
            };
            let pes_pts_90khz = packet.pts_90khz;
            let payloads = match filter.prepare_av_media_payloads(packet, origin) {
                Ok(payloads) => payloads,
                Err(super::filter::AvTimestampFailure::Video(crate::av::VideoTimestampError {
                    reason: crate::av::VideoTimestampFailure::AllocationFailed,
                    ..
                })) => {
                    report
                        .generated_events
                        .push(PipelineGeneratedEvent::FilterStatus {
                            filter_id,
                            status: FilterStatusEvent::Overflow,
                        });
                    report
                        .diagnostics
                        .push(PipelineDiagnostic::av_assembly_allocation_failed(
                            pid, filter_id,
                        ));
                    continue;
                }
                Err(failure) => {
                    let video_failure = match failure {
                        super::filter::AvTimestampFailure::Video(error) => Some(error),
                        super::filter::AvTimestampFailure::Audio(_) => None,
                    };
                    report.diagnostics.push(
                        PipelineDiagnostic::av_authoritative_timestamp_unavailable(
                            pid,
                            filter_id,
                            video_failure,
                            pes_pts_90khz,
                        ),
                    );
                    continue;
                }
            };
            for payload in payloads {
                let outcome = self.filter_av_backings.get_mut(&filter_id).map(|backing| {
                    backing.allocate_payload_bytes(&payload.payload, payload.metadata)
                });
                match outcome {
                    Some(Ok(AvPayloadDeliveryOutcome::Delivered(descriptor))) => {
                        report
                            .generated_events
                            .push(PipelineGeneratedEvent::AvMedia {
                                filter_id,
                                descriptor,
                            });
                    }
                    Some(Ok(outcome)) => {
                        if let Some(diagnostic) =
                            av_payload_delivery_outcome_diagnostic(outcome, pid, filter_id)
                        {
                            report.diagnostics.push(diagnostic);
                        }
                    }
                    Some(Err(error)) => {
                        if error.is_retryable_allocation_failure() {
                            report
                                .generated_events
                                .push(PipelineGeneratedEvent::FilterStatus {
                                    filter_id,
                                    status: FilterStatusEvent::Overflow,
                                });
                        } else if let Some(filter) = self.filters.get_mut(&filter_id) {
                            filter.mark_failed();
                        }
                        report.diagnostics.push(
                            crate::packet_pipeline::PipelineDiagnostic::av_shared_backing_failure(
                                pid, filter_id, error,
                            ),
                        );
                    }
                    None => {
                        report.diagnostics.push(
                            crate::packet_pipeline::PipelineDiagnostic::av_shared_backing_missing(
                                pid, filter_id,
                            ),
                        );
                    }
                }
            }
        }
        let packet_pid = validated.pid();
        let queue_payload_diagnostics = self.commit_generated_filter_events(
            packet,
            &mut report.generated_events,
            packet_pid,
            origin,
        );
        report.diagnostics.extend(queue_payload_diagnostics);
        self.propagate_raw_source_input(
            ValidatedPacketIngressRequest {
                validated,
                origin,
                input_observation,
            },
            &raw_sources,
            raw_propagation,
            &mut report,
            record_index_plan,
        );
        report
    }

    fn propagate_raw_source_input(
        &mut self,
        request: ValidatedPacketIngressRequest<'_>,
        raw_sources: &[(i32, u64, bool)],
        raw_propagation: &mut RawInputPropagation,
        report: &mut PipelineReport,
        record_index_plan: &mut BTreeMap<i32, (TsInputOrigin, RecordIndexCommitMode)>,
    ) {
        let ValidatedPacketIngressRequest {
            validated,
            origin,
            input_observation,
        } = request;
        for &(source_filter_id, source_filter_generation, selected_for_delivery) in raw_sources {
            // 配送確定や先行枝の処理で失敗・境界変更が起きた場合は旧候補を使わない。
            let Some(source) = self.filters.get(&source_filter_id) else {
                continue;
            };
            let source_started = source.state().is_started();
            if source.generation() != source_filter_generation
                || (!source_started && source.state() != FilterRuntimeState::Stopped)
                || !source
                    .pipeline_view()
                    .matches_packet_pid_from_origin(validated.pid(), origin)
            {
                continue;
            }
            let mut has_stopped_downstream = false;
            let has_started_downstream = raw_propagation
                .downstream_candidates
                .get(&(source_filter_id, source_filter_generation))
                .is_some_and(|children| {
                    children.iter().any(|id| {
                        let Some(filter) = self.filters.get(id) else {
                            return false;
                        };
                        let view = filter.pipeline_view();
                        if view.source_filter != Some((source_filter_id, source_filter_generation))
                        {
                            return false;
                        }
                        has_stopped_downstream |= filter.state() == FilterRuntimeState::Stopped;
                        view.started
                    })
                });
            let output = TsInputOrigin::SourceFilter {
                source_filter_id,
                source_filter_generation,
            };
            let previous_origin = self.pipeline.raw_output_upstream_origin(output);
            if !has_started_downstream && !has_stopped_downstream {
                // 観測を省いた入力をまたいで旧候補と比較しない。履歴のある未訪問の枝だけ一度失効させる。
                if previous_origin.is_some() && !raw_propagation.visited.contains(&source_filter_id)
                {
                    self.reset_raw_output_origins(
                        source_filter_id,
                        source_filter_generation,
                        false,
                    );
                }
                continue;
            }
            if !raw_propagation.visited.insert(source_filter_id) {
                continue;
            }
            // 受付時の配送選択と現在の世代・稼働状態の両方を満たす場合だけ下流へ配送する。
            let source_forwarded =
                has_started_downstream && source_started && selected_for_delivery;
            if previous_origin != Some(origin) {
                if previous_origin.is_some() {
                    // 別入力の断片と連続性を共有しない。停止中も既存の観測経路と同じ寿命で保持する。
                    self.reset_raw_output_origins(
                        source_filter_id,
                        source_filter_generation,
                        false,
                    );
                }
                self.pipeline
                    .note_raw_output_upstream_origin(output, origin);
            }
            let downstream = self.push_validated_ts_packet_from_origin_inner(
                validated,
                output,
                raw_propagation,
                input_observation,
                source_forwarded,
                record_index_plan,
            );
            report.dropped_packets = report
                .dropped_packets
                .saturating_add(downstream.dropped_packets);
            report.malformed_packets = report
                .malformed_packets
                .saturating_add(downstream.malformed_packets);
            report.drop_reasons.extend(downstream.drop_reasons);
            report
                .assembly_suppression_reasons
                .extend(downstream.assembly_suppression_reasons);
            report.delivery_actions.extend(downstream.delivery_actions);
            report.generated_events.extend(downstream.generated_events);
            report.diagnostics.extend(downstream.diagnostics);
        }
    }

    fn mark_filters_failed_for_generation_overflow(
        &mut self,
        diagnostics: &[crate::packet_pipeline::PipelineDiagnostic],
    ) {
        for diagnostic in diagnostics {
            let filter_ids = match diagnostic {
                crate::packet_pipeline::PipelineDiagnostic::SectionGenerationOverflow {
                    filter_ids,
                    ..
                }
                | crate::packet_pipeline::PipelineDiagnostic::PesGenerationOverflow {
                    filter_ids,
                    ..
                } => filter_ids,
                _ => continue,
            };
            for filter_id in filter_ids {
                if let Some(filter) = self.filters.get_mut(filter_id) {
                    filter.mark_failed();
                }
            }
        }
    }

    fn reset_av_timestamp_associations_after_packet_gap(
        &mut self,
        pid: crate::packet_pipeline::PacketPid,
        origin: TsInputOrigin,
        diagnostics: &[PipelineDiagnostic],
    ) {
        let timeline_gap = diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::TeiAssemblySuppressed { pid: diagnostic_pid }
                    | PipelineDiagnostic::ContinuityCounterCollisionAssemblySuppressed {
                        pid: diagnostic_pid,
                        ..
                    }
                    | PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset {
                        pid: diagnostic_pid,
                        ..
                    }
                    | PipelineDiagnostic::KeylessScrambledAssemblySuppressed {
                        pid: diagnostic_pid,
                    }
                    | PipelineDiagnostic::PesGenerationOverflow {
                        pid: diagnostic_pid,
                        ..
                    }
                    | PipelineDiagnostic::SourceFilterValidationFailure {
                        pid: diagnostic_pid,
                        ..
                    }
                    | PipelineDiagnostic::SourceFilterDescramblePolicyFailure {
                        pid: diagnostic_pid,
                        ..
                    } if *diagnostic_pid == pid
            )
        });
        if !timeline_gap {
            return;
        }
        for filter in self.filters.values_mut() {
            if filter
                .pipeline_view()
                .accepts_packet_pid_from_origin(pid, origin)
            {
                filter.reset_av_timestamp_association_for_origin(origin);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn open_filter_runtime(
        filter_id: i32,
        generation: u64,
        kind: PipelineOpenKind,
        config: Option<FilterPipelineConfig>,
    ) -> FilterRuntime {
        let mut runtime = FilterRuntime::new(filter_id, generation, kind);
        if let Some(config) = config {
            runtime.configure_with_generation(generation, config, None);
        }
        runtime
    }

    #[cfg(test)]
    pub(crate) fn open_filter_runtime_typed(
        filter_id: i32,
        generation: u64,
        open_type: FilterOpenType,
        config: Option<FilterPipelineConfig>,
    ) -> FilterRuntime {
        let mut runtime = FilterRuntime::new_typed(filter_id, generation, open_type);
        if let Some(config) = config {
            runtime.configure_with_generation(generation, config, None);
        }
        runtime
    }

    #[cfg(test)]
    pub(crate) fn open_filter_runtime_from_request(
        filter_id: i32,
        generation: u64,
        request: &OpenFilterRequest,
        config: Option<FilterPipelineConfig>,
    ) -> FilterRuntime {
        let mut runtime = FilterRuntime::new_open_request(filter_id, generation, request);
        if let Some(config) = config {
            runtime.configure_with_generation(generation, config, None);
        }
        runtime
    }

    #[cfg(test)]
    pub(crate) fn open_record_dvr_runtime(dvr_id: i32, generation: u64) -> DvrRuntime {
        DvrRuntime::new(dvr_id, DvrKind::Record, generation)
    }

    #[cfg(test)]
    pub(crate) fn open_dvr_runtime(
        dvr_id: i32,
        generation: u64,
        kind: DvrKind,
        buffer_size: i32,
        callback_present: bool,
    ) -> DvrRuntime {
        DvrRuntime::new_open_request(dvr_id, kind, generation, buffer_size, callback_present)
    }

    pub fn filter_queue_descriptor_export_plan(
        &self,
        filter_id: i32,
    ) -> Result<QueueDescriptorExportPlan, QueueDescriptorQueryError> {
        let snapshot = self
            .filter(filter_id)
            .map(FilterRuntime::snapshot)
            .ok_or(QueueDescriptorQueryError::FilterMissing(filter_id))?;
        if snapshot.state.is_closed_or_failed() {
            return Err(QueueDescriptorQueryError::InvalidState(filter_id));
        }
        if !self
            .filter(filter_id)
            .is_some_and(FilterRuntime::allows_queue_desc)
        {
            return Err(QueueDescriptorQueryError::Unavailable(filter_id));
        }
        self.filter_queue_runtimes
            .get(&filter_id)
            .map(|queue| {
                QueueDescriptorExportPlan::new(
                    QueueDescriptorExportTarget::Filter { filter_id },
                    queue.descriptor_export_handle(),
                )
            })
            .ok_or(QueueDescriptorQueryError::RuntimeMissing(filter_id))
    }

    pub fn dvr_queue_descriptor_export_plan(
        &self,
        dvr_id: i32,
    ) -> Result<QueueDescriptorExportPlan, QueueDescriptorQueryError> {
        let snapshot = self
            .dvr(dvr_id)
            .map(DvrRuntime::snapshot)
            .ok_or(QueueDescriptorQueryError::DvrMissing(dvr_id))?;
        if snapshot.state.is_closed_or_failed() {
            return Err(QueueDescriptorQueryError::InvalidState(dvr_id));
        }
        if !self.dvr(dvr_id).is_some_and(DvrRuntime::allows_queue_desc) {
            return Err(QueueDescriptorQueryError::InvalidState(dvr_id));
        }
        self.dvr_queue_runtimes
            .get(&dvr_id)
            .map(|queue| {
                QueueDescriptorExportPlan::new(
                    QueueDescriptorExportTarget::Dvr { dvr_id },
                    queue.descriptor_export_handle(),
                )
            })
            .ok_or(QueueDescriptorQueryError::RuntimeMissing(dvr_id))
    }

    fn clear_filter_queue_runtime(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let queue = self
            .filter_queue_runtimes
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::queue_missing(filter_id))?;
        queue
            .clear_contents()
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?;
        Ok(())
    }

    fn rebuild_filter_queue_runtime(&mut self, filter_id: i32) -> Result<(), DemuxRuntimeError> {
        let Some(filter) = self.filters.get(&filter_id) else {
            return Err(DemuxRuntimeError::filter_missing(filter_id));
        };
        if !Self::should_keep_filter_queue_runtime(filter) {
            self.filter_queue_runtimes.remove(&filter_id);
            return Ok(());
        }
        if self
            .filter_queue_runtimes
            .get(&filter_id)
            .is_some_and(|queue| queue.capacity_matches_buffer_size(filter.buffer_size()))
        {
            return Ok(());
        }
        let queue = QueueRuntime::new_filter(filter.buffer_size(), true)
            .map_err(|_| DemuxRuntimeError::queue_runtime_failure(filter_id))?;
        self.filter_queue_runtimes.insert(filter_id, queue);
        Ok(())
    }

    fn rebuild_dvr_queue_runtime(&mut self, dvr_id: i32) -> Result<(), DemuxRuntimeError> {
        let Some(dvr) = self.dvrs.get(&dvr_id) else {
            return Err(DemuxRuntimeError::dvr_missing(dvr_id));
        };
        if !Self::should_keep_dvr_queue_runtime(dvr) {
            self.dvr_queue_runtimes.remove(&dvr_id);
            return Ok(());
        }
        if self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .is_some_and(|queue| queue.capacity_matches_buffer_size(dvr.buffer_size()))
        {
            return Ok(());
        }
        let queue = QueueRuntime::new_dvr(dvr.buffer_size(), true, dvr.kind() == DvrKind::Playback)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        self.dvr_queue_runtimes.insert(dvr_id, queue);
        Ok(())
    }

    fn should_keep_filter_queue_runtime(filter: &FilterRuntime) -> bool {
        !filter.state().is_closed_or_failed() && filter.has_filter_fmq() && filter.buffer_size() > 0
    }

    fn should_keep_dvr_queue_runtime(dvr: &DvrRuntime) -> bool {
        !dvr.state().is_closed_or_failed() && dvr.buffer_size() > 0
    }

    fn mirror_record_dvr_packets(
        &mut self,
        packet: &crate::packet_pipeline::ValidatedTsPacket<'_>,
        delivery_actions: &[PipelineDeliveryAction],
        pid: crate::packet_pipeline::PacketPid,
        record_index_plan: &BTreeMap<i32, (TsInputOrigin, RecordIndexCommitMode)>,
        generated_events: &mut Vec<PipelineGeneratedEvent>,
    ) -> Vec<PipelineDiagnostic> {
        let mut diagnostics = Vec::new();
        let mut matched_filter_ids = BTreeSet::new();
        for action in delivery_actions {
            let PipelineDeliveryAction::DvrMirror { dvr_id: filter_id } = *action else {
                continue;
            };
            if record_index_plan
                .get(&filter_id)
                .is_some_and(|(origin, _)| {
                    self.filters.get(&filter_id).is_some_and(|filter| {
                        filter
                            .pipeline_view()
                            .accepts_packet_pid_from_origin(pid, *origin)
                    })
                })
            {
                matched_filter_ids.insert(filter_id);
            }
        }

        let mut dvr_filter_union: BTreeMap<i32, Vec<(i32, FilterProducerDrainGate)>> =
            BTreeMap::new();
        for filter_id in matched_filter_ids {
            let target_ids = self.record_dvr_target_ids_for_filter(filter_id);
            if target_ids.is_empty() {
                continue;
            }
            if self
                .filters
                .get(&filter_id)
                .is_some_and(FilterRuntime::has_queued_payload)
            {
                // 次の録画書込み前に、配送可能な索引だけを同じFilterの保留枠から取得する。
                match self.take_ready_filter_events_for(filter_id) {
                    Ok(mut pending) => generated_events.append(&mut pending),
                    Err(error) => {
                        let error =
                            error.with_isolation_result(self.quarantine_filter_runtime(filter_id));
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid, filter_id, error,
                            ),
                        );
                        continue;
                    }
                }
            }
            let gate = match self.filter_producer_gates.get(&filter_id).cloned() {
                Some(gate) => gate,
                None => {
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::filter_missing(filter_id),
                    ));
                    continue;
                }
            };
            for dvr_id in target_ids {
                dvr_filter_union
                    .entry(dvr_id)
                    .or_default()
                    .push((filter_id, gate.clone()));
            }
        }

        let mut committed_permits: BTreeMap<i32, FilterProducerPermit> = BTreeMap::new();
        for (dvr_id, filter_gates) in dvr_filter_union {
            let mut admitted = Vec::new();
            let mut admission_failures = Vec::new();
            let reserve_count = filter_gates.len();
            if admitted.try_reserve_exact(reserve_count).is_err()
                || admission_failures.try_reserve_exact(reserve_count).is_err()
            {
                for (filter_id, _) in filter_gates {
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::queue_runtime_failure(filter_id),
                    ));
                }
                continue;
            }
            for (filter_id, gate) in filter_gates {
                let permit = match gate.begin_producer() {
                    Ok(permit) => permit,
                    Err(error) => {
                        admission_failures.push((
                            filter_id,
                            DemuxRuntimeError::queue_runtime_error(filter_id, error),
                        ));
                        continue;
                    }
                };
                let offset = match permit.record_output_byte_offset() {
                    Ok(offset) => offset,
                    Err(error) => {
                        drop(permit);
                        let isolation = self.quarantine_filter_runtime(filter_id);
                        admission_failures.push((
                            filter_id,
                            DemuxRuntimeError::queue_runtime_error(filter_id, error)
                                .with_isolation_result(isolation),
                        ));
                        continue;
                    }
                };
                if u64::try_from(TS_PACKET_SIZE)
                    .ok()
                    .and_then(|bytes| offset.checked_add(bytes))
                    .is_some()
                {
                    admitted.push((filter_id, permit));
                } else {
                    drop(permit);
                    let isolation = self.quarantine_filter_runtime(filter_id);
                    admission_failures.push((
                        filter_id,
                        DemuxRuntimeError::queue_runtime_failure(filter_id)
                            .with_isolation_result(isolation),
                    ));
                }
            }
            if admitted.is_empty() {
                for (filter_id, error) in admission_failures {
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid, filter_id, error,
                    ));
                }
                continue;
            }

            let write_result = self.try_write_record_dvr_packet(dvr_id, packet.packet_bytes());
            for (filter_id, error) in admission_failures {
                diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                    pid, filter_id, error,
                ));
            }

            match write_result {
                Ok(RecordDvrMirrorWriteOutcome::Written)
                | Ok(RecordDvrMirrorWriteOutcome::WakePending) => {
                    for (filter_id, permit) in admitted {
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            committed_permits.entry(filter_id)
                        {
                            entry.insert(permit);
                        } else {
                            self.finish_filter_producer_commit(
                                pid,
                                filter_id,
                                permit.commit(),
                                &mut diagnostics,
                            );
                        }
                    }
                }
                Ok(RecordDvrMirrorWriteOutcome::Overflow) => {
                    for (filter_id, permit) in admitted {
                        self.finish_filter_producer_commit(
                            pid,
                            filter_id,
                            permit.commit(),
                            &mut diagnostics,
                        );
                        diagnostics.push(PipelineDiagnostic::record_dvr_mirror_overflow(
                            pid, filter_id, dvr_id,
                        ));
                    }
                }
                Err(error) => {
                    for (filter_id, permit) in admitted {
                        self.finish_filter_producer_commit(
                            pid,
                            filter_id,
                            permit.commit(),
                            &mut diagnostics,
                        );
                        diagnostics.push(PipelineDiagnostic::record_dvr_mirror_failure(
                            pid,
                            filter_id,
                            dvr_id,
                            error.clone(),
                        ));
                    }
                }
            }
        }

        // 索引は実際に連続してcommitした入力だけを連結する。
        for (filter_id, (origin, mode)) in record_index_plan {
            let missed_boundary = match mode {
                RecordIndexCommitMode::ParseAtConfirmedPusi
                | RecordIndexCommitMode::ResetThenParse
                | RecordIndexCommitMode::ResetAndAdvance => true,
                RecordIndexCommitMode::Parse => packet.view().payload().is_some(),
                RecordIndexCommitMode::Duplicate { .. } => false,
            };
            if missed_boundary && !committed_permits.contains_key(filter_id) {
                diagnostics.extend(self.pipeline.note_uncommitted_record_input(
                    *filter_id,
                    pid,
                    *origin,
                    *mode == RecordIndexCommitMode::ParseAtConfirmedPusi,
                    matches!(
                        mode,
                        RecordIndexCommitMode::ParseAtConfirmedPusi | RecordIndexCommitMode::Parse
                    ) && packet.view().payload().is_some(),
                ));
            }
        }

        for (filter_id, permit) in committed_permits {
            let byte_number = match permit.record_output_byte_offset() {
                Ok(byte_number) => byte_number,
                Err(error) => {
                    drop(permit);
                    let isolation = self.quarantine_filter_runtime(filter_id);
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::queue_runtime_error(filter_id, error)
                            .with_isolation_result(isolation),
                    ));
                    continue;
                }
            };
            let (origin, mode) = record_index_plan[&filter_id];
            let (events, parse_diagnostics) =
                self.pipeline.record_index_events_after_record_commit(
                    filter_id,
                    packet,
                    byte_number,
                    origin,
                    mode,
                );
            diagnostics.extend(parse_diagnostics);
            let has_index = !events.is_empty();
            if !self.finish_filter_producer_commit(
                pid,
                filter_id,
                permit.commit_record_output(TS_PACKET_SIZE, events),
                &mut diagnostics,
            ) {
                continue;
            }
            if has_index {
                if let Some(filter) = self.filters.get_mut(&filter_id) {
                    filter.note_payload_queued(TS_PACKET_SIZE);
                }
            }
        }
        diagnostics
    }

    // 確定結果の失敗を持つ対象だけを隔離し、主因と実際の隔離失敗を保持する。
    fn finish_filter_producer_commit(
        &mut self,
        pid: crate::packet_pipeline::PacketPid,
        filter_id: i32,
        result: Result<(), QueueRuntimeError>,
        diagnostics: &mut Vec<PipelineDiagnostic>,
    ) -> bool {
        match result {
            Ok(()) => true,
            Err(error) => {
                let isolation = self.quarantine_filter_runtime(filter_id);
                diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                    pid,
                    filter_id,
                    DemuxRuntimeError::queue_runtime_error(filter_id, error)
                        .with_isolation_result(isolation),
                ));
                false
            }
        }
    }

    fn record_dvr_target_ids_for_filter(&self, filter_id: i32) -> Vec<i32> {
        self.dvrs
            .iter()
            .filter_map(|(dvr_id, dvr)| {
                (dvr.kind() == DvrKind::Record
                    && dvr.state() == super::dvr::DvrRuntimeState::Started
                    && dvr.record_filter_relation_state() == RecordDvrFilterRelationState::Healthy
                    && dvr.attached_record_filters().contains(&filter_id))
                .then_some(*dvr_id)
            })
            .collect()
    }

    fn attached_record_dvr_ids_for_filter(&self, filter_id: i32) -> Vec<i32> {
        self.dvrs
            .iter()
            .filter_map(|(dvr_id, dvr)| {
                (dvr.kind() == DvrKind::Record
                    && dvr.attached_record_filters().contains(&filter_id))
                .then_some(*dvr_id)
            })
            .collect()
    }

    fn try_write_record_dvr_packet(
        &mut self,
        dvr_id: i32,
        packet: &[u8],
    ) -> Result<RecordDvrMirrorWriteOutcome, DemuxRuntimeError> {
        let Some(queue) = self.dvr_queue_runtimes.get(&dvr_id) else {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.mark_failed();
            }
            return Err(DemuxRuntimeError::queue_runtime_failure(dvr_id));
        };
        let _wake_was_pending = queue.retry_pending_wake(TUNER_EVENT_DATA_READY).is_err();
        let available = match queue.available_to_write() {
            Ok(available) => available,
            Err(error) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                return Err(DemuxRuntimeError::queue_runtime_error(dvr_id, error));
            }
        };
        if available < packet.len() {
            if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                dvr.mark_pending_overflow();
            }
            return Ok(RecordDvrMirrorWriteOutcome::Overflow);
        }
        let transaction = queue
            .begin_dvr_write(packet.len())
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        let result = FmqDeliveryTxn::new(FmqObjectKind::DvrRecord).commit_payload(
            packet.len(),
            queue
                .write_checked(packet)
                .map_err(|_| FmqFailureKind::WriteFailed),
            || {
                queue
                    .wake(TUNER_EVENT_DATA_READY)
                    .map_err(|_| FmqFailureKind::EventFlagWakeFailed)
            },
        );
        if matches!(
            result.action,
            FmqDeliveryAction::Continue | FmqDeliveryAction::WakePending
        ) {
            transaction
                .commit()
                .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        }
        match result.action {
            FmqDeliveryAction::Continue => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.clear_pending_overflow();
                    dvr.mark_pending_data_ready();
                }
                Ok(RecordDvrMirrorWriteOutcome::Written)
            }
            FmqDeliveryAction::WakePending => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.clear_pending_overflow();
                    dvr.mark_pending_data_ready();
                }
                Ok(RecordDvrMirrorWriteOutcome::WakePending)
            }
            FmqDeliveryAction::Overflow => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_pending_overflow();
                }
                Ok(RecordDvrMirrorWriteOutcome::Overflow)
            }
            FmqDeliveryAction::RuntimeFailed(failure) => {
                if let Some(dvr) = self.dvrs.get_mut(&dvr_id) {
                    dvr.mark_failed();
                }
                Err(DemuxRuntimeError::fmq_delivery_failure(dvr_id, failure))
            }
        }
    }

    fn commit_generated_filter_events(
        &mut self,
        packet: &[u8],
        generated_events: &mut Vec<PipelineGeneratedEvent>,
        packet_pid: crate::packet_pipeline::PacketPid,
        origin: TsInputOrigin,
    ) -> Vec<crate::packet_pipeline::PipelineDiagnostic> {
        let mut diagnostics = Vec::new();
        let mut committed_events = Vec::with_capacity(generated_events.len());
        for event in std::mem::take(generated_events) {
            let prepared_section_delivery =
                match &event {
                    PipelineGeneratedEvent::SectionPayloadReady {
                        filter_id,
                        pid,
                        raw,
                        bytes,
                        ..
                    } => match self.filters.get(filter_id).and_then(|filter| {
                        filter.prepare_section_delivery(origin, *pid, bytes, *raw)
                    }) {
                        Some(prepared) => Some(prepared),
                        None => continue,
                    },
                    _ => None,
                };
            let (filter_id, pid, payload, callback_event) = match &event {
                PipelineGeneratedEvent::PesAssemblyGap { .. } => continue,
                PipelineGeneratedEvent::FilterStatus { .. } => {
                    committed_events.push(event);
                    continue;
                }
                PipelineGeneratedEvent::DataReady { filter_id } => {
                    (*filter_id, packet_pid, Some(packet.to_vec()), false)
                }
                PipelineGeneratedEvent::SectionPayloadReady {
                    filter_id,
                    pid,
                    bytes,
                    raw,
                    ..
                } => (*filter_id, *pid, Some(bytes.clone()), !raw),
                PipelineGeneratedEvent::PesPacketReady {
                    filter_id,
                    pid,
                    packet,
                    raw,
                    ..
                } => (*filter_id, *pid, Some(packet.raw_bytes.clone()), !raw),
                PipelineGeneratedEvent::AvMedia { filter_id, .. } => {
                    (*filter_id, packet_pid, None, true)
                }
                PipelineGeneratedEvent::Record { .. }
                | PipelineGeneratedEvent::RecordIndex { .. }
                | PipelineGeneratedEvent::Section { .. }
                | PipelineGeneratedEvent::Pes { .. } => {
                    committed_events.push(event);
                    continue;
                }
            };
            // 同一入力の途中で失敗したFilterへ追加payloadを入れない。
            if payload.is_some()
                && self
                    .filters
                    .get(&filter_id)
                    .is_some_and(|filter| !filter.state().is_started())
            {
                continue;
            }
            if payload.is_some()
                && callback_event
                && self
                    .filters
                    .get(&filter_id)
                    .is_some_and(FilterRuntime::has_queued_payload)
            {
                // 下流への入力でも、既に配送可能な長さ通知は次の書込み前に取り出す。
                match self.take_ready_filter_events_for(filter_id) {
                    Ok(mut pending) => committed_events.append(&mut pending),
                    Err(error) => {
                        let error =
                            error.with_isolation_result(self.quarantine_filter_runtime(filter_id));
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid, filter_id, error,
                            ),
                        );
                        continue;
                    }
                }
            }
            if payload.is_some() {
                let uses_filter_fmq_for_payload = match self.filters.get(&filter_id) {
                    Some(filter) => filter.uses_filter_fmq_for_payload(),
                    None => {
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid,
                                filter_id,
                                DemuxRuntimeError::filter_missing(filter_id),
                            ),
                        );
                        continue;
                    }
                };
                if !uses_filter_fmq_for_payload {
                    let isolation = self.quarantine_filter_runtime(filter_id);
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::queue_runtime_failure(filter_id)
                            .with_isolation_result(isolation),
                    ));
                    continue;
                }
            }
            let gate = match self.filter_producer_gates.get(&filter_id).cloned() {
                Some(gate) => gate,
                None => {
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::filter_missing(filter_id),
                    ));
                    if let Err(cleanup) =
                        self.discard_undelivered_filter_events(filter_id, vec![event])
                    {
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid, filter_id, cleanup,
                            ),
                        );
                    }
                    continue;
                }
            };
            if let Some(payload) = payload.as_ref() {
                if let Err(error) = self.preflight_filter_queue_payload(filter_id, payload.len()) {
                    if error.is_overflow() {
                        committed_events.push(PipelineGeneratedEvent::FilterStatus {
                            filter_id,
                            status: FilterStatusEvent::Overflow,
                        });
                    }
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        error.runtime_error(),
                    ));
                    continue;
                }
            }
            let mut permit = match gate.begin_producer() {
                Ok(permit) => permit,
                Err(error) => {
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::queue_runtime_error(filter_id, error),
                    ));
                    if let Err(cleanup) =
                        self.discard_undelivered_filter_events(filter_id, vec![event])
                    {
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid, filter_id, cleanup,
                            ),
                        );
                    }
                    continue;
                }
            };
            let payload_committed = payload.is_some();
            let payload_result = match payload {
                Some(payload) => {
                    self.enqueue_filter_queue_payload_with_permit(filter_id, payload, &mut permit)
                }
                None => Ok(false),
            };
            let wake_deferred = match payload_result {
                Ok(wake_deferred) => wake_deferred,
                Err(error) => {
                    drop(permit);
                    if error.is_overflow() {
                        committed_events.push(PipelineGeneratedEvent::FilterStatus {
                            filter_id,
                            status: FilterStatusEvent::Overflow,
                        });
                    }
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        error.runtime_error(),
                    ));
                    // 書込み失敗でFailedになっても、先にFMQへ確定した長さ通知は配送する。
                    if callback_event
                        && self
                            .filters
                            .get(&filter_id)
                            .is_some_and(|filter| filter.state() == FilterRuntimeState::Failed)
                    {
                        match self.take_committed_filter_events_for(filter_id) {
                            Ok(mut pending) => committed_events.append(&mut pending),
                            Err(error) => {
                                let error = error.with_isolation_result(
                                    self.quarantine_filter_runtime(filter_id),
                                );
                                diagnostics.push(
                                    PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                        pid, filter_id, error,
                                    ),
                                );
                            }
                        }
                    }
                    continue;
                }
            };
            if wake_deferred {
                diagnostics.push(PipelineDiagnostic::FilterQueueWakeDeferred { pid, filter_id });
            }
            let unqueued_event = if callback_event {
                if let Err(rejected) = permit.enqueue_event(event) {
                    let (error, event) = *rejected;
                    drop(permit);
                    if let Err(cleanup) =
                        self.discard_undelivered_filter_events(filter_id, vec![event])
                    {
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid, filter_id, cleanup,
                            ),
                        );
                    }
                    let isolation = self.quarantine_filter_runtime(filter_id);
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::queue_runtime_error(filter_id, error)
                            .with_isolation_result(isolation),
                    ));
                    continue;
                }
                None
            } else {
                Some(event)
            };
            let permit_committed = self.finish_filter_producer_commit(
                pid,
                filter_id,
                permit.commit(),
                &mut diagnostics,
            );
            if permit_committed {
                if let Some(event) = unqueued_event {
                    committed_events.push(event);
                }
                if let Some(prepared) = prepared_section_delivery {
                    let committed = self
                        .filters
                        .get_mut(&filter_id)
                        .is_some_and(|filter| filter.commit_section_delivery(prepared));
                    if !committed {
                        let isolation = self.quarantine_filter_runtime(filter_id);
                        diagnostics.push(
                            PipelineDiagnostic::filter_queue_payload_delivery_failure(
                                pid,
                                filter_id,
                                DemuxRuntimeError::queue_runtime_failure(filter_id)
                                    .with_isolation_result(isolation),
                            ),
                        );
                        continue;
                    }
                }
            }
            if payload_committed && permit_committed {
                match self.committed_filter_status_events(filter_id) {
                    Ok(mut events) => committed_events.append(&mut events),
                    Err(error) => {
                        diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                            pid, filter_id, error,
                        ))
                    }
                }
            }
        }
        *generated_events = committed_events;
        diagnostics
    }

    fn ready_deferred_filter_ids(&self) -> Vec<i32> {
        // 実際に投影済み通知が返却されたFilterだけを索引に登録する。
        // Demuxの変更処理が排出と抽出を直列化し、Draining中のgateは配送対象にしない。
        self.deferred_callback_filters
            .iter()
            .copied()
            .filter(|id| {
                self.filters
                    .get(id)
                    .is_some_and(|filter| filter.state().is_started())
            })
            .collect()
    }

    fn take_deferred_filter_callbacks(
        &mut self,
        id: i32,
    ) -> Result<Vec<FilterCallbackOrder>, DemuxRuntimeError> {
        let result = self
            .filter_producer_gates
            .get(&id)
            .ok_or(DemuxRuntimeError::filter_missing(id))?
            .take_deferred_callback_orders()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(id, error));
        if result.is_ok() {
            self.deferred_callback_filters.remove(&id);
        }
        result
    }

    fn collect_deferred_filter_callbacks(
        &mut self,
        pid: crate::packet_pipeline::PacketPid,
        orders: &mut Vec<FilterCallbackOrder>,
    ) -> Vec<PipelineDiagnostic> {
        let mut diagnostics = Vec::new();
        for id in self.ready_deferred_filter_ids() {
            match self.take_deferred_filter_callbacks(id) {
                Ok(mut ready) => orders.append(&mut ready),
                Err(error) => {
                    let error = error.with_isolation_result(self.quarantine_filter_runtime(id));
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid, id, error,
                    ));
                }
            }
        }
        diagnostics
    }

    // 入力の確定または遅延配送の実抽出からだけこの処理を呼ぶ。
    fn project_committed_filter_callback(
        &mut self,
        event: &PipelineGeneratedEvent,
        orders: &mut Vec<FilterCallbackOrder>,
    ) -> Result<(), (i32, DemuxRuntimeError)> {
        let (id, event) = match event {
            PipelineGeneratedEvent::FilterStatus { filter_id, status } => {
                (*filter_id, FilterCallbackEvent::Status(*status))
            }
            PipelineGeneratedEvent::AvMedia {
                filter_id,
                descriptor,
            } => (*filter_id, FilterCallbackEvent::Media(descriptor.clone())),
            PipelineGeneratedEvent::SectionPayloadReady {
                filter_id,
                raw: false,
                bytes,
                ..
            } => {
                let Some(header) = crate::parse_section_header(bytes, 12) else {
                    let error = DemuxRuntimeError::queue_runtime_failure(*filter_id);
                    return Err((
                        *filter_id,
                        error.with_isolation_result(self.quarantine_filter_runtime(*filter_id)),
                    ));
                };
                (
                    *filter_id,
                    FilterCallbackEvent::Section {
                        data_length: bytes.len(),
                        table_id: i32::from(header.table_id),
                        version: i32::from(header.version.unwrap_or(0)),
                        section_num: i32::from(header.section_number.unwrap_or(0)),
                    },
                )
            }
            PipelineGeneratedEvent::PesPacketReady {
                filter_id,
                raw: false,
                packet,
                ..
            } => (
                *filter_id,
                FilterCallbackEvent::Pes {
                    stream_id: i32::from(packet.stream_id),
                    data_length: packet.raw_bytes.len(),
                },
            ),
            PipelineGeneratedEvent::RecordIndex { filter_id, data } => {
                (*filter_id, FilterCallbackEvent::RecordIndex(*data))
            }
            _ => return Ok(()),
        };
        let media_data_id = match &event {
            FilterCallbackEvent::Media(descriptor) => Some(descriptor.data_id),
            _ => None,
        };
        let result = self
            .filter_producer_gates
            .get(&id)
            .ok_or(None)
            .and_then(|gate| gate.project_callback_order(id, event).map_err(Some));
        // 発行済みの票だけが後段に所有権を渡せる。未発行のMediaはここで回収する。
        let projection_failure = match result {
            Ok(Some(order)) => {
                orders.push(order);
                return Ok(());
            }
            Ok(None) => None,
            Err(error) => Some(error),
        };
        let cleanup = media_data_id.map_or(Ok(()), |data_id| {
            self.discard_undelivered_filter_data_id(id, data_id)
        });
        if let Some(projection) = projection_failure {
            let isolation = self.quarantine_filter_runtime(id);
            let primary = projection.map_or_else(
                || DemuxRuntimeError::filter_missing(id),
                |error| DemuxRuntimeError::queue_runtime_error(id, error),
            );
            let error = if cleanup.is_err() {
                DemuxRuntimeError::new(
                    DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed { projection },
                    Some(id),
                )
            } else {
                primary
            };
            return Err((id, error.with_isolation_result(isolation)));
        }
        cleanup.map_err(|error| (id, error))?;
        Ok(())
    }

    fn ready_filter_event_ids(&self) -> Vec<i32> {
        self.filters
            .iter()
            .filter_map(|(filter_id, filter)| {
                (filter.state().is_started()
                    && filter.delivery_readiness() == FilterDelayReadiness::Ready)
                    .then_some(*filter_id)
            })
            .collect()
    }

    fn take_ready_filter_events_for(
        &mut self,
        filter_id: i32,
    ) -> Result<Vec<PipelineGeneratedEvent>, DemuxRuntimeError> {
        // 前のgate異常が下流のlifecycleを変更した場合も現在の状態を確認する。
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        if !filter.state().is_started()
            || filter.delivery_readiness() != FilterDelayReadiness::Ready
        {
            return Ok(Vec::new());
        }
        self.take_committed_filter_events_for(filter_id)
    }

    fn take_committed_filter_events_for(
        &mut self,
        filter_id: i32,
    ) -> Result<Vec<PipelineGeneratedEvent>, DemuxRuntimeError> {
        let filter = self
            .filters
            .get_mut(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?;
        let pending = self
            .filter_producer_gates
            .get(&filter_id)
            .ok_or(DemuxRuntimeError::filter_missing(filter_id))?
            .take_pending_events()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(filter_id, error))?;
        // 空の取得は通知の確定ではない。排出中のgateも状態を変更しない。
        if !pending.is_empty() {
            filter.commit_delivery_batch();
        }
        Ok(pending)
    }

    fn collect_ready_filter_events(
        &mut self,
        packet_pid: crate::packet_pipeline::PacketPid,
        generated_events: &mut Vec<PipelineGeneratedEvent>,
    ) -> Vec<PipelineDiagnostic> {
        let mut diagnostics = Vec::new();
        for filter_id in self.ready_filter_event_ids() {
            match self.take_ready_filter_events_for(filter_id) {
                Ok(mut pending) => generated_events.append(&mut pending),
                Err(error) => {
                    let error =
                        error.with_isolation_result(self.quarantine_filter_runtime(filter_id));
                    diagnostics.push(PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        packet_pid, filter_id, error,
                    ));
                }
            }
        }
        diagnostics
    }

    #[cfg(test)]
    pub(crate) fn read_record_dvr_queue_bytes_for_test(
        &self,
        dvr_id: i32,
    ) -> Result<Vec<u8>, DemuxRuntimeError> {
        let dvr = self
            .dvrs
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::dvr_missing(dvr_id))?;
        match dvr.state() {
            super::dvr::DvrRuntimeState::Configured
            | super::dvr::DvrRuntimeState::Started
            | super::dvr::DvrRuntimeState::Stopped => {
                if dvr.kind() != DvrKind::Record {
                    return Err(DemuxRuntimeError::invalid_state(dvr_id));
                }
            }
            _ => return Err(DemuxRuntimeError::invalid_state(dvr_id)),
        }
        let queue = self
            .dvr_queue_runtimes
            .get(&dvr_id)
            .ok_or(DemuxRuntimeError::queue_missing(dvr_id))?;
        let bytes = queue
            .available_to_read()
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        let mut out = vec![0u8; bytes];
        let read = queue
            .read_into(&mut out)
            .map_err(|error| DemuxRuntimeError::queue_runtime_error(dvr_id, error))?;
        out.truncate(read);
        Ok(out)
    }
}

#[cfg(test)]
mod prepared_authority_contract_tests {
    use super::super::generation_boundary::StreamBoundaryReport;
    use super::*;

    static_assertions::assert_not_impl_any!(PreparedStreamBoundary: Clone, Copy);
    static_assertions::assert_not_impl_any!(PreparedSourceRelationMutation: Clone, Copy);
    static_assertions::assert_not_impl_any!(PreparedDvrFilterRelation: Clone, Copy);
    static_assertions::assert_not_impl_any!(FilterQueueCleanupPlan: Clone, Copy);
    static_assertions::assert_not_impl_any!(CommittedFilterQueueCleanup: Clone, Copy);
    static_assertions::assert_not_impl_any!(DvrQueueCleanupPlan: Clone, Copy);
    static_assertions::assert_not_impl_any!(CommittedDvrQueueCleanup: Clone, Copy);

    // 正規の完了入口は準備票・確定票を値で消費する。
    #[test]
    fn prepared_authorities_are_consumed_by_value() {
        let _: fn(
            &mut DemuxRuntime,
            PreparedStreamBoundary,
        ) -> Result<StreamBoundaryReport, DemuxRuntimeError> = DemuxRuntime::commit_stream_boundary;
        let _: fn(
            &mut DemuxRuntime,
            i32,
            PreparedSourceRelationMutation,
            FilterSource,
        ) -> Result<(), DemuxRuntimeError> = DemuxRuntime::commit_source_relation;
        let _: fn(&mut FilterRuntime, PreparedSourceRelationMutation, FilterSource) -> bool =
            FilterRuntime::commit_source_boundary;
        let _: fn(&mut SourceBoundaryTxn, PreparedSourceRelationMutation, FilterSource) -> bool =
            SourceBoundaryTxn::commit;
        let _: fn(&mut DemuxRuntime, PreparedDvrFilterRelation) -> Result<(), DemuxRuntimeError> =
            DemuxRuntime::commit_prepared_dvr_filter_relation;
        let _: fn(
            &mut RecordDvrFilterRelationTxn,
            PreparedDvrFilterRelation,
        ) -> Result<(), DemuxRuntimeError> = RecordDvrFilterRelationTxn::commit;
        let _: fn(
            &mut DemuxRuntime,
            FilterQueueCleanupPlan,
        ) -> Result<CommittedFilterQueueCleanup, DemuxRuntimeError> =
            DemuxRuntime::commit_filter_producer_drain_for_queue_cleanup;
        let _: fn(
            &mut DemuxRuntime,
            CommittedFilterQueueCleanup,
        ) -> Result<bool, DemuxRuntimeError> =
            DemuxRuntime::refresh_filter_source_generation_for_queue_cleanup;
        let _: fn(
            &mut DemuxRuntime,
            DvrQueueCleanupPlan,
        ) -> Result<CommittedDvrQueueCleanup, DvrQueueCleanupCommitError> =
            DemuxRuntime::commit_dvr_queue_boundary_for_queue_cleanup;
        let _: fn(&mut DemuxRuntime, CommittedDvrQueueCleanup) -> DvrQueueCleanupDemuxOutcome =
            DemuxRuntime::finish_committed_dvr_queue_cleanup;
    }
}

#[cfg(test)]
mod record_output_boundary_tests {
    use super::*;

    fn register_started_ts_filter(
        demux: &mut DemuxRuntime,
        id: i32,
        open_type: FilterOpenType,
        pid: i32,
    ) {
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                id,
                1,
                &OpenFilterRequest {
                    open_type,
                    buffer_size: 4096,
                    callback_present: true,
                },
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(id).unwrap();
    }

    #[test]
    fn callback_projection_failure_discards_only_unissued_av_allocations() {
        // Media自体へのdelay hintは非対応。滞留イベントの抽出と投影だけを両入口で検査する。
        for delayed in [false, true] {
            for failing_filter in [1, 2] {
                for remaining in [0, 1, 3] {
                    for cleanup_failure in [false, true] {
                        if cleanup_failure && remaining == 3 {
                            continue;
                        }
                        let mut demux = DemuxRuntime::new(1, 1);
                        for id in [1, 2] {
                            register_started_ts_filter(
                                &mut demux,
                                id,
                                FilterOpenType::TsAudio,
                                0x100,
                            );
                            demux.export_filter_av_shared_handle_for_test(id).unwrap();
                            let gate = demux.filter_producer_gates.get(&id).unwrap().clone();
                            let mut permit = gate.begin_producer().unwrap();
                            for index in 0..3 {
                                let AvPayloadDeliveryOutcome::Delivered(descriptor) =
                                    demux.allocate_filter_av_payload_for_test(id, 188).unwrap()
                                else {
                                    panic!("AV allocation failed")
                                };
                                if cleanup_failure && id == failing_filter && index == remaining {
                                    // 未配送割当の回収失敗を注入する。発行済み分は変更しない。
                                    assert!(demux
                                        .filter_av_backings
                                        .get_mut(&id)
                                        .unwrap()
                                        .discard_undelivered_data_id(descriptor.data_id));
                                }
                                permit
                                    .enqueue_event(PipelineGeneratedEvent::AvMedia {
                                        filter_id: id,
                                        descriptor,
                                    })
                                    .unwrap();
                            }
                            permit.commit().unwrap();
                            if id == failing_filter {
                                gate.exhaust_callback_orders_after_for_test(remaining);
                            }
                        }
                        let (orders, error) = if delayed {
                            match demux.take_ready_filter_callback_report() {
                                Ok(mut report) => (report.take_callback_orders(), None),
                                Err(failure) => {
                                    let (error, mut report) = failure.into_parts();
                                    (report.take_callback_orders(), Some(error))
                                }
                            }
                        } else {
                            // 対象外PIDの正常packet受付から通常のready抽出・配送順序投影を通る。
                            let mut packet = [0xff; TS_PACKET_SIZE];
                            packet[0] = 0x47;
                            packet[1] = 0x01;
                            packet[2] = 0x01;
                            packet[3] = 0x10;
                            let mut report = demux
                                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                            assert_eq!(report.accepted_packets, 1);
                            let error =
                                report
                                    .diagnostics
                                    .iter()
                                    .find_map(|diagnostic| match diagnostic {
                                        PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
                                            filter_id,
                                            error,
                                            ..
                                        } if *filter_id == failing_filter => Some(error.clone()),
                                        _ => None,
                                    });
                            (report.take_callback_orders(), error)
                        };
                        let healthy = 3 - failing_filter;
                        for (id, expected) in [(failing_filter, remaining as usize), (healthy, 3)] {
                            assert_eq!(
                                orders
                                    .iter()
                                    .filter(|order| order.filter_id() == id)
                                    .count(),
                                expected
                            );
                            assert_eq!(
                                demux.filter_av_active_allocation_count_for_test(id),
                                Some(expected)
                            );
                        }
                        if remaining < 3 {
                            assert_eq!(
                                demux.filter_snapshot(failing_filter).unwrap().state,
                                FilterRuntimeState::Failed
                            );
                            let error = error.unwrap();
                            if cleanup_failure {
                                assert!(matches!(
                                    error.kind,
                                    DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed {
                                        projection: Some(_)
                                    }
                                ));
                            } else {
                                assert_eq!(error.kind, DemuxRuntimeErrorKind::QueueRuntimeFailure);
                            }
                        } else {
                            assert!(error.is_none());
                        }
                        assert_eq!(
                            demux.filter_snapshot(healthy).unwrap().state,
                            FilterRuntimeState::Started
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn delayed_projection_preserves_later_actual_av_recovery_error() {
        for failing_filter in [1, 2] {
            for remaining in [0, 1] {
                for missing in [None, Some(0), Some(1), Some(2)] {
                    if missing.is_some_and(|index| index < remaining) {
                        continue;
                    }
                    for earlier_extraction in [false, true] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        for id in [1, 2] {
                            register_started_ts_filter(
                                &mut demux,
                                id,
                                FilterOpenType::TsAudio,
                                0x100,
                            );
                            let gate = demux.filter_producer_gates.get(&id).unwrap().clone();
                            let mut permit = gate.begin_producer().unwrap();
                            for index in 0..3 {
                                let AvPayloadDeliveryOutcome::Delivered(descriptor) =
                                    demux.allocate_filter_av_payload_for_test(id, 13).unwrap()
                                else {
                                    panic!("試験用AV割当てに失敗しました");
                                };
                                if id == failing_filter && missing == Some(index) {
                                    assert!(demux
                                        .filter_av_backings
                                        .get_mut(&id)
                                        .unwrap()
                                        .discard_undelivered_data_id(descriptor.data_id));
                                }
                                permit
                                    .enqueue_event(PipelineGeneratedEvent::AvMedia {
                                        filter_id: id,
                                        descriptor,
                                    })
                                    .unwrap();
                            }
                            permit.commit().unwrap();
                            if id == failing_filter {
                                gate.exhaust_callback_orders_after_for_test(remaining);
                            }
                        }
                        if earlier_extraction {
                            register_started_ts_filter(&mut demux, 3, FilterOpenType::TsPes, 0x101);
                            demux.close_filter_producer_gate_for_test(3);
                        }
                        let (error, mut report) = demux
                            .take_ready_filter_callback_report()
                            .unwrap_err()
                            .into_parts();
                        let first_is_cleanup = !earlier_extraction && missing == Some(remaining);
                        assert_eq!(
                            error.id,
                            Some(if earlier_extraction {
                                3
                            } else {
                                failing_filter
                            })
                        );
                        if first_is_cleanup {
                            assert!(matches!(
                                error.kind,
                                DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed {
                                    projection: Some(_)
                                }
                            ));
                            assert!(error.isolation_error().is_none());
                        } else {
                            assert_eq!(error.kind, DemuxRuntimeErrorKind::QueueRuntimeFailure);
                            assert_eq!(
                                error.isolation_error(),
                                missing
                                    .map(|_| DemuxRuntimeError::av_backing_failure(failing_filter))
                                    .as_ref()
                            );
                        }
                        let orders = report.take_callback_orders();
                        for (id, expected) in [
                            (failing_filter, remaining as usize),
                            (3 - failing_filter, 3),
                        ] {
                            assert_eq!(
                                orders
                                    .iter()
                                    .filter(|order| order.filter_id() == id)
                                    .count(),
                                expected
                            );
                            assert_eq!(
                                demux.filter_av_active_allocation_count_for_test(id),
                                Some(expected)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unrelated_ts_prepares_each_filter_view_only_once() {
        for open_type in [FilterOpenType::TsSection, FilterOpenType::TsPcr] {
            for count in [1, 8] {
                let mut demux = DemuxRuntime::new(1, 1);
                for id in 1..=count {
                    register_started_ts_filter(&mut demux, id, open_type, 0x14);
                }
                let _ = FilterRuntime::take_pipeline_view_calls_for_test();
                let mut packet = [0xff; TS_PACKET_SIZE];
                packet[0] = 0x47;
                packet[1] = 1;
                packet[2] = 0; // 対象外のPID 0x100。
                for cc in 0..16 {
                    packet[3] = 0x10 | cc;
                    let report =
                        demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                    assert_eq!(report.accepted_packets, 1);
                    assert!(report.delivery_actions.is_empty());
                    assert!(report.callback_orders.is_empty());
                }
                assert_eq!(
                    FilterRuntime::take_pipeline_view_calls_for_test(),
                    count as usize * 16
                );
            }
        }
    }

    #[test]
    fn raw_without_downstream_does_not_rescan_every_filter() {
        for started in [false, true] {
            for count in [1, 4, 8, 16] {
                let mut demux = DemuxRuntime::new(1, 1);
                for id in 1..=count {
                    register_started_ts_filter(&mut demux, id, FilterOpenType::TsRaw, 0x100);
                    if !started {
                        demux.stop_filter_runtime(id).unwrap();
                    }
                }
                let _ = FilterRuntime::take_pipeline_view_calls_for_test();
                let mut packet = [0xff; TS_PACKET_SIZE];
                packet[0] = 0x47;
                packet[1] = 1;
                packet[2] = 0;
                for cc in 0..16 {
                    packet[3] = 0x10 | cc;
                    let report =
                        demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                    if !started {
                        assert!(report.delivery_actions.is_empty());
                        assert!(report.callback_orders.is_empty());
                    }
                }
                assert_eq!(
                    FilterRuntime::take_pipeline_view_calls_for_test(),
                    count as usize * 32
                );
            }
        }
    }

    #[test]
    fn unrelated_ts_and_delay_poll_do_not_lock_deferred_callback_gates() {
        for filters in [1, 4, 8] {
            let mut demux = DemuxRuntime::new(1, 1);
            for offset in 0..filters {
                register_started_ts_filter(
                    &mut demux,
                    offset + 1,
                    FilterOpenType::TsPes,
                    301 + offset,
                );
            }
            let mut packet = [0xff; TS_PACKET_SIZE];
            packet[0] = 0x47;
            packet[1] = 1;
            packet[2] = 44; // 全ての開始済みPES Filterに対して対象外のPID 300。
            for index in 0..1000 {
                packet[3] = 0x10 | (index % 16) as u8;
                let report = demux.push_ts_packet_from_origin(
                    &packet,
                    TsInputOrigin::Frontend {
                        frontend_generation: 1,
                    },
                );
                assert_eq!(report.accepted_packets, 1);
                assert!(report.callback_orders.is_empty());
            }
            assert!(demux
                .take_ready_filter_callback_report()
                .unwrap()
                .take_callback_orders()
                .is_empty());
            assert!(demux
                .filter_producer_gates
                .values()
                .all(|gate| gate.deferred_extractions_for_test() == 0));
        }
    }

    #[test]
    fn dropped_dvr_cleanup_plan_fail_closes_the_existing_queue_epoch() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                95,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(95).unwrap();
        let configured_generation = demux.dvr(95).unwrap().generation();
        // drain中なので入力はパケット解析まで到達しない。
        let packet = [0x47; 188];
        let plan = demux
            .prepare_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(95))
            .unwrap();

        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(95, &packet)
                .unwrap_err()
                .kind,
            DemuxRuntimeErrorKind::QueueRuntimeFailure
        );
        drop(plan);
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(95, &packet)
                .unwrap_err()
                .kind,
            DemuxRuntimeErrorKind::QueueRuntimeFailure
        );
        assert_eq!(demux.dvr(95).unwrap().generation(), configured_generation);
    }

    #[test]
    fn failed_record_with_inflight_producer_or_late_event_is_not_already_drained() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                74,
                1,
                PipelineOpenKind::Record,
                None,
            ))
            .unwrap();
        let gate = demux.filter_producer_gates.get(&74).unwrap().clone();
        let permit = gate.begin_producer().unwrap();
        demux.quarantine_filter_runtime(74).unwrap();
        assert_eq!(
            demux.filter(74).unwrap().state(),
            FilterRuntimeState::Failed
        );
        assert!(demux.clear_record_output_boundary(74).is_err());
        assert!(permit
            .commit_record_output(188, vec![PipelineGeneratedEvent::Record { filter_id: 74 }])
            .is_err());
        assert!(demux.clear_record_output_boundary(74).is_err());
        assert!(demux.clear_record_output_boundary(74).is_ok());
    }
}

#[cfg(test)]
mod undelivered_av_tests {
    use super::*;

    // 実際のAV backingから確保し、producer保留または配送票の延期に移管する。
    // 先に配送された割当はgateに残さず利用者のreleaseまで保持する。
    fn queue_av_cleanup_batch(
        demux: &mut DemuxRuntime,
        filter_id: i32,
        deferred: bool,
        missing_index: Option<usize>,
    ) -> AvDataId {
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                filter_id,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(401),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        let AvPayloadDeliveryOutcome::Delivered(delivered) = demux
            .allocate_filter_av_payload_for_test(filter_id, 13)
            .unwrap()
        else {
            panic!("試験用AV割当てに失敗しました");
        };
        let gate = demux.filter_producer_gates.get(&filter_id).unwrap().clone();
        for index in 0..4 {
            let AvPayloadDeliveryOutcome::Delivered(descriptor) = demux
                .allocate_filter_av_payload_for_test(filter_id, 13)
                .unwrap()
            else {
                panic!("試験用AV割当てに失敗しました");
            };
            let data_id = descriptor.data_id;
            if deferred {
                let order = gate
                    .project_callback_order(filter_id, FilterCallbackEvent::Media(descriptor))
                    .unwrap()
                    .unwrap();
                assert!(matches!(
                    demux.defer_filter_callback_order(order).unwrap(),
                    FilterCallbackDeferOutcome::Deferred
                ));
            } else {
                let mut producer = gate.begin_producer().unwrap();
                producer
                    .enqueue_event(PipelineGeneratedEvent::AvMedia {
                        filter_id,
                        descriptor,
                    })
                    .unwrap();
                producer.commit().unwrap();
            }
            if missing_index == Some(index) {
                assert_eq!(
                    demux
                        .release_filter_av_handle_from_typed_request(
                            FilterAvHandleReleaseRequest::new(
                                filter_id,
                                AvHandleReleaseDescriptor::Empty,
                                data_id.0,
                            )
                        )
                        .unwrap(),
                    AvHandleReleaseOutcome::AllocationReleased { data_id }
                );
            }
        }
        delivered.data_id
    }

    #[test]
    fn release_only_retention_distinguishes_non_av_and_transferred_backing() {
        let (mut demux, order, _) = projected_media();
        let media_id = order.filter_id();
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                20,
                1,
                PipelineOpenKind::Section,
                None,
            ))
            .unwrap();
        assert!(matches!(
            demux.take_filter_av_backing_for_release_only(20).unwrap(),
            ReleaseOnlyFilterAvRetention::NotRetained
        ));
        // gateが失われてもまだ保持中のbackingは移管しない。
        let gate = demux.filter_producer_gates.remove(&media_id).unwrap();
        assert!(demux
            .take_filter_av_backing_for_release_only(media_id)
            .is_err());
        assert!(demux.filter_av_backings.contains_key(&media_id));
        demux.filter_producer_gates.insert(media_id, gate);
        let mut backing = demux
            .take_filter_av_backing_for_release_only(media_id)
            .unwrap()
            .expect_retained();
        // Demuxからの再取得は新しい解放権限を作らない。
        assert!(matches!(
            demux
                .take_filter_av_backing_for_release_only(media_id)
                .unwrap(),
            ReleaseOnlyFilterAvRetention::NotRetained
        ));
        backing.discard_owned_undelivered_media(&order).unwrap();
        assert!(backing.release_is_complete());
        drop(backing);
    }

    fn projected_media() -> (DemuxRuntime, FilterCallbackOrder, AvDataId) {
        let mut demux = DemuxRuntime::new(1, 1);
        let id = 19;
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                id,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                id,
                FilterPipelineConfig {
                    tpid: Some(401),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(id).unwrap();
        let AvPayloadDeliveryOutcome::Delivered(descriptor) =
            demux.allocate_filter_av_payload_for_test(id, 13).unwrap()
        else {
            panic!("AV backing allocation failed")
        };
        let data_id = descriptor.data_id;
        let order = demux
            .filter_producer_gates
            .get(&id)
            .unwrap()
            .project_callback_order(id, FilterCallbackEvent::Media(descriptor))
            .unwrap()
            .unwrap();
        (demux, order, data_id)
    }

    #[test]
    fn deferred_media_rejection_returns_original_order_for_reclaim() {
        for admitted in [false, true] {
            let (mut demux, order, _) = projected_media();
            let id = order.filter_id();
            let gate = demux.filter_producer_gates.get(&id).unwrap().clone();
            let mut orders = vec![order];
            for _ in 0..3 {
                let AvPayloadDeliveryOutcome::Delivered(descriptor) =
                    demux.allocate_filter_av_payload_for_test(id, 13).unwrap()
                else {
                    panic!("AV backing allocation failed")
                };
                orders.push(
                    gate.project_callback_order(id, FilterCallbackEvent::Media(descriptor))
                        .unwrap()
                        .unwrap(),
                );
            }
            let before = demux.av_flow_diagnostic_snapshot(id).unwrap();
            assert_eq!((before.active_event_local, before.active_bytes), (4, 52));
            for order in orders {
                let identity = (order.filter_id(), order.generation(), order.sequence());
                if admitted {
                    let permit = demux
                        .filter_callback_admission(&order)
                        .unwrap()
                        .unwrap()
                        .acquire()
                        .unwrap()
                        .unwrap();
                    let failure = demux.defer_filter_callback_order(order).unwrap_err();
                    assert_eq!(
                        failure.error().kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailure
                    );
                    let (error, returned) = failure.into_parts();
                    assert_eq!(error.id, Some(id));
                    assert_eq!(
                        (
                            returned.filter_id(),
                            returned.generation(),
                            returned.sequence()
                        ),
                        identity
                    );
                    drop(permit);
                    demux.discard_owned_undelivered_media(&returned).unwrap();
                } else {
                    assert!(matches!(
                        demux.defer_filter_callback_order(order).unwrap(),
                        FilterCallbackDeferOutcome::Deferred
                    ));
                    let mut report = demux.take_ready_filter_callback_report().unwrap();
                    assert!(report.generated_events().is_empty());
                    let returned = report.take_callback_orders();
                    assert_eq!(returned.len(), 1);
                    assert_eq!(
                        (
                            returned[0].filter_id(),
                            returned[0].generation(),
                            returned[0].sequence()
                        ),
                        identity
                    );
                    demux.discard_owned_undelivered_media(&returned[0]).unwrap();
                }
            }
            let after = demux.av_flow_diagnostic_snapshot(id).unwrap();
            assert_eq!(
                (
                    after.active_event_local,
                    after.active_bytes,
                    after.discarded_undelivered
                ),
                (0, 0, 4)
            );
        }
    }

    #[test]
    fn failed_actual_media_reclaim_does_not_consume_terminal_authority() {
        let (mut demux, order, _) = projected_media();
        let id = order.filter_id();
        let backing = demux.filter_av_backings.remove(&id).unwrap();
        assert_eq!(
            demux.discard_owned_undelivered_media(&order),
            Err(DemuxRuntimeError::av_backing_failure(id))
        );
        // 同じ票・同じbackingを戻した再試行だけで回収が成立する。
        demux.filter_av_backings.insert(id, backing);
        demux.discard_owned_undelivered_media(&order).unwrap();
        assert_eq!(
            demux.filter_av_active_allocation_count_for_test(id),
            Some(0)
        );
        demux.discard_owned_undelivered_media(&order).unwrap();
        assert_eq!(
            demux
                .av_flow_diagnostic_snapshot(id)
                .unwrap()
                .discarded_undelivered,
            1
        );
        assert!(
            demux.filter_callback_admission(&order).unwrap().is_none()
                || demux
                    .filter_callback_admission(&order)
                    .unwrap()
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .is_none()
        );
    }

    #[test]
    fn retired_media_backing_requires_issuing_gate_even_when_ids_match() {
        for delivered in [false, true] {
            let (mut a, a_order, a_id) = projected_media();
            let (mut b, b_order, b_id) = projected_media();
            let id = a_order.filter_id();
            assert_eq!(id, b_order.filter_id());
            assert_eq!(a_id, b_id);
            if delivered {
                let mut permit = a
                    .filter_callback_admission(&a_order)
                    .unwrap()
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(a
                    .begin_callback_delivery_call(id, &mut permit, &[&a_order])
                    .unwrap());
                a.commit_callback_delivery(id, permit).unwrap();
            }
            // live側にもforeign orderを渡し、数値上同じ割当てを消費しない。
            b.discard_owned_undelivered_media(&a_order).unwrap();
            assert_eq!(b.filter_av_active_allocation_count_for_test(id), Some(1));
            let mut a_backing = a
                .take_filter_av_backing_for_release_only(id)
                .unwrap()
                .expect_retained();
            let b_backing = b
                .take_filter_av_backing_for_release_only(id)
                .unwrap()
                .expect_retained();
            // 別gateへ復元することも出来ない。元のbackingを返す。
            let mut b_backing = *a
                .restore_filter_av_backing_after_failed_remove(b_backing)
                .unwrap_err();
            b_backing.discard_owned_undelivered_media(&a_order).unwrap();
            a_backing.discard_owned_undelivered_media(&b_order).unwrap();
            assert_eq!(a_backing.active_allocation_count(), 1);
            assert_eq!(b_backing.active_allocation_count(), 1);
            a.remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(id))
                .unwrap();
            b.remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(id))
                .unwrap();
            a_backing.discard_owned_undelivered_media(&a_order).unwrap();
            b_backing.discard_owned_undelivered_media(&b_order).unwrap();
            assert_eq!(a_backing.active_allocation_count(), usize::from(delivered));
            assert_eq!(b_backing.active_allocation_count(), 0);
            // 同じ票からの再回収は冪等で、配送済みの割当てにはクライアントの解放が必要。
            a_backing.discard_owned_undelivered_media(&a_order).unwrap();
            b_backing.discard_owned_undelivered_media(&b_order).unwrap();
            if delivered {
                assert_eq!(
                    a_backing.apply_release_after_close(AvHandleReleaseDescriptor::Empty, a_id),
                    AvHandleReleaseOutcome::AllocationReleased { data_id: a_id }
                );
            }
            assert!(a_backing.release_is_complete());
            assert!(b_backing.release_is_complete());
        }
    }

    #[test]
    fn extracted_av_batch_recovers_all_remaining_ids_after_one_discard_failure() {
        #[derive(Clone, Copy, Debug)]
        enum Cleanup {
            Flush,
            PidChange,
            Quarantine,
            Close,
            StreamBoundary,
        }
        for cleanup in [
            Cleanup::Flush,
            Cleanup::PidChange,
            Cleanup::Quarantine,
            Cleanup::Close,
            Cleanup::StreamBoundary,
        ] {
            for deferred in [false, true] {
                for missing in [None, Some(0), Some(1), Some(2), Some(3)] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let delivered = queue_av_cleanup_batch(&mut demux, 19, deferred, missing);
                    let peer = queue_av_cleanup_batch(&mut demux, 20, deferred, None);
                    let error = DemuxRuntimeError::av_backing_failure(19);
                    let expected = if missing.is_some() {
                        Err(error.clone())
                    } else {
                        Ok(())
                    };
                    match cleanup {
                        Cleanup::Flush => assert_eq!(
                            demux
                                .execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(
                                    19
                                ))
                                .1,
                            expected
                        ),
                        Cleanup::PidChange => {
                            demux.stop_filter_runtime(19).unwrap();
                            assert_eq!(
                                demux.configure_filter_runtime(
                                    19,
                                    FilterPipelineConfig {
                                        tpid: Some(402),
                                        raw: false,
                                        record_index: None
                                    },
                                ),
                                expected
                            );
                        }
                        Cleanup::Quarantine => {
                            assert_eq!(
                                demux.quarantine_runtime_from_typed_request(
                                    DemuxRuntimeQuarantineRequest::new(),
                                ),
                                expected
                            );
                            assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                        }
                        Cleanup::Close => {
                            let result = demux.take_filter_av_backing_for_release_only(19);
                            if missing.is_some() {
                                assert_eq!(result.unwrap_err(), error);
                            } else {
                                let backing = result.unwrap().expect_retained();
                                assert_eq!(backing.active_allocation_count(), 1);
                                assert_eq!(backing.diagnostic_snapshot().active_bytes, 13);
                                demux
                                    .restore_filter_av_backing_after_failed_remove(backing)
                                    .unwrap();
                            }
                        }
                        Cleanup::StreamBoundary => {
                            assert_eq!(
                                demux
                                    .apply_stream_boundary_from_typed_request(
                                        DemuxStreamBoundaryRequest::new(
                                            PipelineBoundaryReason::TuneStart
                                        )
                                    )
                                    .map(|_| ())
                                    .map_err(|failure| failure.error()),
                                expected
                            );
                            if missing.is_some() {
                                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                            }
                        }
                    }
                    assert_eq!(
                        demux.filter_av_active_allocation_count_for_test(19),
                        Some(1),
                        "{cleanup:?}, deferred={deferred}, missing={missing:?}"
                    );
                    assert_eq!(
                        demux.av_flow_diagnostic_snapshot(19).unwrap().active_bytes,
                        13
                    );
                    assert_eq!(
                        demux.filter_av_active_allocation_count_for_test(20),
                        Some(
                            if matches!(cleanup, Cleanup::StreamBoundary | Cleanup::Quarantine) {
                                1
                            } else {
                                5
                            }
                        )
                    );
                    for (id, data_id) in [(19, delivered), (20, peer)] {
                        assert_eq!(
                            demux
                                .release_filter_av_handle_from_typed_request(
                                    FilterAvHandleReleaseRequest::new(
                                        id,
                                        AvHandleReleaseDescriptor::Empty,
                                        data_id.0
                                    )
                                )
                                .unwrap(),
                            AvHandleReleaseOutcome::AllocationReleased { data_id }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn failed_av_discard_still_allows_release_only_and_filter_remove() {
        #[derive(Clone, Copy, Debug)]
        enum Cleanup {
            Flush,
            PidChange,
            SourceChange,
            Quarantine,
            StreamBoundary,
            Close,
        }
        for cleanup in [
            Cleanup::Flush,
            Cleanup::PidChange,
            Cleanup::SourceChange,
            Cleanup::Quarantine,
            Cleanup::StreamBoundary,
            Cleanup::Close,
        ] {
            for delivered_count in [0, 1] {
                for missing in [None, Some(0), Some(1), Some(2), Some(3)] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let delivered = queue_av_cleanup_batch(&mut demux, 19, true, missing);
                    if delivered_count == 0 {
                        assert_eq!(
                            demux
                                .release_filter_av_handle_from_typed_request(
                                    FilterAvHandleReleaseRequest::new(
                                        19,
                                        AvHandleReleaseDescriptor::Empty,
                                        delivered.0,
                                    )
                                )
                                .unwrap(),
                            AvHandleReleaseOutcome::AllocationReleased { data_id: delivered }
                        );
                    }
                    let context =
                        format!("{cleanup:?}, delivered={delivered_count}, missing={missing:?}");
                    let expected = if missing.is_some() {
                        Err(DemuxRuntimeError::av_backing_failure(19))
                    } else {
                        Ok(())
                    };
                    let mut closed_backing = None;
                    match cleanup {
                        Cleanup::Flush => {
                            let (report, result) = demux.execute_filter_queue_cleanup(
                                FilterRuntimeOperationRequest::new(19),
                            );
                            assert_eq!(result, expected, "{context}");
                            if missing.is_some() {
                                assert_eq!(
                                    report.outcome(),
                                    Some(FilterRuntimeOperationOutcome::Isolated {
                                        failed_step:
                                            FilterRuntimeOperationStep::PendingEventDiscard,
                                        cleanup_error: None,
                                    })
                                );
                            }
                        }
                        Cleanup::PidChange => {
                            demux.stop_filter_runtime(19).unwrap();
                            assert_eq!(
                                demux.configure_filter_runtime(
                                    19,
                                    FilterPipelineConfig {
                                        tpid: Some(402),
                                        raw: false,
                                        record_index: None
                                    },
                                ),
                                expected,
                                "{context}"
                            );
                        }
                        Cleanup::SourceChange => {
                            demux
                                .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                                    20,
                                    1,
                                    &OpenFilterRequest {
                                        open_type: FilterOpenType::TsRaw,
                                        buffer_size: 4096,
                                        callback_present: true,
                                    },
                                    None,
                                ))
                                .unwrap();
                            demux
                                .configure_filter_runtime(
                                    20,
                                    FilterPipelineConfig {
                                        tpid: Some(401),
                                        raw: false,
                                        record_index: None,
                                    },
                                )
                                .unwrap();
                            demux.start_filter_runtime(20).unwrap();
                            demux.stop_filter_runtime(19).unwrap();
                            let (report, result) = demux
                                .set_filter_source_non_null_from_typed_request(
                                    FilterSourceConnectRequest::new(19, 20),
                                );
                            assert_eq!(result.map(|_| ()), expected, "{context}");
                            if missing.is_some() {
                                assert_eq!(
                                    report.outcome(),
                                    crate::SourceBoundaryOutcome::Isolated {
                                        step: crate::SourceBoundaryStep::StreamBoundary,
                                        primary_error: DemuxRuntimeErrorKind::AvBackingFailure,
                                    },
                                    "{context}"
                                );
                                assert_eq!(
                                    demux.filter_snapshot(19).unwrap().source,
                                    FilterSource::DemuxInput
                                );
                            }
                        }
                        Cleanup::Quarantine => assert_eq!(
                            demux.quarantine_runtime_from_typed_request(
                                DemuxRuntimeQuarantineRequest::new(),
                            ),
                            expected,
                            "{context}"
                        ),
                        Cleanup::StreamBoundary => assert_eq!(
                            demux
                                .apply_stream_boundary_from_typed_request(
                                    DemuxStreamBoundaryRequest::new(
                                        PipelineBoundaryReason::TuneStart,
                                    )
                                )
                                .map(|_| ())
                                .map_err(|failure| failure.error()),
                            expected,
                            "{context}",
                        ),
                        Cleanup::Close => match demux.take_filter_av_backing_for_release_only(19) {
                            Ok(backing) => {
                                assert!(expected.is_ok(), "{context}");
                                closed_backing = Some(backing.expect_retained());
                            }
                            Err(error) => assert_eq!(Err(error), expected, "{context}"),
                        },
                    }
                    if missing.is_some()
                        && matches!(
                            cleanup,
                            Cleanup::Flush | Cleanup::PidChange | Cleanup::SourceChange
                        )
                    {
                        assert_eq!(
                            demux.filter_snapshot(19).unwrap().state,
                            FilterRuntimeState::Failed,
                            "{context}"
                        );
                    }
                    let mut backing = match closed_backing {
                        Some(backing) => backing,
                        None => demux
                            .take_filter_av_backing_for_release_only(19)
                            .unwrap_or_else(|error| {
                                panic!("{context}: release-only failed: {error:?}")
                            })
                            .expect_retained(),
                    };
                    assert_eq!(
                        backing.active_allocation_count(),
                        delivered_count,
                        "{context}"
                    );
                    demux
                        .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(19))
                        .unwrap_or_else(|error| panic!("{context}: remove failed: {error:?}"));
                    assert!(!demux.filters.contains_key(&19), "{context}");
                    if delivered_count != 0 {
                        assert_eq!(
                            backing.apply_release_after_close(
                                AvHandleReleaseDescriptor::Empty,
                                delivered
                            ),
                            AvHandleReleaseOutcome::AllocationReleased { data_id: delivered },
                            "{context}"
                        );
                    }
                    assert!(backing.release_is_complete(), "{context}");
                }
            }
        }
    }

    #[test]
    fn stream_boundary_reports_av_recovery_during_commit_and_quarantine() {
        #[derive(Clone, Copy, Debug)]
        enum Fault {
            None,
            Drain,
            #[cfg(not(target_os = "android"))]
            FmqClear,
        }
        for fault_id in [18, 20] {
            for deferred in [false, true] {
                for missing in [None, Some(0), Some(1), Some(2), Some(3)] {
                    for fault in [
                        Fault::None,
                        Fault::Drain,
                        #[cfg(not(target_os = "android"))]
                        Fault::FmqClear,
                    ] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        queue_av_cleanup_batch(&mut demux, 19, deferred, missing);
                        demux
                            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                                fault_id,
                                1,
                                &OpenFilterRequest {
                                    open_type: FilterOpenType::TsSection,
                                    buffer_size: 4096,
                                    callback_present: true,
                                },
                                None,
                            ))
                            .unwrap();
                        let prepared = demux
                            .prepare_stream_boundary(PipelineBoundaryReason::TuneStart)
                            .unwrap();
                        match fault {
                            Fault::None => {}
                            Fault::Drain => assert!(demux
                                .filter_producer_gates
                                .get(&fault_id)
                                .unwrap()
                                .close()
                                .unwrap()
                                .is_empty()),
                            #[cfg(not(target_os = "android"))]
                            Fault::FmqClear => demux
                                .filter_queue_runtimes
                                .get(&fault_id)
                                .unwrap()
                                .poison_fmq_bytes_for_test(),
                        }
                        let result = demux.commit_stream_boundary(prepared);
                        if matches!(fault, Fault::None) {
                            if missing.is_some() {
                                assert_eq!(
                                    result.unwrap_err(),
                                    DemuxRuntimeError::av_backing_failure(19)
                                );
                                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                            } else {
                                assert!(result.is_ok());
                                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                            }
                        } else {
                            let error = result.unwrap_err();
                            assert_eq!(
                                error.primary_error(),
                                DemuxRuntimeError::queue_runtime_failure(fault_id)
                            );
                            assert_eq!(
                                error.isolation_error(),
                                missing
                                    .map(|_| DemuxRuntimeError::av_backing_failure(19))
                                    .as_ref()
                            );
                            assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                        }
                        assert_eq!(
                            demux.filter_av_active_allocation_count_for_test(19),
                            Some(1)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stream_boundary_keeps_first_committed_recovery_failure_before_quarantine() {
        for deferred in [false, true] {
            for later_missing in [None, Some(3)] {
                let mut demux = DemuxRuntime::new(1, 1);
                queue_av_cleanup_batch(&mut demux, 17, deferred, Some(2));
                demux
                    .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                        18,
                        1,
                        &OpenFilterRequest {
                            open_type: FilterOpenType::TsSection,
                            buffer_size: 4096,
                            callback_present: true,
                        },
                        None,
                    ))
                    .unwrap();
                queue_av_cleanup_batch(&mut demux, 19, deferred, later_missing);
                let prepared = demux
                    .prepare_stream_boundary(PipelineBoundaryReason::TuneStart)
                    .unwrap();
                assert!(demux
                    .filter_producer_gates
                    .get(&18)
                    .unwrap()
                    .close()
                    .unwrap()
                    .is_empty());
                let error = demux.commit_stream_boundary(prepared).unwrap_err();
                assert_eq!(
                    error.primary_error(),
                    DemuxRuntimeError::queue_runtime_failure(18)
                );
                assert_eq!(
                    error.isolation_error(),
                    Some(&DemuxRuntimeError::av_backing_failure(17))
                );
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                for id in [17, 19] {
                    assert_eq!(
                        demux.filter_av_active_allocation_count_for_test(id),
                        Some(1)
                    );
                }
            }
        }
    }

    #[test]
    fn quarantine_keeps_first_actual_av_or_dvr_cleanup_failure() {
        for deferred in [false, true] {
            for first_missing in [false, true] {
                for later_missing in [false, true] {
                    for dvr_poisoned in [false, true] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        for (id, missing) in [(19, first_missing), (20, later_missing)] {
                            queue_av_cleanup_batch(&mut demux, id, deferred, missing.then_some(2));
                        }
                        demux
                            .register_dvr(DemuxRuntime::open_dvr_runtime(
                                75,
                                1,
                                DvrKind::Record,
                                188,
                                true,
                            ))
                            .unwrap();
                        if dvr_poisoned {
                            demux
                                .dvr_queue_runtimes
                                .get(&75)
                                .unwrap()
                                .poison_dvr_epoch_for_test();
                        }
                        let result = demux.quarantine_runtime_from_typed_request(
                            DemuxRuntimeQuarantineRequest::new(),
                        );
                        if first_missing || later_missing {
                            assert_eq!(
                                result.unwrap_err(),
                                DemuxRuntimeError::av_backing_failure(if first_missing {
                                    19
                                } else {
                                    20
                                })
                            );
                        } else if dvr_poisoned {
                            let error = result.unwrap_err();
                            assert_eq!(error.id, Some(75));
                            assert!(matches!(
                                error.kind,
                                DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
                                    QueueRuntimeError {
                                        kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                                        ..
                                    }
                                )
                            ));
                            assert!(error.isolation_error().is_none());
                        } else {
                            result.unwrap();
                        }
                        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                        for id in [19, 20] {
                            assert_eq!(
                                demux.filter_av_active_allocation_count_for_test(id),
                                Some(1)
                            );
                            assert!(demux
                                .filter_producer_gates
                                .get(&id)
                                .unwrap()
                                .is_closed_and_drained()
                                .unwrap());
                        }
                        assert_eq!(
                            demux.dvr_snapshot(75).unwrap().state,
                            super::super::dvr::DvrRuntimeState::Failed
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn generation_exhaustion_preserves_actual_quarantine_recovery_failure() {
        for stream in [false, true] {
            for deferred in [false, true] {
                for missing in [None, Some(2)] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    queue_av_cleanup_batch(&mut demux, 19, deferred, missing);
                    let (error, primary_id) = if stream {
                        demux.stream_boundary.restore(u64::MAX);
                        (
                            demux
                                .apply_stream_boundary_from_typed_request(
                                    DemuxStreamBoundaryRequest::new(
                                        PipelineBoundaryReason::TuneStart,
                                    ),
                                )
                                .unwrap_err()
                                .error(),
                            1,
                        )
                    } else {
                        demux
                            .register_dvr(DemuxRuntime::open_dvr_runtime(
                                75,
                                1,
                                DvrKind::Record,
                                188,
                                true,
                            ))
                            .unwrap();
                        demux.dvr_mut(75).unwrap().set_generation(u64::MAX);
                        (demux.configure_dvr_runtime(75).unwrap_err(), 75)
                    };
                    assert_eq!(
                        error.primary_error(),
                        DemuxRuntimeError::generation_exhausted(Some(primary_id))
                    );
                    assert_eq!(
                        error.isolation_error(),
                        missing
                            .map(|_| DemuxRuntimeError::av_backing_failure(19))
                            .as_ref()
                    );
                    assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                    assert_eq!(
                        demux.filter_av_active_allocation_count_for_test(19),
                        Some(1)
                    );
                }
            }
        }
    }

    #[test]
    fn overflow_discards_rejected_pending_and_subsequent_av_allocations() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                19,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                19,
                FilterPipelineConfig {
                    tpid: Some(401),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(19).unwrap();
        demux
            .filter_producer_gates
            .insert(19, FilterProducerDrainGate::new(1).unwrap());
        let mut events = Vec::new();
        for _ in 0..3 {
            let AvPayloadDeliveryOutcome::Delivered(descriptor) =
                demux.allocate_filter_av_payload_for_test(19, 188).unwrap()
            else {
                panic!("試験用AV割当てに失敗しました");
            };
            events.push(PipelineGeneratedEvent::AvMedia {
                filter_id: 19,
                descriptor,
            });
        }
        let diagnostics = demux.commit_generated_filter_events(
            &[],
            &mut events,
            crate::packet_pipeline::PacketPid::from_config_pid(
                ConfigInputPid::validate_tpid(401).unwrap(),
            ),
            TsInputOrigin::Frontend {
                frontend_generation: 1,
            },
        );
        assert!(!diagnostics.is_empty());
        assert!(events.is_empty());
        assert_eq!(
            demux.filter_av_active_allocation_count_for_test(19),
            Some(0)
        );
    }
}

#[cfg(test)]
mod dvr_rollback_status_tests {
    use super::*;

    fn open_dvr(demux: &mut DemuxRuntime, id: i32, kind: DvrKind) {
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(id, 1, kind, 188, true))
            .unwrap();
        demux.configure_dvr_runtime(id).unwrap();
        demux
            .dvr_mut(id)
            .unwrap()
            .configure_settings(0b1111, 47, 141, DvrDataFormat::Ts, 188);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn dvr_clear_failure_reports_actual_rollback_and_preserves_queue_until_retry() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            let mut demux = DemuxRuntime::new(1, 1);
            open_dvr(&mut demux, 36, kind);
            let queue = demux.dvr_queue_runtimes.get(&36).unwrap();
            let before = queue.rollback_dvr_position().unwrap();
            let payload = [0x11, 0x22, 0x33];
            assert_eq!(queue.write_checked(&payload), Ok(payload.len()));
            demux.fail_next_dvr_clear_for_test(36);
            let failure = demux
                .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(36))
                .err()
                .unwrap();
            assert_eq!(
                failure.outcome(),
                DvrQueueCleanupOutcome::Failed {
                    failed_step: DvrQueueCleanupStep::QueueClear
                }
            );
            assert_eq!(failure.rollback_result(), Some(Ok(())));
            let error = failure.error();
            assert_eq!(error.id, Some(36));
            assert!(error.isolation_error().is_none());
            assert_eq!(demux.state(), DemuxRuntimeState::Open);
            assert_eq!(
                demux.dvr_snapshot(36).unwrap().state,
                super::super::dvr::DvrRuntimeState::Configured
            );
            let queue = demux.dvr_queue_runtimes.get(&36).unwrap();
            assert!(before.same_lifetime_epoch(&queue.rollback_dvr_position().unwrap()));
            assert_eq!(queue.available_to_read(), Ok(payload.len()));
            assert!(queue.begin_dvr_read(1).unwrap().commit().is_ok());
            demux.flush_dvr_runtime(36).unwrap();
            let queue = demux.dvr_queue_runtimes.get(&36).unwrap();
            let after = queue.rollback_dvr_position().unwrap();
            assert!(!before.same_queue_epoch(&after));
            assert!(after.is_open());
            assert_eq!(queue.available_to_read(), Ok(0));
        }
    }

    #[test]
    fn dvr_missing_queue_at_prepare_does_not_claim_isolation_or_rollback() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            let mut demux = DemuxRuntime::new(1, 1);
            open_dvr(&mut demux, 36, kind);
            demux.dvr_queue_runtimes.remove(&36).unwrap();
            let before = demux.dvr_snapshot(36).unwrap();
            let failure = demux
                .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(36))
                .err()
                .unwrap();
            assert_eq!(
                failure.outcome(),
                DvrQueueCleanupOutcome::Failed {
                    failed_step: DvrQueueCleanupStep::Prepare,
                }
            );
            assert_eq!(failure.rollback_result(), None);
            let error = failure.error();
            assert_eq!(error.kind, DemuxRuntimeErrorKind::QueueMissing);
            assert_eq!(error.id, Some(36));
            assert!(error.isolation_error().is_none());
            assert_eq!(demux.dvr_snapshot(36).unwrap(), before);
            assert_eq!(demux.state(), DemuxRuntimeState::Open);
        }
    }

    #[test]
    fn dvr_epoch_commit_failure_retains_actual_rollback_and_isolation_failure() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            let mut demux = DemuxRuntime::new(1, 1);
            open_dvr(&mut demux, 36, kind);
            let plan = demux
                .prepare_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(36))
                .unwrap();
            demux.poison_dvr_epoch_for_test(36);
            let failure = match demux.commit_dvr_queue_boundary_for_queue_cleanup(plan) {
                Err(error) => error,
                Ok(_) => panic!("汚染したepochの確定は禁止"),
            };
            assert_eq!(
                failure.outcome(),
                DvrQueueCleanupOutcome::Isolated {
                    failed_step: DvrQueueCleanupStep::QueueEpochCommit
                }
            );
            let error_kind = failure.rollback_result().unwrap().unwrap_err();
            let error = failure.error();
            assert_eq!(error.id, Some(36));
            let DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback { primary, rollback } =
                error.kind
            else {
                panic!("実取消し失敗と主因が保持されること");
            };
            assert!(matches!(
                primary.kind,
                QueueRuntimeErrorKind::EpochLockPoisoned(_)
            ));
            assert_eq!(
                error_kind,
                DemuxRuntimeError::queue_runtime_error(36, rollback).kind
            );
            assert!(matches!(
                rollback.kind,
                QueueRuntimeErrorKind::EpochLockPoisoned(_)
            ));
            assert!(error.isolation_error().is_some());
            assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
            assert_eq!(
                demux.dvr_snapshot(36).unwrap().state,
                super::super::dvr::DvrRuntimeState::Failed
            );
            let retry = demux
                .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(36))
                .err()
                .unwrap();
            assert_eq!(
                retry.outcome(),
                DvrQueueCleanupOutcome::Failed {
                    failed_step: DvrQueueCleanupStep::Prepare
                }
            );
            assert_eq!(retry.rollback_result(), None);
        }
    }

    #[test]
    fn dvr_cleanup_failure_retains_actual_local_quarantine_close_failure() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for exhausted in [false, true] {
                if exhausted && kind == DvrKind::Record {
                    continue;
                }
                for poison in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    open_dvr(&mut demux, 36, kind);
                    if exhausted {
                        demux.dvr_mut(36).unwrap().set_generation(u64::MAX);
                    }
                    if poison {
                        demux
                            .dvr_queue_runtimes
                            .get(&36)
                            .unwrap()
                            .poison_dvr_epoch_for_test();
                    }
                    let result =
                        demux.prepare_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(36));
                    if !exhausted && !poison {
                        drop(result.unwrap());
                        continue;
                    }
                    let error = match result {
                        Err(error) => error,
                        Ok(_) => panic!("実失敗を保持すること"),
                    };
                    assert_eq!(
                        error.outcome(),
                        DvrQueueCleanupOutcome::Isolated {
                            failed_step: DvrQueueCleanupStep::Prepare
                        }
                    );
                    assert_eq!(error.rollback_result(), None);
                    let error = error.error();
                    assert_eq!(error.id, Some(36));
                    if exhausted {
                        assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
                    } else {
                        assert!(matches!(
                            error.kind,
                            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
                                QueueRuntimeError {
                                    kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                                    ..
                                }
                            )
                        ));
                    }
                    if poison {
                        let cleanup = error.isolation_error().unwrap();
                        assert_eq!(cleanup.id, Some(36));
                        assert!(matches!(
                            cleanup.kind,
                            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
                                QueueRuntimeError {
                                    kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                                    ..
                                }
                            )
                        ));
                        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                    } else {
                        assert!(error.isolation_error().is_none());
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                    }
                    assert_eq!(
                        demux.dvr_snapshot(36).unwrap().state,
                        super::super::dvr::DvrRuntimeState::Failed
                    );
                }
            }
        }
    }

    #[test]
    fn dvr_rollback_status_checks_epoch_before_consuming_notification() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for scenario in 0..3 {
                let mut demux = DemuxRuntime::new(1, 1);
                open_dvr(&mut demux, 36, kind);
                if scenario != 2 {
                    open_dvr(&mut demux, 37, kind);
                }
                let _token = (scenario != 0).then(|| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap()
                });
                if scenario == 2 {
                    open_dvr(&mut demux, 37, kind);
                }
                if kind == DvrKind::Record {
                    demux.dvr_mut(37).unwrap().mark_pending_data_ready();
                }
                let before = demux.dvr_snapshot(37).unwrap();
                demux
                    .dvr_queue_runtimes
                    .get(&37)
                    .unwrap()
                    .poison_dvr_epoch_for_test();
                let status = demux.dvr_status_event(37);
                if scenario == 1 {
                    let err = status.unwrap_err();
                    assert_eq!(err.id, Some(37));
                    assert!(matches!(
                        err.kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(QueueRuntimeError {
                            kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                            ..
                        })
                    ));
                    assert_eq!(demux.dvr_snapshot(37).unwrap(), before);
                } else {
                    // 復元票なし、または別DVRの票だけなら従来のstatus受付と同じ。
                    assert_eq!(
                        status.unwrap(),
                        Some(if kind == DvrKind::Record {
                            DvrStatusEvent::RecordDataReady
                        } else {
                            DvrStatusEvent::PlaybackSpaceAlmostEmpty
                        })
                    );
                }
            }
        }
    }

    #[test]
    fn dvr_rollback_status_preserves_first_incompatible_dvr() {
        let mut demux = DemuxRuntime::new(1, 1);
        for id in [36, 37] {
            open_dvr(&mut demux, id, DvrKind::Playback);
        }
        let token = demux
            .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
            .unwrap();
        for id in [37, 36] {
            demux
                .dvr_mut(id)
                .unwrap()
                .configure_settings(0, 47, 141, DvrDataFormat::Ts, 188);
            assert_eq!(demux.dvr_status_event(id).unwrap(), None);
        }
        let newer = demux
            .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
            .unwrap();
        let err = demux
            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
            .unwrap_err();
        let err = err.error();
        assert_eq!(err.kind, DemuxRuntimeErrorKind::InvalidState);
        assert_eq!(err.id, Some(37));
        // 別の復元票は古い票の不適合によって失われない。
        demux
            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(newer))
            .unwrap();
    }
}
