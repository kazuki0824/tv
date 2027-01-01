use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::descrambler_key_table::DescramblerKeyLookupError;
#[cfg(test)]
use crate::descrambler_key_table::DescramblerKeySlotId;
use crate::error_mapping::object_table_error_to_hal;
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, fail_after_cleanup, FirstErrorCollector, FrontendBackendKind,
    FrontendDevicePath, FrontendSystem, FrontendTuneRequest, HalError, HalInternalKind,
    HalInvalidArgumentKind, HalInvalidStateKind, LnbPhysicalRailKey, TS_PACKET_SIZE,
};
use maleicacid_tuner_hal2_demux::config::{
    AvStreamKind, AvStreamTypeConfig, FilterConfig, FilterDelayHint, FilterOpenType,
};
use maleicacid_tuner_hal2_demux::OpenFilterRequest;
use maleicacid_tuner_hal2_demux::{
    DemuxRuntimeError, DemuxRuntimeErrorKind, DemuxRuntimeState,
    DvrKind, DvrRuntimeState, FilterCallbackOrderPlan, PipelineBoundaryReason, PipelineDiagnostic,
    PipelineReport, PipelineResetReport, ReleaseOnlyFilterAvBacking, StreamBoundaryReport,
    TsInputOrigin, TsPacketValidationError, ValidatedTsPacket,
};
#[cfg(test)]
use maleicacid_tuner_hal2_descrambler::DescramblerKeyToken;
use maleicacid_tuner_hal2_descrambler::{
    DescrambleFailure, DescramblerKeyTokenError, DescramblerPid, DescramblerPidClaim,
    DescramblerPidClaimError,
};
use maleicacid_tuner_hal2_device::dvb::dvr_path_for_frontend_path;
#[cfg(test)]
use maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome;
use maleicacid_tuner_hal2_device::{
    FrontendLivePacketSink, FrontendLivePumpOwner, FrontendLivePumpProgress,
    FrontendLivePumpReport, FrontendLiveReaderDescriptor, FrontendSignalState,
    FrontendWorkerCancelReason, FrontendWorkerContext, FrontendWorkerKind, FrontendWorkerRegistry,
    FrontendWorkerStartError,
};
use maleicacid_tuner_hal2_domain_request::{
    AidlApi, AidlObjectGeneration, AidlObjectId, AidlObjectKind, CommandPlan, DvrConfigureKind,
    DvrConfigureRequest, DvrOpenKind, FilterAvStreamKind, FilterAvStreamTypeRequest,
    FilterDelayHintKind, FilterDelayHintRequest, OpenDvrRequest, RuntimeExecutableRequest,
    RuntimeTransactionName,
};

use crate::callback_registry::{CallbackRegistryUpdate, RuntimeCallbackRegistry};
use crate::capability_snapshot::{CapabilitySnapshot, CapacityLedger};
use crate::command_dispatch::{
    RuntimeCommandDispatchError, RuntimeCommandDispatchPlan, RuntimeCommandDispatcher,
};
use crate::descrambler_session::{
    DescramblerCleanupTxnError, DescramblerClearKeyOutcome, DescramblerClearKeyTxnError,
    DescramblerReplaceKeyOutcome, DescramblerReplaceKeyTxnError, DescramblerSessionFailureKind,
};
use crate::diagnostics::{
    BoundedDiagnosticStore, CallbackArtifactRuntimeSplitDiagnosticRecord,
    CallbackArtifactRuntimeSplitDiagnosticSnapshot, CallbackArtifactRuntimeSplitOutcome,
    CallbackArtifactRuntimeSplitPhase, CapabilitySuppressionReason,
    ChildOpenRollbackDiagnosticRecord, ChildOpenRollbackDiagnosticSnapshot,
    DemuxTransactionDiagnosticId, DemuxTransactionDiagnosticRecord,
    DemuxTransactionDiagnosticSnapshot, DescramblerDiagnosticKind, DescramblerDiagnosticPhase,
    DescramblerDiagnosticRecord, DescramblerDiagnosticSnapshot,
    DvrPostCommitNotificationDiagnosticRecord, DvrPostCommitNotificationDiagnosticSnapshot,
    DvrPostCommitNotificationFailureKind, DvrPostCommitNotificationPhase,
    DvrStatusNotifierCleanupDiagnosticSnapshot, FilterCallbackDeliveryDiagnosticPhase,
    FilterCallbackDeliveryDiagnosticRecord, FilterCallbackDeliveryDiagnosticSnapshot,
    FrontendCallbackDeliveryDiagnosticPhase, FrontendCallbackDeliveryDiagnosticRecord,
    FrontendCallbackDeliveryDiagnosticSnapshot, LnbBackendFailureDiagnosticRecord,
    QueueDescriptorQueryDiagnosticRecord, QueueDescriptorQueryDiagnosticSnapshot,
    SharedCallbackArtifactRuntimeSplitDiagnostics, SharedDvrPostCommitNotificationDiagnostics,
    SharedDvrStatusNotifierCleanupDiagnostics, StartupDiagnosticRecord, StartupDiagnosticSnapshot,
};
use crate::dispatch::{
    dispatch_target_for, missing_adapter_transactions, ServiceRuntimeDispatchTarget,
};
use crate::frontend_worker_txn::{
    record_frontend_join_observer_failure, FrontendWorkerCleanupDiagnosticSnapshot,
    SharedFrontendWorkerCleanupDiagnostics,
};
use crate::object_close_txn::{
    ObjectArtifactCleanupCommand, ObjectCleanupDiagnosticRecord, ObjectCleanupDiagnosticSnapshot,
    SharedObjectCleanupDiagnostics,
};
use crate::object_lifecycle::aidl_object_live;
use crate::object_method_use_case::ObjectMethodExecutionToken;
use crate::object_table::{
    RuntimeObjectEntry, RuntimeObjectLifecycle, RuntimeObjectTable, RuntimeObjectTableError,
    RuntimeOwnerRelation,
};
use crate::registry::{
    CallbackSnapshotOrigin, DemuxRuntimeId, DescramblerRuntimeId, DvrRuntimeId, FilterRuntimeId,
    FrontendRegistryEntry, FrontendRuntimeId, LnbRegistryProfile, LnbRuntimeId,
    RegistryCommitError, RuntimeRegistry, RuntimeRegistryKind, SatellitePowerTopology,
};
use crate::ServiceState;
use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

// operation実装はboot child moduleに置き、field visibilityを広げず
// TunerServiceRuntimeのprivate stateを使用できるようにする。
mod query_api;
pub use query_api::DvrStatusPollSnapshot;
pub(crate) use query_api::{
    map_queue_descriptor_query_error, BoundDemuxGeneration, QueueDescriptorExportPlan,
    RuntimeObjectPublicEntry, RuntimeQuery,
};
mod child_open_context;
pub(crate) use child_open_context::{
    attach_diagnostic_detail_to_public_error, format_dvr_queue_cleanup_report,
    format_filter_runtime_operation_report,
};
mod demux_filter_dvr_ops;
pub use demux_filter_dvr_ops::ChildOpenTxn;
mod descrambler_txn;
mod frontend_txn;
pub(crate) mod lnb_txn;
mod packet_ops;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterChildRuntimeOpen {
    pub runtime_entry: RuntimeObjectEntry,
    pub filter_id: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrChildRuntimeOpen {
    pub runtime_entry: RuntimeObjectEntry,
    pub dvr_id: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrontendProbeOutcome {
    DeviceProbeFailed {
        backend: FrontendBackendKind,
        path: PathBuf,
        error: HalError,
    },
    Available {
        id: FrontendRuntimeId,
        backend: FrontendBackendKind,
        system: FrontendSystem,
        path: PathBuf,
        lnb_profile: Option<LnbRegistryProfile>,
        lnb_physical_key: Option<LnbPhysicalRailKey>,
        satellite_power_topology: SatellitePowerTopology,
        capability: crate::registry::FrontendCapabilitySnapshot,
    },
    DeviceMissing {
        backend: FrontendBackendKind,
        path: PathBuf,
    },
    DeviceOpenFailed {
        backend: FrontendBackendKind,
        path: PathBuf,
        error: HalError,
    },
    CapabilitySuppressed {
        backend: FrontendBackendKind,
        path: PathBuf,
        reason: CapabilitySuppressionReason,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceBootOutcome {
    Ready,
    Degraded,
}

fn live_reader_descriptor_for_frontend_entry(
    entry: &FrontendRegistryEntry,
) -> Result<FrontendLiveReaderDescriptor, HalError> {
    match entry.backend {
        FrontendBackendKind::Px4CharDevice => {
            Ok(FrontendLiveReaderDescriptor::px4_from_control_fd(
                entry.id.0,
                FrontendDevicePath::new(entry.device_path.clone()),
            ))
        }
        FrontendBackendKind::LinuxDvb => {
            let dvr_path = dvr_path_for_frontend_path(&entry.device_path).ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    format!(
                        "DVB frontend path has no valid frontend index: {}",
                        entry.device_path.display()
                    ),
                )
            })?;
            Ok(FrontendLiveReaderDescriptor::dvb_dvr_device(
                entry.id.0,
                FrontendDevicePath::new(dvr_path),
            ))
        }
    }
}

#[derive(Clone)]
pub struct FrontendDemuxPacketSink {
    runtime: Arc<Mutex<TunerServiceRuntime>>,
    frontend_id: FrontendRuntimeId,
    frontend_generation: u64,
    dispatcher: Arc<dyn FilterEventDispatcher>,
}

#[derive(Debug, Eq, PartialEq)]
enum FilterCallbackSnapshotDelivery {
    Ordinary(maleicacid_tuner_hal2_demux::FilterCallbackOrder),
    Start {
        receipt: maleicacid_tuner_hal2_demux::FilterCallbackStart,
        event: FilterEventDelivery,
    },
    #[cfg(feature = "aidl-service-test-support")]
    Fixture(FilterEventDelivery),
}

#[derive(Debug, Eq, PartialEq)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterEventDeliverySnapshot {
    origin: Option<CallbackSnapshotOrigin>,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    filter_id: i32,
    delivery_generation: u64,
    delivery: FilterCallbackSnapshotDelivery,
}

impl FilterEventDeliverySnapshot {
    pub fn object_id(&self) -> AidlObjectId {
        self.object_id
    }
    pub fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }
    pub fn filter_id(&self) -> i32 {
        self.filter_id
    }
    pub fn delivery_generation(&self) -> u64 {
        self.delivery_generation
    }
    pub fn event(&self) -> &FilterEventDelivery {
        match &self.delivery {
            FilterCallbackSnapshotDelivery::Ordinary(order) => order.event(),
            FilterCallbackSnapshotDelivery::Start { event, .. } => event,
            #[cfg(feature = "aidl-service-test-support")]
            FilterCallbackSnapshotDelivery::Fixture(event) => event,
        }
    }
    fn callback_order(&self) -> Option<&maleicacid_tuner_hal2_demux::FilterCallbackOrder> {
        match &self.delivery {
            FilterCallbackSnapshotDelivery::Ordinary(order) => Some(order),
            _ => None,
        }
    }
    pub fn has_callback_order(&self) -> bool {
        self.callback_order().is_some()
    }

    fn callback_sort_key(&self) -> (AidlObjectId, AidlObjectGeneration, u64, u64, u8) {
        let (sequence, phase) = match &self.delivery {
            FilterCallbackSnapshotDelivery::Ordinary(order) => (order.sequence(), 1),
            FilterCallbackSnapshotDelivery::Start { receipt, .. } => (receipt.sequence(), 0),
            #[cfg(feature = "aidl-service-test-support")]
            FilterCallbackSnapshotDelivery::Fixture(_) => (0, 1),
        };
        (
            self.object_id,
            self.generation,
            self.delivery_generation,
            sequence,
            phase,
        )
    }
    // 各配送経路は同じFilterのFIFOを待つ。複数Filterが混在する配送単位も
    // 共通のowner順に揃え、互いの先行通知を待ち続けないようにする。
    fn order_delivery_batch(events: &mut [Self]) {
        if events
            .windows(2)
            .any(|pair| pair[0].callback_sort_key() > pair[1].callback_sort_key())
        {
            events.sort_unstable_by_key(Self::callback_sort_key);
        }
    }

    pub fn immediately_precedes(&self, next: &Self) -> bool {
        match (self.callback_order(), next.callback_order()) {
            (Some(previous), Some(next)) => previous.immediately_precedes(next),
            (None, None) => true,
            _ => false,
        }
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn for_aidl_test(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        filter_id: i32,
        event: FilterEventDelivery,
    ) -> Self {
        Self {
            origin: None,
            object_id,
            generation,
            filter_id,
            delivery_generation: 0,
            delivery: FilterCallbackSnapshotDelivery::Fixture(event),
        }
    }
}

/// 取得済み通知の束。Playbackは期限を所有しないため `next_deadline` はNone。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) { runtime.poll_filter_delay_delivery().unwrap(); }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1)).unwrap();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) {
///     let _result = runtime.poll_filter_delay_delivery().map(|batch| batch.next_deadline);
/// }
/// ```
/// ```compile_fail,E0616
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     let _result = TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1))
///         .map(|batch| batch.next_deadline);
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) {
///     runtime.poll_filter_delay_delivery().unwrap().into_parts();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) {
///     runtime.poll_filter_delay_delivery().unwrap().snapshots;
/// }
/// ```
/// ```compile_fail,E0616
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1)).unwrap().snapshots;
/// }
/// ```
#[derive(Debug)]
#[must_use = "取得済み通知を配送または回収する必要があります"]
pub struct FilterCallbackBatch {
    snapshots: Vec<FilterEventDeliverySnapshot>,
    next_deadline: Option<std::time::Instant>,
}

impl FilterCallbackBatch {
    #[must_use = "取得済み通知を配送または回収してください"]
    pub fn into_parts(self) -> (Vec<FilterEventDeliverySnapshot>, Option<std::time::Instant>) {
        (self.snapshots, self.next_deadline)
    }
}

/// 部分失敗時も既に取得済みの正常な通知を呼出し元へ返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) { runtime.poll_filter_delay_delivery().unwrap_err(); }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1)).unwrap_err();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) {
///     runtime.poll_filter_delay_delivery().unwrap_err().into_parts();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1))
///         .unwrap_err().into_parts();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// fn discard(runtime: &mut TunerServiceRuntime) {
///     let _result = runtime.poll_filter_delay_delivery().map_err(|failure| failure.error);
/// }
/// ```
/// ```compile_fail,E0616
/// use std::sync::{Arc, Mutex};
/// use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;
/// use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
/// fn discard(runtime: &Arc<Mutex<TunerServiceRuntime>>) {
///     let _result = TunerServiceRuntime::consume_playback_dvr_for_object(runtime, AidlObjectId(1), AidlObjectGeneration(1))
///         .map_err(|failure| failure.error);
/// }
/// ```
#[derive(Debug)]
#[must_use = "失敗結果に含まれる取得済み通知を配送または回収する必要があります"]
pub struct FilterCallbackBatchFailure {
    error: HalError,
    snapshots: Vec<FilterEventDeliverySnapshot>,
}

impl FilterCallbackBatchFailure {
    pub fn error(&self) -> &HalError {
        &self.error
    }

    #[must_use = "取得済み通知とエラーを回収してください"]
    pub fn into_parts(self) -> (HalError, Vec<FilterEventDeliverySnapshot>) {
        (self.error, self.snapshots)
    }
}

/// 保留移管の発行元違いでは、呼出し元が正しいownerで回収できるよう未消費の票を返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterEventDeliverySnapshot, TunerServiceRuntime};
/// fn discard(runtime: &mut TunerServiceRuntime, snapshot: FilterEventDeliverySnapshot) {
///     runtime.defer_filter_callback_snapshot(snapshot).unwrap_err();
/// }
/// ```
/// ```compile_fail,E0599
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterEventDeliverySnapshot, TunerServiceRuntime};
/// fn discard(runtime: &mut TunerServiceRuntime, snapshot: FilterEventDeliverySnapshot) {
///     runtime.defer_filter_callback_snapshot(snapshot).unwrap_err().into_issuer_failure();
/// }
/// ```
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub enum FilterCallbackDeferError {
    ForeignOwner {
        error: HalError,
        snapshot: Box<FilterEventDeliverySnapshot>,
    },
    Failed(HalError),
}

impl FilterCallbackDeferError {
    /// 返却されたsnapshotを消費せず失敗理由を参照する。
    pub fn error(&self) -> &HalError {
        match self {
            Self::ForeignOwner { error, .. } | Self::Failed(error) => error,
        }
    }
}

#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub enum FilterCallbackDispatchPlan {
    Ready,
    StartId(FilterEventDeliverySnapshot),
    Deferred,
    Stale,
}

/// AIDL object寿命とFilter配送ownerに結び付いた一回分のcallback配送。
///
/// 受付票は取得時に消費する。
/// ```compile_fail,E0382
/// use maleicacid_tuner_hal2_demux::FilterCallbackAdmission;
/// fn duplicate_acquisition(admission: FilterCallbackAdmission) {
///     let _first = admission.acquire();
///     let _second = admission.acquire();
/// }
/// ```
/// Demuxの配送票・serviceの配送票も完了時に消費する。
/// ```compile_fail,E0382
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackPermit};
/// fn duplicate_commit(demux: &mut DemuxRuntime, permit: FilterCallbackPermit) {
///     let _first = demux.commit_callback_delivery(1, permit);
///     let _second = demux.commit_callback_delivery(1, permit);
/// }
/// ```
/// ```compile_fail,E0382
/// use maleicacid_tuner_hal2_service_runtime::{FilterCallbackDeliveryPermit, TunerServiceRuntime};
/// fn duplicate_commit(runtime: &mut TunerServiceRuntime, permit: FilterCallbackDeliveryPermit) {
///     let _first = runtime.commit_filter_callback_delivery(permit);
///     let _second = runtime.commit_filter_callback_delivery(permit);
/// }
/// ```
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterCallbackDeliveryPermit {
    origin: CallbackSnapshotOrigin,
    gate: maleicacid_tuner_hal2_demux::FilterCallbackPermit,
    object_id: AidlObjectId,
    object_generation: AidlObjectGeneration,
    filter_id: i32,
}

impl FilterCallbackDeliveryPermit {
    fn complete<T>(
        self,
        operation: impl FnOnce(
            i32,
            maleicacid_tuner_hal2_demux::FilterCallbackPermit,
        ) -> Result<
            T,
            maleicacid_tuner_hal2_demux::FilterCallbackCompletionRejection,
        >,
    ) -> Result<T, FilterCallbackCompletionRejection> {
        let Self {
            origin,
            gate,
            object_id,
            object_generation,
            filter_id,
        } = self;
        operation(filter_id, gate).map_err(|rejected| {
            FilterCallbackCompletionRejection::new(
                demux_runtime_error_to_hal(rejected.error()),
                Self {
                    origin,
                    gate: rejected.permit,
                    object_id,
                    object_generation,
                    filter_id,
                },
            )
        })
    }
}

/// 発行元違い・未開始等で拒否した完了操作は元の配送権限を返す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterCallbackDeliveryPermit, TunerServiceRuntime};
/// fn discard(runtime: &mut TunerServiceRuntime, permit: FilterCallbackDeliveryPermit) {
///     runtime.commit_filter_callback_delivery(permit).unwrap_err();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterCallbackDeliveryPermit, TunerServiceRuntime};
/// fn discard(runtime: &TunerServiceRuntime, permit: FilterCallbackDeliveryPermit) {
///     runtime.fail_filter_callback_before_call(permit).unwrap_err();
/// }
/// ```
/// ```compile_fail,E0599
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterCallbackDeliveryPermit, TunerServiceRuntime};
/// fn discard(runtime: &mut TunerServiceRuntime, permit: FilterCallbackDeliveryPermit) {
///     runtime.commit_filter_callback_delivery(permit).unwrap_err().into_issuer_failure();
/// }
/// ```
/// ```compile_fail,E0599
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_service_runtime::{FilterCallbackDeliveryPermit, TunerServiceRuntime};
/// fn discard(runtime: &TunerServiceRuntime, permit: FilterCallbackDeliveryPermit) {
///     runtime.fail_filter_callback_before_call(permit).unwrap_err().into_issuer_failure();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_service_runtime::FilterCallbackCompletionRejection;
/// fn discard(rejection: FilterCallbackCompletionRejection) {
///     let _error = rejection.error;
/// }
/// ```
#[must_use = "拒否されたcallback配送権限は発行元で処理してください"]
#[derive(Debug)]
pub struct FilterCallbackCompletionRejection {
    error: HalError,
    pub permit: Box<FilterCallbackDeliveryPermit>,
}

impl FilterCallbackCompletionRejection {
    /// 配送権限を保持したまま失敗理由を参照する。
    pub fn error(&self) -> &HalError {
        &self.error
    }

    fn new(error: HalError, permit: FilterCallbackDeliveryPermit) -> Self {
        Self {
            error,
            permit: Box::new(permit),
        }
    }
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(maleicacid_tuner_hal2_demux::FilterCallbackAdmission: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(maleicacid_tuner_hal2_demux::FilterCallbackOrder: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(maleicacid_tuner_hal2_demux::FilterCallbackStart: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(FilterEventDeliverySnapshot: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(FilterCallbackBatch: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(maleicacid_tuner_hal2_demux::FilterCallbackPermit: Clone, Copy);
#[cfg(test)]
static_assertions::assert_not_impl_any!(FilterCallbackDeliveryPermit: Clone, Copy);

pub use maleicacid_tuner_hal2_demux::FilterCallbackEvent as FilterEventDelivery;

pub trait FilterEventDispatcher: Send + Sync {
    fn wake(&self) -> Result<(), HalError>;
    fn dispatch(
        &self,
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        events: Vec<FilterEventDeliverySnapshot>,
    ) -> Result<(), HalError>;
}

pub fn notify_filter_delivery_change(
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
) -> Result<(), HalError> {
    let dispatcher = TunerServiceRuntime::lock_shared(
        runtime.as_ref(),
        "Filter配送の起床先取得時にruntime lockがpoisonされています",
    )?
    .filter_event_dispatcher()?;
    dispatcher.wake()
}

#[derive(Clone)]
struct FilterEventDispatcherHandle {
    dispatcher: Arc<dyn FilterEventDispatcher>,
}

impl FilterEventDispatcherHandle {
    fn new(dispatcher: Arc<dyn FilterEventDispatcher>) -> Self {
        Self { dispatcher }
    }

    fn dispatcher(&self) -> Arc<dyn FilterEventDispatcher> {
        Arc::clone(&self.dispatcher)
    }
}

impl fmt::Debug for FilterEventDispatcherHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilterEventDispatcherHandle")
            .field("dispatcher", &"<filter event dispatcher>")
            .finish()
    }
}

impl FrontendDemuxPacketSink {
    pub fn new(
        runtime: Arc<Mutex<TunerServiceRuntime>>,
        frontend_id: FrontendRuntimeId,
        frontend_generation: u64,
        dispatcher: Arc<dyn FilterEventDispatcher>,
    ) -> Self {
        Self {
            runtime,
            frontend_id,
            frontend_generation,
            dispatcher,
        }
    }

    pub fn frontend_id(&self) -> FrontendRuntimeId {
        self.frontend_id
    }
}

impl FrontendLivePacketSink for FrontendDemuxPacketSink {
    fn deliver_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError> {
        let projection = {
            let mut runtime = TunerServiceRuntime::lock_shared(
                self.runtime.as_ref(),
                "frontend TS packet配送中にservice runtimeのロックが汚染されました",
            )?;
            let frontend_key = self.frontend_id;
            let current = runtime
                .registry
                .frontend_runtime(frontend_key)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "frontend runtime is missing during live TS delivery",
                    )
                })?;
            // 読み込み中に選局世代が交代した場合、旧TSを現行Demuxへ配送しない。
            if current.generation() != self.frontend_generation {
                return Ok(());
            }
            let requests = runtime
                .registry
                .descrambler_key_refresh_requests_for_frontend(self.frontend_id);
            let packet_keys = runtime.registry.snapshot_descrambler_packet_keys(requests);
            let mut reports = runtime.push_frontend_ts_packet_to_bound_demuxes(
                self.frontend_id,
                packet,
                &packet_keys,
            )?;
            // Demux未接続は操作障害ではない。配送先がなければ起床も不要。
            if reports.is_empty() {
                return Ok(());
            }
            runtime.filter_event_delivery_snapshots(&mut reports, &mut BTreeSet::new())
        };
        let (mut events, projection_result) = match projection {
            Ok(events) => (events, Ok(())),
            Err(FilterCallbackBatchFailure { error, snapshots }) => (snapshots, Err(error)),
        };
        FilterEventDeliverySnapshot::order_delivery_batch(&mut events);
        let wake_result = self.dispatcher.wake();
        let delivery_result = if events.is_empty() {
            Ok(())
        } else {
            self.dispatcher.dispatch(&self.runtime, events)
        };
        let dispatch_result = match (wake_result, delivery_result) {
            (Ok(()), result) | (result, Ok(())) => result,
            (Err(wake_error), Err(delivery_error)) => Err(compose_primary_cleanup_failure(
                "filter worker wake and immediate delivery failed",
                wake_error,
                delivery_error,
            )),
        };
        match (projection_result, dispatch_result) {
            (Ok(()), result) | (result, Ok(())) => result,
            (Err(primary), Err(cleanup)) => Err(compose_primary_cleanup_failure(
                "filter event projection and immediate delivery failed",
                primary,
                cleanup,
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DescramblePacketFlow {
    Clear,
    Descrambled,
    RecordPassThroughAndDropAssembly,
    Drop,
    DiagnoseOnly,
}

#[derive(Clone, Debug)]
struct DescramblePacketDecision<'a> {
    validated_input: Option<ValidatedTsPacket<'a>>,
    packet: [u8; TS_PACKET_SIZE],
    flow: DescramblePacketFlow,
    diagnostics: Vec<PipelineDiagnostic>,
}

mod demux_error;
pub(super) use demux_error::demux_runtime_error_to_hal;

// 呼出し元は同じserviceから発行した票を同じregistryのruntimeへ返している。
// 発行元が解放済み・置換済みの場合は旧snapshotも存在しない。
// 別serviceの復元票を扱う公開境界ではこの変換を使用しない。
fn demux_rollback_issuer_failure(
    failure: maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackFailure,
) -> maleicacid_tuner_hal2_demux::DemuxRuntimeError {
    match failure {
        maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackFailure::Failed(error) => error,
        maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackFailure::Rejected { error, token } => {
            drop(token);
            error
        }
    }
}

fn descrambler_session_failure_to_hal(kind: DescramblerSessionFailureKind) -> HalError {
    match kind {
        DescramblerSessionFailureKind::SessionClosed => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "descrambler session is closed",
        ),
        DescramblerSessionFailureKind::DemuxNotBound => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "descrambler demux source is not bound",
        ),
        DescramblerSessionFailureKind::DemuxAlreadyBound => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "descrambler demux source is already bound",
        ),
        DescramblerSessionFailureKind::ClearKeyPlanMismatch => HalError::internal(
            HalInternalKind::InvariantViolation,
            "descrambler clear-key plan no longer matches session state",
        ),
        DescramblerSessionFailureKind::ReplaceKeyPlanMismatch => HalError::internal(
            HalInternalKind::InvariantViolation,
            "descrambler replace-key plan no longer matches session state",
        ),
    }
}

fn descrambler_key_token_error_to_hal(error: DescramblerKeyTokenError) -> HalError {
    match error {
        DescramblerKeyTokenError::Empty => HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "descrambler key token must not be empty",
        ),
        DescramblerKeyTokenError::InvalidLength { .. } => HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "descrambler key token length is invalid",
        ),
    }
}

fn descrambler_key_lookup_error_to_hal(error: DescramblerKeyLookupError) -> HalError {
    match error {
        DescramblerKeyLookupError::UnknownToken => HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "descrambler key token is unknown",
        ),
        DescramblerKeyLookupError::ExpiredToken => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "descrambler key token is expired",
        ),
    }
}

fn descrambler_key_release_error_to_hal(_error: DescramblerKeyLookupError) -> HalError {
    HalError::internal(
        HalInternalKind::InvariantViolation,
        "descrambler key token release failed",
    )
}

fn descrambler_pid_claim_error_to_hal(error: DescramblerPidClaimError) -> HalError {
    match error {
        DescramblerPidClaimError::InvalidPid => HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "descrambler PID is invalid",
        ),
    }
}

fn frontend_demux_live_pump_inputs(
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    frontend_id: FrontendRuntimeId,
    frontend_generation: u64,
    worker_kind: FrontendWorkerKind,
) -> Result<
    (
        Box<dyn FrontendLivePacketSink>,
        impl Fn(HalError) + Send + Sync + 'static,
    ),
    HalError,
> {
    let (dispatcher, diagnostics) = {
        let guard = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "frontend demux live pump準備中にservice runtimeのロックが汚染されました",
        )?;
        guard.query().frontend_demux_delivery_targets(frontend_id)?;
        (
            guard.filter_event_dispatcher()?,
            guard.frontend_worker_cleanup_diagnostic_sink(),
        )
    };
    let sink = Box::new(FrontendDemuxPacketSink::new(
        Arc::clone(runtime),
        frontend_id,
        frontend_generation,
        dispatcher,
    ));
    let notice = move |error| {
        // 既存storeが記録失敗を計数する。回収中の資源・実結果は変更しない。
        let _diagnostic_result = record_frontend_join_observer_failure(
            &diagnostics,
            frontend_id,
            worker_kind,
            frontend_generation,
            error,
        );
    };
    Ok((sink, notice))
}

pub fn start_frontend_demux_live_pump_from_reader(
    runtime: Arc<Mutex<TunerServiceRuntime>>,
    frontend_id: FrontendRuntimeId,
    frontend_generation: u64,
    reader: Box<dyn Read + Send>,
    descriptor: maleicacid_tuner_hal2_device::FrontendLiveReaderDescriptor,
) -> Result<FrontendLivePumpOwner, HalError> {
    let (sink, notice) = frontend_demux_live_pump_inputs(
        &runtime,
        frontend_id,
        frontend_generation,
        FrontendWorkerKind::Tune,
    )?;
    FrontendLivePumpOwner::start(descriptor, reader, sink, notice)
}

pub(crate) fn prepare_frontend_demux_live_pump_from_reader(
    runtime: Arc<Mutex<TunerServiceRuntime>>,
    frontend_id: FrontendRuntimeId,
    caller: &maleicacid_tuner_hal2_device::FrontendWorkerContext,
    reader: Box<dyn Read + Send>,
    descriptor: maleicacid_tuner_hal2_device::FrontendLiveReaderDescriptor,
) -> Result<
    Option<maleicacid_tuner_hal2_device::PreparedFrontendLivePump>,
    maleicacid_tuner_hal2_device::FrontendLivePumpPrepareFailure,
> {
    let (sink, notice) =
        frontend_demux_live_pump_inputs(&runtime, frontend_id, caller.generation(), caller.kind())
            .map_err(maleicacid_tuner_hal2_device::FrontendLivePumpPrepareFailure::Operation)?;
    maleicacid_tuner_hal2_device::FrontendLivePumpOwner::prepare(
        descriptor, reader, sink, caller, notice,
    )
}

/// サービス状態所有者に従属する読取り用診断参照。通常状態の変更権限を持たない。
#[derive(Clone, Debug)]
pub struct ServiceFailureState {
    // bit 0は利用停止、上位bitはサービス実行時mutexの汚染検出回数。
    flags: Arc<AtomicU64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServiceFailureSnapshot {
    pub service_critical: bool,
    pub runtime_lock_poison_count: u64,
    pub diagnostic_counter_saturated: bool,
}

impl ServiceFailureState {
    pub fn snapshot(&self) -> ServiceFailureSnapshot {
        let flags = self.flags.load(Ordering::Acquire);
        ServiceFailureSnapshot {
            service_critical: flags & 1 != 0,
            runtime_lock_poison_count: flags >> 1,
            diagnostic_counter_saturated: flags >> 1 == u64::MAX >> 1,
        }
    }

    fn mark_critical(&self) {
        self.flags.fetch_or(1, Ordering::AcqRel);
    }

    fn record_runtime_lock_poison(&self) {
        // 診断回数だけを飽和させる。利用停止は不可逆で、再初期化でも解除しない。
        let mut flags = self.flags.load(Ordering::Acquire);
        loop {
            match self.flags.compare_exchange_weak(
                flags,
                flags.saturating_add(2) | 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(observed) => flags = observed,
            }
        }
    }
}

#[derive(Debug)]
pub struct TunerServiceRuntime {
    state: ServiceState,
    failure_state: ServiceFailureState,
    capability_snapshot: CapabilitySnapshot,
    capacity_ledger: CapacityLedger,
    release_only_filter_av_backings: BTreeMap<i32, ReleaseOnlyFilterAvBacking>,
    release_only_filter_types: BTreeMap<i32, FilterOpenType>,
    registry: RuntimeRegistry,
    object_table: RuntimeObjectTable,
    diagnostics: BoundedDiagnosticStore<StartupDiagnosticRecord>,
    descrambler_diagnostics: BoundedDiagnosticStore<DescramblerDiagnosticRecord>,
    child_open_rollback_diagnostics: BoundedDiagnosticStore<ChildOpenRollbackDiagnosticRecord>,
    dvr_post_commit_notification_diagnostics: SharedDvrPostCommitNotificationDiagnostics,
    dvr_status_notifier_cleanup_diagnostics: SharedDvrStatusNotifierCleanupDiagnostics,
    queue_descriptor_query_diagnostics:
        BoundedDiagnosticStore<QueueDescriptorQueryDiagnosticRecord>,
    filter_callback_delivery_diagnostics:
        BoundedDiagnosticStore<FilterCallbackDeliveryDiagnosticRecord>,
    frontend_callback_delivery_diagnostics:
        BoundedDiagnosticStore<FrontendCallbackDeliveryDiagnosticRecord>,
    demux_transaction_diagnostics: BoundedDiagnosticStore<DemuxTransactionDiagnosticRecord>,
    packet_pipeline_diagnostics:
        BoundedDiagnosticStore<crate::diagnostics::PacketPipelineDiagnosticRecord>,
    packet_delivery_failure_totals: crate::diagnostics::PacketDeliveryFailureTotals,
    object_cleanup_diagnostics: SharedObjectCleanupDiagnostics,
    frontend_worker_cleanup_diagnostics: SharedFrontendWorkerCleanupDiagnostics,
    next_demux_transaction_diagnostic_id: u64,
    demux_transaction_diagnostic_id_saturation_reported: bool,
    callback_artifact_runtime_split_diagnostics: SharedCallbackArtifactRuntimeSplitDiagnostics,
    filter_event_dispatcher: Option<FilterEventDispatcherHandle>,
    callback_registry: RuntimeCallbackRegistry,
    frontend_workers: FrontendWorkerRegistry,
    playback_consume_txns: BTreeMap<i32, crate::playback_consume_txn::PlaybackConsumeTxn>,
    frontend_worker_reaper: Option<crate::frontend_worker_txn::FrontendWorkerReaperHandle>,
    frontend_current_max: BTreeMap<FrontendSystem, i32>,
    next_aidl_generation: u64,
    next_aidl_object_id: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OwnerCallbackCleanupArtifactCommand {
    owner_kind: AidlObjectKind,
    owner_id: AidlObjectId,
    owner_generation: AidlObjectGeneration,
    registration_api: Option<AidlApi>,
    cleanup_failure_message: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallbackArtifactResetCommand {
    failure_message: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackArtifactCleanupResult {
    Cleared,
    NoArtifact,
}

#[derive(Debug)]
pub struct OwnerCallbackCleanupUseCaseOutcome<T> {
    command: OwnerCallbackCleanupArtifactCommand,
    primary_result: Result<T, HalError>,
}

impl<T> OwnerCallbackCleanupUseCaseOutcome<T> {
    fn new(
        command: OwnerCallbackCleanupArtifactCommand,
        primary_result: Result<T, HalError>,
    ) -> Self {
        Self {
            command,
            primary_result,
        }
    }

    pub fn command(&self) -> &OwnerCallbackCleanupArtifactCommand {
        &self.command
    }

    fn into_parts(self) -> (OwnerCallbackCleanupArtifactCommand, Result<T, HalError>) {
        (self.command, self.primary_result)
    }
}

#[derive(Debug)]
pub struct CallbackRegistrationArtifactOutcome {
    owner_kind: AidlObjectKind,
    owner_id: AidlObjectId,
    owner_generation: AidlObjectGeneration,
    registration_api: AidlApi,
    rollback_command: Option<OwnerCallbackCleanupArtifactCommand>,
    primary_result: Result<(), HalError>,
    prepared_artifact: bool,
}

impl CallbackRegistrationArtifactOutcome {
    fn new(
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
        rollback_command: Option<OwnerCallbackCleanupArtifactCommand>,
        primary_result: Result<(), HalError>,
        prepared_artifact: bool,
    ) -> Self {
        Self {
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
            rollback_command,
            primary_result,
            prepared_artifact,
        }
    }

    pub fn artifact_key(&self) -> (AidlObjectKind, AidlObjectId, AidlObjectGeneration, AidlApi) {
        (
            self.owner_kind,
            self.owner_id,
            self.owner_generation,
            self.registration_api,
        )
    }

    pub const fn uses_prepared_artifact(&self) -> bool {
        self.prepared_artifact
    }

    pub fn rollback_command(&self) -> Option<&OwnerCallbackCleanupArtifactCommand> {
        self.rollback_command.as_ref()
    }

    pub fn finish_lock_failure_command(&self) -> OwnerCallbackCleanupArtifactCommand {
        OwnerCallbackCleanupArtifactCommand {
            owner_kind: self.owner_kind,
            owner_id: self.owner_id,
            owner_generation: self.owner_generation,
            registration_api: Some(self.registration_api),
            cleanup_failure_message:
                "callback artifact rollback failed after runtime registration finish lock failure",
        }
    }

    pub fn requires_runtime_finish(&self) -> bool {
        self.rollback_command.is_some() || self.primary_result.is_err()
    }

    pub fn primary_error(&self) -> Option<&HalError> {
        self.primary_result.as_ref().err()
    }

    pub fn into_primary_result(self) -> Result<(), HalError> {
        self.primary_result
    }

    fn into_parts(
        self,
    ) -> (
        OwnerCallbackCleanupArtifactCommand,
        Option<OwnerCallbackCleanupArtifactCommand>,
        Result<(), HalError>,
    ) {
        (
            self.finish_lock_failure_command(),
            self.rollback_command,
            self.primary_result,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackDeliveryFailurePhase {
    PostDeliveryCommit,
    CallbackArtifactLookup,
    RuntimePolicySkip,
    EventConversion,
    BinderDelivery,
    ScanEndDelivery,
    PostCommitNotification,
    NotifierTerminal,
    NotifierCleanup,
    NotifierPreflight,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FilterCallbackFailureReport {
    pub(crate) owner_id: AidlObjectId,
    pub(crate) owner_generation: AidlObjectGeneration,
    pub(crate) phase: CallbackDeliveryFailurePhase,
    pub(crate) primary: HalError,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CallbackDeliveryFailureReport {
    Dvr {
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        phase: CallbackDeliveryFailurePhase,
        dvr_post_commit_phase: DvrPostCommitNotificationPhase,
        primary: HalError,
    },
    FrontendEvent {
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        frontend_id: i32,
        frontend_generation: u64,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    },
    FrontendScanEnd {
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    },
}

impl CallbackDeliveryFailureReport {
    pub fn dvr(
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        phase: CallbackDeliveryFailurePhase,
        dvr_post_commit_phase: DvrPostCommitNotificationPhase,
        primary: HalError,
    ) -> Self {
        Self::Dvr {
            owner_id,
            owner_generation,
            phase,
            dvr_post_commit_phase,
            primary,
        }
    }

    pub fn frontend_scan_end(
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        frontend_id: i32,
        scan_generation: u64,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    ) -> Self {
        Self::FrontendScanEnd {
            owner_id,
            owner_generation,
            frontend_id,
            scan_generation,
            phase,
            primary,
        }
    }

    pub fn frontend_event(
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        frontend_id: i32,
        frontend_generation: u64,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    ) -> Self {
        Self::FrontendEvent {
            owner_id,
            owner_generation,
            frontend_id,
            frontend_generation,
            phase,
            primary,
        }
    }

    pub fn phase(&self) -> CallbackDeliveryFailurePhase {
        match self {
            Self::Dvr { phase, .. }
            | Self::FrontendEvent { phase, .. }
            | Self::FrontendScanEnd { phase, .. } => *phase,
        }
    }
}

pub(crate) fn filter_callback_failure_diagnostic_phase(
    phase: CallbackDeliveryFailurePhase,
) -> FilterCallbackDeliveryDiagnosticPhase {
    match phase {
        CallbackDeliveryFailurePhase::PostDeliveryCommit => {
            FilterCallbackDeliveryDiagnosticPhase::PostDeliveryCommit
        }
        CallbackDeliveryFailurePhase::CallbackArtifactLookup
        | CallbackDeliveryFailurePhase::RuntimePolicySkip
        | CallbackDeliveryFailurePhase::NotifierCleanup
        | CallbackDeliveryFailurePhase::NotifierPreflight => {
            FilterCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting
        }
        CallbackDeliveryFailurePhase::EventConversion
        | CallbackDeliveryFailurePhase::BinderDelivery
        | CallbackDeliveryFailurePhase::ScanEndDelivery
        | CallbackDeliveryFailurePhase::PostCommitNotification
        | CallbackDeliveryFailurePhase::NotifierTerminal => {
            FilterCallbackDeliveryDiagnosticPhase::EventDelivery
        }
    }
}

pub(crate) fn frontend_callback_failure_diagnostic_phase(
    phase: CallbackDeliveryFailurePhase,
) -> FrontendCallbackDeliveryDiagnosticPhase {
    match phase {
        CallbackDeliveryFailurePhase::PostDeliveryCommit => {
            FrontendCallbackDeliveryDiagnosticPhase::ScanSessionAccounting
        }
        CallbackDeliveryFailurePhase::CallbackArtifactLookup
        | CallbackDeliveryFailurePhase::RuntimePolicySkip
        | CallbackDeliveryFailurePhase::NotifierCleanup
        | CallbackDeliveryFailurePhase::NotifierPreflight => {
            FrontendCallbackDeliveryDiagnosticPhase::CallbackArtifactLookup
        }
        CallbackDeliveryFailurePhase::EventConversion
        | CallbackDeliveryFailurePhase::BinderDelivery
        | CallbackDeliveryFailurePhase::ScanEndDelivery
        | CallbackDeliveryFailurePhase::PostCommitNotification
        | CallbackDeliveryFailurePhase::NotifierTerminal => {
            FrontendCallbackDeliveryDiagnosticPhase::ScanEndDelivery
        }
    }
}

pub(crate) fn dvr_post_commit_notification_failure_kind(
    phase: CallbackDeliveryFailurePhase,
) -> DvrPostCommitNotificationFailureKind {
    match phase {
        CallbackDeliveryFailurePhase::PostDeliveryCommit => {
            DvrPostCommitNotificationFailureKind::PostDeliveryCommit
        }
        CallbackDeliveryFailurePhase::CallbackArtifactLookup => {
            DvrPostCommitNotificationFailureKind::CallbackArtifactLookup
        }
        CallbackDeliveryFailurePhase::RuntimePolicySkip => {
            DvrPostCommitNotificationFailureKind::RuntimePolicySkip
        }
        CallbackDeliveryFailurePhase::EventConversion => {
            DvrPostCommitNotificationFailureKind::EventConversion
        }
        CallbackDeliveryFailurePhase::BinderDelivery => {
            DvrPostCommitNotificationFailureKind::BinderDelivery
        }
        CallbackDeliveryFailurePhase::PostCommitNotification => {
            DvrPostCommitNotificationFailureKind::PostCommitNotification
        }
        CallbackDeliveryFailurePhase::NotifierTerminal => {
            DvrPostCommitNotificationFailureKind::NotifierTerminal
        }
        CallbackDeliveryFailurePhase::NotifierCleanup => {
            DvrPostCommitNotificationFailureKind::NotifierCleanup
        }
        CallbackDeliveryFailurePhase::NotifierPreflight => {
            DvrPostCommitNotificationFailureKind::NotifierPreflight
        }
        CallbackDeliveryFailurePhase::ScanEndDelivery => {
            DvrPostCommitNotificationFailureKind::EventConversion
        }
    }
}

impl OwnerCallbackCleanupArtifactCommand {
    pub(crate) fn new(
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: Option<AidlApi>,
        cleanup_failure_message: &'static str,
    ) -> Self {
        Self {
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
            cleanup_failure_message,
        }
    }

    pub fn owner_kind(&self) -> AidlObjectKind {
        self.owner_kind
    }

    pub fn owner_id(&self) -> AidlObjectId {
        self.owner_id
    }

    pub fn owner_generation(&self) -> AidlObjectGeneration {
        self.owner_generation
    }

    pub fn registration_api(&self) -> Option<AidlApi> {
        self.registration_api
    }

    pub fn cleanup_failure_message(&self) -> &'static str {
        self.cleanup_failure_message
    }
}

fn callback_runtime_registry_missing_error(
    command: &OwnerCallbackCleanupArtifactCommand,
    action: &'static str,
) -> HalError {
    HalError::internal(
        HalInternalKind::InvariantViolation,
        format!(
            "callback runtime registry entry missing while {action}: {:?} {:?} {:?}",
            command.owner_kind, command.owner_id, command.owner_generation
        ),
    )
}

impl CallbackArtifactResetCommand {
    pub(crate) fn new(failure_message: &'static str) -> Self {
        Self { failure_message }
    }

    pub fn failure_message(&self) -> &'static str {
        self.failure_message
    }
}

/// 先頭の主因と既報の診断精算を保ち、最初の実AV回収失敗を追加する。
pub fn collect_filter_callback_av_recovery_result(
    result: Result<(), HalError>,
    first: &mut Option<HalError>,
) {
    let Err(error) = result else {
        return;
    };
    let Some(primary) = first.take() else {
        *first = Some(error);
        return;
    };
    // 既存の診断精算を保持し、既に実回収失敗があれば二重の副因を作らない。
    *first = Some(match first_av_recovery_error(&error) {
        Some(cleanup) if first_av_recovery_error(&primary).is_none() => {
            compose_primary_cleanup_failure(
                "Filter通知の一括処理で後片付けにも失敗しました",
                primary,
                cleanup.clone(),
            )
        }
        _ => primary,
    });
}

// 投影自体の失敗と、投影せず精算したときだけ生じた失敗を区別する。
enum FilterProjectionFailure {
    Projection(HalError),
    Settlement(HalError),
}

impl FilterProjectionFailure {
    fn collect(self, first: &mut Option<HalError>) {
        let (error, settlement) = match self {
            Self::Projection(error) => (error, false),
            Self::Settlement(error) => (error, true),
        };
        let Some(primary) = first.take() else {
            *first = Some(error);
            return;
        };
        // 主因自体がAV回収失敗、または既に実際の副因を持つ場合は先着順を維持する。
        // 別票の主処理失敗だけでは副因を作らない。
        let cleanup = if settlement {
            Some(error)
        } else {
            first_filter_callback_cleanup_error(&error).cloned()
        };
        *first = Some(match cleanup {
            Some(cleanup)
                if primary.cleanup_error().is_none()
                    && !matches!(primary.primary_error(), HalError::AvBackingFailure { .. }) =>
            {
                compose_primary_cleanup_failure(
                    "Filter通知の一括処理で後片付けにも失敗しました",
                    primary,
                    cleanup,
                )
            }
            _ => primary,
        });
    }
}

fn first_av_recovery_error(error: &HalError) -> Option<&HalError> {
    match error {
        HalError::AvBackingFailure { .. } => Some(error),
        HalError::ComposedFailure {
            primary, cleanup, ..
        } => first_av_recovery_error(primary).or_else(|| first_av_recovery_error(cleanup)),
        _ => None,
    }
}

fn first_filter_callback_cleanup_error(error: &HalError) -> Option<&HalError> {
    match error {
        HalError::ComposedFailure {
            primary, cleanup, ..
        } => first_filter_callback_cleanup_error(primary).or(Some(cleanup)),
        _ => None,
    }
}

impl TunerServiceRuntime {
    pub fn plan_callback_artifact_reset_before_boot_use_case(
        &self,
    ) -> CallbackArtifactResetCommand {
        CallbackArtifactResetCommand::new("callback artifact reset failed before runtime boot")
    }

    fn filter_event_delivery_snapshots(
        &mut self,
        reports: &mut [PipelineReport],
        start_id_snapshot_emitted: &mut BTreeSet<(AidlObjectId, AidlObjectGeneration, u64, i32)>,
    ) -> Result<Vec<FilterEventDeliverySnapshot>, FilterCallbackBatchFailure> {
        self.filter_order_delivery_snapshots(
            reports
                .iter_mut()
                .flat_map(PipelineReport::take_callback_orders),
            start_id_snapshot_emitted,
            None,
        )
    }

    fn filter_order_delivery_snapshots(
        &mut self,
        orders: impl IntoIterator<Item = maleicacid_tuner_hal2_demux::FilterCallbackOrder>,
        start_id_snapshot_emitted: &mut BTreeSet<(AidlObjectId, AidlObjectGeneration, u64, i32)>,
        mut failure: Option<HalError>,
    ) -> Result<Vec<FilterEventDeliverySnapshot>, FilterCallbackBatchFailure> {
        let mut snapshots = Vec::new();
        for order in orders {
            if let Err(error) = self.project_filter_delivery_snapshot(
                order,
                start_id_snapshot_emitted,
                &mut snapshots,
            ) {
                error.collect(&mut failure);
            }
        }
        match failure {
            None => Ok(snapshots),
            Some(error) => Err(FilterCallbackBatchFailure { error, snapshots }),
        }
    }

    fn project_filter_delivery_snapshot(
        &mut self,
        order: maleicacid_tuner_hal2_demux::FilterCallbackOrder,
        start_id_snapshot_emitted: &mut BTreeSet<(AidlObjectId, AidlObjectGeneration, u64, i32)>,
        snapshots: &mut Vec<FilterEventDeliverySnapshot>,
    ) -> Result<(), FilterProjectionFailure> {
        let filter_id = order.filter_id();
        let Some(entry) = self
            .object_table
            .active_entry_for_runtime(AidlObjectKind::Filter, LedgerId(i64::from(filter_id)))
        else {
            return self
                .settle_unprojected_filter_callback(order)
                .map_err(FilterProjectionFailure::Settlement);
        };
        // close開始後もruntimeが残る間は、gateから取り出した未配送Mediaを回収する。
        if !entry.lifecycle.is_live() && !matches!(order.event(), FilterEventDelivery::Media(_)) {
            return self
                .settle_unprojected_filter_callback(order)
                .map_err(FilterProjectionFailure::Settlement);
        }
        let object_id = entry.object_id;
        let generation = entry.generation;
        let demux_id = self
            .registry
            .filter(FilterRuntimeId(filter_id))
            .map(|filter| DemuxRuntimeId(filter.owner_demux_id));
        let Some(demux_id) = demux_id else {
            return fail_after_cleanup(
                "Filter配送票の投影と未配送精算がともに失敗しました",
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "event配送準備中にlive filter registry entryがありません",
                ),
                self.settle_unprojected_filter_callback(order),
            )
            .map_err(FilterProjectionFailure::Projection);
        };
        let Some(demux) = self.registry.demux_runtime_mut(demux_id) else {
            return fail_after_cleanup(
                "Filter配送票の投影と未配送精算がともに失敗しました",
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "event配送準備中にlive filter demuxがありません",
                ),
                self.settle_unprojected_filter_callback(order),
            )
            .map_err(FilterProjectionFailure::Projection);
        };
        // 登録簿が別の現存gateを指していても、そのgate向けの通知に変換しない。
        if !demux.owns_filter_callback_order(&order) {
            return self
                .settle_unprojected_filter_callback(order)
                .map_err(FilterProjectionFailure::Settlement);
        }
        let delivery_generation = order.generation();
        if !entry.lifecycle.is_live() {
            return demux
                .discard_owned_undelivered_media(&order)
                .map_err(|error| {
                    FilterProjectionFailure::Settlement(demux_runtime_error_to_hal(&error))
                });
        }
        let start = match demux.project_filter_callback_start(&order) {
            Ok(start) => start,
            Err(error) => {
                return fail_after_cleanup(
                    "Filter配送票の投影と未配送精算がともに失敗しました",
                    demux_runtime_error_to_hal(&error),
                    self.settle_unprojected_filter_callback(order),
                )
                .map_err(FilterProjectionFailure::Projection);
            }
        };
        if let Some(start) = start {
            let start_id = start.start_id();
            if start_id_snapshot_emitted.insert((
                object_id,
                generation,
                delivery_generation,
                start_id,
            )) {
                snapshots.push(FilterEventDeliverySnapshot {
                    origin: Some(self.registry.callback_snapshot_origin()),
                    object_id,
                    generation,
                    filter_id,
                    delivery_generation,
                    delivery: FilterCallbackSnapshotDelivery::Start {
                        receipt: start,
                        event: FilterEventDelivery::StartId(start_id),
                    },
                });
            }
        }
        snapshots.push(FilterEventDeliverySnapshot {
            origin: Some(self.registry.callback_snapshot_origin()),
            object_id,
            generation,
            filter_id,
            delivery_generation,
            delivery: FilterCallbackSnapshotDelivery::Ordinary(order),
        });
        Ok(())
    }

    fn issuing_filter_callback_demux(
        &self,
        order: &maleicacid_tuner_hal2_demux::FilterCallbackOrder,
    ) -> Option<DemuxRuntimeId> {
        let registered = self
            .registry
            .filter(FilterRuntimeId(order.filter_id()))
            .map(|entry| DemuxRuntimeId(entry.owner_demux_id));
        let owns = |id| {
            self.registry
                .demux_runtime(id)
                .is_some_and(|demux| demux.owns_filter_callback_order(order))
        };
        if let Some(id) = registered.filter(|id| owns(*id)) {
            return Some(id);
        }
        // public登録簿の欠損時も、数値IDではなく現存する発行gateを照合する。
        self.registry.demux_ids().into_iter().find(|id| owns(*id))
    }

    // 長さ通知だけは未配送byte列の先頭を表す。公開登録簿の不整合で票を退役させず、
    // 実際に発行したDemuxの既存保留索引へ戻す。
    fn defer_issued_length_callback(
        &mut self,
        order: maleicacid_tuner_hal2_demux::FilterCallbackOrder,
    ) -> Result<bool, HalError> {
        let Some(demux) = self
            .issuing_filter_callback_demux(&order)
            .and_then(|id| self.registry.demux_runtime_mut(id))
        else {
            // 発行gateが既に存在しない。別ownerへ転送してはならない。
            return Ok(false);
        };
        match demux.defer_filter_callback_order(order) {
            Ok(maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome::Deferred) => Ok(true),
            Ok(maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome::Unconsumed(_stale)) => {
                Ok(false)
            }
            Err(failure) => {
                // gate異常または移管revision枯渇は配送不能として報告する。後続も遮断される。
                let (error, _order) = failure.into_parts();
                Err(demux_runtime_error_to_hal(&error))
            }
        }
    }

    fn settle_unprojected_filter_callback(
        &mut self,
        order: maleicacid_tuner_hal2_demux::FilterCallbackOrder,
    ) -> Result<(), HalError> {
        if matches!(
            order.event(),
            FilterEventDelivery::Section { .. } | FilterEventDelivery::Pes { .. }
        ) {
            self.defer_issued_length_callback(order).map(|_| ())
        } else {
            self.discard_unprojected_filter_media(&order)
        }
    }

    fn discard_unprojected_filter_media(
        &mut self,
        order: &maleicacid_tuner_hal2_demux::FilterCallbackOrder,
    ) -> Result<(), HalError> {
        if !matches!(order.event(), FilterEventDelivery::Media(_)) {
            return Ok(());
        }
        if let Some(demux) = self
            .issuing_filter_callback_demux(order)
            .and_then(|id| self.registry.demux_runtime_mut(id))
        {
            return demux
                .discard_owned_undelivered_media(order)
                .map_err(|error| demux_runtime_error_to_hal(&error));
        }
        Ok(())
    }

    fn filter_callback_owner_demux(
        &self,
        object_id: AidlObjectId,
        object_generation: AidlObjectGeneration,
        filter_id: i32,
    ) -> Result<Option<DemuxRuntimeId>, HalError> {
        let Some(entry) = self
            .object_table
            .live_entry_for_runtime(AidlObjectKind::Filter, LedgerId(i64::from(filter_id)))
        else {
            return Ok(None);
        };
        if entry.object_id != object_id || entry.generation != object_generation {
            return Ok(None);
        }
        self.registry
            .filter(FilterRuntimeId(filter_id))
            .map(|filter| Some(DemuxRuntimeId(filter.owner_demux_id)))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "live filter registry entry is missing during callback delivery",
                )
            })
    }

    fn validate_callback_snapshot_origin(
        &self,
        snapshot: &FilterEventDeliverySnapshot,
    ) -> Result<(), HalError> {
        #[cfg(feature = "aidl-service-test-support")]
        if matches!(
            snapshot.delivery,
            FilterCallbackSnapshotDelivery::Fixture(_)
        ) {
            return Ok(());
        }
        if snapshot
            .origin
            .as_ref()
            .is_some_and(|origin| self.registry.owns_callback_snapshot_origin(origin))
        {
            Ok(())
        } else {
            Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "callback配送票の発行元が一致しません",
            ))
        }
    }

    /// 現行ownerのgateで通常通知の可否、保留、必要なstartIdを一度に判断する。
    /// 明示的なデータ境界を越えたsnapshotは復活させない。
    pub fn plan_filter_callback_dispatch(
        &self,
        snapshot: &FilterEventDeliverySnapshot,
    ) -> Result<FilterCallbackDispatchPlan, HalError> {
        self.validate_callback_snapshot_origin(snapshot)?;
        if matches!(snapshot.event(), FilterEventDelivery::StartId(_)) {
            return Ok(FilterCallbackDispatchPlan::Ready);
        }
        let Some(order) = snapshot.callback_order() else {
            return Ok(FilterCallbackDispatchPlan::Stale);
        };
        let Some(demux_id) = self.filter_callback_owner_demux(
            snapshot.object_id,
            snapshot.generation,
            snapshot.filter_id,
        )?
        else {
            return Ok(FilterCallbackDispatchPlan::Stale);
        };
        let demux = self.registry.demux_runtime(demux_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "live filter demux is missing",
            )
        })?;
        Ok(
            match demux
                .plan_filter_callback_order(order)
                .map_err(|error| demux_runtime_error_to_hal(&error))?
            {
                FilterCallbackOrderPlan::Ready => FilterCallbackDispatchPlan::Ready,
                FilterCallbackOrderPlan::Deferred => FilterCallbackDispatchPlan::Deferred,
                FilterCallbackOrderPlan::Stale => FilterCallbackDispatchPlan::Stale,
                FilterCallbackOrderPlan::StartId(start) => {
                    FilterCallbackDispatchPlan::StartId(FilterEventDeliverySnapshot {
                        origin: Some(self.registry.callback_snapshot_origin()),
                        object_id: snapshot.object_id,
                        generation: snapshot.generation,
                        filter_id: snapshot.filter_id,
                        delivery_generation: snapshot.delivery_generation,
                        delivery: FilterCallbackSnapshotDelivery::Start {
                            event: FilterEventDelivery::StartId(start.start_id()),
                            receipt: start,
                        },
                    })
                }
            },
        )
    }
    /// trueは既存gateの保留移管成立、falseは失効票の精算完了。
    pub fn defer_filter_callback_snapshot(
        &mut self,
        snapshot: FilterEventDeliverySnapshot,
    ) -> Result<bool, FilterCallbackDeferError> {
        if let Err(error) = self.validate_callback_snapshot_origin(&snapshot) {
            return Err(FilterCallbackDeferError::ForeignOwner {
                error,
                snapshot: Box::new(snapshot),
            });
        }
        if snapshot.has_callback_order()
            && matches!(
                snapshot.event(),
                FilterEventDelivery::Section { .. } | FilterEventDelivery::Pes { .. }
            )
        {
            let validation_error = match self.filter_callback_owner_demux(
                snapshot.object_id,
                snapshot.generation,
                snapshot.filter_id,
            ) {
                Ok(Some(id)) if self.registry.demux_runtime(id).is_none() => {
                    Some(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "live filter demux is missing",
                    ))
                }
                Err(error) => Some(error),
                _ => None,
            };
            let FilterCallbackSnapshotDelivery::Ordinary(order) = snapshot.delivery else {
                return Ok(false);
            };
            let deferred = self.defer_issued_length_callback(order);
            return match validation_error {
                None => deferred,
                Some(primary) => fail_after_cleanup(
                    "Filter長さ通知の所有者照合と保留移管がともに失敗しました",
                    primary,
                    deferred.map(|_| ()),
                ),
            }
            .map_err(FilterCallbackDeferError::Failed);
        }
        let demux_id = match self.filter_callback_owner_demux(
            snapshot.object_id,
            snapshot.generation,
            snapshot.filter_id,
        ) {
            Ok(Some(id)) => id,
            result => {
                return self
                    .discard_undelivered_filter_media_after_validation(
                        &snapshot,
                        result.map(|_| ()),
                    )
                    .map(|()| false)
                    .map_err(FilterCallbackDeferError::Failed);
            }
        };
        let Some(demux) = self.registry.demux_runtime_mut(demux_id) else {
            return self
                .discard_undelivered_filter_media_after_validation(
                    &snapshot,
                    Err(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "live filter demux is missing",
                    )),
                )
                .map(|()| false)
                .map_err(FilterCallbackDeferError::Failed);
        };
        let FilterEventDeliverySnapshot {
            origin,
            object_id,
            generation,
            filter_id,
            delivery_generation,
            delivery,
        } = snapshot;
        let FilterCallbackSnapshotDelivery::Ordinary(order) = delivery else {
            return Ok(false);
        };
        let (order, defer_error) = match demux.defer_filter_callback_order(order) {
            Ok(maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome::Deferred) => {
                return Ok(true)
            }
            Ok(maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome::Unconsumed(order)) => {
                (order, None)
            }
            Err(failure) => {
                let (error, order) = failure.into_parts();
                (order, Some(demux_runtime_error_to_hal(&error)))
            }
        };
        let cleanup = self.discard_undelivered_filter_media(&FilterEventDeliverySnapshot {
            origin,
            object_id,
            generation,
            filter_id,
            delivery_generation,
            delivery: FilterCallbackSnapshotDelivery::Ordinary(order),
        });
        match defer_error {
            None => cleanup.map(|()| false),
            Some(primary) => fail_after_cleanup(
                "Filter配送票の保留移管と未配送回収がともに失敗しました",
                primary,
                cleanup,
            ),
        }
        .map_err(FilterCallbackDeferError::Failed)
    }

    fn callback_delivery_admission(
        &self,
        snapshot: &FilterEventDeliverySnapshot,
    ) -> Result<Option<maleicacid_tuner_hal2_demux::FilterCallbackAdmission>, HalError> {
        self.validate_callback_snapshot_origin(snapshot)?;
        let Some(demux_id) = self.filter_callback_owner_demux(
            snapshot.object_id,
            snapshot.generation,
            snapshot.filter_id,
        )?
        else {
            return Ok(None);
        };
        let demux = self.registry.demux_runtime(demux_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "live filter demux is missing",
            )
        })?;
        match &snapshot.delivery {
            FilterCallbackSnapshotDelivery::Ordinary(order) => {
                demux.filter_callback_admission(order)
            }
            FilterCallbackSnapshotDelivery::Start { receipt, .. } => {
                demux.filter_start_callback_admission(receipt)
            }
            #[cfg(feature = "aidl-service-test-support")]
            FilterCallbackSnapshotDelivery::Fixture(_) => return Ok(None),
        }
        .map_err(|error| demux_runtime_error_to_hal(&error))
    }

    pub fn begin_filter_callback_delivery(
        runtime: &Arc<Mutex<Self>>,
        snapshot: &FilterEventDeliverySnapshot,
    ) -> Result<Option<FilterCallbackDeliveryPermit>, HalError> {
        let (admission, origin) = {
            let runtime = Self::lock_shared(runtime.as_ref(), "filter callback admission")?;
            let Some(admission) = runtime.callback_delivery_admission(snapshot)? else {
                return Ok(None);
            };
            (admission, runtime.registry.callback_snapshot_origin())
        };
        // 他のcallbackの終了待ちにservice lockを保持しない。flushも配送完了を待たない。
        let Some(gate) = admission.acquire().map_err(|error| {
            demux_runtime_error_to_hal(&DemuxRuntimeError::queue_runtime_error(
                snapshot.filter_id,
                error,
            ))
        })?
        else {
            return Ok(None);
        };
        let permit = FilterCallbackDeliveryPermit {
            origin,
            gate,
            object_id: snapshot.object_id,
            object_generation: snapshot.generation,
            filter_id: snapshot.filter_id,
        };
        if Self::lock_shared(runtime.as_ref(), "filter callback delivery validation")?
            .filter_callback_delivery_ready(&permit)?
        {
            Ok(Some(permit))
        } else {
            Ok(None)
        }
    }

    fn filter_callback_delivery_demux(
        &self,
        permit: &FilterCallbackDeliveryPermit,
    ) -> Result<Option<&maleicacid_tuner_hal2_demux::DemuxRuntime>, HalError> {
        self.validate_callback_permit_origin(permit)?;
        let Some(demux_id) = self.filter_callback_owner_demux(
            permit.object_id,
            permit.object_generation,
            permit.filter_id,
        )?
        else {
            return Ok(None);
        };
        self.registry
            .demux_runtime(demux_id)
            .map(Some)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "live filter demux is missing",
                )
            })
    }

    fn filter_callback_delivery_ready(
        &self,
        permit: &FilterCallbackDeliveryPermit,
    ) -> Result<bool, HalError> {
        let Some(demux) = self.filter_callback_delivery_demux(permit)? else {
            return Ok(false);
        };
        demux
            .filter_callback_delivery_ready(permit.filter_id, &permit.gate)
            .map_err(|error| demux_runtime_error_to_hal(&error))
    }

    /// callback直前の再照合と開始の確定。旧配送・重複・未確定IDの後続を送らない。
    pub fn begin_filter_callback_delivery_call(
        &self,
        permit: &mut FilterCallbackDeliveryPermit,
    ) -> Result<bool, HalError> {
        let Some(demux) = self.filter_callback_delivery_demux(permit)? else {
            return Ok(false);
        };
        demux
            .begin_callback_delivery_call(permit.filter_id, &mut permit.gate, &[])
            .map_err(|error| demux_runtime_error_to_hal(&error))
    }

    /// 同一Filterの通常通知を一回のBinder呼出しで送る場合、全票を同じ開始確定に含める。
    pub fn begin_filter_callback_batch_call(
        &self,
        permit: &mut FilterCallbackDeliveryPermit,
        batch: &[FilterEventDeliverySnapshot],
    ) -> Result<bool, HalError> {
        let Some(demux) = self.filter_callback_delivery_demux(permit)? else {
            return Ok(false);
        };
        if batch.iter().any(|snapshot| {
            snapshot.object_id != permit.object_id
                || snapshot.generation != permit.object_generation
                || snapshot.filter_id != permit.filter_id
        }) {
            return Ok(false);
        }
        if let [snapshot] = batch {
            let Some(order) = snapshot.callback_order() else {
                return Ok(false);
            };
            return demux
                .begin_callback_delivery_call(
                    permit.filter_id,
                    &mut permit.gate,
                    std::slice::from_ref(&order),
                )
                .map_err(|error| demux_runtime_error_to_hal(&error));
        }
        let orders: Option<Vec<_>> = batch
            .iter()
            .map(FilterEventDeliverySnapshot::callback_order)
            .collect();
        match orders {
            Some(orders) if !orders.is_empty() => demux
                .begin_callback_delivery_call(permit.filter_id, &mut permit.gate, &orders)
                .map_err(|error| demux_runtime_error_to_hal(&error)),
            _ => Ok(false),
        }
    }

    fn validate_callback_permit_origin(
        &self,
        permit: &FilterCallbackDeliveryPermit,
    ) -> Result<(), HalError> {
        if self.registry.owns_callback_snapshot_origin(&permit.origin) {
            Ok(())
        } else {
            Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "callback配送権限の発行元が一致しません",
            ))
        }
    }

    /// 実Binder呼出し前の失敗は未配送Mediaの回収を妨げない。
    pub fn fail_filter_callback_before_call(
        &self,
        permit: FilterCallbackDeliveryPermit,
    ) -> Result<bool, FilterCallbackCompletionRejection> {
        let demux = match self.filter_callback_delivery_demux(&permit) {
            Ok(Some(demux)) => demux,
            Ok(None) => return Ok(false),
            Err(error) => return Err(FilterCallbackCompletionRejection::new(error, permit)),
        };
        permit.complete(|filter_id, gate| demux.fail_callback_before_call(filter_id, gate))
    }

    /// 成功したcallbackだけを確定する。Binder失敗時はpermitを破棄して次の配送に譲る。
    pub fn commit_filter_callback_delivery(
        &mut self,
        permit: FilterCallbackDeliveryPermit,
    ) -> Result<(), FilterCallbackCompletionRejection> {
        if let Err(error) = self.validate_callback_permit_origin(&permit) {
            return Err(FilterCallbackCompletionRejection::new(error, permit));
        }
        let demux_id = match self.filter_callback_owner_demux(
            permit.object_id,
            permit.object_generation,
            permit.filter_id,
        ) {
            Ok(Some(id)) => id,
            Ok(None) => return Ok(()),
            Err(error) => return Err(FilterCallbackCompletionRejection::new(error, permit)),
        };
        let Some(demux) = self.registry.demux_runtime_mut(demux_id) else {
            return Err(FilterCallbackCompletionRejection::new(
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "live filter demux is missing",
                ),
                permit,
            ));
        };
        permit.complete(|filter_id, gate| demux.commit_callback_delivery(filter_id, gate))
    }
}

#[cfg(any(test, feature = "aidl-service-test-support"))]
fn packet_with_payload(pid: u16, payload_unit_start: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    let mut packet = [0xffu8; TS_PACKET_SIZE];
    packet[0] = 0x47;
    packet[1] = ((pid >> 8) as u8) & 0x1f;
    if payload_unit_start {
        packet[1] |= 0x40;
    }
    packet[2] = pid as u8;
    let adaptation_len = TS_PACKET_SIZE - 5 - payload.len();
    packet[3] = 0x30;
    packet[4] = adaptation_len as u8;
    if adaptation_len > 0 {
        packet[5] = 0;
    }
    let payload_offset = 5 + adaptation_len;
    packet[payload_offset..payload_offset + payload.len()].copy_from_slice(payload);
    packet
}

#[cfg(any(test, feature = "aidl-service-test-support"))]
fn push_and_project(
    runtime: &mut TunerServiceRuntime,
    demux_id: i32,
    packet: &[u8; TS_PACKET_SIZE],
) -> (PipelineReport, Vec<FilterEventDeliverySnapshot>) {
    use maleicacid_tuner_hal2_demux::ValidatedPacketIngressRequest;
    let validated = ValidatedTsPacket::validate(packet).expect("test TS packet is valid");
    let mut report = runtime
        .registry
        .demux_runtime_mut(DemuxRuntimeId(demux_id))
        .expect("test demux runtime exists")
        .push_validated_ts_packet_from_typed_request(ValidatedPacketIngressRequest::new(
            &validated,
            TsInputOrigin::frontend(1),
        ));
    let snapshots = runtime
        .filter_event_delivery_snapshots(std::slice::from_mut(&mut report), &mut BTreeSet::new())
        .expect("試験のfilter event投影は成功する必要があります");
    (report, snapshots)
}

#[cfg(any(test, feature = "aidl-service-test-support"))]
fn callback_test_audio_pes() -> Vec<u8> {
    // 48kHz AAC-LCの13byte ADTSを4個、PTS=90000の同じPESへ格納する。
    let mut pes = vec![0, 0, 1, 0xc0, 0, 60, 0x80, 0x80, 5, 0x21, 0, 5, 0xbf, 0x21];
    for _ in 0..4 {
        pes.extend_from_slice(&[0xff, 0xf8, 0x4c, 0x80, 1, 0xa0, 0, 0, 0, 1, 2, 3, 4]);
    }
    pes
}

#[cfg(test)]
mod raw_filter_event_projection_tests {
    use super::*;
    use maleicacid_tuner_hal2_demux::{
        FilterConfigKind, FilterStatusEvent, PesSettings, PipelineGeneratedEvent, SectionCondition,
        SectionConditionKind, ValidatedPacketIngressRequest,
    };

    #[test]
    fn final_reference_record_survives_until_runtime_cleanup() {
        for last_reference in [false, true] {
            let (mut runtime, demux_id, filter_id) = configured_raw_filter(
                FilterOpenType::TsAudio,
                0x101,
                FilterConfigKind::TsAv(maleicacid_tuner_hal2_demux::AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            );
            let packet = packet_with_payload(0x101, true, &callback_test_audio_pes());
            let (_, media) = push_and_project(&mut runtime, demux_id, &packet);
            assert!(media
                .iter()
                .any(|snapshot| matches!(snapshot.event(), FilterEventDelivery::Media(_))));
            let object_id = AidlObjectId(20_000 + i64::from(filter_id));
            if last_reference {
                runtime
                    .finalize_filter_av_release_state_after_last_reference(
                        object_id,
                        AidlObjectGeneration(1),
                    )
                    .unwrap();
                assert!(
                    runtime
                        .object_table
                        .entry(object_id)
                        .unwrap()
                        .last_reference_ended
                );
            }
            // 最終参照の通知とは別の試行で登録解除しても、保持義務の判断を失わない。
            runtime
                .transact_unregister_filter_runtime(filter_id)
                .unwrap();
            assert_eq!(
                runtime
                    .release_only_filter_av_backings
                    .contains_key(&filter_id),
                !last_reference
            );
            assert_eq!(
                runtime.release_only_filter_types.contains_key(&filter_id),
                !last_reference
            );
            // 登録解除が先行し、lifecycleの終端化前に最終参照が終了しても回収する。
            runtime
                .finalize_filter_av_release_state_after_last_reference(
                    object_id,
                    AidlObjectGeneration(1),
                )
                .unwrap();
            assert!(!runtime
                .release_only_filter_av_backings
                .contains_key(&filter_id));
            assert!(!runtime.release_only_filter_types.contains_key(&filter_id));
        }
    }

    fn configured_raw_filter(
        open_type: FilterOpenType,
        pid: i32,
        kind: FilterConfigKind,
    ) -> (TunerServiceRuntime, i32, i32) {
        configured_raw_filter_in(TunerServiceRuntime::new(), open_type, pid, kind)
    }

    fn configured_raw_filter_in(
        runtime: TunerServiceRuntime,
        open_type: FilterOpenType,
        pid: i32,
        kind: FilterConfigKind,
    ) -> (TunerServiceRuntime, i32, i32) {
        configured_raw_filter_in_with_capacity(runtime, open_type, pid, kind, 4096)
    }

    fn configured_raw_filter_in_with_capacity(
        mut runtime: TunerServiceRuntime,
        open_type: FilterOpenType,
        pid: i32,
        kind: FilterConfigKind,
        buffer_size: i32,
    ) -> (TunerServiceRuntime, i32, i32) {
        let demux = runtime
            .transact_allocate_demux_runtime()
            .expect("test demux allocation succeeds");
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .expect("test filter allocation succeeds");
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &OpenFilterRequest {
                    open_type,
                    buffer_size,
                    callback_present: true,
                },
            )
            .expect("test filter registration succeeds");
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                FilterConfig {
                    open_type,
                    tpid: pid,
                    kind,
                },
            )
            .expect("test filter configuration succeeds");
        runtime
            .transact_start_filter_runtime(filter.id.0)
            .expect("test filter start succeeds");
        let demux_object_id = AidlObjectId(10_000 + i64::from(demux.id.0));
        runtime
            .object_table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: demux_object_id,
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(i64::from(demux.id.0)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("test demux object registration succeeds");
        runtime
            .object_table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(20_000 + i64::from(filter.id.0)),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(i64::from(filter.id.0)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Demux {
                    demux: demux_object_id,
                    generation: AidlObjectGeneration(1),
                },
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("test filter object registration succeeds");
        (runtime, demux.id.0, filter.id.0)
    }

    fn assert_data_ready_without_typed_event(snapshots: &[FilterEventDeliverySnapshot]) {
        assert!(snapshots.iter().any(|snapshot| {
            snapshot.event().clone() == FilterEventDelivery::Status(FilterStatusEvent::DataReady)
        }));
        assert!(!snapshots.iter().any(|snapshot| {
            matches!(
                snapshot.event().clone(),
                FilterEventDelivery::Section { .. } | FilterEventDelivery::Pes { .. }
            )
        }));
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn dvr_configure_only_depends_on_target_queue() {
        use maleicacid_tuner_hal2_domain_request::DvrDataFormat;
        #[derive(Clone, Copy)]
        enum Fault {
            None,
            Filter,
            Peer,
            Target,
        }
        for (kind, configure_kind, peer_kind) in [
            (
                DvrOpenKind::Record,
                DvrConfigureKind::Record,
                DvrOpenKind::Playback,
            ),
            (
                DvrOpenKind::Playback,
                DvrConfigureKind::Playback,
                DvrOpenKind::Record,
            ),
        ] {
            for reconfigure in [false, true] {
                for fault in [Fault::None, Fault::Filter, Fault::Peer, Fault::Target] {
                    let (mut runtime, demux_id, filter_id) = configured_raw_filter(
                        FilterOpenType::TsSection,
                        0x123,
                        FilterConfigKind::TsSection {
                            check_crc: false,
                            repeat: true,
                            raw: false,
                            length_field_bits: 12,
                            condition: SectionCondition {
                                kind: SectionConditionKind::SectionBits,
                                filter: Vec::new(),
                                mask: Vec::new(),
                                mode: Vec::new(),
                                table_id: None,
                                version: None,
                            },
                        },
                    );
                    let mut register = |kind| {
                        let id = runtime.allocate_dvr_runtime(demux_id).unwrap().id.0;
                        runtime
                            .register_demux_dvr_runtime(
                                demux_id,
                                id,
                                &OpenDvrRequest {
                                    kind,
                                    buffer_size: 4096,
                                },
                                true,
                            )
                            .unwrap();
                        id
                    };
                    let target = register(kind);
                    let peer = register(peer_kind);
                    let request = DvrConfigureRequest {
                        kind: configure_kind,
                        status_mask: 1,
                        low_threshold_bytes: 188,
                        high_threshold_bytes: 376,
                        data_format: DvrDataFormat::Ts,
                        packet_size: 188,
                    };
                    if reconfigure {
                        runtime
                            .configure_dvr_runtime_request(target, request)
                            .unwrap();
                        runtime.transact_start_dvr_runtime(target).unwrap();
                        runtime.transact_stop_dvr_runtime(target).unwrap();
                    }
                    let demux = runtime
                        .registry_mut_for_test()
                        .demux_runtime_mut(DemuxRuntimeId(demux_id))
                        .unwrap();
                    let before = demux.dvr_snapshot(target).unwrap();
                    let before_peer = demux.dvr_snapshot(peer).unwrap();
                    match fault {
                        Fault::None => {}
                        Fault::Filter => demux.poison_filter_producer_gate_for_test(filter_id),
                        Fault::Peer => demux.poison_dvr_epoch_for_test(peer),
                        Fault::Target => demux.poison_dvr_epoch_for_test(target),
                    }
                    let result = runtime.configure_dvr_runtime_request(target, request);
                    let demux = runtime
                        .registry()
                        .demux_runtime(DemuxRuntimeId(demux_id))
                        .unwrap();
                    let after = demux.dvr_snapshot(target).unwrap();
                    assert_eq!(demux.dvr_snapshot(peer).unwrap(), before_peer);
                    if matches!(fault, Fault::Target) {
                        assert!(
                            matches!(result, Err(HalError::QueueEpochLockPoisoned { .. })),
                            "{result:?}"
                        );
                        assert_eq!(after, before);
                    } else {
                        result.unwrap();
                        assert_eq!(after.generation, before.generation + 1);
                        assert_eq!(
                            after.state,
                            maleicacid_tuner_hal2_demux::DvrRuntimeState::Configured
                        );
                        assert_eq!(
                            (
                                after.status_mask,
                                after.low_threshold_bytes,
                                after.high_threshold_bytes,
                                after.packet_size
                            ),
                            (1, 188, 376, Some(188))
                        );
                        assert_eq!(
                            after.attached_record_filters,
                            before.attached_record_filters
                        );
                        assert_eq!(demux.rollback_snapshot_count_for_test(), 0);
                    }
                }
            }
        }
    }

    #[test]
    fn section_event_projects_unsigned_table_id_version_and_number() {
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsSection,
            0x123,
            FilterConfigKind::TsSection {
                check_crc: false,
                repeat: true,
                raw: false,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: Vec::new(),
                    mask: Vec::new(),
                    mode: Vec::new(),
                    table_id: None,
                    version: None,
                },
            },
        );
        // 0xc8は符号付きbyteへ変換せず、table_id=200として渡す。
        let section = [
            0xc8,
            0xb0,
            0x09,
            0x12,
            0x34,
            0xc0 | (7 << 1) | 1,
            5,
            9,
            0,
            0,
            0,
            0,
        ];
        let mut payload = vec![0];
        payload.extend_from_slice(&section);
        let (_report, snapshots) = push_and_project(
            &mut runtime,
            demux_id,
            &packet_with_payload(0x123, true, &payload),
        );
        assert!(snapshots.iter().any(|snapshot| {
            snapshot.filter_id == filter_id
                && matches!(
                    snapshot.event().clone(),
                    FilterEventDelivery::Section {
                        data_length: 12,
                        table_id: 200,
                        version: 7,
                        section_num: 5,
                    }
                )
        }));
    }

    #[test]
    fn short_section_event_keeps_table_id_and_zero_undefined_fields() {
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsSection,
            0x123,
            FilterConfigKind::TsSection {
                check_crc: false,
                repeat: true,
                raw: false,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: Vec::new(),
                    mask: Vec::new(),
                    mode: Vec::new(),
                    table_id: None,
                    version: None,
                },
            },
        );
        // TDTはsyntax_indicator=0のためversion/section_numberを持たない。
        let section = [0x70, 0x30, 0x05, 0, 0, 0, 0, 0];
        let mut payload = vec![0];
        payload.extend_from_slice(&section);
        let (_report, snapshots) = push_and_project(
            &mut runtime,
            demux_id,
            &packet_with_payload(0x123, true, &payload),
        );
        assert!(snapshots.iter().any(|snapshot| {
            snapshot.filter_id == filter_id
                && matches!(
                    snapshot.event().clone(),
                    FilterEventDelivery::Section {
                        data_length: 8,
                        table_id: 0x70,
                        version: 0,
                        section_num: 0,
                    }
                )
        }));
    }

    #[test]
    fn raw_section_fmq_commit_projects_data_ready_without_typed_event() {
        let pid = 0x0123;
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsSection,
            pid,
            FilterConfigKind::TsSection {
                check_crc: false,
                repeat: true,
                raw: true,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: Vec::new(),
                    mask: Vec::new(),
                    mode: Vec::new(),
                    table_id: None,
                    version: None,
                },
            },
        );
        // raw + isCheckCrc=false はreserved bitsをsemantic rejectせず、
        // pointer/section_lengthでframingした生バイト列を配送する。
        let section = [0x7f, 0x00, 0x05, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        let mut payload = vec![0x00];
        payload.extend_from_slice(&section);

        let (report, snapshots) = push_and_project(
            &mut runtime,
            demux_id,
            &packet_with_payload(pid as u16, true, &payload),
        );

        assert!(report
            .observations()
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::SectionPayloadReady {
                    filter_id: event_filter_id,
                    raw: true,
                    bytes,
                    ..
                } if *event_filter_id == filter_id && bytes.as_slice() == section.as_slice()
            )));
        assert_data_ready_without_typed_event(&snapshots);
    }

    fn attach_test_raw_chain(
        runtime: &mut TunerServiceRuntime,
        demux_id: i32,
        filter_id: i32,
        pid: i32,
        depth: usize,
    ) -> (i32, Option<i32>) {
        let mut top = filter_id;
        let mut leaf_source = None;
        for _ in 0..depth {
            let source_id = runtime.allocate_filter_runtime(demux_id).unwrap().id.0;
            runtime
                .register_demux_filter_runtime(
                    demux_id,
                    source_id,
                    &OpenFilterRequest {
                        open_type: FilterOpenType::TsRaw,
                        buffer_size: 4096,
                        callback_present: false,
                    },
                )
                .unwrap();
            runtime
                .configure_filter_runtime_request(
                    source_id,
                    FilterConfig {
                        open_type: FilterOpenType::TsRaw,
                        tpid: pid,
                        kind: FilterConfigKind::TsRaw,
                    },
                )
                .unwrap();
            runtime.transact_stop_filter_runtime(top).unwrap();
            runtime
                .set_filter_data_source_non_null(demux_id, top, source_id)
                .unwrap();
            runtime.start_filter_runtime(source_id).unwrap();
            runtime.start_filter_runtime(top).unwrap();
            if leaf_source.is_none() {
                leaf_source = Some(source_id);
            }
            top = source_id;
        }
        (top, leaf_source)
    }

    #[test]
    fn configured_restart_notification_survives_input_and_filter_boundaries() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        let pid = 0x100;
        let config = FilterConfig {
            open_type: FilterOpenType::TsPes,
            tpid: pid,
            kind: FilterConfigKind::TsPes(PesSettings {
                stream_id: 0xffff,
                raw: false,
            }),
        };
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3];
        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            Flush,
            SourceRemove,
            SourceStopStart,
            SourceConfigure,
            StreamBoundary,
            Disconnect,
        }
        for depth in [2, 3, 1, 0] {
            for boundary in [
                Boundary::Flush,
                Boundary::SourceRemove,
                Boundary::SourceStopStart,
                Boundary::SourceConfigure,
                Boundary::StreamBoundary,
                Boundary::Disconnect,
            ] {
                if depth == 0
                    && matches!(
                        boundary,
                        Boundary::SourceRemove | Boundary::SourceConfigure | Boundary::Disconnect
                    )
                {
                    continue;
                }
                for already_notified in [false, true] {
                    let (mut runtime, demux_id, filter_id) =
                        configured_raw_filter(config.open_type, pid, config.kind.clone());
                    let (top, _) =
                        attach_test_raw_chain(&mut runtime, demux_id, filter_id, pid, depth);
                    runtime.transact_stop_filter_runtime(filter_id).unwrap();
                    runtime
                        .configure_filter_runtime_request(filter_id, config.clone())
                        .unwrap();
                    let shared = Arc::new(Mutex::new(runtime));
                    let mut runtime = shared.lock().unwrap();
                    let pending = |runtime: &TunerServiceRuntime| {
                        runtime
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .pending_filter_start_id(filter_id)
                            .unwrap()
                    };
                    assert_eq!(pending(&runtime), Some(1));
                    let event_types = |snapshots: Vec<FilterEventDeliverySnapshot>| {
                        snapshots
                            .into_iter()
                            .filter(|s| s.filter_id == filter_id)
                            .filter_map(|s| match s.event().clone() {
                                FilterEventDelivery::StartId(id) => Some(id),
                                FilterEventDelivery::Pes { .. } => Some(0),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    };
                    let packet = |cc| {
                        let mut p = packet_with_payload(pid as u16, true, &pes);
                        p[3] |= cc;
                        p
                    };
                    if already_notified {
                        runtime.start_filter_runtime(filter_id).unwrap();
                        let (_, snapshots) = push_and_project(&mut runtime, demux_id, &packet(0));
                        let start = snapshots
                            .iter()
                            .find(|item| {
                                item.filter_id == filter_id
                                    && item.event().clone() == FilterEventDelivery::StartId(1)
                            })
                            .unwrap();
                        drop(runtime);
                        complete_callback_for_test(&shared, start);
                        runtime = shared.lock().unwrap();
                        assert_eq!(event_types(snapshots), [1, 0]);
                        runtime.transact_stop_filter_runtime(filter_id).unwrap();
                    }
                    match boundary {
                        Boundary::Flush => QueueCleanupUseCase::filter(&mut runtime, top)
                            .execute()
                            .unwrap(),
                        Boundary::SourceRemove => {
                            runtime.unregister_filter_runtime(top).unwrap();
                        }
                        Boundary::SourceStopStart => {
                            if depth > 0 {
                                runtime.transact_stop_filter_runtime(top).unwrap();
                                runtime.start_filter_runtime(top).unwrap();
                            }
                        }
                        Boundary::SourceConfigure => {
                            runtime.transact_stop_filter_runtime(top).unwrap();
                            runtime
                                .configure_filter_runtime_request(
                                    top,
                                    FilterConfig {
                                        open_type: FilterOpenType::TsRaw,
                                        tpid: pid,
                                        kind: FilterConfigKind::TsRaw,
                                    },
                                )
                                .unwrap();
                            runtime.start_filter_runtime(top).unwrap();
                        }
                        Boundary::StreamBoundary => {
                            use maleicacid_tuner_hal2_demux::{
                                DemuxStreamBoundaryRequest, PipelineBoundaryReason,
                            };
                            let demux = runtime
                                .registry
                                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                .unwrap();
                            demux
                                .apply_stream_boundary_from_typed_request(
                                    DemuxStreamBoundaryRequest::new(
                                        PipelineBoundaryReason::TuneStart,
                                    ),
                                )
                                .unwrap();
                        }
                        Boundary::Disconnect => {
                            runtime
                                .disconnect_filter_data_source(demux_id, filter_id)
                                .unwrap();
                        }
                    }
                    assert_eq!(pending(&runtime), (!already_notified).then_some(1));
                    runtime.start_filter_runtime(filter_id).unwrap();
                    let (_, snapshots) = push_and_project(&mut runtime, demux_id, &packet(1));
                    if !already_notified {
                        let start = snapshots
                            .iter()
                            .find(|item| {
                                item.filter_id == filter_id
                                    && item.event().clone() == FilterEventDelivery::StartId(1)
                            })
                            .unwrap();
                        drop(runtime);
                        complete_callback_for_test(&shared, start);
                        runtime = shared.lock().unwrap();
                    }
                    assert_eq!(
                        event_types(snapshots),
                        if already_notified {
                            vec![0]
                        } else {
                            vec![1, 0]
                        },
                        "depth={depth}, boundary={boundary:?}, notified={already_notified}"
                    );
                    let (_, snapshots) = push_and_project(&mut runtime, demux_id, &packet(2));
                    assert_eq!(event_types(snapshots), [0]);
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn add_callback_test_filter(
        runtime: &mut TunerServiceRuntime,
        demux_id: i32,
        config: &FilterConfig,
        source: Option<i32>,
    ) -> i32 {
        let generation = AidlObjectGeneration(1);
        let demux_object_id = AidlObjectId(10_000 + i64::from(demux_id));
        let second = runtime.allocate_filter_runtime(demux_id).unwrap().id.0;
        runtime
            .register_demux_filter_runtime(
                demux_id,
                second,
                &OpenFilterRequest {
                    open_type: config.open_type,
                    buffer_size: 4096,
                    callback_present: true,
                },
            )
            .unwrap();
        runtime
            .configure_filter_runtime_request(second, config.clone())
            .unwrap();
        if let Some(source) = source {
            runtime
                .set_filter_data_source_non_null(demux_id, second, source)
                .unwrap();
        }
        runtime.start_filter_runtime(second).unwrap();
        runtime
            .object_table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(20_000 + i64::from(second)),
                generation,
                ledger_id: LedgerId(i64::from(second)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Demux {
                    demux: demux_object_id,
                    generation,
                },
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .unwrap();
        second
    }

    #[cfg(feature = "test-playback-fmq")]
    fn open_callback_test_playback(
        runtime: &mut TunerServiceRuntime,
        demux_id: i32,
    ) -> (i32, AidlObjectId) {
        open_callback_test_playback_with_capacity(runtime, demux_id, 4096)
    }

    #[cfg(feature = "test-playback-fmq")]
    fn open_callback_test_playback_with_capacity(
        runtime: &mut TunerServiceRuntime,
        demux_id: i32,
        buffer_size: i32,
    ) -> (i32, AidlObjectId) {
        use maleicacid_tuner_hal2_domain_request::{DvrDataFormat, OpenDvrRequest};
        let generation = AidlObjectGeneration(1);
        let demux_object_id = AidlObjectId(10_000 + i64::from(demux_id));
        let dvr_id = runtime.allocate_dvr_runtime(demux_id).unwrap().id.0;
        runtime
            .register_demux_dvr_runtime(
                demux_id,
                dvr_id,
                &OpenDvrRequest {
                    kind: DvrOpenKind::Playback,
                    buffer_size,
                },
                true,
            )
            .unwrap();
        runtime
            .configure_dvr_runtime_request(
                dvr_id,
                DvrConfigureRequest {
                    kind: DvrConfigureKind::Playback,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: TS_PACKET_SIZE as i64,
                    data_format: DvrDataFormat::Ts,
                    packet_size: TS_PACKET_SIZE as i64,
                },
            )
            .unwrap();
        runtime.transact_start_dvr_runtime(dvr_id).unwrap();
        let dvr_object_id = AidlObjectId(30_000 + i64::from(dvr_id));
        runtime
            .object_table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Dvr,
                object_id: dvr_object_id,
                generation,
                ledger_id: LedgerId(i64::from(dvr_id)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Demux {
                    demux: demux_object_id,
                    generation,
                },
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .unwrap();
        (dvr_id, dvr_object_id)
    }

    #[cfg(feature = "test-playback-fmq")]
    fn callback_test_input(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        demux_id: i32,
        dvr: Option<(i32, AidlObjectId)>,
        cc: u8,
    ) -> Vec<FilterEventDeliverySnapshot> {
        callback_test_payload(
            runtime,
            demux_id,
            dvr,
            cc,
            &[0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3],
        )
    }

    #[cfg(feature = "test-playback-fmq")]
    fn callback_test_payload(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        demux_id: i32,
        dvr: Option<(i32, AidlObjectId)>,
        cc: u8,
        payload: &[u8],
    ) -> Vec<FilterEventDeliverySnapshot> {
        let mut packet = packet_with_payload(0x100, true, payload);
        packet[3] |= cc;
        if let Some((dvr_id, object_id)) = dvr {
            runtime
                .lock()
                .unwrap()
                .registry
                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                .unwrap()
                .write_playback_dvr_queue_bytes_for_test(dvr_id, &packet)
                .unwrap();
            TunerServiceRuntime::consume_playback_dvr_for_object(
                runtime,
                object_id,
                AidlObjectGeneration(1),
            )
            .unwrap()
            .snapshots
        } else {
            push_and_project(&mut runtime.lock().unwrap(), demux_id, &packet).1
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn restart_callback_test_filter(
        runtime: &mut TunerServiceRuntime,
        id: i32,
        config: &FilterConfig,
    ) {
        runtime.transact_stop_filter_runtime(id).unwrap();
        runtime
            .configure_filter_runtime_request(id, config.clone())
            .unwrap();
        runtime.start_filter_runtime(id).unwrap();
    }

    #[cfg(feature = "test-playback-fmq")]
    fn start_id_snapshot(
        snapshots: &[FilterEventDeliverySnapshot],
        filter_id: i32,
        id: i32,
    ) -> &FilterEventDeliverySnapshot {
        snapshots
            .iter()
            .find(|s| {
                s.filter_id == filter_id && s.event().clone() == FilterEventDelivery::StartId(id)
            })
            .unwrap()
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn unprojectable_media_reclaimed_by_issuing_gate() {
        use crate::object_close_txn::{close_object_use_case, finish_simulated_public_close};
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

        for playback in [false, true] {
            for depth in 0..=2 {
                for delivered in [0, 1] {
                    for next_ts in [false, true] {
                        // 0:正常、1:Filter registry欠損、2:object table欠損、3:Closing中registry欠損
                        for fault in 0..=3 {
                            let config = FilterConfig {
                                open_type: FilterOpenType::TsAudio,
                                tpid: 0x100,
                                kind: FilterConfigKind::TsAv(AvSettings {
                                    is_passthrough: false,
                                    is_secure_memory: false,
                                }),
                            };
                            let (mut service, demux_id, filter_id) = configured_raw_filter(
                                config.open_type,
                                config.tpid,
                                config.kind.clone(),
                            );
                            attach_test_raw_chain(&mut service, demux_id, filter_id, 0x100, depth);
                            let healthy =
                                add_callback_test_filter(&mut service, demux_id, &config, None);
                            let dvr = playback
                                .then(|| open_callback_test_playback(&mut service, demux_id));
                            let runtime = Arc::new(Mutex::new(service));
                            let media: Vec<_> = callback_test_payload(
                                &runtime,
                                demux_id,
                                dvr,
                                0,
                                &callback_test_audio_pes(),
                            )
                            .into_iter()
                            .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                            .collect();
                            let (healthy_initial, mut media): (Vec<_>, Vec<_>) =
                                media.into_iter().partition(|s| s.filter_id() == healthy);
                            assert_eq!(healthy_initial.len(), 4);
                            assert_eq!(media.len(), 4);
                            let ids: Vec<_> = media
                                .iter()
                                .map(|s| match s.event() {
                                    FilterEventDelivery::Media(e) => e.data_id.0,
                                    // 直前の抽出でMediaだけを保存している。
                                    _ => unreachable!(),
                                })
                                .collect();
                            for snapshot in media.drain(..delivered) {
                                complete_callback_for_test(&runtime, &snapshot);
                            }
                            let object = AidlObjectId(20_000 + i64::from(filter_id));
                            let generation = AidlObjectGeneration(1);
                            let (close_plan, saved_registry, saved_object) = {
                                let mut service = runtime.lock().unwrap();
                                for snapshot in healthy_initial {
                                    service.defer_filter_callback_snapshot(snapshot).unwrap();
                                }
                                service.transact_stop_filter_runtime(filter_id).unwrap();
                                service
                                    .configure_filter_runtime_request(filter_id, config.clone())
                                    .unwrap();
                                for snapshot in media {
                                    service.defer_filter_callback_snapshot(snapshot).unwrap();
                                }
                                service.start_filter_runtime(filter_id).unwrap();
                                let close_plan = (fault == 3).then(|| {
                                    close_object_use_case(
                                        &mut service,
                                        object,
                                        generation,
                                        AidlObjectKind::Filter,
                                        AidlMethodCall::FilterClose,
                                    )
                                    .unwrap()
                                });
                                let saved_registry = (fault == 1 || fault == 3).then(|| {
                                    service
                                        .registry
                                        .unregister_filter(FilterRuntimeId(filter_id))
                                        .unwrap()
                                });
                                let saved_object = (fault == 2).then(|| {
                                    service.object_table.remove(object, generation).unwrap()
                                });
                                (close_plan, saved_registry, saved_object)
                            };
                            let result = if next_ts {
                                let mut packet =
                                    packet_with_payload(0x100, true, &callback_test_audio_pes());
                                packet[3] |= 1;
                                if let Some((dvr, object)) = dvr {
                                    runtime
                                        .lock()
                                        .unwrap()
                                        .registry
                                        .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                        .unwrap()
                                        .write_playback_dvr_queue_bytes_for_test(dvr, &packet)
                                        .unwrap();
                                    TunerServiceRuntime::consume_playback_dvr_for_object(
                                        &runtime, object, generation,
                                    )
                                    .map(|batch| batch.snapshots)
                                } else {
                                    let mut service = runtime.lock().unwrap();
                                    let validated = ValidatedTsPacket::validate(&packet).unwrap();
                                    let mut report = service
                                        .registry
                                        .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                        .unwrap()
                                        .push_validated_ts_packet_from_typed_request(
                                            ValidatedPacketIngressRequest::new(
                                                &validated,
                                                TsInputOrigin::frontend(1),
                                            ),
                                        );
                                    service.filter_event_delivery_snapshots(
                                        std::slice::from_mut(&mut report),
                                        &mut BTreeSet::new(),
                                    )
                                }
                            } else {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .poll_filter_delay_delivery()
                                    .map(|batch| batch.snapshots)
                            };
                            let ready = if fault == 1 || fault == 3 {
                                let FilterCallbackBatchFailure { error, snapshots } =
                                    result.unwrap_err();
                                assert_eq!(
                                    error,
                                    HalError::internal(
                                        HalInternalKind::InvariantViolation,
                                        "event配送準備中にlive filter registry entryがありません"
                                    )
                                );
                                snapshots
                            } else {
                                result.unwrap()
                            };
                            let context = format!("playback={playback} depth={depth} delivered={delivered} next_ts={next_ts} fault={fault}");
                            let actual_media = ready
                                .iter()
                                .filter(|s| {
                                    s.filter_id() == filter_id
                                        && matches!(s.event(), FilterEventDelivery::Media(_))
                                })
                                .count();
                            let flow = runtime
                                .lock()
                                .unwrap()
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .av_flow_diagnostic_snapshot(filter_id)
                                .unwrap();
                            if fault == 0 {
                                assert!(actual_media >= 4 - delivered, "{context}");
                                for snapshot in &ready {
                                    deliver_current_for_test(&runtime, snapshot);
                                }
                                assert_eq!(flow.discarded_undelivered, 0, "{context}");
                            } else {
                                assert_eq!(actual_media, 0, "{context}");
                                assert_eq!(flow.active_event_local, delivered, "{context}");
                                assert_eq!(flow.active_bytes, 13 * delivered, "{context}");
                                assert!(
                                    flow.discarded_undelivered >= (4 - delivered) as u64,
                                    "{context}"
                                );
                                // 健全側の次TS通知は失敗時も返る。
                                assert_eq!(
                                    ready
                                        .iter()
                                        .filter(|s| s.filter_id() == healthy
                                            && matches!(s.event(), FilterEventDelivery::Media(_)))
                                        .count(),
                                    if next_ts { 8 } else { 4 },
                                    "{context}"
                                );
                                for snapshot in &ready {
                                    if snapshot.filter_id() == healthy {
                                        deliver_current_for_test(&runtime, snapshot);
                                    }
                                }
                                let mut service = runtime.lock().unwrap();
                                // 欠損を試験fixture側で戻し、通常のclose経路で解放後の状態を確認する。
                                if let Some(entry) = saved_registry {
                                    service.registry.register_filter(entry).unwrap();
                                }
                                if let Some(entry) = saved_object {
                                    service.object_table.insert(entry).unwrap();
                                }
                                let plan = close_plan.unwrap_or_else(|| {
                                    close_object_use_case(
                                        &mut service,
                                        object,
                                        generation,
                                        AidlObjectKind::Filter,
                                        AidlMethodCall::FilterClose,
                                    )
                                    .unwrap()
                                });
                                finish_simulated_public_close(&mut service, plan).unwrap();
                                assert_eq!(
                                    service
                                        .release_only_filter_av_backings
                                        .get(&filter_id)
                                        .map(|backing| backing
                                            .diagnostic_snapshot()
                                            .active_event_local)
                                        .unwrap_or(0),
                                    delivered,
                                    "{context}"
                                );
                                for (index, data_id) in ids.into_iter().enumerate() {
                                    assert_eq!(
                                        service
                                            .release_filter_av_handle_for_any_lifecycle(
                                                object,
                                                generation,
                                                AvHandleReleaseDescriptor::Empty,
                                                data_id,
                                            )
                                            .is_ok(),
                                        index < delivered,
                                        "{context}"
                                    );
                                }
                                assert!(
                                    !service
                                        .release_only_filter_av_backings
                                        .contains_key(&filter_id),
                                    "{context}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn source_boundary_diagnostic_preserves_downstream_gate_poison() {
        use crate::object_method_use_case::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError};
        use maleicacid_tuner_hal2_demux::{
            AvSettings, DemuxRuntimeError, DemuxRuntimeErrorKind, FilterSourceConnectRequest,
            FilterSourceDisconnectRequest, QueueRuntimeError, QueueRuntimeErrorKind,
            QueueRuntimeLockKind, SourceBoundaryOutcome, SourceBoundaryStep,
        };
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, FilterSetDataSourceRequest};

        for disconnect in [false, true] {
            for fault in 0..5 {
                if disconnect && fault == 3 {
                    continue;
                }
                let setup = || {
                    let (mut service, demux_id, leaf) = configured_raw_filter(
                        if fault == 4 {
                            FilterOpenType::TsAudio
                        } else {
                            FilterOpenType::TsPes
                        },
                        0x100,
                        if fault == 4 {
                            FilterConfigKind::TsAv(AvSettings {
                                is_passthrough: false,
                                is_secure_memory: false,
                            })
                        } else {
                            FilterConfigKind::TsPes(PesSettings {
                                stream_id: 0xe0,
                                raw: false,
                            })
                        },
                    );
                    let (top, sink) = attach_test_raw_chain(
                        &mut service,
                        demux_id,
                        leaf,
                        0x100,
                        usize::from(disconnect) + usize::from(fault != 4),
                    );
                    let sink = if fault == 4 { leaf } else { sink.unwrap() };
                    let source = if disconnect {
                        top
                    } else {
                        let source = service.allocate_filter_runtime(demux_id).unwrap().id.0;
                        service
                            .register_demux_filter_runtime(
                                demux_id,
                                source,
                                &OpenFilterRequest {
                                    open_type: FilterOpenType::TsRaw,
                                    buffer_size: 4096,
                                    callback_present: false,
                                },
                            )
                            .unwrap();
                        service
                            .configure_filter_runtime_request(
                                source,
                                FilterConfig {
                                    open_type: FilterOpenType::TsRaw,
                                    tpid: if fault == 3 { 0x101 } else { 0x100 },
                                    kind: FilterConfigKind::TsRaw,
                                },
                            )
                            .unwrap();
                        source
                    };
                    // AIDLの公開入口を通すため、同一Demux所有の生存objectを登録する。
                    for filter_id in [sink, source] {
                        if filter_id == leaf {
                            continue;
                        }
                        service
                            .object_table
                            .insert(RuntimeObjectEntry {
                                last_reference_ended: false,
                                object_kind: AidlObjectKind::Filter,
                                object_id: AidlObjectId(20_000 + i64::from(filter_id)),
                                generation: AidlObjectGeneration(1),
                                ledger_id: LedgerId(i64::from(filter_id)),
                                ledger_generation: LedgerGeneration(1),
                                owner: RuntimeOwnerRelation::Demux {
                                    demux: AidlObjectId(10_000 + i64::from(demux_id)),
                                    generation: AidlObjectGeneration(1),
                                },
                                lifecycle: RuntimeObjectLifecycle::Live,
                            })
                            .unwrap();
                    }
                    service.transact_stop_filter_runtime(sink).unwrap();
                    let demux = service
                        .registry
                        .demux_runtime_mut(DemuxRuntimeId(demux_id))
                        .unwrap();
                    match fault {
                        1 => demux.poison_filter_producer_gate_for_test(leaf),
                        2 => demux.close_filter_producer_gate_for_test(leaf),
                        4 => assert!(demux.remove_filter_av_backing_for_test(leaf)),
                        _ => {}
                    }
                    (service, demux_id, leaf, sink, source)
                };
                let (mut direct, demux_id, leaf, sink, source) = setup();
                let demux = direct
                    .registry
                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                    .unwrap();
                let (direct_report, direct_result) = if disconnect {
                    demux.disconnect_filter_source_from_typed_request(
                        FilterSourceDisconnectRequest::new(sink),
                    )
                } else {
                    let (report, result) = demux.set_filter_source_non_null_from_typed_request(
                        FilterSourceConnectRequest::new(sink, source),
                    );
                    (report, result.map(|_| ()))
                };
                let (service, public_demux, public_leaf, public_sink, public_source) = setup();
                assert_eq!(
                    (public_demux, public_leaf, public_sink, public_source),
                    (demux_id, leaf, sink, source)
                );
                let runtime = Arc::new(Mutex::new(service));
                let sink_object = AidlObjectId(20_000 + i64::from(sink));
                let source_object = AidlObjectId(20_000 + i64::from(source));
                let generation = AidlObjectGeneration(1);
                let result = ObjectMethodUseCase::execute_after_live(
                    &runtime,
                    sink_object,
                    generation,
                    AidlObjectKind::Filter,
                    || -> Result<_, HalError> {
                        Ok((
                            if disconnect {
                                AidlMethodCall::FilterSetDataSourceToDemuxInput
                            } else {
                                AidlMethodCall::FilterSetDataSource(FilterSetDataSourceRequest {
                                    source_filter_id: source_object.0,
                                    source_filter_generation: generation.0,
                                })
                            },
                            (),
                        ))
                    },
                    |service, dispatch, ()| {
                        if disconnect {
                            service.disconnect_filter_data_source_for_object(
                                sink_object,
                                generation,
                                dispatch,
                            )
                        } else {
                            service
                                .set_filter_data_source_for_object(
                                    sink_object,
                                    generation,
                                    source_object,
                                    generation,
                                    dispatch,
                                )
                                .map(|_| ())
                        }
                    },
                );
                let service = runtime.lock().unwrap();
                let diagnostics = service.demux_transaction_diagnostics();
                let public_snapshot = service
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .unwrap()
                    .filter_snapshot(sink)
                    .unwrap();
                let direct_snapshot = demux.filter_snapshot(sink).unwrap();
                assert_eq!(public_snapshot.source, direct_snapshot.source);
                assert_eq!(
                    public_snapshot.source_relation_generation,
                    direct_snapshot.source_relation_generation
                );
                assert_eq!(public_snapshot.state, direct_snapshot.state);
                if fault == 0 {
                    direct_result.unwrap();
                    result.unwrap();
                    assert!(diagnostics.records().is_empty());
                    continue;
                }
                let direct_error = direct_result.unwrap_err();
                let ObjectMethodUseCaseBuildError::Runtime(public_error) = result.unwrap_err()
                else {
                    panic!("公開Filter操作の失敗を保持すること");
                };
                let [DemuxTransactionDiagnosticRecord::SourceBoundary {
                    demux_id: recorded_demux,
                    sink_filter_id,
                    source_filter_id,
                    report,
                    error,
                    ..
                }] = diagnostics.records()
                else {
                    panic!("source boundary失敗の型付き診断を1件記録すること");
                };
                assert_eq!(
                    (*recorded_demux, *sink_filter_id, *source_filter_id),
                    (demux_id, sink, (!disconnect).then_some(source))
                );
                assert_eq!(&direct_report, report);
                assert_eq!(&public_error, error);
                if fault == 1 {
                    let assert_poison = |failure: &DemuxRuntimeError, hal: &HalError| {
                        assert_eq!(failure.id, Some(leaf));
                        let DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
                            QueueRuntimeError {
                                kind:
                                    QueueRuntimeErrorKind::GateLockPoisoned {
                                        lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                                        poison_count,
                                        counter_saturated,
                                        producer_release,
                                        drain_rollback,
                                    },
                                ..
                            },
                        ) = failure.kind
                        else {
                            panic!("実際のgate汚染を保持すること");
                        };
                        assert!(poison_count > 0);
                        assert_eq!(
                            *hal,
                            HalError::FilterGateLockPoisoned {
                                filter_id: Some(leaf),
                                poison_count,
                                counter_saturated,
                                producer_release,
                                drain_rollback,
                            }
                        );
                    };
                    assert_poison(&direct_error, error.primary_error());
                    assert_poison(
                        direct_error.isolation_error().unwrap(),
                        error.cleanup_error().unwrap(),
                    );
                    assert!(error.cleanup_error().unwrap().cleanup_error().is_none());
                    assert!(matches!(
                        report.outcome(),
                        SourceBoundaryOutcome::Isolated {
                            step: SourceBoundaryStep::StreamBoundary,
                            ..
                        }
                    ));
                } else {
                    assert!(direct_error.isolation_error().is_none());
                    assert!(error.cleanup_error().is_none());
                    if fault == 2 {
                        assert!(matches!(error, HalError::Internal { .. }));
                    } else if fault == 4 {
                        assert_eq!(
                            error,
                            &HalError::AvBackingFailure {
                                filter_id: Some(leaf)
                            }
                        );
                        assert_eq!(direct_error.kind, DemuxRuntimeErrorKind::AvBackingFailure);
                        assert!(matches!(
                            report.outcome(),
                            SourceBoundaryOutcome::Failed {
                                step: SourceBoundaryStep::ValidateQueue,
                                ..
                            }
                        ));
                    } else {
                        assert!(matches!(error, HalError::InvalidArgument { .. }));
                        assert!(matches!(
                            report.outcome(),
                            SourceBoundaryOutcome::Failed {
                                step: SourceBoundaryStep::ValidatePid,
                                ..
                            }
                        ));
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn flush_diagnostic_preserves_actual_downstream_isolation_failure() {
        use maleicacid_tuner_hal2_demux::{
            FilterRuntimeOperationOutcome, FilterRuntimeOperationStep,
        };
        for fault in 0..4 {
            let (mut service, demux_id, sink) = configured_raw_filter(
                FilterOpenType::TsPes,
                0x100,
                FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xe0,
                    raw: false,
                }),
            );
            let (source, _) = attach_test_raw_chain(&mut service, demux_id, sink, 0x100, 1);
            service.transact_stop_filter_runtime(sink).unwrap();
            service.transact_stop_filter_runtime(source).unwrap();
            let demux = service
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap();
            if fault == 3 {
                demux.poison_filter_producer_gate_for_test(source);
            } else if fault != 0 {
                demux.close_filter_producer_gate_for_test(source);
            }
            if fault == 2 {
                demux.poison_filter_producer_gate_for_test(sink);
            }
            let result =
                crate::queue_cleanup_use_case::QueueCleanupUseCase::filter(&mut service, source)
                    .execute();
            let diagnostics = service.demux_transaction_diagnostics();
            if fault == 0 {
                result.unwrap();
                assert!(diagnostics.records().is_empty());
                continue;
            }
            let public_error = result.unwrap_err();
            let [DemuxTransactionDiagnosticRecord::FilterRuntimeOperation {
                filter_id,
                report,
                error,
                ..
            }] = diagnostics.records()
            else {
                panic!("flush失敗診断を1件記録すること")
            };
            assert_eq!(*filter_id, source);
            if fault == 3 {
                assert!(
                    matches!(public_error.primary_error(), HalError::FilterGateLockPoisoned { filter_id: Some(id), .. } if *id == source)
                );
            } else {
                assert!(matches!(
                    public_error.primary_error(),
                    HalError::Internal { .. }
                ));
            }
            let Some(FilterRuntimeOperationOutcome::Isolated {
                failed_step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                cleanup_error,
            }) = report.outcome()
            else {
                panic!("実際の隔離結果を報告すること")
            };
            use maleicacid_tuner_hal2_demux::FilterRuntimeOperationStepOutcome;
            assert_eq!(report.steps().len(), 3);
            assert_eq!(
                report.steps()[0],
                FilterRuntimeOperationStepOutcome::Succeeded(
                    FilterRuntimeOperationStep::ValidateState
                )
            );
            assert_eq!(
                report.steps()[1],
                FilterRuntimeOperationStepOutcome::Succeeded(
                    FilterRuntimeOperationStep::SourceGenerationPrepare
                )
            );
            assert!(matches!(
                report.steps()[2],
                FilterRuntimeOperationStepOutcome::Failed {
                    step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                    ..
                }
            ));
            if fault == 1 {
                assert!(cleanup_error.is_none());
                assert!(public_error.cleanup_error().is_none());
                assert!(error.cleanup_error().is_none());
            } else {
                let expected = if fault == 3 { source } else { sink };
                assert_eq!(cleanup_error.as_ref().unwrap().id, Some(expected));
                assert_eq!(&public_error, error);
                assert!(
                    matches!(error.cleanup_error(), Some(HalError::FilterGateLockPoisoned { filter_id: Some(id), .. }) if *id == expected)
                );
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn assert_child_unregister_preserves_actual_downstream_failure_and_isolation(record: bool) {
        use crate::diagnostics::DemuxUnregisterTarget;
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeErrorKind, DvrRuntimeOperationRequest, FilterRuntimeOperationRequest,
            QueueRuntimeError, QueueRuntimeErrorKind, QueueRuntimeLockKind, RecordIndexSettings,
        };
        use maleicacid_tuner_hal2_domain_request::DvrDataFormat;
        let pid = 0x123;
        for fault in 0..5 {
            let setup = || {
                let (mut runtime, demux_id, leaf) = if record {
                    configured_raw_filter(
                        FilterOpenType::TsRecord,
                        pid,
                        FilterConfigKind::TsRecord(RecordIndexSettings {
                            ts_index_mask:
                                maleicacid_tuner_hal2_demux::DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                            sc_index_type: maleicacid_tuner_hal2_demux::RECORD_SC_TYPE_NONE,
                            sc_index_mask: 0,
                        }),
                    )
                } else {
                    configured_raw_filter(
                        FilterOpenType::TsPes,
                        pid,
                        FilterConfigKind::TsPes(PesSettings {
                            stream_id: 0xe0,
                            raw: false,
                        }),
                    )
                };
                let target = if record {
                    let dvr = runtime.allocate_dvr_runtime(demux_id).unwrap().id;
                    runtime
                        .register_demux_dvr_runtime(
                            demux_id,
                            dvr.0,
                            &OpenDvrRequest {
                                kind: DvrOpenKind::Record,
                                buffer_size: 4096,
                            },
                            true,
                        )
                        .unwrap();
                    runtime
                        .configure_dvr_runtime_request(
                            dvr.0,
                            DvrConfigureRequest {
                                kind: DvrConfigureKind::Record,
                                status_mask: 0,
                                low_threshold_bytes: 0,
                                high_threshold_bytes: TS_PACKET_SIZE as i64,
                                data_format: DvrDataFormat::Ts,
                                packet_size: TS_PACKET_SIZE as i64,
                            },
                        )
                        .unwrap();
                    runtime.attach_dvr_filter(dvr.0, leaf).unwrap();
                    DemuxUnregisterTarget::Dvr(dvr)
                } else {
                    let (root, _) = attach_test_raw_chain(&mut runtime, demux_id, leaf, pid, 2);
                    DemuxUnregisterTarget::Filter(FilterRuntimeId(root))
                };
                // 独立したMedia割当ては局所削除失敗ではなく後続の全体隔離でだけ回収される。
                let audio = (fault >= 3).then(|| {
                    use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
                    let audio = add_callback_test_filter(
                        &mut runtime,
                        demux_id,
                        &FilterConfig {
                            open_type: FilterOpenType::TsAudio,
                            tpid: 0x100,
                            kind: FilterConfigKind::TsAv(AvSettings {
                                is_passthrough: false,
                                is_secure_memory: false,
                            }),
                        },
                        None,
                    );
                    let (_, snapshots) = push_and_project(
                        &mut runtime,
                        demux_id,
                        &packet_with_payload(0x100, true, &callback_test_audio_pes()),
                    );
                    let media = snapshots
                        .into_iter()
                        .filter(|snapshot| {
                            matches!(snapshot.event(), FilterEventDelivery::Media(_))
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(media.len(), 4);
                    if fault == 3 {
                        let FilterEventDelivery::Media(event) = media[2].event() else {
                            panic!("実AV配送票であること");
                        };
                        runtime
                            .release_filter_av_handle_for_any_lifecycle(
                                media[2].object_id(),
                                media[2].generation(),
                                AvHandleReleaseDescriptor::Empty,
                                event.data_id.0,
                            )
                            .unwrap();
                    }
                    for snapshot in media {
                        assert!(runtime.defer_filter_callback_snapshot(snapshot).unwrap());
                    }
                    audio
                });
                let demux = runtime
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .unwrap();
                match fault {
                    1 | 3 | 4 => demux.close_filter_producer_gate_for_test(leaf),
                    2 => demux.poison_filter_producer_gate_for_test(leaf),
                    _ => {}
                }
                (runtime, demux_id, leaf, target, audio)
            };
            // 同じ構成の独立したDemuxを直接操作し、サービス境界で情報が変質しないか照合する。
            let (mut direct, direct_demux, direct_leaf, direct_target, direct_audio) = setup();
            let demux = direct
                .registry
                .demux_runtime_mut(DemuxRuntimeId(direct_demux))
                .unwrap();
            let direct_result = match direct_target {
                DemuxUnregisterTarget::Filter(id) => demux
                    .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(id.0))
                    .map(|_| ()),
                DemuxUnregisterTarget::Dvr(id) => {
                    demux.remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(id.0))
                }
            };
            let (mut runtime, demux_id, leaf, target, audio) = setup();
            assert_eq!(
                (demux_id, leaf, target, audio),
                (direct_demux, direct_leaf, direct_target, direct_audio)
            );
            let result = match target {
                DemuxUnregisterTarget::Filter(id) => runtime
                    .unregister_filter_runtime(id.0)
                    .map(|removed| removed.is_some()),
                DemuxUnregisterTarget::Dvr(id) => runtime
                    .unregister_dvr_runtime(id.0)
                    .map(|removed| removed.is_some()),
            };
            let records = runtime.demux_transaction_diagnostics();
            let demux = runtime
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap();
            let registry_present = match target {
                DemuxUnregisterTarget::Filter(id) => runtime.registry.filter(id).is_some(),
                DemuxUnregisterTarget::Dvr(id) => runtime.registry.dvr(id).is_some(),
            };
            if fault == 0 {
                direct_result.unwrap();
                assert!(result.unwrap());
                assert!(records.records().is_empty());
                assert!(!registry_present);
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                continue;
            }
            assert!(registry_present);
            assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
            let direct_error = direct_result.unwrap_err();
            let public_error = result.unwrap_err();
            let [DemuxTransactionDiagnosticRecord::ChildUnregister {
                demux_id: recorded_demux,
                target: recorded_target,
                runtime_error,
                error,
                ..
            }] = records.records()
            else {
                panic!("登録解除失敗の型付き診断を1件記録すること");
            };
            assert_eq!((*recorded_demux, *recorded_target), (demux_id, target));
            if fault == 3 {
                assert_eq!(runtime_error.primary_error(), direct_error.primary_error());
                assert!(direct_error.isolation_error().is_none());
                assert_eq!(
                    runtime_error.isolation_error(),
                    Some(&DemuxRuntimeError::av_backing_failure(audio.unwrap()))
                );
                assert_eq!(
                    public_error.cleanup_error(),
                    Some(&HalError::AvBackingFailure { filter_id: audio })
                );
                assert!(matches!(
                    public_error.primary_error(),
                    HalError::CleanupFailed { .. }
                ));
                assert_eq!(
                    demux
                        .av_flow_diagnostic_snapshot(audio.unwrap())
                        .unwrap()
                        .active_event_local,
                    0
                );
                continue;
            }
            if let Some(audio) = audio {
                assert_eq!(
                    demux
                        .av_flow_diagnostic_snapshot(audio)
                        .unwrap()
                        .active_event_local,
                    0
                );
            }
            assert_eq!(runtime_error, &direct_error);
            assert_eq!(runtime_error.id, Some(leaf));
            assert_eq!(error, &public_error);
            if matches!(fault, 1 | 4) {
                assert_eq!(
                    runtime_error.kind,
                    DemuxRuntimeErrorKind::QueueRuntimeFailure
                );
                assert!(runtime_error.isolation_error().is_none());
                assert!(matches!(public_error, HalError::CleanupFailed { .. }));
                assert!(public_error.cleanup_error().is_none());
            } else {
                let assert_poison = |failure: &maleicacid_tuner_hal2_demux::DemuxRuntimeError,
                                     hal: &HalError| {
                    assert_eq!(failure.id, Some(leaf));
                    let DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(QueueRuntimeError {
                        kind:
                            QueueRuntimeErrorKind::GateLockPoisoned {
                                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                                poison_count,
                                counter_saturated,
                                producer_release,
                                drain_rollback,
                            },
                        ..
                    }) = failure.kind
                    else {
                        panic!("実際のgate汚染を保持すること");
                    };
                    assert!(poison_count > 0);
                    assert_eq!(
                        *hal,
                        HalError::FilterGateLockPoisoned {
                            filter_id: Some(leaf),
                            poison_count,
                            counter_saturated,
                            producer_release,
                            drain_rollback,
                        }
                    );
                };
                assert_poison(runtime_error, public_error.primary_error());
                assert_poison(
                    runtime_error.isolation_error().unwrap(),
                    public_error.cleanup_error().unwrap(),
                );
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn unregister_records_own_gate_failure_before_removing_filter() {
        use crate::diagnostics::DemuxUnregisterTarget;
        use maleicacid_tuner_hal2_demux::FilterRuntimeState;
        for (open_type, kind) in [
            (FilterOpenType::TsRaw, FilterConfigKind::TsRaw),
            (
                FilterOpenType::TsPes,
                FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xe0,
                    raw: false,
                }),
            ),
        ] {
            for poison in [false, true] {
                let (mut service, demux_id, id) =
                    configured_raw_filter(open_type, 0x100, kind.clone());
                if poison {
                    service
                        .registry
                        .demux_runtime(DemuxRuntimeId(demux_id))
                        .unwrap()
                        .poison_filter_producer_gate_for_test(id);
                }
                let result = service.unregister_filter_runtime(id);
                let diagnostics = service.demux_transaction_diagnostics();
                let demux = service
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .unwrap();
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                if poison {
                    let returned = result.unwrap_err();
                    assert!(
                        matches!(returned, HalError::FilterGateLockPoisoned { filter_id: Some(target), .. } if target == id)
                    );
                    let [DemuxTransactionDiagnosticRecord::ChildUnregister {
                        demux_id: owner,
                        target,
                        runtime_error,
                        error,
                        ..
                    }] = diagnostics.records()
                    else {
                        panic!("準備中の登録解除失敗を1件記録すること");
                    };
                    assert_eq!(
                        (*owner, *target),
                        (demux_id, DemuxUnregisterTarget::Filter(FilterRuntimeId(id)))
                    );
                    assert_eq!(runtime_error.id, Some(id));
                    assert!(runtime_error.isolation_error().is_none());
                    assert_eq!(error, &returned);
                    assert!(service.registry.filter(FilterRuntimeId(id)).is_some());
                    assert_eq!(
                        demux.filter_snapshot(id).unwrap().state,
                        FilterRuntimeState::Started
                    );
                } else {
                    assert!(result.unwrap().is_some());
                    assert!(diagnostics.records().is_empty());
                    assert!(service.registry.filter(FilterRuntimeId(id)).is_none());
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn source_unregister_preserves_actual_downstream_failure_and_isolation() {
        assert_child_unregister_preserves_actual_downstream_failure_and_isolation(false);
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn record_dvr_unregister_preserves_actual_downstream_failure_and_isolation() {
        assert_child_unregister_preserves_actual_downstream_failure_and_isolation(true);
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn same_settings_reconfigure_preserves_primary_without_fabricating_rollback() {
        use maleicacid_tuner_hal2_demux::{
            FilterConfigureOutcome, FilterConfigureStep, FilterRuntimeState,
        };
        let config = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        for fault in 0..3 {
            let (mut service, demux_id, filter_id) =
                configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
            service.transact_stop_filter_runtime(filter_id).unwrap();
            let demux = service
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap();
            match fault {
                1 => demux.close_filter_producer_gate_for_test(filter_id),
                2 => demux.poison_filter_producer_gate_for_test(filter_id),
                _ => {}
            }
            let result = service.configure_filter_runtime_request(filter_id, config.clone());
            let diagnostic = service.demux_transaction_diagnostics();
            let demux = service
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap();
            let filter = demux.filter_snapshot(filter_id).unwrap();
            if fault == 0 {
                result.unwrap();
                assert!(diagnostic.records().is_empty());
                assert_eq!(filter.state, FilterRuntimeState::Stopped);
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                continue;
            }
            assert_eq!(filter.state, FilterRuntimeState::Failed);
            let [DemuxTransactionDiagnosticRecord::FilterConfigure {
                report,
                error: primary,
                ..
            }] = diagnostic.records()
            else {
                panic!("設定失敗の診断を1件報告すること");
            };
            assert_eq!(
                report.steps(),
                &[
                    FilterConfigureStep::ValidateState,
                    FilterConfigureStep::ValidateSettings,
                    FilterConfigureStep::ValidateCallbackDelivery,
                    FilterConfigureStep::QuarantineAfterValidationFailure,
                ]
            );
            let Some(FilterConfigureOutcome::QuarantinedBeforeCommit {
                failed_step: FilterConfigureStep::ValidateCallbackDelivery,
                cleanup_error,
            }) = report.outcome()
            else {
                panic!("設定変更前の隔離結果を報告すること");
            };
            let public = result.unwrap_err();
            if fault == 1 {
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                assert!(cleanup_error.is_none());
                assert_eq!(&public, primary);
                assert!(public.cleanup_error().is_none());
            } else {
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                assert_eq!(public.primary_error(), primary);
                assert!(matches!(
                    public.primary_error(),
                    HalError::FilterGateLockPoisoned { .. }
                ));
                let cleanup =
                    TunerServiceRuntime::map_filter_runtime_error(cleanup_error.as_ref().unwrap());
                assert_eq!(public.cleanup_error(), Some(&cleanup));
                assert!(matches!(cleanup, HalError::FilterGateLockPoisoned { .. }));
            }
        }
    }

    #[test]
    fn unprojected_media_cleanup_rejects_equal_ids_from_another_gate() {
        use maleicacid_tuner_hal2_demux::AvSettings;
        let config = FilterConfigKind::TsAv(AvSettings {
            is_passthrough: false,
            is_secure_memory: false,
        });
        let (mut a, da, fa) = configured_raw_filter(FilterOpenType::TsAudio, 0x100, config.clone());
        let (mut b, db, fb) = configured_raw_filter(FilterOpenType::TsAudio, 0x100, config);
        assert_eq!(fa, fb);
        assert_eq!(da, db);
        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        let (_, a_events) = push_and_project(&mut a, da, &packet);
        let (_, b_events) = push_and_project(&mut b, db, &packet);
        let media = |events: Vec<FilterEventDeliverySnapshot>| {
            events
                .into_iter()
                .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                .collect::<Vec<_>>()
        };
        let a_events = media(a_events);
        let b_events = media(b_events);
        assert_eq!(a_events.len(), 4);
        assert_eq!(b_events.len(), 4);
        for (a_event, b_event) in a_events.iter().zip(&b_events) {
            match (a_event.event(), b_event.event()) {
                (FilterEventDelivery::Media(a), FilterEventDelivery::Media(b)) => {
                    assert_eq!(a.data_id, b.data_id);
                }
                // 両方の入力は直前のmedia抽出でMediaに限定される。
                _ => unreachable!(),
            }
            b.discard_unprojected_filter_media(a_event.callback_order().unwrap())
                .unwrap();
        }
        let flow = |service: &TunerServiceRuntime| {
            service
                .registry
                .demux_runtime(DemuxRuntimeId(da))
                .unwrap()
                .av_flow_diagnostic_snapshot(fa)
                .unwrap()
        };
        assert_eq!(flow(&a).active_event_local, 4);
        assert_eq!(flow(&b).active_event_local, 4);
        // 正本の順序票を使えば回収できる。別gateへの試行では権限も消費しない。
        for event in &a_events {
            a.discard_unprojected_filter_media(event.callback_order().unwrap())
                .unwrap();
        }
        assert_eq!(flow(&a).active_event_local, 0);
        assert_eq!(flow(&b).active_event_local, 4);
    }

    fn add_duplicate_filter_gate_for_test(
        service: &mut TunerServiceRuntime,
        filter_id: i32,
        config: &FilterConfig,
        validated: &ValidatedTsPacket<'_>,
    ) -> (i32, PipelineReport) {
        use maleicacid_tuner_hal2_demux::{
            FilterRuntimeConfigureRequest, FilterRuntimeOperationRequest,
            FilterRuntimeRegistrationRequest,
        };
        // 独立gateに同じfilter IDを持たせる不変条件違反を注入する。
        let id = service.allocate_demux_runtime().unwrap().id.0;
        let wrong = service
            .registry
            .demux_runtime_mut(DemuxRuntimeId(id))
            .unwrap();
        wrong
            .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                filter_id,
                &OpenFilterRequest {
                    open_type: config.open_type,
                    buffer_size: 4096,
                    callback_present: true,
                },
                16,
            ))
            .unwrap();
        wrong
            .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                filter_id,
                config.clone(),
            ))
            .1
            .unwrap();
        wrong
            .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(filter_id))
            .unwrap();
        let report = wrong.push_validated_ts_packet_from_typed_request(
            ValidatedPacketIngressRequest::new(validated, TsInputOrigin::frontend(1)),
        );
        (id, report)
    }

    #[test]
    fn live_projection_rejects_wrong_registered_gate_with_equal_ids() {
        use crate::registry::FilterRegistryEntry;
        use maleicacid_tuner_hal2_demux::AvSettings;
        let config = FilterConfig {
            open_type: FilterOpenType::TsAudio,
            tpid: 0x100,
            kind: FilterConfigKind::TsAv(AvSettings {
                is_passthrough: false,
                is_secure_memory: false,
            }),
        };
        let make = || configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        let validated = ValidatedTsPacket::validate(&packet).unwrap();
        let push = |service: &mut TunerServiceRuntime, id| {
            service
                .registry
                .demux_runtime_mut(DemuxRuntimeId(id))
                .unwrap()
                .push_validated_ts_packet_from_typed_request(ValidatedPacketIngressRequest::new(
                    &validated,
                    TsInputOrigin::frontend(1),
                ))
        };
        let flow = |service: &TunerServiceRuntime, demux_id, filter_id| {
            service
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap()
                .av_flow_diagnostic_snapshot(filter_id)
                .unwrap()
        };
        for issuer_present in [false, true] {
            let (mut service, d1, filter_id) = make();
            let (d2, mut wrong_report) =
                add_duplicate_filter_gate_for_test(&mut service, filter_id, &config, &validated);
            let (mut foreign, df, ff) = make();
            assert_eq!(ff, filter_id);
            let mut report = if issuer_present {
                push(&mut service, d1)
            } else {
                push(&mut foreign, df)
            };
            let previous = service
                .registry
                .unregister_filter(FilterRuntimeId(filter_id))
                .unwrap();
            service
                .registry
                .register_filter(FilterRegistryEntry {
                    id: previous.id,
                    owner_demux_id: d2,
                })
                .unwrap();
            assert_eq!(flow(&service, d2, filter_id).active_event_local, 4);
            let snapshots = service
                .filter_event_delivery_snapshots(
                    std::slice::from_mut(&mut report),
                    &mut BTreeSet::new(),
                )
                .unwrap();
            assert!(snapshots.is_empty());
            assert_eq!(flow(&service, d2, filter_id).active_event_local, 4);
            assert_eq!(flow(&service, d1, filter_id).active_event_local, 0);
            assert_eq!(
                flow(&service, d1, filter_id).discarded_undelivered,
                if issuer_present { 4 } else { 0 }
            );
            assert_eq!(
                flow(&foreign, df, ff).active_event_local,
                if issuer_present { 0 } else { 4 }
            );
            // 現行登録先自身の通知は通常通り投影され、解放されない。
            let healthy = service
                .filter_event_delivery_snapshots(
                    std::slice::from_mut(&mut wrong_report),
                    &mut BTreeSet::new(),
                )
                .unwrap();
            assert_eq!(
                healthy
                    .iter()
                    .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                    .count(),
                4
            );
            assert_eq!(flow(&service, d2, filter_id).active_event_local, 4);
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn media_ticket_preserves_validation_and_actual_backing_recovery_errors() {
        use crate::registry::FilterRegistryEntry;
        use maleicacid_tuner_hal2_demux::AvSettings;

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Fault {
            None,
            MissingObject,
            MissingDemux,
        }
        let config = FilterConfigKind::TsAv(AvSettings {
            is_passthrough: false,
            is_secure_memory: false,
        });
        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        let object_missing = HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "未配送AVのobjectがありません",
        );
        let demux_missing = HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "owner demux runtimeが見つかりません",
        );
        for fault in [Fault::None, Fault::MissingObject, Fault::MissingDemux] {
            for backing_removed in [false, true] {
                // 通常の保留では割当て回収をしないため、deferは失効/登録簿異常のみに限る。
                for defer in [false, true] {
                    if fault == Fault::None && defer {
                        continue;
                    }
                    let (mut service, demux_id, filter_id) =
                        configured_raw_filter(FilterOpenType::TsAudio, 0x100, config.clone());
                    let backing_missing = HalError::AvBackingFailure {
                        filter_id: Some(filter_id),
                    };
                    let (_, snapshots) = push_and_project(&mut service, demux_id, &packet);
                    let mut media: Vec<_> = snapshots
                        .into_iter()
                        .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                        .collect();
                    assert_eq!(media.len(), 4);
                    let snapshot = media.remove(0);
                    let (object, generation) = (snapshot.object_id(), snapshot.generation());
                    if backing_removed {
                        // 実TSから確保したbackingを故障注入で欠損させる。実発行gateは残す。
                        assert!(service
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .remove_filter_av_backing_for_test(filter_id));
                    }
                    let primary = match fault {
                        Fault::None => None,
                        Fault::MissingObject => {
                            service.object_table.remove(object, generation).unwrap();
                            Some(object_missing.clone())
                        }
                        Fault::MissingDemux => {
                            service
                                .registry
                                .unregister_filter(FilterRuntimeId(filter_id))
                                .unwrap();
                            service
                                .registry
                                .register_filter(FilterRegistryEntry {
                                    id: FilterRuntimeId(filter_id),
                                    owner_demux_id: i32::MAX,
                                })
                                .unwrap();
                            Some(if defer {
                                HalError::internal(
                                    HalInternalKind::InvariantViolation,
                                    "live filter demux is missing",
                                )
                            } else {
                                demux_missing.clone()
                            })
                        }
                    };
                    let result = if defer {
                        service
                            .defer_filter_callback_snapshot(snapshot)
                            .map(|_| ())
                            .map_err(|error| {
                                let FilterCallbackDeferError::Failed(error) = error else {
                                    panic!("only owner-coupled settlement should fail");
                                };
                                error
                            })
                    } else {
                        service.discard_undelivered_filter_media(&snapshot)
                    };
                    match (primary, backing_removed) {
                        (None, false) => result.unwrap(),
                        (Some(primary), false) => assert_eq!(result.unwrap_err(), primary),
                        (None, true) => assert_eq!(result.unwrap_err(), backing_missing),
                        (Some(primary), true) => {
                            let error = result.unwrap_err();
                            assert_eq!(error.primary_error(), &primary, "{fault:?} defer={defer}");
                            assert_eq!(
                                error.cleanup_error(),
                                Some(&backing_missing),
                                "{fault:?} defer={defer}"
                            );
                        }
                    }
                    if !backing_removed {
                        assert_eq!(
                            service
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .av_flow_diagnostic_snapshot(filter_id)
                                .unwrap()
                                .active_event_local,
                            3
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projection_and_length_defer_preserve_same_ticket_cleanup_failure() {
        use maleicacid_tuner_hal2_demux::AvSettings;
        for backing_removed in [false, true] {
            let (mut service, demux_id, filter_id) = configured_raw_filter(
                FilterOpenType::TsAudio,
                0x100,
                FilterConfigKind::TsAv(AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            );
            let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
            let mut report = service
                .registry
                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                .unwrap()
                .push_validated_ts_packet_from_typed_request(ValidatedPacketIngressRequest::new(
                    &ValidatedTsPacket::validate(&packet).unwrap(),
                    TsInputOrigin::frontend(1),
                ));
            let order = report
                .take_callback_orders()
                .into_iter()
                .find(|order| matches!(order.event(), FilterEventDelivery::Media(_)))
                .unwrap();
            if backing_removed {
                assert!(service
                    .registry
                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                    .unwrap()
                    .remove_filter_av_backing_for_test(filter_id));
            }
            service
                .registry
                .unregister_filter(FilterRuntimeId(filter_id))
                .unwrap();
            let error = service
                .filter_order_delivery_snapshots([order], &mut BTreeSet::new(), None)
                .unwrap_err()
                .error;
            assert_eq!(
                error.primary_error(),
                &HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "event配送準備中にlive filter registry entryがありません"
                )
            );
            let backing_missing = HalError::AvBackingFailure {
                filter_id: Some(filter_id),
            };
            assert_eq!(
                error.cleanup_error(),
                backing_removed.then_some(&backing_missing)
            );
        }

        for section in [false, true] {
            let config = callback_test_config(section, false);
            let (payload, _) = callback_test_data(section, false);
            let packet = packet_with_payload(0x100, true, &payload);
            for poisoned in [false, true] {
                let (mut service, demux_id, filter_id) =
                    configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
                let (_, snapshots) = push_and_project(&mut service, demux_id, &packet);
                let snapshot = snapshots
                    .into_iter()
                    .find(|s| {
                        matches!(
                            s.event(),
                            FilterEventDelivery::Section { .. } | FilterEventDelivery::Pes { .. }
                        )
                    })
                    .unwrap();
                if poisoned {
                    service
                        .registry
                        .demux_runtime(DemuxRuntimeId(demux_id))
                        .unwrap()
                        .poison_filter_producer_gate_for_test(filter_id);
                }
                service
                    .registry
                    .unregister_filter(FilterRuntimeId(filter_id))
                    .unwrap();
                let FilterCallbackDeferError::Failed(error) = service
                    .defer_filter_callback_snapshot(snapshot)
                    .unwrap_err()
                else {
                    panic!("expected validation failure");
                };
                assert_eq!(
                    error.primary_error(),
                    &HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "live filter registry entry is missing during callback delivery"
                    )
                );
                if poisoned {
                    assert!(
                        matches!(error.cleanup_error(), Some(HalError::FilterGateLockPoisoned { filter_id: Some(id), .. }) if *id == filter_id)
                    );
                } else {
                    assert_eq!(error.cleanup_error(), None);
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projected_av_batch_recovery_retains_later_actual_failure() {
        use crate::registry::FilterRegistryEntry;
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};

        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        for replan in [false, true] {
            for fault in 0..3 {
                for missing in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
                    let (mut service, demux_id, audio) = configured_raw_filter(
                        FilterOpenType::TsAudio,
                        0x100,
                        FilterConfigKind::TsAv(AvSettings {
                            is_passthrough: false,
                            is_secure_memory: false,
                        }),
                    );
                    let healthy = add_callback_test_filter(
                        &mut service,
                        demux_id,
                        &callback_test_config(false, false),
                        None,
                    );
                    let (_, snapshots) = push_and_project(&mut service, demux_id, &packet);
                    let (mut media, healthy_events): (Vec<_>, Vec<_>) = snapshots
                        .into_iter()
                        .filter(|snapshot| snapshot.has_callback_order())
                        .partition(|snapshot| snapshot.filter_id() == audio);
                    media.retain(|snapshot| {
                        matches!(snapshot.event(), FilterEventDelivery::Media(_))
                    });
                    assert_eq!(media.len(), 4);
                    assert!(media
                        .windows(2)
                        .all(|pair| pair[0].immediately_precedes(&pair[1])));
                    let object = media[0].object_id();
                    let generation = media[0].generation();
                    if replan {
                        // 初回の投影・計画は正常に成立する。
                        assert!(matches!(
                            service.plan_filter_callback_dispatch(&media[0]).unwrap(),
                            FilterCallbackDispatchPlan::Ready
                                | FilterCallbackDispatchPlan::StartId(_)
                        ));
                    }
                    // 全位置の単独欠損に加え、最初と最後の2件を欠損させる。
                    for (index, snapshot) in media.iter().enumerate() {
                        if missing == Some(index) || (missing == Some(4) && matches!(index, 0 | 3))
                        {
                            let FilterEventDelivery::Media(event) = snapshot.event() else {
                                panic!("音声PESの実配送票を取得すること");
                            };
                            service
                                .release_filter_av_handle_for_any_lifecycle(
                                    object,
                                    generation,
                                    AvHandleReleaseDescriptor::Empty,
                                    event.data_id.0,
                                )
                                .unwrap();
                        }
                    }
                    let removed_object = if fault == 0 {
                        Some(service.object_table.remove(object, generation).unwrap())
                    } else {
                        None
                    };
                    let removed_filter = if fault != 0 {
                        Some(
                            service
                                .registry
                                .unregister_filter(FilterRuntimeId(audio))
                                .unwrap(),
                        )
                    } else {
                        None
                    };
                    if fault == 1 {
                        service
                            .registry
                            .register_filter(FilterRegistryEntry {
                                id: FilterRuntimeId(audio),
                                owner_demux_id: i32::MAX,
                            })
                            .unwrap();
                    }
                    let plan = service.plan_filter_callback_dispatch(&media[0]);
                    let prior = match plan {
                        Ok(FilterCallbackDispatchPlan::Stale) if fault == 0 => None,
                        Err(error) if fault != 0 => Some(error),
                        other => panic!("期待しない計画結果: {other:?}"),
                    };
                    let result = service.discard_undelivered_filter_media_batch(&media);
                    let recovery_error = result.err();
                    let expected_av = HalError::AvBackingFailure {
                        filter_id: Some(audio),
                    };
                    match fault {
                        0 | 1 => {
                            let primary = HalError::invalid_state(
                                HalInvalidStateKind::InvalidLifecycle,
                                if fault == 0 {
                                    "未配送AVのobjectがありません"
                                } else {
                                    "owner demux runtimeが見つかりません"
                                },
                            );
                            let error = recovery_error.as_ref().unwrap();
                            assert_eq!(error.primary_error(), &primary);
                            assert_eq!(error.cleanup_error(), missing.map(|_| &expected_av));
                        }
                        _ => assert_eq!(recovery_error, missing.map(|_| expected_av.clone())),
                    }
                    let mut result = prior.clone();
                    collect_filter_callback_av_recovery_result(
                        recovery_error.map_or(Ok(()), Err),
                        &mut result,
                    );
                    if let Some(expected) = prior {
                        let error = result.unwrap();
                        assert_eq!(error.primary_error(), &expected);
                        assert_eq!(error.cleanup_error(), missing.map(|_| &expected_av));
                    } else if let Some(error) = result {
                        assert_eq!(error.cleanup_error(), missing.map(|_| &expected_av));
                    } else {
                        panic!("object欠損は主因を保持すること");
                    }
                    assert_eq!(
                        service
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .av_flow_diagnostic_snapshot(audio)
                            .unwrap()
                            .active_event_local,
                        0
                    );
                    // 障害側の登録だけを戻し、正常側の通知が配送できることを確認する。
                    if let Some(entry) = removed_object {
                        service.object_table.insert(entry).unwrap();
                    }
                    if let Some(entry) = removed_filter {
                        if fault == 1 {
                            service
                                .registry
                                .unregister_filter(FilterRuntimeId(audio))
                                .unwrap();
                        }
                        service.registry.register_filter(entry).unwrap();
                    }
                    let runtime = Arc::new(Mutex::new(service));
                    let mut healthy_count = 0;
                    for event in &healthy_events {
                        if event.filter_id() == healthy
                            && matches!(event.event(), FilterEventDelivery::Pes { .. })
                        {
                            deliver_current_for_test(&runtime, event);
                            healthy_count += 1;
                        }
                    }
                    assert_eq!(healthy_count, 1);
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn callback_batch_retains_later_actual_av_recovery_failure() {
        use maleicacid_tuner_hal2_demux::{
            AvHandleReleaseDescriptor, AvHandleReleaseOutcome, AvSettings,
            FilterAvHandleReleaseRequest,
        };

        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        let validated = ValidatedTsPacket::validate(&packet).unwrap();
        for poll in [false, true] {
            for earlier_extraction in [false, true] {
                if earlier_extraction && !poll {
                    continue;
                }
                for missing_object in [false, true] {
                    for missing in [None, Some(0), Some(1), Some(2), Some(3)] {
                        let (mut service, demux_id, audio) = configured_raw_filter(
                            FilterOpenType::TsAudio,
                            0x100,
                            FilterConfigKind::TsAv(AvSettings {
                                is_passthrough: false,
                                is_secure_memory: false,
                            }),
                        );
                        let healthy = add_callback_test_filter(
                            &mut service,
                            demux_id,
                            &callback_test_config(false, false),
                            None,
                        );
                        let earlier = earlier_extraction.then(|| {
                            add_callback_test_filter(
                                &mut service,
                                demux_id,
                                &callback_test_config(true, false),
                                None,
                            )
                        });
                        let demux = service
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap();
                        let mut report = demux.push_validated_ts_packet_from_typed_request(
                            ValidatedPacketIngressRequest::new(
                                &validated,
                                TsInputOrigin::frontend(1),
                            ),
                        );
                        let orders = report.take_callback_orders();
                        let media_ids: Vec<_> = orders
                            .iter()
                            .filter_map(|order| match order.event() {
                                FilterEventDelivery::Media(descriptor)
                                    if order.filter_id() == audio =>
                                {
                                    Some(descriptor.data_id)
                                }
                                _ => None,
                            })
                            .collect();
                        assert_eq!(media_ids.len(), 4);
                        if let Some(index) = missing {
                            let data_id = media_ids[index];
                            assert_eq!(
                                demux
                                    .release_filter_av_handle_from_typed_request(
                                        FilterAvHandleReleaseRequest::new(
                                            audio,
                                            AvHandleReleaseDescriptor::Empty,
                                            data_id.0
                                        ),
                                    )
                                    .unwrap(),
                                AvHandleReleaseOutcome::AllocationReleased { data_id }
                            );
                        }
                        let mut immediate = Vec::new();
                        if poll {
                            for order in orders {
                                assert!(matches!(demux.defer_filter_callback_order(order).unwrap(),
                                    maleicacid_tuner_hal2_demux::FilterCallbackDeferOutcome::Deferred));
                            }
                            if let Some(id) = earlier {
                                demux.close_filter_producer_gate_for_test(id);
                            }
                        } else {
                            immediate = orders;
                        }
                        if missing_object {
                            service
                                .object_table
                                .remove(
                                    AidlObjectId(20_000 + i64::from(audio)),
                                    AidlObjectGeneration(1),
                                )
                                .unwrap();
                        } else {
                            service
                                .registry
                                .unregister_filter(FilterRuntimeId(audio))
                                .unwrap();
                        }
                        let result = if poll {
                            service
                                .poll_filter_delay_delivery()
                                .map(|batch| batch.snapshots)
                        } else {
                            service.filter_order_delivery_snapshots(
                                immediate,
                                &mut BTreeSet::new(),
                                None,
                            )
                        };
                        let (error, snapshots) = match result {
                            Ok(snapshots) => (None, snapshots),
                            Err(failure) => (Some(failure.error), failure.snapshots),
                        };
                        let expected_cleanup = HalError::AvBackingFailure {
                            filter_id: Some(audio),
                        };
                        if earlier_extraction || !missing_object {
                            let error = error.unwrap();
                            let expected = HalError::internal(
                                HalInternalKind::InvariantViolation,
                                if earlier_extraction {
                                    "demux runtime queue操作に失敗しました"
                                } else {
                                    "event配送準備中にlive filter registry entryがありません"
                                },
                            );
                            assert_eq!(error.primary_error(), &expected);
                            assert_eq!(error.cleanup_error(), missing.map(|_| &expected_cleanup));
                        } else {
                            assert_eq!(error, missing.map(|_| expected_cleanup));
                        }
                        assert!(snapshots
                            .iter()
                            .all(|snapshot| snapshot.filter_id() == healthy));
                        assert_eq!(
                            snapshots
                                .iter()
                                .filter(|snapshot| matches!(
                                    snapshot.event(),
                                    FilterEventDelivery::Pes { .. }
                                ))
                                .count(),
                            1
                        );
                        let flow = service
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .av_flow_diagnostic_snapshot(audio)
                            .unwrap();
                        assert_eq!(flow.active_event_local, 0);
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projected_media_cleanup_recovers_actual_issuer_after_registration_fault() {
        use crate::object_close_txn::{close_object_use_case, finish_simulated_public_close};
        use crate::registry::FilterRegistryEntry;
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Stage {
            Initial,
            Reprojected,
            Closing,
            Retired,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Fault {
            None,
            MissingRegistry,
            WrongGate,
            MissingDemux,
            MissingObject,
            GoneIssuer,
        }
        let config = FilterConfig {
            open_type: FilterOpenType::TsAudio,
            tpid: 0x100,
            kind: FilterConfigKind::TsAv(AvSettings {
                is_passthrough: false,
                is_secure_memory: false,
            }),
        };
        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        let validated = ValidatedTsPacket::validate(&packet).unwrap();

        for playback in [false, true] {
            for depth in 0..=2 {
                for delivered in [0, 1] {
                    for stage in [
                        Stage::Initial,
                        Stage::Reprojected,
                        Stage::Closing,
                        Stage::Retired,
                    ] {
                        for defer in [false, true] {
                            for fault in [
                                Fault::None,
                                Fault::MissingRegistry,
                                Fault::WrongGate,
                                Fault::MissingDemux,
                                Fault::MissingObject,
                                Fault::GoneIssuer,
                            ] {
                                if stage == Stage::Retired
                                    && matches!(fault, Fault::None | Fault::MissingObject)
                                {
                                    // Retiredの通常形はMissingRegistry。object欠損時は退役後の証明が無いので回収不可。
                                    continue;
                                }
                                if stage == Stage::Closing && fault == Fault::MissingObject {
                                    // close中のobjectは通常の登録解除入口では消去できない。
                                    continue;
                                }
                                if fault == Fault::GoneIssuer && stage != Stage::Initial {
                                    continue;
                                }
                                let context = format!("playback={playback} depth={depth} delivered={delivered} stage={stage:?} defer={defer} fault={fault:?}");
                                let (mut service, demux_id, filter_id) = configured_raw_filter(
                                    config.open_type,
                                    config.tpid,
                                    config.kind.clone(),
                                );
                                attach_test_raw_chain(
                                    &mut service,
                                    demux_id,
                                    filter_id,
                                    config.tpid,
                                    depth,
                                );
                                let dvr = playback
                                    .then(|| open_callback_test_playback(&mut service, demux_id));
                                let runtime = Arc::new(Mutex::new(service));
                                let mut events: Vec<_> = callback_test_payload(
                                    &runtime,
                                    demux_id,
                                    dvr,
                                    0,
                                    &callback_test_audio_pes(),
                                )
                                .into_iter()
                                .filter(|s| {
                                    s.filter_id() == filter_id
                                        && matches!(s.event(), FilterEventDelivery::Media(_))
                                })
                                .collect();
                                assert_eq!(events.len(), 4, "{context}");
                                let event_id = |s: &FilterEventDeliverySnapshot| match s.event() {
                                    FilterEventDelivery::Media(e) => e.data_id.0,
                                    // eventsは直前の抽出でMediaに限定される。
                                    _ => unreachable!(),
                                };
                                let ids: Vec<_> = events.iter().map(event_id).collect();
                                let delivered_events: Vec<_> = events.drain(..delivered).collect();
                                for snapshot in &delivered_events {
                                    complete_callback_for_test(&runtime, snapshot);
                                }
                                let object = AidlObjectId(20_000 + i64::from(filter_id));
                                let generation = AidlObjectGeneration(1);
                                let mut service = runtime.lock().unwrap();
                                if stage == Stage::Reprojected {
                                    service.transact_stop_filter_runtime(filter_id).unwrap();
                                    service
                                        .configure_filter_runtime_request(filter_id, config.clone())
                                        .unwrap();
                                    for snapshot in events.drain(..) {
                                        service.defer_filter_callback_snapshot(snapshot).unwrap();
                                    }
                                    service.start_filter_runtime(filter_id).unwrap();
                                    events = service
                                        .poll_filter_delay_delivery()
                                        .unwrap()
                                        .snapshots
                                        .into_iter()
                                        .filter(|s| {
                                            matches!(s.event(), FilterEventDelivery::Media(_))
                                        })
                                        .collect();
                                    assert_eq!(events.len(), 4 - delivered, "{context}");
                                }
                                let mut close_plan =
                                    if matches!(stage, Stage::Closing | Stage::Retired) {
                                        Some(
                                            close_object_use_case(
                                                &mut service,
                                                object,
                                                generation,
                                                AidlObjectKind::Filter,
                                                AidlMethodCall::FilterClose,
                                            )
                                            .unwrap(),
                                        )
                                    } else {
                                        None
                                    };
                                if stage == Stage::Retired {
                                    finish_simulated_public_close(
                                        &mut service,
                                        close_plan.take().unwrap(),
                                    )
                                    .unwrap();
                                    assert!(
                                        service
                                            .release_only_filter_av_backings
                                            .contains_key(&filter_id),
                                        "{context}"
                                    );
                                }
                                let wrong_demux =
                                    if matches!(fault, Fault::WrongGate | Fault::GoneIssuer) {
                                        let (id, _report) = add_duplicate_filter_gate_for_test(
                                            &mut service,
                                            filter_id,
                                            &config,
                                            &validated,
                                        );
                                        assert_eq!(
                                            service
                                                .registry
                                                .demux_runtime(DemuxRuntimeId(id))
                                                .unwrap()
                                                .av_flow_diagnostic_snapshot(filter_id)
                                                .unwrap()
                                                .active_event_local,
                                            4,
                                            "{context}",
                                        );
                                        Some(id)
                                    } else {
                                        None
                                    };
                                let saved_registry = if matches!(
                                    fault,
                                    Fault::MissingRegistry
                                        | Fault::WrongGate
                                        | Fault::MissingDemux
                                        | Fault::GoneIssuer
                                ) {
                                    service
                                        .registry
                                        .unregister_filter(FilterRuntimeId(filter_id))
                                } else {
                                    None
                                };
                                if matches!(
                                    fault,
                                    Fault::WrongGate | Fault::MissingDemux | Fault::GoneIssuer
                                ) {
                                    service
                                        .registry
                                        .register_filter(FilterRegistryEntry {
                                            id: FilterRuntimeId(filter_id),
                                            owner_demux_id: wrong_demux.unwrap_or(i32::MAX),
                                        })
                                        .unwrap();
                                }
                                if fault == Fault::GoneIssuer {
                                    service
                                        .registry
                                        .unregister_demux(DemuxRuntimeId(demux_id))
                                        .unwrap();
                                }
                                let saved_object = if fault == Fault::MissingObject {
                                    Some(service.object_table.remove(object, generation).unwrap())
                                } else {
                                    None
                                };

                                let deferred_live_control = defer
                                    && fault == Fault::None
                                    && matches!(stage, Stage::Initial | Stage::Reprojected);
                                for snapshot in delivered_events.into_iter().chain(events) {
                                    let result = if defer {
                                        service
                                            .defer_filter_callback_snapshot(snapshot)
                                            .map(|_| ())
                                            .map_err(|error| match error {
                                                FilterCallbackDeferError::Failed(error) => error,
                                                other => {
                                                    panic!("unexpected foreign owner {other:?}")
                                                }
                                            })
                                    } else {
                                        service.discard_undelivered_filter_media(&snapshot)
                                    };
                                    if fault == Fault::MissingObject {
                                        assert_eq!(
                                            result.unwrap_err(),
                                            HalError::invalid_state(
                                                HalInvalidStateKind::InvalidLifecycle,
                                                "未配送AVのobjectがありません"
                                            ),
                                            "{context}"
                                        );
                                    } else if stage != Stage::Retired
                                        && fault == Fault::MissingDemux
                                    {
                                        let expected = if defer && stage != Stage::Closing {
                                            HalError::internal(
                                                HalInternalKind::InvariantViolation,
                                                "live filter demux is missing",
                                            )
                                        } else {
                                            HalError::invalid_state(
                                                HalInvalidStateKind::InvalidLifecycle,
                                                "owner demux runtimeが見つかりません",
                                            )
                                        };
                                        assert_eq!(result.unwrap_err(), expected, "{context}");
                                    } else if defer
                                        && fault == Fault::MissingRegistry
                                        && matches!(stage, Stage::Initial | Stage::Reprojected)
                                    {
                                        assert_eq!(result.unwrap_err(), HalError::internal(
                                            HalInternalKind::InvariantViolation, "live filter registry entry is missing during callback delivery"), "{context}");
                                    } else {
                                        result
                                            .unwrap_or_else(|error| panic!("{context}: {error:?}"));
                                    }
                                }
                                if deferred_live_control {
                                    let ready =
                                        service.poll_filter_delay_delivery().unwrap().snapshots;
                                    assert_eq!(
                                        ready
                                            .iter()
                                            .filter(|s| matches!(
                                                s.event(),
                                                FilterEventDelivery::Media(_)
                                            ))
                                            .count(),
                                        4 - delivered,
                                        "{context}"
                                    );
                                    for snapshot in ready {
                                        service
                                            .discard_undelivered_filter_media(&snapshot)
                                            .unwrap();
                                    }
                                }
                                if fault == Fault::GoneIssuer {
                                    assert!(
                                        service
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(demux_id))
                                            .is_none(),
                                        "{context}"
                                    );
                                    let wrong = wrong_demux.unwrap();
                                    assert_eq!(
                                        service
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(wrong))
                                            .unwrap()
                                            .av_flow_diagnostic_snapshot(filter_id)
                                            .unwrap()
                                            .active_event_local,
                                        4,
                                        "{context}"
                                    );
                                    continue;
                                }
                                if stage == Stage::Retired {
                                    assert_eq!(
                                        service
                                            .release_only_filter_av_backings
                                            .get(&filter_id)
                                            .map(|backing| backing
                                                .diagnostic_snapshot()
                                                .active_event_local)
                                            .unwrap_or(0),
                                        delivered,
                                        "{context}"
                                    );
                                } else {
                                    let flow = service
                                        .registry
                                        .demux_runtime(DemuxRuntimeId(demux_id))
                                        .unwrap()
                                        .av_flow_diagnostic_snapshot(filter_id)
                                        .unwrap();
                                    assert_eq!(flow.active_event_local, delivered, "{context}");
                                    assert_eq!(flow.active_bytes, delivered * 13, "{context}");
                                    assert_eq!(
                                        flow.discarded_undelivered,
                                        (4 - delivered) as u64,
                                        "{context}"
                                    );
                                }
                                if let Some(wrong) = wrong_demux {
                                    assert_eq!(
                                        service
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(wrong))
                                            .unwrap()
                                            .av_flow_diagnostic_snapshot(filter_id)
                                            .unwrap()
                                            .active_event_local,
                                        4,
                                        "{context}"
                                    );
                                }
                                if matches!(fault, Fault::WrongGate | Fault::MissingDemux) {
                                    service
                                        .registry
                                        .unregister_filter(FilterRuntimeId(filter_id))
                                        .unwrap();
                                }
                                if let Some(entry) = saved_registry {
                                    service.registry.register_filter(entry).unwrap();
                                }
                                if let Some(entry) = saved_object {
                                    service.object_table.insert(entry).unwrap();
                                }
                                if stage != Stage::Retired {
                                    let plan = close_plan.unwrap_or_else(|| {
                                        close_object_use_case(
                                            &mut service,
                                            object,
                                            generation,
                                            AidlObjectKind::Filter,
                                            AidlMethodCall::FilterClose,
                                        )
                                        .unwrap()
                                    });
                                    finish_simulated_public_close(&mut service, plan).unwrap();
                                }
                                for (index, data_id) in ids.into_iter().enumerate() {
                                    assert_eq!(
                                        service
                                            .release_filter_av_handle_for_any_lifecycle(
                                                object,
                                                generation,
                                                AvHandleReleaseDescriptor::Empty,
                                                data_id,
                                            )
                                            .is_ok(),
                                        index < delivered,
                                        "{context}"
                                    );
                                }
                                assert!(
                                    !service
                                        .release_only_filter_av_backings
                                        .contains_key(&filter_id),
                                    "{context}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn closing_filter_recovers_extracted_media_without_reclaiming_client_owned_ids() {
        use crate::object_close_txn::{close_object_use_case, finish_simulated_public_close};
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

        for playback in [false, true] {
            for depth in 0..=2 {
                for delivered in [0, 1] {
                    // close開始後のpoll/次のTS、close前取得、close後poll、取得なし。
                    for extraction in 0..5 {
                        let kind = FilterConfigKind::TsAv(AvSettings {
                            is_passthrough: false,
                            is_secure_memory: false,
                        });
                        let (mut service, demux_id, filter_id) =
                            configured_raw_filter(FilterOpenType::TsAudio, 0x100, kind.clone());
                        attach_test_raw_chain(&mut service, demux_id, filter_id, 0x100, depth);
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let mut media: Vec<_> = callback_test_payload(
                            &runtime,
                            demux_id,
                            dvr,
                            0,
                            &callback_test_audio_pes(),
                        )
                        .into_iter()
                        .filter(|s| {
                            s.filter_id() == filter_id
                                && matches!(s.event(), FilterEventDelivery::Media(_))
                        })
                        .collect();
                        let ids: Vec<_> = media
                            .iter()
                            .map(|s| match s.event() {
                                FilterEventDelivery::Media(e) => e.data_id.0,
                                // mediaは直前の抽出でMediaに限定される。
                                _ => unreachable!(),
                            })
                            .collect();
                        assert_eq!(ids.len(), 4);
                        for snapshot in media.drain(..delivered) {
                            complete_callback_for_test(&runtime, &snapshot);
                        }
                        let config = FilterConfig {
                            open_type: FilterOpenType::TsAudio,
                            tpid: 0x100,
                            kind,
                        };
                        let object = AidlObjectId(20_000 + i64::from(filter_id));
                        let generation = AidlObjectGeneration(1);
                        let mut service = runtime.lock().unwrap();
                        service.transact_stop_filter_runtime(filter_id).unwrap();
                        service
                            .configure_filter_runtime_request(filter_id, config)
                            .unwrap();
                        for snapshot in media.drain(..) {
                            service.defer_filter_callback_snapshot(snapshot).unwrap();
                        }
                        service.start_filter_runtime(filter_id).unwrap();
                        let before_close = if extraction == 2 {
                            service.poll_filter_delay_delivery().unwrap().snapshots
                        } else {
                            Vec::new()
                        };
                        assert_eq!(
                            before_close
                                .iter()
                                .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                                .count(),
                            if extraction == 2 { 4 - delivered } else { 0 }
                        );
                        let plan = close_object_use_case(
                            &mut service,
                            object,
                            generation,
                            AidlObjectKind::Filter,
                            AidlMethodCall::FilterClose,
                        )
                        .unwrap();
                        if extraction == 0 {
                            let ready = service.poll_filter_delay_delivery().unwrap().snapshots;
                            assert!(ready.iter().all(|s| s.filter_id() != filter_id));
                        } else if extraction == 1 {
                            drop(service);
                            let ready = callback_test_payload(
                                &runtime,
                                demux_id,
                                dvr,
                                1,
                                &callback_test_audio_pes(),
                            );
                            assert!(ready.iter().all(|s| s.filter_id() != filter_id));
                            service = runtime.lock().unwrap();
                        }
                        if extraction <= 1 {
                            let flow = service
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .av_flow_diagnostic_snapshot(filter_id)
                                .unwrap();
                            assert_eq!(flow.active_event_local, delivered,
                                "playback={playback} depth={depth} delivered={delivered} extraction={extraction}");
                        }
                        finish_simulated_public_close(&mut service, plan).unwrap();
                        for snapshot in before_close {
                            service.discard_undelivered_filter_media(&snapshot).unwrap();
                        }
                        if extraction == 3 {
                            let ready = service.poll_filter_delay_delivery().unwrap().snapshots;
                            assert!(ready.iter().all(|s| s.filter_id() != filter_id));
                        }
                        assert_eq!(
                            service
                                .release_only_filter_av_backings
                                .get(&filter_id)
                                .map(|backing| backing.diagnostic_snapshot().active_event_local)
                                .unwrap_or(0),
                            delivered
                        );
                        for (index, data_id) in ids.into_iter().enumerate() {
                            assert_eq!(
                                service
                                    .release_filter_av_handle_for_any_lifecycle(
                                        object,
                                        generation,
                                        AvHandleReleaseDescriptor::Empty,
                                        data_id,
                                    )
                                    .is_ok(),
                                index < delivered
                            );
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn foreign_callback_origin_does_not_consume_or_reclaim_media() {
        use crate::object_close_txn::{close_object_use_case, finish_simulated_public_close};
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            None,
            Flush,
            Close,
        }
        let make = |playback, depth| {
            let (mut service, demux_id, filter_id) = configured_raw_filter(
                FilterOpenType::TsAudio,
                0x100,
                FilterConfigKind::TsAv(AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            );
            attach_test_raw_chain(&mut service, demux_id, filter_id, 0x100, depth);
            let dvr = if playback {
                Some(open_callback_test_playback(&mut service, demux_id))
            } else {
                None
            };
            let runtime = Arc::new(Mutex::new(service));
            let events: Vec<_> =
                callback_test_payload(&runtime, demux_id, dvr, 0, &callback_test_audio_pes())
                    .into_iter()
                    .filter(|s| {
                        s.filter_id == filter_id
                            && matches!(s.event(), FilterEventDelivery::Media(_))
                    })
                    .collect();
            assert!(events.len() >= 3);
            (runtime, filter_id, events)
        };
        let boundary = |runtime: &Arc<Mutex<TunerServiceRuntime>>, filter_id, action| {
            let mut service = runtime.lock().unwrap();
            match action {
                Boundary::None => {}
                Boundary::Flush => QueueCleanupUseCase::filter(&mut service, filter_id)
                    .execute()
                    .unwrap(),
                Boundary::Close => {
                    let plan = close_object_use_case(
                        &mut service,
                        AidlObjectId(20_000 + i64::from(filter_id)),
                        AidlObjectGeneration(1),
                        AidlObjectKind::Filter,
                        AidlMethodCall::FilterClose,
                    )
                    .unwrap();
                    finish_simulated_public_close(&mut service, plan).unwrap();
                    assert!(service
                        .release_only_filter_av_backings
                        .contains_key(&filter_id));
                }
            }
        };
        let av_id = |snapshot: &FilterEventDeliverySnapshot| match snapshot.event() {
            FilterEventDelivery::Media(event) => event.data_id.0,
            other => panic!("Mediaが期待されます: {other:?}"),
        };
        let release = |runtime: &Arc<Mutex<TunerServiceRuntime>>, object, generation, data_id| {
            runtime
                .lock()
                .unwrap()
                .release_filter_av_handle_for_any_lifecycle(
                    object,
                    generation,
                    AvHandleReleaseDescriptor::Empty,
                    data_id,
                )
        };
        for playback in [false, true] {
            for depth in 0..=3 {
                for boundary_a in [Boundary::None, Boundary::Flush, Boundary::Close] {
                    for boundary_b in [Boundary::None, Boundary::Flush, Boundary::Close] {
                        let (a, id_a, events_a) = make(playback, depth);
                        let (b, id_b, events_b) = make(playback, depth);
                        assert_eq!(id_a, id_b);
                        assert_eq!(events_a.len(), events_b.len());
                        let mut permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&b, &events_b[0])
                                .unwrap()
                                .unwrap();
                        assert!(b
                            .lock()
                            .unwrap()
                            .begin_filter_callback_batch_call(&mut permit, &events_b)
                            .unwrap());
                        let permit_a =
                            TunerServiceRuntime::begin_filter_callback_delivery(&a, &events_a[0])
                                .unwrap()
                                .unwrap();
                        boundary(&a, id_a, boundary_a);
                        boundary(&b, id_b, boundary_b);
                        // 数値IDが一致しても相手が閉済みかどうかで受理結果を変えない。
                        let rejection = a
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap_err();
                        assert!(matches!(
                            rejection.error(),
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ));
                        let permit = *rejection.permit;
                        b.lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap();
                        let rejection = b
                            .lock()
                            .unwrap()
                            .fail_filter_callback_before_call(permit_a)
                            .unwrap_err();
                        assert!(matches!(
                            rejection.error(),
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ));
                        let permit_a = *rejection.permit;
                        let permit_a = *b
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit_a)
                            .unwrap_err()
                            .permit;
                        assert_eq!(
                            a.lock()
                                .unwrap()
                                .fail_filter_callback_before_call(permit_a)
                                .unwrap(),
                            matches!(boundary_a, Boundary::None)
                        );
                        for (event_a, event_b) in events_a.into_iter().zip(events_b.iter()) {
                            assert_eq!(event_a.object_id(), event_b.object_id());
                            assert_eq!(event_a.generation(), event_b.generation());
                            assert_eq!(event_a.filter_id(), event_b.filter_id());
                            assert_eq!(av_id(&event_a), av_id(event_b));
                            // 別serviceでの計画・受理・回収・移管を全て拒否し、発行元の票は一切消費しない。
                            assert!(b
                                .lock()
                                .unwrap()
                                .plan_filter_callback_dispatch(&event_a)
                                .is_err());
                            assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                                &b, &event_a
                            )
                            .is_err());
                            assert!(b
                                .lock()
                                .unwrap()
                                .discard_undelivered_filter_media(&event_a)
                                .is_err());
                            let error = b
                                .lock()
                                .unwrap()
                                .defer_filter_callback_snapshot(event_a)
                                .unwrap_err();
                            assert!(matches!(
                                error.error(),
                                HalError::InvalidState {
                                    kind: HalInvalidStateKind::InvalidLifecycle,
                                    ..
                                }
                            ));
                            let FilterCallbackDeferError::ForeignOwner { error, snapshot } = error
                            else {
                                panic!("別発行元の移管で元の票が返されませんでした");
                            };
                            assert!(matches!(
                                error,
                                HalError::InvalidState {
                                    kind: HalInvalidStateKind::InvalidLifecycle,
                                    ..
                                }
                            ));
                            assert_eq!(av_id(&snapshot), av_id(event_b));
                            let (object, generation, data_id) = (
                                snapshot.object_id(),
                                snapshot.generation(),
                                av_id(&snapshot),
                            );
                            // 真に失効した票は正規の保留入口からも回収できる。
                            // 同じ条件の残る票は直接回収し、両入口を検査する。
                            if !matches!(boundary_a, Boundary::None) && data_id % 2 == 0 {
                                a.lock()
                                    .unwrap()
                                    .defer_filter_callback_snapshot(*snapshot)
                                    .unwrap();
                            } else {
                                a.lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(&snapshot)
                                    .unwrap();
                            }
                            assert!(
                                release(&a,object,generation,data_id).is_err(),
                                "playback={playback} depth={depth} A={boundary_a:?} B={boundary_b:?}"
                            );
                            // Bの正規クライアントだけが配送済みの同一数値IDを解放できる。
                            // B自身の旧票でも配送済みMediaは回収されない。
                            b.lock()
                                .unwrap()
                                .discard_undelivered_filter_media(event_b)
                                .unwrap();
                            assert!(
                                release(&b,object,generation,data_id).is_ok(),
                                "playback={playback} depth={depth} A={boundary_a:?} B={boundary_b:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn assert_foreign_callback_fixture(
        events: &[FilterEventDeliverySnapshot],
        filter_id: i32,
        open_type: FilterOpenType,
    ) {
        start_id_snapshot(events, filter_id, 1);
        let events = events.iter().filter(|event| event.filter_id() == filter_id);
        if open_type == FilterOpenType::TsAudio {
            let media_lengths: Vec<_> = events
                .filter_map(|event| match event.event() {
                    FilterEventDelivery::Media(media) => Some(media.data_length),
                    _ => None,
                })
                .collect();
            assert_eq!(media_lengths, vec![13; 4]);
        } else {
            let events: Vec<_> = events.map(|event| event.event()).collect();
            assert!(events.contains(&&FilterEventDelivery::Status(FilterStatusEvent::DataReady)));
            let lengths: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    FilterEventDelivery::Pes { data_length, .. }
                        if open_type == FilterOpenType::TsPes =>
                    {
                        Some(*data_length)
                    }
                    FilterEventDelivery::Section { data_length, .. }
                        if open_type == FilterOpenType::TsSection =>
                    {
                        Some(*data_length)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                lengths,
                vec![if open_type == FilterOpenType::TsPes {
                    12
                } else {
                    8
                }]
            );
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn foreign_callback_defer_returns_start_status_and_length_to_their_origin() {
        for playback in [false, true] {
            for section in [false, true] {
                for depth in [0, 3] {
                    let config = callback_test_config(section, false);
                    let make = || {
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        restart_callback_test_filter(&mut service, filter_id, &config);
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (data, _) = callback_test_data(section, false);
                        let snapshots = callback_test_payload(&runtime, demux_id, dvr, 0, &data);
                        assert_foreign_callback_fixture(&snapshots, filter_id, config.open_type);
                        (runtime, snapshots)
                    };
                    let (a, events_a) = make();
                    let (b, events_b) = make();
                    assert_eq!(events_a.len(), events_b.len());
                    for (a_event, b_event) in events_a.into_iter().zip(events_b.iter()) {
                        assert_eq!(a_event.object_id(), b_event.object_id());
                        assert_eq!(a_event.event(), b_event.event());
                        let result = b.lock().unwrap().defer_filter_callback_snapshot(a_event);
                        let Err(FilterCallbackDeferError::ForeignOwner { snapshot, .. }) = result
                        else {
                            panic!("別発行元の通常票やstartIdも未消費で返す必要があります");
                        };
                        complete_callback_for_test(&a, &snapshot);
                        complete_callback_for_test(&b, b_event);
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn foreign_callback_completion_returns_live_authority_to_issuer() {
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};
        for playback in [false, true] {
            for depth in 0..=3 {
                for kind in 0..3 {
                    let config = if kind == 2 {
                        FilterConfig {
                            open_type: FilterOpenType::TsAudio,
                            tpid: 0x100,
                            kind: FilterConfigKind::TsAv(AvSettings {
                                is_passthrough: false,
                                is_secure_memory: false,
                            }),
                        }
                    } else {
                        callback_test_config(kind == 1, false)
                    };
                    let make = || {
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        restart_callback_test_filter(&mut service, filter_id, &config);
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let payload = if kind == 2 {
                            callback_test_audio_pes()
                        } else {
                            callback_test_data(kind == 1, false).0
                        };
                        let events = callback_test_payload(&runtime, demux_id, dvr, 0, &payload);
                        assert_foreign_callback_fixture(&events, filter_id, config.open_type);
                        (runtime, demux_id, events)
                    };
                    let (a, demux_id, events_a) = make();
                    let (b, _, events_b) = make();
                    assert_eq!(events_a.len(), events_b.len());
                    for (a_event, b_event) in events_a.iter().zip(events_b.iter()) {
                        assert_eq!(a_event.object_id(), b_event.object_id());
                        assert_eq!(a_event.event(), b_event.event());
                        let permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&a, a_event)
                                .unwrap()
                                .unwrap();
                        // 開始前のcommit拒否も、同じ受付権を失わせない。
                        let permit = *a
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap_err()
                            .permit;
                        let permit = *b
                            .lock()
                            .unwrap()
                            .fail_filter_callback_before_call(permit)
                            .unwrap_err()
                            .permit;
                        let permit = *b
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap_err()
                            .permit;
                        let FilterCallbackDeliveryPermit {
                            origin,
                            gate,
                            object_id,
                            object_generation,
                            filter_id,
                        } = permit;
                        let gate = b
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .fail_callback_before_call(filter_id, gate)
                            .unwrap_err()
                            .permit;
                        let gate = a
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .commit_callback_delivery(i32::MAX, gate)
                            .unwrap_err()
                            .permit;
                        let mut permit = FilterCallbackDeliveryPermit {
                            origin,
                            gate,
                            object_id,
                            object_generation,
                            filter_id,
                        };
                        assert!(a
                            .lock()
                            .unwrap()
                            .begin_filter_callback_delivery_call(&mut permit)
                            .unwrap());
                        // 実際に開始した権限の誤った完了先は、発行元の後続を遮断しない。
                        let permit = *b
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap_err()
                            .permit;
                        let permit = *b
                            .lock()
                            .unwrap()
                            .fail_filter_callback_before_call(permit)
                            .unwrap_err()
                            .permit;
                        let FilterCallbackDeliveryPermit {
                            origin,
                            gate,
                            object_id,
                            object_generation,
                            filter_id,
                        } = permit;
                        let gate = b
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .commit_callback_delivery(filter_id, gate)
                            .unwrap_err()
                            .permit;
                        let permit = FilterCallbackDeliveryPermit {
                            origin,
                            gate,
                            object_id,
                            object_generation,
                            filter_id,
                        };
                        // 開始済みの試行を開始前失敗として受理することも禁止する。
                        let permit = *a
                            .lock()
                            .unwrap()
                            .fail_filter_callback_before_call(permit)
                            .unwrap_err()
                            .permit;
                        a.lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap();
                        complete_callback_for_test(&b, b_event);
                        if let FilterEventDelivery::Media(media) = a_event.event() {
                            for (runtime, snapshot) in [(&a, a_event), (&b, b_event)] {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(snapshot)
                                    .unwrap();
                                runtime
                                    .lock()
                                    .unwrap()
                                    .release_filter_av_handle_for_any_lifecycle(
                                        object_id,
                                        object_generation,
                                        AvHandleReleaseDescriptor::Empty,
                                        media.data_id.0,
                                    )
                                    .unwrap();
                            }
                        }
                    }
                    assert_eq!(
                        a.lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .pending_filter_start_id(events_a.last().unwrap().filter_id())
                            .unwrap(),
                        None
                    );
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn mixed_status_length_callback_batch_does_not_retire_any_notice() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        #[derive(Clone, Copy, Debug)]
        enum Attempt {
            EarlyStatusThenLength,
            LateStatusThenLength,
            LengthThenStatus,
            StatusThenStatus,
            StatusSuccess,
            StatusFailure,
            LengthFailure,
        }
        let is_status = |snapshot: &FilterEventDeliverySnapshot| {
            matches!(snapshot.event(), FilterEventDelivery::Status(_))
        };
        let is_length = |snapshot: &FilterEventDeliverySnapshot| {
            matches!(
                snapshot.event(),
                FilterEventDelivery::Pes { .. } | FilterEventDelivery::Section { .. }
            )
        };
        for playback in [false, true] {
            for section in [false, true] {
                for depth in 0..=3 {
                    for attempt in [
                        Attempt::EarlyStatusThenLength,
                        Attempt::LateStatusThenLength,
                        Attempt::LengthThenStatus,
                        Attempt::StatusThenStatus,
                        Attempt::StatusSuccess,
                        Attempt::StatusFailure,
                        Attempt::LengthFailure,
                    ] {
                        let config = callback_test_config(section, false);
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let mut receipts = Vec::new();
                        for cc in 0..3 {
                            let (payload, _) = callback_test_data(section, cc == 1);
                            receipts.extend(
                                callback_test_payload(&runtime, demux_id, dvr, cc, &payload)
                                    .into_iter()
                                    .filter(|s| s.filter_id == filter_id),
                            );
                        }
                        let context = || {
                            format!("playback={playback} section={section} depth={depth} attempt={attempt:?} events={:?}",receipts.iter().map(|s|s.event()).collect::<Vec<_>>())
                        };
                        let first_length = receipts.iter().position(is_length).unwrap();
                        let status_then_length = |pair: &[FilterEventDeliverySnapshot]| {
                            is_status(&pair[0])
                                && is_length(&pair[1])
                                && pair[0].immediately_precedes(&pair[1])
                        };
                        let index = match attempt {
                            Attempt::EarlyStatusThenLength => {
                                receipts.windows(2).position(status_then_length)
                            }
                            Attempt::LateStatusThenLength => {
                                receipts.windows(2).rposition(status_then_length)
                            }
                            Attempt::LengthThenStatus => Some(first_length)
                                .filter(|i| receipts.get(i + 1).is_some_and(is_status)),
                            Attempt::StatusThenStatus => receipts
                                .windows(2)
                                .position(|p| is_status(&p[0]) && is_status(&p[1])),
                            Attempt::StatusSuccess | Attempt::StatusFailure => {
                                receipts.iter().rposition(is_status)
                            }
                            Attempt::LengthFailure => Some(first_length),
                        }
                        .unwrap_or_else(|| panic!("{}", context()));
                        let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime,
                            &receipts[index],
                        )
                        .unwrap()
                        .unwrap();
                        let mixed = matches!(
                            attempt,
                            Attempt::EarlyStatusThenLength
                                | Attempt::LateStatusThenLength
                                | Attempt::LengthThenStatus
                                | Attempt::StatusThenStatus
                        );
                        let failure =
                            matches!(attempt, Attempt::StatusFailure | Attempt::LengthFailure);
                        if mixed {
                            assert!(
                                !runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_batch_call(
                                        &mut permit,
                                        &receipts[index..=index + 1]
                                    )
                                    .unwrap(),
                                "{}",
                                context()
                            );
                            drop(permit);
                        } else {
                            assert!(runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut permit)
                                .unwrap());
                            if failure {
                                drop(permit);
                            } else {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(permit)
                                    .unwrap();
                            }
                        }
                        for (i, snapshot) in receipts.iter().enumerate() {
                            if !mixed && i == index {
                                continue;
                            }
                            if matches!(attempt, Attempt::LengthFailure) && is_length(snapshot) {
                                assert!(
                                    TunerServiceRuntime::begin_filter_callback_delivery(
                                        &runtime, snapshot
                                    )
                                    .unwrap()
                                    .is_none(),
                                    "{}",
                                    context()
                                );
                            } else {
                                complete_callback_for_test(&runtime, snapshot);
                            }
                        }
                        let (payload, _) = callback_test_data(section, true);
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 3, &payload);
                        let lengths = |events: &[FilterEventDeliverySnapshot]| {
                            events
                                .iter()
                                .filter(|s| s.filter_id == filter_id && is_length(s))
                                .count()
                        };
                        assert_eq!(
                            lengths(&fresh),
                            usize::from(!matches!(attempt, Attempt::LengthFailure)),
                            "{}",
                            context()
                        );
                        if matches!(attempt, Attempt::LengthFailure) {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), filter_id)
                                .execute()
                                .unwrap();
                            let (payload, _) = callback_test_data(section, false);
                            assert_eq!(
                                lengths(&callback_test_payload(
                                    &runtime, demux_id, dvr, 4, &payload
                                )),
                                1,
                                "{}",
                                context()
                            );
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn media_callback_transfer_and_discard_are_mutually_exclusive() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        use maleicacid_tuner_hal2_demux::{AvHandleReleaseDescriptor, AvSettings};

        #[derive(Clone, Copy, Debug)]
        enum Mode {
            DiscardBeforeAdmission,
            SingleCommitted,
            BatchCommitted,
            FlushBeforeAdmission,
            ChangedSettings,
            FlushAfterBegin,
            Deferred,
            PrecallFailure,
            DiscardAfterAdmission,
            FirstConversionFailure,
            MiddleConversionFailure,
        }
        for playback in [false, true] {
            for depth in 0..=1 {
                for mode in [
                    Mode::DiscardBeforeAdmission,
                    Mode::SingleCommitted,
                    Mode::BatchCommitted,
                    Mode::FlushBeforeAdmission,
                    Mode::ChangedSettings,
                    Mode::FlushAfterBegin,
                    Mode::Deferred,
                    Mode::PrecallFailure,
                    Mode::DiscardAfterAdmission,
                    Mode::FirstConversionFailure,
                    Mode::MiddleConversionFailure,
                ] {
                    // PID変更は接続済みRawとのPID一致契約により直結Filterで検査する。
                    if depth != 0 && matches!(mode, Mode::ChangedSettings) {
                        continue;
                    }
                    let config = FilterConfig {
                        open_type: FilterOpenType::TsAudio,
                        tpid: 0x100,
                        kind: FilterConfigKind::TsAv(AvSettings {
                            is_passthrough: false,
                            is_secure_memory: false,
                        }),
                    };
                    let (mut service, demux_id, filter_id) =
                        configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
                    attach_test_raw_chain(&mut service, demux_id, filter_id, config.tpid, depth);
                    let dvr = playback.then(|| open_callback_test_playback(&mut service, demux_id));
                    let runtime = Arc::new(Mutex::new(service));
                    let mut media: Vec<_> = callback_test_payload(
                        &runtime,
                        demux_id,
                        dvr,
                        0,
                        &callback_test_audio_pes(),
                    )
                    .into_iter()
                    .filter(|s| {
                        s.filter_id == filter_id
                            && matches!(s.event(), FilterEventDelivery::Media(_))
                    })
                    .collect();
                    assert!(
                        media.len() >= 2,
                        "playback={playback} depth={depth} mode={mode:?}"
                    );
                    let ids: Vec<_> = media
                        .iter()
                        .filter_map(|s| {
                            if let FilterEventDelivery::Media(e) = s.event() {
                                Some(e.data_id.0)
                            } else {
                                None
                            }
                        })
                        .collect();
                    let client_owned = matches!(
                        mode,
                        Mode::SingleCommitted
                            | Mode::BatchCommitted
                            | Mode::FlushAfterBegin
                            | Mode::Deferred
                            | Mode::FirstConversionFailure
                            | Mode::MiddleConversionFailure
                    );
                    let mut failed_id = None;
                    match mode {
                        Mode::DiscardBeforeAdmission => {
                            // 破棄を先に確定した同じsnapshotから配送を開始できない。
                            runtime
                                .lock()
                                .unwrap()
                                .discard_undelivered_filter_media(&media[0])
                                .unwrap();
                            assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, &media[0]
                            )
                            .unwrap()
                            .is_none());
                            for event in &media {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(event)
                                    .unwrap();
                            }
                        }
                        Mode::SingleCommitted | Mode::BatchCommitted | Mode::FlushAfterBegin => {
                            // 1件ずつと実際のバッチの両入口で所有権を確定する。
                            if !matches!(mode, Mode::SingleCommitted) {
                                let mut permit =
                                    TunerServiceRuntime::begin_filter_callback_delivery(
                                        &runtime, &media[0],
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_batch_call(&mut permit, &media)
                                    .unwrap());
                                if matches!(mode, Mode::FlushAfterBegin) {
                                    QueueCleanupUseCase::filter(
                                        &mut runtime.lock().unwrap(),
                                        filter_id,
                                    )
                                    .execute()
                                    .unwrap();
                                    for event in &media {
                                        runtime
                                            .lock()
                                            .unwrap()
                                            .discard_undelivered_filter_media(event)
                                            .unwrap();
                                    }
                                }
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(permit)
                                    .unwrap();
                            } else {
                                for event in &media {
                                    complete_callback_for_test(&runtime, event);
                                }
                            }
                            for event in media.drain(..) {
                                // 確定済みの古いsnapshotを保留へ渡しても所有中のAVを回収しない。
                                runtime
                                    .lock()
                                    .unwrap()
                                    .defer_filter_callback_snapshot(event)
                                    .unwrap();
                            }
                        }
                        Mode::FlushBeforeAdmission => {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), filter_id)
                                .execute()
                                .unwrap();
                            for event in media.drain(..) {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .defer_filter_callback_snapshot(event)
                                    .unwrap();
                            }
                        }
                        Mode::ChangedSettings => {
                            let mut service = runtime.lock().unwrap();
                            service.transact_stop_filter_runtime(filter_id).unwrap();
                            service
                                .configure_filter_runtime_request(
                                    filter_id,
                                    FilterConfig {
                                        tpid: 0x101,
                                        ..config.clone()
                                    },
                                )
                                .unwrap();
                            for event in media.drain(..) {
                                service.defer_filter_callback_snapshot(event).unwrap();
                            }
                            service.start_filter_runtime(filter_id).unwrap();
                        }
                        Mode::Deferred => {
                            // 正常な保留移管・再投影でも同じ回収権限を使用する。
                            {
                                let mut service = runtime.lock().unwrap();
                                service.transact_stop_filter_runtime(filter_id).unwrap();
                                service
                                    .configure_filter_runtime_request(filter_id, config.clone())
                                    .unwrap();
                                for event in media.drain(..) {
                                    service.defer_filter_callback_snapshot(event).unwrap();
                                }
                                service.start_filter_runtime(filter_id).unwrap();
                            }
                            let FilterCallbackBatch {
                                snapshots: ready,
                                next_deadline: _,
                            } = runtime
                                .lock()
                                .unwrap()
                                .poll_filter_delay_delivery()
                                .unwrap();
                            let start = start_id_snapshot(&ready, filter_id, 1);
                            complete_callback_for_test(&runtime, start);
                            media = ready
                                .into_iter()
                                .filter(|s| matches!(s.event(), FilterEventDelivery::Media(_)))
                                .collect();
                            assert_eq!(media.len(), ids.len());
                            let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, &media[0],
                            )
                            .unwrap()
                            .unwrap();
                            assert!(runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_batch_call(&mut permit, &media)
                                .unwrap());
                            runtime
                                .lock()
                                .unwrap()
                                .commit_filter_callback_delivery(permit)
                                .unwrap();
                            for event in &media {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(event)
                                    .unwrap();
                            }
                        }
                        Mode::PrecallFailure | Mode::DiscardAfterAdmission => {
                            let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, &media[0],
                            )
                            .unwrap()
                            .unwrap();
                            if matches!(mode, Mode::PrecallFailure) {
                                // Binder開始前の変換等の失敗であれば引き続き回収できる。
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .fail_filter_callback_before_call(permit)
                                    .unwrap());
                            } else {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(&media[0])
                                    .unwrap();
                                assert!(!runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_delivery_call(&mut permit)
                                    .unwrap());
                                drop(permit);
                            }
                            for event in &media {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .discard_undelivered_filter_media(event)
                                    .unwrap();
                            }
                        }
                        Mode::FirstConversionFailure | Mode::MiddleConversionFailure => {
                            // AIDL変換で失敗した通知だけを回収して除く。先頭票の受理はまだ未開始。
                            assert!(media.len() >= 3);
                            let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, &media[0],
                            )
                            .unwrap()
                            .unwrap();
                            let failed = media
                                .remove(usize::from(matches!(mode, Mode::MiddleConversionFailure)));
                            if let FilterEventDelivery::Media(event) = failed.event() {
                                failed_id = Some(event.data_id.0);
                            }
                            runtime
                                .lock()
                                .unwrap()
                                .discard_undelivered_filter_media(&failed)
                                .unwrap();
                            drop(failed);
                            // 旧受理の先頭違いまたは連続性の穴を、開始確定前に検出する。
                            assert!(!runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_batch_call(&mut permit, &media)
                                .unwrap());
                            drop(permit);
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(&media[0])
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Ready
                            ));
                            // retryは残る通知を投影順に戻す。AIDLの次のbatch抽出は連続する票だけをまとめる。
                            while !media.is_empty() {
                                let count = 1 + media
                                    .windows(2)
                                    .take_while(|pair| pair[0].immediately_precedes(&pair[1]))
                                    .count();
                                let batch: Vec<_> = media.drain(..count).collect();
                                let mut retry =
                                    TunerServiceRuntime::begin_filter_callback_delivery(
                                        &runtime, &batch[0],
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_batch_call(&mut retry, &batch)
                                    .unwrap());
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(retry)
                                    .unwrap();
                            }
                        }
                    }
                    for id in ids {
                        let result = runtime
                            .lock()
                            .unwrap()
                            .release_filter_av_handle_for_any_lifecycle(
                                AidlObjectId(20_000 + i64::from(filter_id)),
                                AidlObjectGeneration(1),
                                AvHandleReleaseDescriptor::Empty,
                                id,
                            );
                        assert_eq!(result.is_ok(), client_owned && failed_id != Some(id), "playback={playback} depth={depth} mode={mode:?} id={id} result={result:?}");
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn rollback_preserves_committed_start_id_for_same_live_filter() {
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeRollbackCommitRequest, DemuxRuntimeRollbackRestoreRequest,
            DemuxRuntimeRollbackTokenPrepareRequest,
        };
        #[derive(Clone, Copy, Debug)]
        enum RollbackControl {
            RestoreBeforeCommit,
            RestoreAfterCommit,
            CommitAfterDelivery,
            StaleAfterNewConfigure,
        }
        for playback in [false, true] {
            for depth in 0..=1 {
                for section in [false, true] {
                    for prepare_after_begin in [false, true] {
                        for disposition in [
                            RollbackControl::RestoreBeforeCommit,
                            RollbackControl::RestoreAfterCommit,
                            RollbackControl::CommitAfterDelivery,
                            RollbackControl::StaleAfterNewConfigure,
                        ] {
                            let config = callback_test_config(section, false);
                            let (mut service, demux_id, filter_id) = configured_raw_filter(
                                config.open_type,
                                config.tpid,
                                config.kind.clone(),
                            );
                            attach_test_raw_chain(
                                &mut service,
                                demux_id,
                                filter_id,
                                config.tpid,
                                depth,
                            );
                            restart_callback_test_filter(&mut service, filter_id, &config);
                            let dvr = playback
                                .then(|| open_callback_test_playback(&mut service, demux_id));
                            let runtime = Arc::new(Mutex::new(service));
                            let (data, _) = callback_test_data(section, false);
                            let receipts = callback_test_payload(&runtime, demux_id, dvr, 0, &data);
                            let start = start_id_snapshot(&receipts, filter_id, 1);
                            let ordinary = receipts
                                .iter()
                                .find(|s| {
                                    matches!(
                                        s.event(),
                                        FilterEventDelivery::Pes { .. }
                                            | FilterEventDelivery::Section { .. }
                                    )
                                })
                                .unwrap();
                            let prepare = || {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap()
                                    .rollback_token_from_typed_request(
                                        DemuxRuntimeRollbackTokenPrepareRequest::new(demux_id),
                                    )
                                    .unwrap()
                            };
                            let mut token = (!prepare_after_begin).then(prepare);
                            let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, start,
                            )
                            .unwrap()
                            .unwrap();
                            assert!(runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut permit)
                                .unwrap());
                            if prepare_after_begin {
                                token = Some(prepare());
                            }
                            if !matches!(disposition, RollbackControl::RestoreBeforeCommit) {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(permit)
                                    .unwrap();
                            } else {
                                // 確定より前に復元した場合、同じ開始済みIDはまだpendingである。
                                let mut service = runtime.lock().unwrap();
                                let demux = service
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap();
                                demux
                                    .restore_from_rollback_request(
                                        DemuxRuntimeRollbackRestoreRequest::new(
                                            token.take().unwrap(),
                                        ),
                                    )
                                    .unwrap();
                                assert_eq!(
                                    demux.pending_filter_start_id(filter_id).unwrap(),
                                    Some(1)
                                );
                                service.commit_filter_callback_delivery(permit).unwrap();
                            }
                            if matches!(disposition, RollbackControl::StaleAfterNewConfigure) {
                                complete_callback_for_test(&runtime, ordinary);
                                restart_callback_test_filter(
                                    &mut runtime.lock().unwrap(),
                                    filter_id,
                                    &config,
                                );
                                let mut service = runtime.lock().unwrap();
                                let demux = service
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap();
                                assert!(demux
                                    .restore_from_rollback_request(
                                        DemuxRuntimeRollbackRestoreRequest::new(
                                            token.take().unwrap()
                                        )
                                    )
                                    .is_err());
                                assert_eq!(
                                    demux.pending_filter_start_id(filter_id).unwrap(),
                                    Some(2)
                                );
                                drop(service);
                                let (fresh, _) = callback_test_data(section, true);
                                let after =
                                    callback_test_payload(&runtime, demux_id, dvr, 1, &fresh);
                                assert_eq!(
                                    start_id_snapshot(&after, filter_id, 2).event(),
                                    &FilterEventDelivery::StartId(2)
                                );
                                continue;
                            }
                            {
                                let mut service = runtime.lock().unwrap();
                                let demux = service
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap();
                                if let Some(token) = token {
                                    if matches!(disposition, RollbackControl::RestoreAfterCommit) {
                                        demux
                                            .restore_from_rollback_request(
                                                DemuxRuntimeRollbackRestoreRequest::new(token),
                                            )
                                            .unwrap();
                                    } else {
                                        demux
                                            .commit_rollback_request(
                                                DemuxRuntimeRollbackCommitRequest::new(token),
                                            )
                                            .unwrap();
                                    }
                                }
                                assert_eq!(demux.pending_filter_start_id(filter_id).unwrap(), None, "playback={playback} depth={depth} section={section} phase={prepare_after_begin} disposition={disposition:?}");
                                assert!(demux
                                    .project_filter_callback_start(
                                        ordinary.callback_order().unwrap()
                                    )
                                    .unwrap()
                                    .is_none());
                            }
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(ordinary)
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Ready
                            ));
                            complete_callback_for_test(&runtime, ordinary);
                            restart_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                filter_id,
                                &config,
                            );
                            let (fresh, _) = callback_test_data(section, true);
                            let after = callback_test_payload(&runtime, demux_id, dvr, 1, &fresh);
                            assert_eq!(
                                start_id_snapshot(&after, filter_id, 2).event(),
                                &FilterEventDelivery::StartId(2)
                            );
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn filter_callback_start_id_serializes_immediate_and_delayed_workers() {
        use std::{sync::mpsc, thread, time::Duration};
        let config = callback_test_config(false, false);
        for depth in 0..=3 {
            for playback in [false, true] {
                for immediate_first in [false, true] {
                    for first_success in [false, true] {
                        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut runtime,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        restart_callback_test_filter(&mut runtime, filter_id, &config);
                        runtime
                            .set_filter_delay_hint_request(
                                filter_id,
                                FilterDelayHintRequest {
                                    kind: FilterDelayHintKind::DataSizeDelayBytes,
                                    value: 4096,
                                },
                            )
                            .unwrap();
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut runtime, demux_id));
                        let runtime = Arc::new(Mutex::new(runtime));
                        let immediate = callback_test_input(&runtime, demux_id, dvr, 0);
                        let immediate_start = start_id_snapshot(&immediate, filter_id, 1);
                        let immediate_status = immediate
                            .iter()
                            .find(|s| {
                                s.filter_id == filter_id
                                    && matches!(s.event().clone(), FilterEventDelivery::Status(_))
                            })
                            .unwrap();
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime,
                            immediate_status
                        )
                        .unwrap()
                        .is_none());
                        assert!(immediate.iter().all(|s| s.filter_id != filter_id
                            || !matches!(s.event(), FilterEventDelivery::Pes { .. })));
                        // 即時側とpoll側の順序を検査する。期限の経過ではなく既存のサイズ保留を解除する。
                        let delayed = {
                            let mut guard = runtime.lock().unwrap();
                            guard
                                .set_filter_delay_hint_request(
                                    filter_id,
                                    FilterDelayHintRequest {
                                        kind: FilterDelayHintKind::DataSizeDelayBytes,
                                        value: 0,
                                    },
                                )
                                .unwrap();
                            guard.poll_filter_delay_delivery().unwrap().snapshots
                        };
                        let delayed_start = start_id_snapshot(&delayed, filter_id, 1);
                        assert!(delayed.iter().any(|s| s.filter_id == filter_id
                            && matches!(
                                s.event().clone(),
                                FilterEventDelivery::Pes {
                                    data_length: 12,
                                    ..
                                }
                            )));
                        let (first, second) = if immediate_first {
                            (immediate_start, delayed_start)
                        } else {
                            (delayed_start, immediate_start)
                        };
                        let mut first_permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, first)
                                .unwrap()
                                .unwrap();
                        // 呼び出し前に取り消された配送試行は再試行できるが、呼び出し開始後の失敗は失効させる（実FMQの失敗試験で確認する）。
                        if first_success {
                            assert!(runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut first_permit)
                                .unwrap());
                        }
                        let worker_runtime = Arc::clone(&runtime);
                        thread::scope(|scope| {
                            let (started, waiting) = mpsc::channel();
                            let (result, received) = mpsc::channel();
                            let worker = scope.spawn(move || {
                                maleicacid_tuner_hal2_demux::FilterCallbackAdmission::set_wait_notification_for_test(started);
                                result
                                    .send(
                                        TunerServiceRuntime::begin_filter_callback_delivery(
                                            &worker_runtime,
                                            second,
                                        )
                                        .unwrap(),
                                    )
                                    .unwrap();
                            });
                            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
                            // 受理処理の一時的なlock取得と、callback待ち中の保持を区別する。
                            // callbackを完了させる前に別スレッドがservice lockを取得・解放できることを確認する。
                            let probe_runtime = Arc::clone(&runtime);
                            let (probe_send, probe_received) = mpsc::channel();
                            let probe = thread::spawn(move || {
                                drop(probe_runtime.lock().unwrap());
                                probe_send.send(()).unwrap();
                            });
                            probe_received.recv_timeout(Duration::from_secs(2)).unwrap();
                            probe.join().unwrap();
                            assert!(received.try_recv().is_err());
                            if first_success {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(first_permit)
                                    .unwrap();
                                assert!(received
                                    .recv_timeout(Duration::from_secs(2))
                                    .unwrap()
                                    .is_none());
                            } else {
                                drop(first_permit);
                                let mut retry = received
                                    .recv_timeout(Duration::from_secs(2))
                                    .unwrap()
                                    .unwrap();
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_delivery_call(&mut retry)
                                    .unwrap());
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(retry)
                                    .unwrap();
                            }
                            worker.join().unwrap();
                        });
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, first
                        )
                        .unwrap()
                        .is_none());
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime,
                            immediate_status
                        )
                        .unwrap()
                        .is_some());
                        let event = delayed
                            .iter()
                            .find(|s| {
                                s.filter_id == filter_id
                                    && matches!(s.event().clone(), FilterEventDelivery::Pes { .. })
                            })
                            .unwrap();
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, event
                        )
                        .unwrap()
                        .is_some());
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .pending_filter_start_id(filter_id)
                                .unwrap(),
                            None
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projected_filter_callbacks_respect_flush_and_successful_start_id() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        let config = callback_test_config(false, false);
        for depth in 0..=3 {
            for playback in [false, true] {
                // 投影後、受理後・callback開始前、開始後、配送成功後。
                for boundary_at in 0..=3 {
                    let (mut runtime, demux_id, filter_id) =
                        configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
                    let (top, _) = attach_test_raw_chain(
                        &mut runtime,
                        demux_id,
                        filter_id,
                        config.tpid,
                        depth,
                    );
                    let sibling = add_callback_test_filter(&mut runtime, demux_id, &config, None);
                    restart_callback_test_filter(&mut runtime, filter_id, &config);
                    restart_callback_test_filter(&mut runtime, sibling, &config);
                    let dvr = playback.then(|| open_callback_test_playback(&mut runtime, demux_id));
                    let runtime = Arc::new(Mutex::new(runtime));
                    let old = callback_test_input(&runtime, demux_id, dvr, 0);
                    let start = start_id_snapshot(&old, filter_id, 1);
                    let sibling_start = start_id_snapshot(&old, sibling, 1);
                    let old_data = old
                        .iter()
                        .filter(|s| {
                            s.filter_id == filter_id
                                && matches!(
                                    s.event().clone(),
                                    FilterEventDelivery::Pes {
                                        data_length: 12,
                                        ..
                                    }
                                )
                        })
                        .count();
                    assert_eq!(old_data, 1);
                    let mut permit = (boundary_at > 0).then(|| {
                        TunerServiceRuntime::begin_filter_callback_delivery(&runtime, start)
                            .unwrap()
                            .unwrap()
                    });
                    if boundary_at >= 2 {
                        assert!(runtime
                            .lock()
                            .unwrap()
                            .begin_filter_callback_delivery_call(permit.as_mut().unwrap())
                            .unwrap());
                    }
                    if boundary_at == 3 {
                        runtime
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit.take().unwrap())
                            .unwrap();
                    }
                    QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), top)
                        .execute()
                        .unwrap();
                    if boundary_at == 1 {
                        assert!(!runtime
                            .lock()
                            .unwrap()
                            .filter_callback_delivery_ready(permit.as_ref().unwrap())
                            .unwrap());
                        drop(permit.take());
                    }
                    if boundary_at == 2 {
                        runtime
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit.take().unwrap())
                            .unwrap();
                    }
                    // 旧投影は全batch無効。別枝のIDとeventは配送可能である。
                    for snapshot in old.iter().filter(|s| s.filter_id == filter_id) {
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, snapshot
                        )
                        .unwrap()
                        .is_none());
                    }
                    let mut sibling_permit = TunerServiceRuntime::begin_filter_callback_delivery(
                        &runtime,
                        sibling_start,
                    )
                    .unwrap()
                    .unwrap();
                    assert!(runtime
                        .lock()
                        .unwrap()
                        .begin_filter_callback_delivery_call(&mut sibling_permit)
                        .unwrap());
                    runtime
                        .lock()
                        .unwrap()
                        .commit_filter_callback_delivery(sibling_permit)
                        .unwrap();
                    for snapshot in old.iter().filter(|s| {
                        s.filter_id == sibling
                            && !matches!(s.event().clone(), FilterEventDelivery::StartId(_))
                    }) {
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, snapshot
                        )
                        .unwrap()
                        .is_some());
                    }
                    let fresh = callback_test_input(&runtime, demux_id, dvr, 1);
                    let ids: Vec<_> = fresh
                        .iter()
                        .filter_map(|s| match s.event().clone() {
                            FilterEventDelivery::StartId(id) if s.filter_id == filter_id => {
                                Some(id)
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(ids, if boundary_at < 2 { vec![1] } else { vec![] });
                    for snapshot in fresh.iter().filter(|s| s.filter_id == filter_id) {
                        let mut permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, snapshot)
                                .unwrap()
                                .unwrap();
                        assert!(runtime
                            .lock()
                            .unwrap()
                            .begin_filter_callback_delivery_call(&mut permit)
                            .unwrap());
                        runtime
                            .lock()
                            .unwrap()
                            .commit_filter_callback_delivery(permit)
                            .unwrap();
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn callback_test_playback_pair(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        demux_id: i32,
        dvr: (i32, AidlObjectId),
        b: &[u8],
        c: &[u8],
    ) -> Vec<FilterEventDeliverySnapshot> {
        let mut b_packet = packet_with_payload(0x100, true, b);
        b_packet[3] |= 1;
        let mut c_packet = packet_with_payload(0x100, true, c);
        c_packet[3] |= 2;
        runtime
            .lock()
            .unwrap()
            .registry
            .demux_runtime_mut(DemuxRuntimeId(demux_id))
            .unwrap()
            .write_playback_dvr_queue_bytes_for_test(
                dvr.0,
                &[b_packet.as_slice(), c_packet.as_slice()].concat(),
            )
            .unwrap();
        TunerServiceRuntime::consume_playback_dvr_for_object(
            runtime,
            dvr.1,
            AidlObjectGeneration(1),
        )
        .unwrap()
        .snapshots
    }

    #[cfg(feature = "test-playback-fmq")]
    fn defer_callback_test_length_notice_and_restart(
        runtime: &mut TunerServiceRuntime,
        snapshots: Vec<FilterEventDeliverySnapshot>,
        filter_id: i32,
        config: FilterConfig,
    ) {
        runtime.transact_stop_filter_runtime(filter_id).unwrap();
        runtime
            .configure_filter_runtime_request(filter_id, config)
            .unwrap();
        let mut deferred = 0;
        for snapshot in snapshots.into_iter().filter(|s| {
            s.filter_id() == filter_id
                && matches!(
                    s.event(),
                    FilterEventDelivery::Pes { .. } | FilterEventDelivery::Section { .. }
                )
        }) {
            assert!(matches!(
                runtime.plan_filter_callback_dispatch(&snapshot).unwrap(),
                FilterCallbackDispatchPlan::Deferred
            ));
            runtime.defer_filter_callback_snapshot(snapshot).unwrap();
            deferred += 1;
        }
        assert_eq!(deferred, 1);
        runtime.start_filter_runtime(filter_id).unwrap();
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn playback_batch_orders_reprojected_notification_before_local_waiter() {
        use super::demux_filter_dvr_ops::PLAYBACK_AFTER_PACKET_TEST_HOOK;
        let config = callback_test_config(false, false);
        for depth in 0..=3 {
            let (mut service, demux_id, filter_id) =
                configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
            attach_test_raw_chain(&mut service, demux_id, filter_id, config.tpid, depth);
            service
                .set_filter_delay_hint_request(
                    filter_id,
                    FilterDelayHintRequest {
                        kind: FilterDelayHintKind::DataSizeDelayBytes,
                        value: 4096,
                    },
                )
                .unwrap();
            let dvr = open_callback_test_playback(&mut service, demux_id);
            let runtime = Arc::new(Mutex::new(service));
            let (a, a_bytes) = callback_test_data(false, false);
            let (b, b_bytes) = callback_test_data(false, true);
            let c = vec![0, 0, 1, 0xe0, 0, 7, 0x80, 0, 0, 9, 10, 11, 12];
            let immediate = callback_test_payload(&runtime, demux_id, Some(dvr), 0, &a);
            // Aの長さ通知は遅延配送対象。先に出たstatusだけを処理する。
            assert!(immediate.iter().all(|s| s.filter_id() != filter_id
                || !matches!(s.event(), FilterEventDelivery::Pes { .. })));
            for snapshot in &immediate {
                deliver_current_for_test(&runtime, snapshot);
            }
            drop(immediate);
            let ready = {
                let mut guard = runtime.lock().unwrap();
                guard
                    .set_filter_delay_hint_request(
                        filter_id,
                        FilterDelayHintRequest {
                            kind: FilterDelayHintKind::DataSizeDelayBytes,
                            value: 0,
                        },
                    )
                    .unwrap();
                guard.poll_filter_delay_delivery().unwrap().snapshots
            };
            assert_eq!(
                ready
                    .iter()
                    .filter(|s| s.filter_id() == filter_id
                        && matches!(s.event(), FilterEventDelivery::Pes { .. }))
                    .count(),
                1
            );
            let hook_runtime = runtime.clone();
            let hook_config = config.clone();
            PLAYBACK_AFTER_PACKET_TEST_HOOK.with(|slot| {
                assert!(slot.borrow().is_none());
                *slot.borrow_mut() = Some(Box::new(move || {
                    let mut runtime = hook_runtime.lock().unwrap();
                    defer_callback_test_length_notice_and_restart(
                        &mut runtime,
                        ready,
                        filter_id,
                        hook_config,
                    );
                }));
            });
            let snapshots = callback_test_playback_pair(&runtime, demux_id, dvr, &b, &c);
            let lengths: Vec<_> = snapshots
                .iter()
                .filter(|s| s.filter_id() == filter_id)
                .filter_map(|s| match s.event() {
                    FilterEventDelivery::Pes { data_length, .. } => Some(*data_length),
                    _ => None,
                })
                .collect();
            // 誤順序ならBの許可取得はAを同じループの後ろで永久に待つため、取得前に検査する。
            assert_eq!(lengths, vec![a_bytes.len(), b_bytes.len(), c.len()]);
            for snapshot in snapshots.iter().filter(|s| {
                s.filter_id() == filter_id && matches!(s.event(), FilterEventDelivery::Pes { .. })
            }) {
                deliver_current_for_test(&runtime, snapshot);
            }
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .unwrap()
                    .read_filter_fmq_bytes_for_test(filter_id)
                    .unwrap(),
                [a_bytes, b_bytes, c].concat()
            );
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn playback_and_delay_poll_share_owner_order_for_multiple_filters() {
        use super::demux_filter_dvr_ops::PLAYBACK_AFTER_PACKET_TEST_HOOK;
        use std::{sync::mpsc, time::Duration};
        let config = callback_test_config(false, false);
        for kind in [
            FilterDelayHintKind::TimeDelayMs,
            FilterDelayHintKind::DataSizeDelayBytes,
        ] {
            let delay = if kind == FilterDelayHintKind::TimeDelayMs {
                60_000
            } else {
                4096
            };
            let set_delay = move |runtime: &mut TunerServiceRuntime, filter_id, value| {
                runtime
                    .set_filter_delay_hint_request(
                        filter_id,
                        FilterDelayHintRequest { kind, value },
                    )
                    .unwrap();
            };
            let (mut service, demux_id, f1) =
                configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
            let f2 = add_callback_test_filter(&mut service, demux_id, &config, None);
            let dvr = open_callback_test_playback(&mut service, demux_id);
            set_delay(&mut service, f2, delay);
            let runtime = Arc::new(Mutex::new(service));
            let (a, a_bytes) = callback_test_data(false, false);
            let (b, b_bytes) = callback_test_data(false, true);
            let c = vec![0, 0, 1, 0xe0, 0, 7, 0x80, 0, 0, 9, 10, 11, 12];
            let is_length = |snapshot: &FilterEventDeliverySnapshot| {
                matches!(snapshot.event(), FilterEventDelivery::Pes { .. })
            };
            let immediate = callback_test_payload(&runtime, demux_id, Some(dvr), 0, &a);
            assert_eq!(
                immediate
                    .iter()
                    .filter(|s| is_length(s))
                    .map(FilterEventDeliverySnapshot::filter_id)
                    .collect::<Vec<_>>(),
                [f1]
            );
            for snapshot in &immediate {
                deliver_current_for_test(&runtime, snapshot);
            }
            drop(immediate);
            {
                let mut service = runtime.lock().unwrap();
                set_delay(&mut service, f2, 0);
                let ready = service.poll_filter_delay_delivery().unwrap().snapshots;
                defer_callback_test_length_notice_and_restart(
                    &mut service,
                    ready,
                    f2,
                    config.clone(),
                );
                set_delay(&mut service, f1, delay);
                set_delay(&mut service, f2, delay);
            }
            let hook_runtime = runtime.clone();
            let hook_config = config.clone();
            let (poll_send, poll_receive) = mpsc::channel();
            PLAYBACK_AFTER_PACKET_TEST_HOOK.with(|slot| {
                assert!(slot.borrow().is_none());
                *slot.borrow_mut() = Some(Box::new(move || {
                    let mut service = hook_runtime.lock().unwrap();
                    set_delay(&mut service, f2, 0);
                    let f2_b = service.poll_filter_delay_delivery().unwrap().snapshots;
                    defer_callback_test_length_notice_and_restart(
                        &mut service,
                        f2_b,
                        f2,
                        hook_config,
                    );
                    set_delay(&mut service, f1, 0);
                    poll_send
                        .send(service.poll_filter_delay_delivery().unwrap().snapshots)
                        .unwrap();
                }));
            });
            let playback = callback_test_playback_pair(&runtime, demux_id, dvr, &b, &c);
            let delayed = poll_receive.recv_timeout(Duration::from_secs(2)).unwrap();
            let lengths = |snapshots: &[FilterEventDeliverySnapshot]| {
                snapshots
                    .iter()
                    .filter_map(|s| match s.event() {
                        FilterEventDelivery::Pes { data_length, .. } => {
                            Some((s.filter_id(), *data_length))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            // 旧順序の相互待ちは、gateの待機開始前に検出する。
            assert_eq!(
                lengths(&playback),
                [(f1, c.len()), (f2, a_bytes.len()), (f2, c.len())]
            );
            assert_eq!(
                lengths(&delayed),
                [(f1, b_bytes.len()), (f2, b_bytes.len())]
            );
            let (send, receive) = mpsc::channel();
            std::thread::scope(|scope| {
                for batch in [playback, delayed] {
                    let send = send.clone();
                    let runtime = &runtime;
                    scope.spawn(move || {
                        for snapshot in batch.iter().filter(|s| is_length(s)) {
                            // AIDLと同じ配送計画で必要なstartIdを先行確定する。
                            // 他workerが同じIDを先に確定した場合は再照合する。
                            loop {
                                let plan = runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(snapshot)
                                    .unwrap();
                                let start = match plan {
                                    FilterCallbackDispatchPlan::StartId(start) => Some(start),
                                    FilterCallbackDispatchPlan::Ready => None,
                                    other => panic!("unexpected delivery plan: {other:?}"),
                                };
                                let delivery = start.as_ref().unwrap_or(snapshot);
                                let Some(mut permit) =
                                    TunerServiceRuntime::begin_filter_callback_delivery(
                                        runtime, delivery,
                                    )
                                    .unwrap()
                                else {
                                    continue;
                                };
                                if !runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_delivery_call(&mut permit)
                                    .unwrap()
                                {
                                    continue;
                                }
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(permit)
                                    .unwrap();
                                if start.is_none() {
                                    break;
                                }
                            }
                        }
                        send.send(()).unwrap();
                    });
                }
                for _ in 0..2 {
                    if receive.recv_timeout(Duration::from_secs(2)).is_err() {
                        for id in [f1, f2] {
                            crate::queue_cleanup_use_case::QueueCleanupUseCase::filter(
                                &mut runtime.lock().unwrap(),
                                id,
                            )
                            .execute()
                            .unwrap();
                        }
                        panic!("mixed Filter callback batches deadlocked");
                    }
                }
            });
            let expected = [a_bytes, b_bytes, c].concat();
            let service = runtime.lock().unwrap();
            let demux = service
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap();
            for id in [f1, f2] {
                assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), expected);
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn callback_start_id_success_cannot_consume_a_newer_reservation() {
        let config = callback_test_config(false, false);
        let (mut runtime, demux_id, filter_id) =
            configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
        restart_callback_test_filter(&mut runtime, filter_id, &config);
        let runtime = Arc::new(Mutex::new(runtime));
        let old = callback_test_input(&runtime, demux_id, None, 0);
        let old_start = start_id_snapshot(&old, filter_id, 1);
        // まだcallbackを開始していない受理権だけではIDを消費できない。
        let unstarted = TunerServiceRuntime::begin_filter_callback_delivery(&runtime, old_start)
            .unwrap()
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .commit_filter_callback_delivery(unstarted)
            .is_err());
        let mut started = TunerServiceRuntime::begin_filter_callback_delivery(&runtime, old_start)
            .unwrap()
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .begin_filter_callback_delivery_call(&mut started)
            .unwrap());
        // 同一settingsの再設定が外部callbackの終了を待たずに成功する。
        restart_callback_test_filter(&mut runtime.lock().unwrap(), filter_id, &config);
        runtime
            .lock()
            .unwrap()
            .commit_filter_callback_delivery(started)
            .unwrap();
        for snapshot in &old {
            assert!(
                TunerServiceRuntime::begin_filter_callback_delivery(&runtime, snapshot)
                    .unwrap()
                    .is_none()
            );
        }
        let fresh = callback_test_input(&runtime, demux_id, None, 1);
        let new_start = start_id_snapshot(&fresh, filter_id, 2);
        let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(&runtime, new_start)
            .unwrap()
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .begin_filter_callback_delivery_call(&mut permit)
            .unwrap());
        runtime
            .lock()
            .unwrap()
            .commit_filter_callback_delivery(permit)
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap()
                .pending_filter_start_id(filter_id)
                .unwrap(),
            None
        );
    }

    fn complete_callback_for_test(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        snapshot: &FilterEventDeliverySnapshot,
    ) {
        let mut permit = TunerServiceRuntime::begin_filter_callback_delivery(runtime, snapshot)
            .unwrap()
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .begin_filter_callback_delivery_call(&mut permit)
            .unwrap());
        runtime
            .lock()
            .unwrap()
            .commit_filter_callback_delivery(permit)
            .unwrap();
    }

    #[cfg(feature = "test-playback-fmq")]
    fn deliver_current_for_test(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        snapshot: &FilterEventDeliverySnapshot,
    ) {
        let plan = runtime
            .lock()
            .unwrap()
            .plan_filter_callback_dispatch(snapshot)
            .unwrap();
        match plan {
            FilterCallbackDispatchPlan::StartId(start) => {
                complete_callback_for_test(runtime, &start)
            }
            FilterCallbackDispatchPlan::Ready => {}
            other => panic!("unexpected dispatch decision: {other:?}"),
        }
        assert!(matches!(
            runtime
                .lock()
                .unwrap()
                .plan_filter_callback_dispatch(snapshot)
                .unwrap(),
            FilterCallbackDispatchPlan::Ready
        ));
        complete_callback_for_test(runtime, snapshot);
    }

    #[cfg(feature = "test-playback-fmq")]
    fn callback_test_config(section: bool, raw: bool) -> FilterConfig {
        if section {
            FilterConfig {
                open_type: FilterOpenType::TsSection,
                tpid: 0x100,
                kind: FilterConfigKind::TsSection {
                    check_crc: false,
                    repeat: true,
                    raw,
                    length_field_bits: 12,
                    condition: SectionCondition {
                        kind: SectionConditionKind::SectionBits,
                        filter: Vec::new(),
                        mask: Vec::new(),
                        mode: Vec::new(),
                        table_id: None,
                        version: None,
                    },
                },
            }
        } else {
            FilterConfig {
                open_type: FilterOpenType::TsPes,
                tpid: 0x100,
                kind: FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xffff,
                    raw,
                }),
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    fn callback_test_data(section: bool, b: bool) -> (Vec<u8>, Vec<u8>) {
        let data = if section {
            vec![0x70, 0x70, 5, 0xea, 0x60, 0x12, 0x34, if b { 2 } else { 1 }]
        } else if b {
            vec![0, 0, 1, 0xe0, 0, 8, 0x80, 0, 0, 4, 5, 6, 7, 8]
        } else {
            vec![0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3]
        };
        let mut ts_payload = data.clone();
        if section {
            ts_payload.insert(0, 0);
        }
        (ts_payload, data)
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn delayed_poll_returns_healthy_snapshots_across_demux_and_projection_failure() {
        for section in [false, true] {
            let config = callback_test_config(section, false);
            for separate_demux in [false, true] {
                for fail_first in [false, true] {
                    for deferred in [false, true] {
                        for projection_fault in [false, true] {
                            let (mut service, d1, f1) = configured_raw_filter(
                                config.open_type,
                                config.tpid,
                                config.kind.clone(),
                            );
                            let (mut service, d2, f2) = if separate_demux {
                                configured_raw_filter_in(
                                    service,
                                    config.open_type,
                                    config.tpid,
                                    config.kind.clone(),
                                )
                            } else {
                                let f2 = add_callback_test_filter(&mut service, d1, &config, None);
                                (service, d1, f2)
                            };
                            let ((failed_demux, failed), (healthy_demux, healthy)) = if fail_first {
                                ((d1, f1), (d2, f2))
                            } else {
                                ((d2, f2), (d1, f1))
                            };
                            let delay = |service: &mut TunerServiceRuntime, filter_id, value| {
                                service
                                    .set_filter_delay_hint_request(
                                        filter_id,
                                        FilterDelayHintRequest {
                                            kind: FilterDelayHintKind::TimeDelayMs,
                                            value,
                                        },
                                    )
                                    .unwrap();
                            };
                            if !deferred {
                                delay(&mut service, f1, 60_000);
                                delay(&mut service, f2, 60_000);
                            }
                            let (a, a_bytes) = callback_test_data(section, false);
                            let packet = packet_with_payload(0x100, true, &a);
                            let mut initial = push_and_project(&mut service, d1, &packet).1;
                            if separate_demux {
                                initial.extend(push_and_project(&mut service, d2, &packet).1);
                            }
                            if deferred {
                                assert!(initial.iter().any(|s| s.filter_id() == healthy));
                                for snapshot in initial {
                                    service.defer_filter_callback_snapshot(snapshot).unwrap();
                                }
                            } else {
                                assert!(initial.iter().all(|snapshot| matches!(
                                    snapshot.event(),
                                    FilterEventDelivery::Status(_)
                                )));
                                drop(initial);
                                delay(&mut service, f1, 0);
                                delay(&mut service, f2, 0);
                            }
                            if projection_fault {
                                // Objectはlive、registryだけを除去して投影の不変条件違反を注入する。
                                service
                                    .registry
                                    .unregister_filter(FilterRuntimeId(failed))
                                    .unwrap();
                            } else {
                                service
                                    .registry
                                    .demux_runtime(DemuxRuntimeId(failed_demux))
                                    .unwrap()
                                    .close_filter_producer_gate_for_test(failed);
                            }
                            let FilterCallbackBatchFailure { error, snapshots } =
                                service.poll_filter_delay_delivery().unwrap_err();
                            if projection_fault {
                                assert_eq!(
                                    error,
                                    HalError::internal(
                                        HalInternalKind::InvariantViolation,
                                        "event配送準備中にlive filter registry entryがありません"
                                    )
                                );
                            } else {
                                assert_eq!(
                                    error,
                                    HalError::internal(
                                        HalInternalKind::InvariantViolation,
                                        "demux runtime queue操作に失敗しました"
                                    )
                                );
                            }
                            assert!(snapshots.iter().all(|s| s.filter_id() == healthy));
                            let lengths =
                                |snapshots: &[FilterEventDeliverySnapshot]| -> Vec<usize> {
                                    snapshots
                                        .iter()
                                        .filter_map(|s| match s.event() {
                                            FilterEventDelivery::Pes { data_length, .. }
                                            | FilterEventDelivery::Section {
                                                data_length, ..
                                            } => Some(*data_length),
                                            _ => None,
                                        })
                                        .collect()
                                };
                            assert_eq!(lengths(&snapshots), [a_bytes.len()]);
                            let runtime = Arc::new(Mutex::new(service));
                            for snapshot in &snapshots {
                                deliver_current_for_test(&runtime, snapshot);
                            }
                            assert_eq!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .registry
                                    .demux_runtime(DemuxRuntimeId(healthy_demux))
                                    .unwrap()
                                    .read_filter_fmq_bytes_for_test(healthy)
                                    .unwrap(),
                                a_bytes
                            );
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn immediate_and_playback_projection_failure_returns_healthy_and_retries_length_in_order() {
        use crate::registry::FilterRegistryEntry;
        for section in [false, true] {
            let config = callback_test_config(section, false);
            let length = |snapshot: &FilterEventDeliverySnapshot| match snapshot.event() {
                FilterEventDelivery::Pes { data_length, .. }
                | FilterEventDelivery::Section { data_length, .. } => Some(*data_length),
                _ => None,
            };
            for fail_first in [false, true] {
                for playback in [false, true] {
                    for depth in 0..=2 {
                        for wrong_gate in [false, true] {
                            let (mut service, demux_id, f1) = configured_raw_filter(
                                config.open_type,
                                config.tpid,
                                config.kind.clone(),
                            );
                            let f2 =
                                add_callback_test_filter(&mut service, demux_id, &config, None);
                            let (failed, healthy) = if fail_first { (f1, f2) } else { (f2, f1) };
                            attach_test_raw_chain(
                                &mut service,
                                demux_id,
                                failed,
                                config.tpid,
                                depth,
                            );
                            let dvr = playback
                                .then(|| open_callback_test_playback(&mut service, demux_id));
                            let (a, a_bytes) = callback_test_data(section, false);
                            let (b, b_bytes) = if section {
                                let bytes = vec![0x80, 0x70, 6, 1, 2, 3, 4, 5, 6];
                                ([&[0], bytes.as_slice()].concat(), bytes)
                            } else {
                                callback_test_data(false, true)
                            };
                            let packet = packet_with_payload(0x100, true, &a);
                            let previous = service
                                .registry
                                .unregister_filter(FilterRuntimeId(failed))
                                .unwrap();
                            let wrong = if wrong_gate {
                                let wrong_packet = packet_with_payload(0x100, true, &b);
                                let (id, mut report) = add_duplicate_filter_gate_for_test(
                                    &mut service,
                                    failed,
                                    &config,
                                    &ValidatedTsPacket::validate(&wrong_packet).unwrap(),
                                );
                                let order = report
                                    .take_callback_orders()
                                    .into_iter()
                                    .find(|order| {
                                        matches!(
                                            order.event(),
                                            FilterEventDelivery::Pes { .. }
                                                | FilterEventDelivery::Section { .. }
                                        )
                                    })
                                    .unwrap();
                                service
                                    .registry
                                    .register_filter(FilterRegistryEntry {
                                        id: previous.id,
                                        owner_demux_id: id,
                                    })
                                    .unwrap();
                                Some((id, order))
                            } else {
                                None
                            };
                            let runtime = Arc::new(Mutex::new(service));
                            let result = if let Some((dvr_id, object)) = dvr {
                                runtime
                                    .lock()
                                    .unwrap()
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap()
                                    .write_playback_dvr_queue_bytes_for_test(dvr_id, &packet)
                                    .unwrap();
                                TunerServiceRuntime::consume_playback_dvr_for_object(
                                    &runtime,
                                    object,
                                    AidlObjectGeneration(1),
                                )
                                .map(|batch| batch.snapshots)
                            } else {
                                let mut guard = runtime.lock().unwrap();
                                let mut report = guard
                                    .registry
                                    .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                    .unwrap()
                                    .push_validated_ts_packet_from_typed_request(
                                        ValidatedPacketIngressRequest::new(
                                            &ValidatedTsPacket::validate(&packet).unwrap(),
                                            TsInputOrigin::frontend(1),
                                        ),
                                    );
                                guard.filter_event_delivery_snapshots(
                                    std::slice::from_mut(&mut report),
                                    &mut BTreeSet::new(),
                                )
                            };
                            let snapshots = if wrong_gate {
                                result.unwrap()
                            } else {
                                let FilterCallbackBatchFailure { error, snapshots } =
                                    result.unwrap_err();
                                assert_eq!(
                                    error,
                                    HalError::internal(
                                        HalInternalKind::InvariantViolation,
                                        "event配送準備中にlive filter registry entryがありません"
                                    )
                                );
                                snapshots
                            };
                            assert!(snapshots.iter().all(|s| s.filter_id() != failed));
                            assert_eq!(
                                snapshots
                                    .iter()
                                    .filter(|s| s.filter_id() == healthy)
                                    .filter_map(length)
                                    .collect::<Vec<_>>(),
                                [a_bytes.len()]
                            );
                            for snapshot in &snapshots {
                                deliver_current_for_test(&runtime, snapshot);
                            }
                            {
                                let mut guard = runtime.lock().unwrap();
                                if let Some((id, order)) = wrong {
                                    let demux = guard
                                        .registry
                                        .demux_runtime_mut(DemuxRuntimeId(id))
                                        .unwrap();
                                    assert!(matches!(
                                        demux.plan_filter_callback_order(&order).unwrap(),
                                        maleicacid_tuner_hal2_demux::FilterCallbackOrderPlan::Ready
                                    ));
                                    let mut permit = demux
                                        .filter_callback_admission(&order)
                                        .unwrap()
                                        .unwrap()
                                        .acquire()
                                        .unwrap()
                                        .unwrap();
                                    assert!(demux
                                        .begin_callback_delivery_call(
                                            failed,
                                            &mut permit,
                                            &[&order]
                                        )
                                        .unwrap());
                                    demux.commit_callback_delivery(failed, permit).unwrap();
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(failed).unwrap(),
                                        b_bytes
                                    );
                                    guard
                                        .registry
                                        .unregister_filter(FilterRuntimeId(failed))
                                        .unwrap();
                                }
                                guard.registry.register_filter(previous).unwrap();
                            }
                            let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                            assert_eq!(fresh.iter().filter(|s|s.filter_id()==failed).filter_map(length).collect::<Vec<_>>(),[a_bytes.len(),b_bytes.len()],"section={section} playback={playback} depth={depth} wrong_gate={wrong_gate}");
                            assert_eq!(
                                fresh
                                    .iter()
                                    .filter(|s| s.filter_id() == healthy)
                                    .filter_map(length)
                                    .collect::<Vec<_>>(),
                                [b_bytes.len()]
                            );
                            for snapshot in &fresh {
                                deliver_current_for_test(&runtime, snapshot);
                            }
                            for id in [failed, healthy] {
                                assert_eq!(
                                    runtime
                                        .lock()
                                        .unwrap()
                                        .registry
                                        .demux_runtime(DemuxRuntimeId(demux_id))
                                        .unwrap()
                                        .read_filter_fmq_bytes_for_test(id)
                                        .unwrap(),
                                    [a_bytes.as_slice(), b_bytes.as_slice()].concat()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn admitted_length_defer_retries_original_notice_without_resurrecting_stale_or_begun() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        for section in [false, true] {
            let config = callback_test_config(section, false);
            let length = |s: &FilterEventDeliverySnapshot| match s.event() {
                FilterEventDelivery::Pes { data_length, .. }
                | FilterEventDelivery::Section { data_length, .. } => Some(*data_length),
                _ => None,
            };
            for playback in [false, true] {
                for depth in 0..=2 {
                    for disposition in 0..3 {
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = if section {
                            let bytes = vec![0x80, 0x70, 6, 1, 2, 3, 4, 5, 6];
                            ([&[0], bytes.as_slice()].concat(), bytes)
                        } else {
                            callback_test_data(false, true)
                        };
                        let first = callback_test_payload(&runtime, demux_id, dvr, 0, &a);
                        let mut a_notice = None;
                        for snapshot in first {
                            if snapshot.filter_id() == filter_id && length(&snapshot).is_some() {
                                a_notice = Some(snapshot);
                            } else {
                                deliver_current_for_test(&runtime, &snapshot);
                            }
                        }
                        let a_notice = a_notice.unwrap();
                        let mut old = TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, &a_notice,
                        )
                        .unwrap()
                        .unwrap();
                        if disposition == 1 {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), filter_id)
                                .execute()
                                .unwrap();
                        } else if disposition == 2 {
                            assert!(runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut old)
                                .unwrap());
                            let bytes = runtime
                                .lock()
                                .unwrap()
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .read_filter_fmq_bytes_for_test(filter_id)
                                .unwrap();
                            assert_eq!(bytes, a_bytes);
                        }
                        runtime
                            .lock()
                            .unwrap()
                            .defer_filter_callback_snapshot(a_notice)
                            .unwrap();
                        if disposition == 2 {
                            runtime
                                .lock()
                                .unwrap()
                                .commit_filter_callback_delivery(old)
                                .unwrap();
                        } else {
                            assert!(!runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut old)
                                .unwrap());
                            drop(old);
                        }
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                        let expected_lengths = if disposition == 0 {
                            vec![a_bytes.len(), b_bytes.len()]
                        } else {
                            vec![b_bytes.len()]
                        };
                        assert_eq!(
                            fresh
                                .iter()
                                .filter(|s| s.filter_id() == filter_id)
                                .filter_map(length)
                                .collect::<Vec<_>>(),
                            expected_lengths
                        );
                        for snapshot in &fresh {
                            deliver_current_for_test(&runtime, snapshot);
                        }
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        assert_eq!(
                            bytes,
                            if disposition == 0 {
                                [a_bytes.as_slice(), b_bytes.as_slice()].concat()
                            } else {
                                b_bytes
                            }
                        );
                    }
                }
            }
        }
    }

    #[cfg(all(not(target_os = "android"), feature = "test-playback-fmq"))]
    #[test]
    fn later_fmq_failure_preserves_start_id_before_committed_notices() {
        use maleicacid_tuner_hal2_demux::FilterRuntimeState;
        let raw = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        for config in [
            callback_test_config(false, false),
            callback_test_config(true, false),
            raw,
        ] {
            let section = config.open_type == FilterOpenType::TsSection;
            let raw = config.open_type == FilterOpenType::TsRaw;
            let (a, a_bytes) = callback_test_data(section, false);
            let (b, b_bytes) = callback_test_data(section, true);
            for depth in 0..=3 {
                for playback in [false, true] {
                    for split in [false, true] {
                        for (cc_a, cc_b) in [(0, 1), (15, 0), (0, 2)] {
                            // 0:通常、1:二回目のNativeWriteFailed、2:二回目の容量不足。
                            for fault in 0..=2 {
                                // 0:初回、1:再開後未通知ID、2:再開後ID確定済み。
                                for history in 0..=2 {
                                    let first_len =
                                        if raw { TS_PACKET_SIZE } else { a_bytes.len() };
                                    let (mut service, demux_id, filter_id) =
                                        configured_raw_filter_in_with_capacity(
                                            TunerServiceRuntime::new(),
                                            config.open_type,
                                            config.tpid,
                                            config.kind.clone(),
                                            (if fault == 2 { first_len } else { 4096 }) as i32,
                                        );
                                    attach_test_raw_chain(
                                        &mut service,
                                        demux_id,
                                        filter_id,
                                        config.tpid,
                                        depth,
                                    );
                                    let playback_dvr = playback.then(|| {
                                        open_callback_test_playback(&mut service, demux_id)
                                    });
                                    let runtime = Arc::new(Mutex::new(service));
                                    let mut first = packet_with_payload(0x100, true, &a);
                                    first[3] |= cc_a;
                                    let mut second = packet_with_payload(0x100, true, &b);
                                    second[3] |= cc_b;
                                    let input = |packets: &[[u8; TS_PACKET_SIZE]]| {
                                        if let Some((dvr_id, object_id)) = playback_dvr {
                                            runtime
                                                .lock()
                                                .unwrap()
                                                .registry
                                                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                                                .unwrap()
                                                .write_playback_dvr_queue_bytes_for_test(
                                                    dvr_id,
                                                    &packets.concat(),
                                                )
                                                .unwrap();
                                            TunerServiceRuntime::consume_playback_dvr_for_object(
                                                &runtime,
                                                object_id,
                                                AidlObjectGeneration(1),
                                            )
                                            .unwrap()
                                            .snapshots
                                        } else {
                                            let mut service = runtime.lock().unwrap();
                                            let mut reports = packets.iter().map(|packet| {
                                                let validated = ValidatedTsPacket::validate(packet).unwrap();
                                                service.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)).unwrap()
                                                    .push_validated_ts_packet_from_typed_request(ValidatedPacketIngressRequest::new(
                                                        &validated, TsInputOrigin::frontend(1),
                                                    ))
                                            }).collect::<Vec<_>>();
                                            service
                                                .filter_event_delivery_snapshots(
                                                    &mut reports,
                                                    &mut BTreeSet::new(),
                                                )
                                                .unwrap()
                                        }
                                    };
                                    if history != 0 {
                                        restart_callback_test_filter(
                                            &mut runtime.lock().unwrap(),
                                            filter_id,
                                            &config,
                                        );
                                    }
                                    if history == 2 {
                                        // 実入力によりIDを一度確定し、実FMQを読み取って対照の空き容量を揃える。
                                        let mut prior = packet_with_payload(0x100, true, &a);
                                        prior[3] |= (cc_a + 15) & 15;
                                        let notices = input(&[prior]);
                                        complete_callback_for_test(
                                            &runtime,
                                            start_id_snapshot(&notices, filter_id, 1),
                                        );
                                        for notice in notices.iter().filter(|notice| {
                                            !matches!(
                                                notice.event(),
                                                FilterEventDelivery::StartId(_)
                                            )
                                        }) {
                                            complete_callback_for_test(&runtime, notice);
                                        }
                                        assert_eq!(
                                            runtime
                                                .lock()
                                                .unwrap()
                                                .registry
                                                .demux_runtime(DemuxRuntimeId(demux_id))
                                                .unwrap()
                                                .read_filter_fmq_bytes_for_test(filter_id)
                                                .unwrap()
                                                .len(),
                                            first_len
                                        );
                                    }
                                    if fault == 1 {
                                        runtime
                                            .lock()
                                            .unwrap()
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(demux_id))
                                            .unwrap()
                                            .fail_filter_fmq_write_on_attempt_for_test(filter_id, 2)
                                            .unwrap();
                                    }
                                    let snapshots = if split {
                                        let mut snapshots = input(&[first]);
                                        snapshots.extend(input(&[second]));
                                        snapshots
                                    } else {
                                        input(&[first, second])
                                    };
                                    let expected_first =
                                        if raw { first.to_vec() } else { a_bytes.clone() };
                                    let second_bytes = if raw {
                                        second.to_vec()
                                    } else {
                                        b_bytes.clone()
                                    };
                                    {
                                        let service = runtime.lock().unwrap();
                                        let demux = service
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(demux_id))
                                            .unwrap();
                                        assert_eq!(
                                            demux.filter_snapshot(filter_id).unwrap().state,
                                            if fault == 1 {
                                                FilterRuntimeState::Failed
                                            } else {
                                                FilterRuntimeState::Started
                                            }
                                        );
                                        assert_eq!(
                                            demux
                                                .read_filter_fmq_bytes_for_test(filter_id)
                                                .unwrap(),
                                            if fault == 0 {
                                                [expected_first, second_bytes].concat()
                                            } else {
                                                expected_first
                                            }
                                        );
                                    }
                                    let notices = snapshots
                                        .iter()
                                        .filter(|snapshot| snapshot.filter_id() == filter_id)
                                        .collect::<Vec<_>>();
                                    let expected_id = history == 1;
                                    let data = notices
                                        .iter()
                                        .filter(|snapshot| match snapshot.event() {
                                            FilterEventDelivery::Pes { .. }
                                            | FilterEventDelivery::Section { .. } => !raw,
                                            FilterEventDelivery::Status(
                                                FilterStatusEvent::DataReady,
                                            ) => raw,
                                            _ => false,
                                        })
                                        .copied()
                                        .collect::<Vec<_>>();
                                    assert!(!data.is_empty());
                                    if expected_id {
                                        // 一括・分割とも、先行dataの開始前に未通知IDを要求する。
                                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(&runtime, data[0]).unwrap().is_none(),
                                            "未通知IDを追い越した: {config:?} depth={depth} playback={playback} split={split} cc={cc_a}/{cc_b} fault={fault}");
                                        let id = start_id_snapshot(&snapshots, filter_id, 1);
                                        complete_callback_for_test(&runtime, id);
                                        assert!(
                                            TunerServiceRuntime::begin_filter_callback_delivery(
                                                &runtime, id
                                            )
                                            .unwrap()
                                            .is_none()
                                        );
                                    } else {
                                        assert!(!notices.iter().any(|snapshot| matches!(
                                            snapshot.event(),
                                            FilterEventDelivery::StartId(_)
                                        )));
                                    }
                                    // 旧IDが確定したら先行通知だけでなく、全正常通知を順番通りに配送する。
                                    for notice in notices {
                                        if !matches!(
                                            notice.event(),
                                            FilterEventDelivery::StartId(_)
                                        ) {
                                            complete_callback_for_test(&runtime, notice);
                                        }
                                    }
                                    assert_eq!(
                                        runtime
                                            .lock()
                                            .unwrap()
                                            .registry
                                            .demux_runtime(DemuxRuntimeId(demux_id))
                                            .unwrap()
                                            .pending_filter_start_id(filter_id)
                                            .unwrap(),
                                        None
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn playback_consume_failure_preserves_committed_filter_notices() {
        use super::demux_filter_dvr_ops::PLAYBACK_AFTER_PACKET_TEST_HOOK;
        use crate::object_close_txn::{close_object_use_case, finish_simulated_public_close};
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

        #[derive(Clone, Copy, Debug)]
        enum DvrBoundary {
            None,
            Close,
            Stop,
            Flush,
        }
        #[derive(Clone, Copy, Debug)]
        enum FilterBoundary {
            None,
            Flush,
            Close,
        }
        let generation = AidlObjectGeneration(1);
        for section in [false, true] {
            for playback_source in [false, true] {
                for boundary in [
                    DvrBoundary::None,
                    DvrBoundary::Close,
                    DvrBoundary::Stop,
                    DvrBoundary::Flush,
                ] {
                    for filter_boundary in [
                        FilterBoundary::None,
                        FilterBoundary::Flush,
                        FilterBoundary::Close,
                    ] {
                        let config = callback_test_config(section, false);
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        let dvr = open_callback_test_playback(&mut service, demux_id);
                        let runtime = Arc::new(Mutex::new(service));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = callback_test_data(section, true);
                        let notice_length = |s: &FilterEventDeliverySnapshot| match s.event() {
                            FilterEventDelivery::Pes { data_length, .. }
                            | FilterEventDelivery::Section { data_length, .. } => {
                                Some(*data_length)
                            }
                            _ => None,
                        };

                        let initial = callback_test_payload(
                            &runtime,
                            demux_id,
                            playback_source.then_some(dvr),
                            0,
                            &a,
                        );
                        // 実FMQにAを書き、同一設定の再start待ちで長さ票だけをownerへ戻す。
                        {
                            let mut service = runtime.lock().unwrap();
                            defer_callback_test_length_notice_and_restart(
                                &mut service,
                                initial,
                                filter_id,
                                config.clone(),
                            );
                        }

                        let hook_runtime = runtime.clone();
                        let (close_send, close_receive) = std::sync::mpsc::channel();
                        PLAYBACK_AFTER_PACKET_TEST_HOOK.with(|slot| {
                            assert!(slot.borrow().is_none());
                            *slot.borrow_mut() = Some(Box::new(move || {
                                let mut service = hook_runtime.lock().unwrap();
                                match filter_boundary {
                                    FilterBoundary::None => {}
                                    FilterBoundary::Flush => {
                                        QueueCleanupUseCase::filter(&mut service, filter_id)
                                            .execute()
                                            .unwrap()
                                    }
                                    FilterBoundary::Close => {
                                        let plan = close_object_use_case(
                                            &mut service,
                                            AidlObjectId(20_000 + i64::from(filter_id)),
                                            generation,
                                            AidlObjectKind::Filter,
                                            AidlMethodCall::FilterClose,
                                        )
                                        .unwrap();
                                        finish_simulated_public_close(&mut service, plan).unwrap();
                                    }
                                }
                                let plan = match boundary {
                                    DvrBoundary::None => None,
                                    DvrBoundary::Close => Some(
                                        close_object_use_case(
                                            &mut service,
                                            dvr.1,
                                            generation,
                                            AidlObjectKind::Dvr,
                                            AidlMethodCall::DvrClose,
                                        )
                                        .unwrap(),
                                    ),
                                    DvrBoundary::Stop => {
                                        service.transact_stop_dvr_runtime(dvr.0).unwrap();
                                        None
                                    }
                                    DvrBoundary::Flush => {
                                        QueueCleanupUseCase::dvr(&mut service, dvr.0)
                                            .execute()
                                            .unwrap();
                                        None
                                    }
                                };
                                close_send.send(plan).unwrap();
                            }));
                        });
                        runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .write_playback_dvr_queue_bytes_for_test(
                                dvr.0,
                                &packet_with_payload(0x101, true, &b),
                            )
                            .unwrap();
                        let result = TunerServiceRuntime::consume_playback_dvr_for_object(
                            &runtime, dvr.1, generation,
                        );
                        let snapshots = if matches!(boundary, DvrBoundary::Close) {
                            let FilterCallbackBatchFailure { error, snapshots } =
                                result.expect_err("Closing DVR must fail next consume");
                            assert!(
                                matches!(
                                    error,
                                    HalError::InvalidState {
                                        kind: HalInvalidStateKind::InvalidLifecycle,
                                        ..
                                    }
                                ),
                                "{error:?}"
                            );
                            snapshots
                        } else {
                            result.unwrap().snapshots
                        };
                        let notices = snapshots
                            .iter()
                            .filter(|s| s.filter_id() == filter_id && notice_length(s).is_some())
                            .collect::<Vec<_>>();
                        assert_eq!(
                            notices.len(),
                            1,
                            "{section} {playback_source} {boundary:?} {filter_boundary:?}"
                        );
                        let old = notices[0];
                        assert_eq!(notice_length(old), Some(a_bytes.len()));
                        if matches!(filter_boundary, FilterBoundary::None) {
                            deliver_current_for_test(&runtime, old);
                        } else {
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(old)
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Stale
                            ));
                        }

                        assert!(runtime
                            .lock()
                            .unwrap()
                            .poll_filter_delay_delivery()
                            .unwrap()
                            .snapshots
                            .iter()
                            .all(|s| notice_length(s).is_none()));

                        // 実際のclose登録解除後の新DVR、または同じDVRのstop/start・flush後にBを入力する。
                        let plan = close_receive.recv().unwrap();
                        let next_dvr = {
                            let mut service = runtime.lock().unwrap();
                            if let Some(plan) = plan {
                                finish_simulated_public_close(&mut service, plan).unwrap();
                                open_callback_test_playback(&mut service, demux_id)
                            } else {
                                if matches!(boundary, DvrBoundary::Stop) {
                                    service.transact_start_dvr_runtime(dvr.0).unwrap();
                                }
                                dvr
                            }
                        };
                        let next_filter = if matches!(filter_boundary, FilterBoundary::Close) {
                            add_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                demux_id,
                                &config,
                                None,
                            )
                        } else {
                            filter_id
                        };
                        let next = callback_test_payload(&runtime, demux_id, Some(next_dvr), 1, &b);
                        let lengths = next
                            .iter()
                            .filter(|s| s.filter_id() == next_filter)
                            .filter_map(notice_length)
                            .collect::<Vec<_>>();
                        assert_eq!(lengths, [b_bytes.len()]);
                        for snapshot in next
                            .iter()
                            .filter(|s| s.filter_id() == next_filter && notice_length(s).is_some())
                        {
                            deliver_current_for_test(&runtime, snapshot);
                        }
                        assert_eq!(
                            runtime
                                .lock()
                                .unwrap()
                                .registry
                                .demux_runtime(DemuxRuntimeId(demux_id))
                                .unwrap()
                                .read_filter_fmq_bytes_for_test(next_filter)
                                .unwrap(),
                            if matches!(filter_boundary, FilterBoundary::None) {
                                [a_bytes, b_bytes].concat()
                            } else {
                                b_bytes
                            }
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn raw_ready_survives_same_settings_restart_or_explicit_flush() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        for depth in 0..=3 {
            for playback in [false, true] {
                for kind in 0..3 {
                    for mode in 0..4 {
                        let config = if kind == 0 {
                            FilterConfig {
                                open_type: FilterOpenType::TsRaw,
                                tpid: 0x100,
                                kind: FilterConfigKind::TsRaw,
                            }
                        } else {
                            callback_test_config(kind == 2, true)
                        };
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        let (top, _) = attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (payload, data) = callback_test_data(kind == 2, false);
                        let snapshots = callback_test_payload(&runtime, demux_id, dvr, 0, &payload);
                        let ready = snapshots
                            .iter()
                            .find(|s| {
                                s.filter_id == filter_id
                                    && s.event().clone()
                                        == FilterEventDelivery::Status(FilterStatusEvent::DataReady)
                            })
                            .unwrap();
                        let mut before = (mode == 1).then(|| {
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, ready)
                                .unwrap()
                                .unwrap()
                        });
                        if mode == 2 {
                            let mut service = runtime.lock().unwrap();
                            service.transact_stop_filter_runtime(filter_id).unwrap();
                            service.start_filter_runtime(filter_id).unwrap();
                        } else {
                            restart_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                filter_id,
                                &config,
                            );
                        }
                        if let Some(mut permit) = before.take() {
                            assert!(!runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut permit)
                                .unwrap());
                        }
                        if mode == 3 {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), top)
                                .execute()
                                .unwrap();
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(ready)
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Stale
                            ));
                        } else {
                            if mode == 2 {
                                assert!(matches!(
                                    runtime
                                        .lock()
                                        .unwrap()
                                        .plan_filter_callback_dispatch(ready)
                                        .unwrap(),
                                    FilterCallbackDispatchPlan::Ready
                                ));
                            } else {
                                assert!(matches!(
                                    runtime
                                        .lock()
                                        .unwrap()
                                        .plan_filter_callback_dispatch(ready)
                                        .unwrap(),
                                    FilterCallbackDispatchPlan::StartId(_)
                                ));
                            }
                            deliver_current_for_test(&runtime, ready);
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(ready)
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Stale
                            ));
                        }
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        let expected = if mode == 3 {
                            Vec::new()
                        } else if kind == 0 {
                            packet_with_payload(0x100, true, &payload).to_vec()
                        } else {
                            data
                        };
                        assert_eq!(
                            bytes, expected,
                            "depth={depth} playback={playback} kind={kind} mode={mode}"
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn prepared_supersession_defers_real_receipts_until_start() {
        for depth in 0..=3 {
            for playback in [false, true] {
                for section in [false, true] {
                    for mode in 0..3 {
                        let acquired = mode != 0;
                        let consecutive = mode == 2;
                        let config = callback_test_config(section, false);
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        restart_callback_test_filter(&mut service, filter_id, &config);
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = callback_test_data(section, true);
                        let old = callback_test_payload(&runtime, demux_id, dvr, 0, &a);
                        let old_start = start_id_snapshot(&old, filter_id, 1);
                        let mut before = acquired.then(|| {
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, old_start)
                                .unwrap()
                                .unwrap()
                        });
                        {
                            let mut service = runtime.lock().unwrap();
                            service.transact_stop_filter_runtime(filter_id).unwrap();
                            service
                                .configure_filter_runtime_request(filter_id, config.clone())
                                .unwrap();
                            if consecutive {
                                // ID1の配送は許可済みだが未呼び出し。同一設定の再設定が連続2回成功するとID3だけが予約される。
                                service
                                    .configure_filter_runtime_request(filter_id, config.clone())
                                    .unwrap();
                            }
                        }
                        let expected_id = if consecutive { 3 } else { 2 };
                        if let Some(mut permit) = before.take() {
                            assert!(!runtime
                                .lock()
                                .unwrap()
                                .begin_filter_callback_delivery_call(&mut permit)
                                .unwrap());
                        }
                        assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                            &runtime, old_start
                        )
                        .unwrap()
                        .is_none());
                        for snapshot in old
                            .into_iter()
                            .filter(|s| s.filter_id == filter_id && s.has_callback_order())
                        {
                            assert!(matches!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .plan_filter_callback_dispatch(&snapshot)
                                    .unwrap(),
                                FilterCallbackDispatchPlan::Deferred
                            ));
                            assert!(TunerServiceRuntime::begin_filter_callback_delivery(
                                &runtime, &snapshot
                            )
                            .unwrap()
                            .is_none());
                            runtime
                                .lock()
                                .unwrap()
                                .defer_filter_callback_snapshot(snapshot)
                                .unwrap();
                        }
                        let FilterCallbackBatch {
                            snapshots: stopped,
                            next_deadline: deadline,
                        } = runtime
                            .lock()
                            .unwrap()
                            .poll_filter_delay_delivery()
                            .unwrap();
                        assert!(stopped.iter().all(|s| s.filter_id != filter_id));
                        assert!(deadline.is_none());
                        runtime
                            .lock()
                            .unwrap()
                            .start_filter_runtime(filter_id)
                            .unwrap();
                        let mut lengths = Vec::new();
                        if acquired {
                            // start後の新規パケットは不要。既存の遅延通知の確認処理だけで保持したAを再投影する必要がある。
                            let FilterCallbackBatch {
                                snapshots: ready,
                                next_deadline: _,
                            } = runtime
                                .lock()
                                .unwrap()
                                .poll_filter_delay_delivery()
                                .unwrap();
                            let start = start_id_snapshot(&ready, filter_id, expected_id);
                            complete_callback_for_test(&runtime, start);
                            for s in ready
                                .iter()
                                .filter(|s| s.filter_id == filter_id && s.has_callback_order())
                            {
                                deliver_current_for_test(&runtime, s);
                                if let FilterEventDelivery::Pes { data_length, .. }
                                | FilterEventDelivery::Section { data_length, .. } =
                                    s.event().clone()
                                {
                                    lengths.push(data_length);
                                }
                            }
                            assert_eq!(lengths, vec![a_bytes.len()]);
                        }
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                        if !acquired {
                            let start = start_id_snapshot(&fresh, filter_id, expected_id);
                            complete_callback_for_test(&runtime, start);
                        }
                        lengths.extend(
                            fresh
                                .iter()
                                .filter(|s| s.filter_id == filter_id && s.has_callback_order())
                                .filter_map(|s| {
                                    deliver_current_for_test(&runtime, s);
                                    match s.event().clone() {
                                        FilterEventDelivery::Pes { data_length, .. }
                                        | FilterEventDelivery::Section { data_length, .. } => {
                                            Some(data_length)
                                        }
                                        _ => None,
                                    }
                                }),
                        );
                        assert_eq!(lengths, vec![a_bytes.len(), b_bytes.len()]);
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        assert_eq!(bytes, [a_bytes, b_bytes].concat());
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn failed_start_id_fences_unattempted_notices_until_data_boundary() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        for depth in 0..=3 {
            for section in [false, true] {
                for flush in [false, true] {
                    for projected in [false, true] {
                        let config = callback_test_config(section, false);
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        let (top, _) = attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        let dvr = Some(open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = callback_test_data(section, true);
                        if projected {
                            restart_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                filter_id,
                                &config,
                            );
                        }
                        let old = callback_test_payload(&runtime, demux_id, dvr, 0, &a);
                        if !projected {
                            restart_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                filter_id,
                                &config,
                            );
                        }
                        let old_data = old
                            .iter()
                            .find(|s| {
                                s.filter_id == filter_id
                                    && matches!(
                                        s.event().clone(),
                                        FilterEventDelivery::Pes { .. }
                                            | FilterEventDelivery::Section { .. }
                                    )
                            })
                            .unwrap();
                        let synthesized = if projected {
                            None
                        } else {
                            let FilterCallbackDispatchPlan::StartId(start) = runtime
                                .lock()
                                .unwrap()
                                .plan_filter_callback_dispatch(old_data)
                                .unwrap()
                            else {
                                panic!("missing synthesized start ID")
                            };
                            Some(start)
                        };
                        let start = synthesized
                            .as_ref()
                            .unwrap_or_else(|| start_id_snapshot(&old, filter_id, 1));
                        let mut permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, start)
                                .unwrap()
                                .unwrap();
                        assert!(runtime
                            .lock()
                            .unwrap()
                            .begin_filter_callback_delivery_call(&mut permit)
                            .unwrap());
                        drop(permit);
                        assert!(matches!(
                            runtime
                                .lock()
                                .unwrap()
                                .plan_filter_callback_dispatch(old_data)
                                .unwrap(),
                            FilterCallbackDispatchPlan::Stale
                        ));
                        restart_callback_test_filter(
                            &mut runtime.lock().unwrap(),
                            filter_id,
                            &config,
                        );
                        if flush {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), top)
                                .execute()
                                .unwrap();
                        }
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                        if flush {
                            let start = start_id_snapshot(&fresh, filter_id, 2);
                            complete_callback_for_test(&runtime, start);
                            for s in fresh
                                .iter()
                                .filter(|s| s.filter_id == filter_id && s.has_callback_order())
                            {
                                deliver_current_for_test(&runtime, s);
                            }
                        } else {
                            assert!(fresh.iter().all(|s| s.filter_id != filter_id));
                        }
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        assert_eq!(
                            bytes,
                            if flush {
                                b_bytes
                            } else {
                                [a_bytes, b_bytes].concat()
                            }
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn playback_source_filter_validation_diagnostic_is_recorded_once() {
        for generation_mismatch in [true, false] {
            let config = callback_test_config(false, false);
            let (mut service, demux_id, filter_id) =
                configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
            let (dvr_id, object_id) = open_callback_test_playback(&mut service, demux_id);
            service.transact_stop_filter_runtime(filter_id).unwrap();
            let descrambler_id = service.allocate_descrambler_runtime().unwrap().id.0;
            service
                .set_descrambler_demux_source(descrambler_id, demux_id)
                .unwrap();
            service
                .add_descrambler_pid_non_null_source(descrambler_id, 0x100, filter_id)
                .unwrap();
            let mut reconfigured = config;
            if generation_mismatch {
                reconfigured.kind = FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xe0,
                    raw: false,
                });
            } else {
                reconfigured.tpid = 0x101;
            }
            service
                .configure_filter_runtime_request(filter_id, reconfigured)
                .unwrap();
            service.start_filter_runtime(filter_id).unwrap();
            let mut packet =
                packet_with_payload(0x100, true, &[0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3]);
            packet[3] |= 0x80;
            service
                .registry
                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                .unwrap()
                .write_playback_dvr_queue_bytes_for_test(dvr_id, &packet)
                .unwrap();
            let shared = Arc::new(Mutex::new(service));
            let batch = TunerServiceRuntime::consume_playback_dvr_for_object(
                &shared,
                object_id,
                AidlObjectGeneration(1),
            )
            .unwrap();
            assert!(batch.snapshots.is_empty());
            let service = shared.lock().unwrap();
            let history = service.packet_pipeline_diagnostics();
            let expected_error = if generation_mismatch {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "source filter generation changed before packet descramble",
                )
            } else {
                HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "source filter PID does not match descrambler PID",
                )
            };
            crate::tests::assert_source_filter_validation_diagnostic(
                history.records().iter().map(|record| &record.diagnostic),
                0x100,
                filter_id,
                &expected_error,
            );
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projected_callback_transfer_preserves_large_playback_batch() {
        for packets in [31usize, 32, 256] {
            let config = callback_test_config(false, false);
            let (mut service, demux_id, filter_id) =
                configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
            let (dvr_id, object_id) =
                open_callback_test_playback_with_capacity(&mut service, demux_id, 65_536);
            let runtime = Arc::new(Mutex::new(service));
            let mut input = Vec::new();
            let mut expected = Vec::new();
            for index in 0..packets {
                let payload = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, index as u8, 2, 3];
                let mut packet = packet_with_payload(0x100, true, &payload);
                packet[3] |= (index % 16) as u8;
                input.extend(packet);
                expected.extend(payload);
            }
            runtime
                .lock()
                .unwrap()
                .registry
                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                .unwrap()
                .write_playback_dvr_queue_bytes_for_test(dvr_id, &input)
                .unwrap();
            let snapshots = TunerServiceRuntime::consume_playback_dvr_for_object(
                &runtime,
                object_id,
                AidlObjectGeneration(1),
            )
            .unwrap()
            .snapshots;
            let count = snapshots.len();
            assert_eq!(
                snapshots
                    .iter()
                    .filter(|notice| matches!(notice.event(), FilterEventDelivery::Pes { .. }))
                    .count(),
                packets
            );
            {
                let mut service = runtime.lock().unwrap();
                service.transact_stop_filter_runtime(filter_id).unwrap();
                service
                    .configure_filter_runtime_request(filter_id, config.clone())
                    .unwrap();
                for snapshot in snapshots {
                    assert!(matches!(
                        service.plan_filter_callback_dispatch(&snapshot).unwrap(),
                        FilterCallbackDispatchPlan::Deferred
                    ));
                    service.defer_filter_callback_snapshot(snapshot).unwrap();
                }
                assert!(service
                    .poll_filter_delay_delivery()
                    .unwrap()
                    .snapshots
                    .is_empty());
                service.start_filter_runtime(filter_id).unwrap();
            }
            let FilterCallbackBatch {
                snapshots: reprojected,
                next_deadline: _,
            } = runtime
                .lock()
                .unwrap()
                .poll_filter_delay_delivery()
                .unwrap();
            assert_eq!(reprojected.len(), count + 1);
            assert_eq!(
                reprojected
                    .iter()
                    .filter(|notice| matches!(notice.event(), FilterEventDelivery::Pes { .. }))
                    .count(),
                packets
            );
            for notice in &reprojected {
                deliver_current_for_test(&runtime, notice);
            }
            let bytes = runtime
                .lock()
                .unwrap()
                .registry
                .demux_runtime(DemuxRuntimeId(demux_id))
                .unwrap()
                .read_filter_fmq_bytes_for_test(filter_id)
                .unwrap();
            assert_eq!(bytes, expected);
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn failed_length_callback_fences_only_length_notices_until_flush() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        for depth in 0..=3 {
            for section in [false, true] {
                for with_id in [false, true] {
                    for flush in [false, true] {
                        let config = callback_test_config(section, false);
                        let (mut service, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        let (top, _) = attach_test_raw_chain(
                            &mut service,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        if with_id {
                            restart_callback_test_filter(&mut service, filter_id, &config);
                        }
                        let dvr = Some(open_callback_test_playback(&mut service, demux_id));
                        let runtime = Arc::new(Mutex::new(service));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = callback_test_data(section, true);
                        let old = callback_test_payload(&runtime, demux_id, dvr, 0, &a);
                        if with_id {
                            complete_callback_for_test(
                                &runtime,
                                start_id_snapshot(&old, filter_id, 1),
                            );
                        }
                        let is_length = |s: &&FilterEventDeliverySnapshot| {
                            s.filter_id == filter_id
                                && matches!(
                                    s.event(),
                                    FilterEventDelivery::Pes { .. }
                                        | FilterEventDelivery::Section { .. }
                                )
                        };
                        let first = old.iter().find(is_length).unwrap();
                        let mut permit =
                            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, first)
                                .unwrap()
                                .unwrap();
                        assert!(runtime
                            .lock()
                            .unwrap()
                            .begin_filter_callback_delivery_call(&mut permit)
                            .unwrap());
                        // 実際に呼び出したコールバックが失敗したため、確定も再配送もしない。
                        drop(permit);
                        for status in old.iter().filter(|s| {
                            s.filter_id == filter_id
                                && matches!(s.event(), FilterEventDelivery::Status(_))
                        }) {
                            complete_callback_for_test(&runtime, status);
                        }
                        if flush {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), top)
                                .execute()
                                .unwrap();
                        }
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                        assert_eq!(fresh.iter().filter(is_length).count(), usize::from(flush));
                        for notice in fresh
                            .iter()
                            .filter(|s| s.filter_id == filter_id && s.has_callback_order())
                        {
                            deliver_current_for_test(&runtime, notice);
                        }
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        assert_eq!(
                            bytes,
                            if flush {
                                b_bytes
                            } else {
                                [a_bytes, b_bytes].concat()
                            }
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn same_settings_callback_preserves_fmq_notification_order() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        use std::{sync::mpsc, thread, time::Duration};

        fn deliver(
            runtime: &Arc<Mutex<TunerServiceRuntime>>,
            snapshot: &FilterEventDeliverySnapshot,
        ) -> bool {
            let Some(mut permit) =
                TunerServiceRuntime::begin_filter_callback_delivery(runtime, snapshot).unwrap()
            else {
                return false;
            };
            assert!(runtime
                .lock()
                .unwrap()
                .begin_filter_callback_delivery_call(&mut permit)
                .unwrap());
            runtime
                .lock()
                .unwrap()
                .commit_filter_callback_delivery(permit)
                .unwrap();
            true
        }
        fn typed_event(
            snapshots: &[FilterEventDeliverySnapshot],
            filter_id: i32,
        ) -> &FilterEventDeliverySnapshot {
            snapshots
                .iter()
                .find(|s| {
                    s.filter_id == filter_id
                        && matches!(
                            s.event().clone(),
                            FilterEventDelivery::Pes { .. } | FilterEventDelivery::Section { .. }
                        )
                })
                .unwrap()
        }
        fn length(snapshot: &FilterEventDeliverySnapshot) -> usize {
            match snapshot.event().clone() {
                FilterEventDelivery::Pes { data_length, .. }
                | FilterEventDelivery::Section { data_length, .. } => data_length,
                _ => panic!("expected FMQ data notification"),
            }
        }

        for depth in 0..=3 {
            for playback in [false, true] {
                for section in [false, true] {
                    // reconfigureのみ、stop/startのみ、明示flush、A通知済・未読。
                    for mode in 0..4 {
                        let config = callback_test_config(section, false);
                        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
                            config.open_type,
                            config.tpid,
                            config.kind.clone(),
                        );
                        let (top, _) = attach_test_raw_chain(
                            &mut runtime,
                            demux_id,
                            filter_id,
                            config.tpid,
                            depth,
                        );
                        let dvr =
                            playback.then(|| open_callback_test_playback(&mut runtime, demux_id));
                        let runtime = Arc::new(Mutex::new(runtime));
                        let (a, a_bytes) = callback_test_data(section, false);
                        let (b, b_bytes) = callback_test_data(section, true);
                        let old = callback_test_payload(&runtime, demux_id, dvr, 0, &a);
                        let old_event = typed_event(&old, filter_id);
                        let mut notifications = Vec::new();
                        if mode == 3 {
                            assert!(deliver(&runtime, old_event));
                            notifications.push(length(old_event));
                        }
                        if mode == 1 {
                            let mut service = runtime.lock().unwrap();
                            service.transact_stop_filter_runtime(filter_id).unwrap();
                            service.start_filter_runtime(filter_id).unwrap();
                        } else {
                            restart_callback_test_filter(
                                &mut runtime.lock().unwrap(),
                                filter_id,
                                &config,
                            );
                        }
                        if mode == 2 {
                            QueueCleanupUseCase::filter(&mut runtime.lock().unwrap(), top)
                                .execute()
                                .unwrap();
                        }
                        let fresh = callback_test_payload(&runtime, demux_id, dvr, 1, &b);
                        let fresh_event = typed_event(&fresh, filter_id);
                        let first = if mode < 2 { old_event } else { fresh_event };
                        let required = runtime
                            .lock()
                            .unwrap()
                            .plan_filter_callback_dispatch(first)
                            .unwrap();
                        if mode == 1 {
                            assert!(matches!(required, FilterCallbackDispatchPlan::Ready));
                        } else {
                            let FilterCallbackDispatchPlan::StartId(required) = required else {
                                panic!("startId配送計画がありません");
                            };
                            assert_eq!(required.event().clone(), FilterEventDelivery::StartId(1));
                            assert!(deliver(&runtime, &required));
                            assert!(!deliver(&runtime, &required));
                        }
                        assert!(matches!(
                            runtime
                                .lock()
                                .unwrap()
                                .plan_filter_callback_dispatch(first)
                                .unwrap(),
                            FilterCallbackDispatchPlan::Ready
                        ));
                        if mode < 2 {
                            // B配送workerが先に受付しても、実FMQの先頭Aの通知を追い越せない。
                            let worker_runtime = Arc::clone(&runtime);
                            thread::scope(|scope| {
                                let worker_event = fresh_event;
                                let (entered, entered_rx) = mpsc::channel();
                                let (sent, received) = mpsc::channel();
                                let worker = scope.spawn(move || {
                                    maleicacid_tuner_hal2_demux::FilterCallbackAdmission::set_wait_notification_for_test(entered);
                                    let permit =
                                        TunerServiceRuntime::begin_filter_callback_delivery(
                                            &worker_runtime,
                                            &worker_event,
                                        )
                                        .unwrap()
                                        .unwrap();
                                    sent.send(permit).unwrap();
                                });
                                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                                let (first_sent, first_received) = mpsc::channel();
                                let first_runtime = Arc::clone(&runtime);
                                let first_worker = scope.spawn(move || {
                                    let permit =
                                        TunerServiceRuntime::begin_filter_callback_delivery(
                                            &first_runtime,
                                            old_event,
                                        )
                                        .unwrap()
                                        .unwrap();
                                    first_sent.send(permit).unwrap();
                                });
                                let mut old_permit =
                                    first_received.recv_timeout(Duration::from_secs(2)).unwrap();
                                first_worker.join().unwrap();
                                assert!(received.try_recv().is_err());
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_delivery_call(&mut old_permit)
                                    .unwrap());
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(old_permit)
                                    .unwrap();
                                notifications.push(length(old_event));
                                let mut fresh_permit =
                                    received.recv_timeout(Duration::from_secs(2)).unwrap();
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .begin_filter_callback_delivery_call(&mut fresh_permit)
                                    .unwrap());
                                runtime
                                    .lock()
                                    .unwrap()
                                    .commit_filter_callback_delivery(fresh_permit)
                                    .unwrap();
                                worker.join().unwrap();
                            });
                        } else {
                            assert!(!deliver(&runtime, old_event));
                            assert!(deliver(&runtime, fresh_event));
                        }
                        notifications.push(length(fresh_event));
                        assert!(!deliver(&runtime, fresh_event));
                        let bytes = runtime
                            .lock()
                            .unwrap()
                            .registry
                            .demux_runtime(DemuxRuntimeId(demux_id))
                            .unwrap()
                            .read_filter_fmq_bytes_for_test(filter_id)
                            .unwrap();
                        let expected = if mode == 2 {
                            vec![b_bytes]
                        } else {
                            vec![a_bytes, b_bytes]
                        };
                        let mut offset = 0;
                        assert_eq!(
                            notifications.len(),
                            expected.len(),
                            "depth={depth} playback={playback} section={section} mode={mode}"
                        );
                        for (length, expected) in notifications.into_iter().zip(expected) {
                            assert_eq!(length, expected.len());
                            assert_eq!(&bytes[offset..offset + length], expected.as_slice());
                            offset += length;
                        }
                        assert_eq!(bytes.len(), offset);
                    }
                }
            }
        }
    }

    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn projected_callback_start_id_is_armed_by_start_and_survives_stop() {
        let config = callback_test_config(false, false);
        let invalid = FilterConfig {
            tpid: -1,
            ..config.clone()
        };
        let (runtime, demux_id, filter_id) =
            configured_raw_filter(config.open_type, config.tpid, config.kind.clone());
        let runtime = Arc::new(Mutex::new(runtime));
        let old = callback_test_input(&runtime, demux_id, None, 0);
        let old_data = old
            .iter()
            .find(|snapshot| matches!(snapshot.event(), FilterEventDelivery::Pes { .. }))
            .unwrap();
        {
            let mut service = runtime.lock().unwrap();
            service.transact_stop_filter_runtime(filter_id).unwrap();
            service
                .configure_filter_runtime_request(filter_id, config.clone())
                .unwrap();
            assert!(service
                .configure_filter_runtime_request(filter_id, invalid.clone())
                .is_err());
            // 失敗した再設定は元の予約を保持する。configureの予約はstartまでは配送しない。
            assert!(matches!(
                service.plan_filter_callback_dispatch(old_data).unwrap(),
                FilterCallbackDispatchPlan::Deferred
            ));
            service.start_filter_runtime(filter_id).unwrap();
        }
        let started = callback_test_input(&runtime, demux_id, None, 1);
        let explicit_start = start_id_snapshot(&started, filter_id, 1);
        let started_data = started
            .iter()
            .find(|snapshot| matches!(snapshot.event(), FilterEventDelivery::Pes { .. }))
            .unwrap();
        {
            let mut service = runtime.lock().unwrap();
            service.transact_stop_filter_runtime(filter_id).unwrap();
            assert!(service
                .configure_filter_runtime_request(filter_id, invalid)
                .is_err());
            // 一度startした後のstopでは、未通知IDが保留データより後にならない。
            let FilterCallbackDispatchPlan::StartId(start) =
                service.plan_filter_callback_dispatch(old_data).unwrap()
            else {
                panic!("停止後のstartId配送計画がありません");
            };
            assert_eq!(start.event(), &FilterEventDelivery::StartId(1));
        }
        assert!(
            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, old_data)
                .unwrap()
                .is_none()
        );
        let mut permit =
            TunerServiceRuntime::begin_filter_callback_delivery(&runtime, explicit_start)
                .unwrap()
                .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .begin_filter_callback_delivery_call(&mut permit)
            .unwrap());
        runtime
            .lock()
            .unwrap()
            .commit_filter_callback_delivery(permit)
            .unwrap();
        for snapshot in [old_data, started_data] {
            let mut permit =
                TunerServiceRuntime::begin_filter_callback_delivery(&runtime, snapshot)
                    .unwrap()
                    .unwrap();
            assert!(runtime
                .lock()
                .unwrap()
                .begin_filter_callback_delivery_call(&mut permit)
                .unwrap());
            runtime
                .lock()
                .unwrap()
                .commit_filter_callback_delivery(permit)
                .unwrap();
        }
        assert!(matches!(
            runtime
                .lock()
                .unwrap()
                .plan_filter_callback_dispatch(started_data)
                .unwrap(),
            FilterCallbackDispatchPlan::Stale
        ));
    }

    // ホストのFMQ書込み用featureが依存先のDemuxにも有効なときだけ試験する。
    #[cfg(feature = "test-playback-fmq")]
    #[test]
    fn playback_batch_projects_each_pending_start_id_once_without_early_commit() {
        use crate::queue_cleanup_use_case::QueueCleanupUseCase;
        let pid = 0x100;
        let config = FilterConfig {
            open_type: FilterOpenType::TsPes,
            tpid: pid,
            kind: FilterConfigKind::TsPes(PesSettings {
                stream_id: 0xffff,
                raw: false,
            }),
        };
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3];
        let generation = AidlObjectGeneration(1);
        for depth in 0..=3 {
            for packet_count in 1..=3 {
                for filter_count in 1..=2 {
                    let (mut runtime, demux_id, filter_id) =
                        configured_raw_filter(config.open_type, pid, config.kind.clone());
                    let (top, leaf_source) =
                        attach_test_raw_chain(&mut runtime, demux_id, filter_id, pid, depth);
                    let mut filters = vec![filter_id];
                    if filter_count == 2 {
                        let second =
                            add_callback_test_filter(&mut runtime, demux_id, &config, leaf_source);
                        filters.push(second);
                    }
                    for &id in &filters {
                        runtime.transact_stop_filter_runtime(id).unwrap();
                        runtime
                            .configure_filter_runtime_request(id, config.clone())
                            .unwrap();
                    }
                    if depth == 0 {
                        for &id in &filters {
                            QueueCleanupUseCase::filter(&mut runtime, id)
                                .execute()
                                .unwrap();
                        }
                    } else {
                        QueueCleanupUseCase::filter(&mut runtime, top)
                            .execute()
                            .unwrap();
                    }
                    for &id in &filters {
                        runtime.start_filter_runtime(id).unwrap();
                    }
                    let (dvr_id, dvr_object_id) =
                        open_callback_test_playback(&mut runtime, demux_id);
                    let runtime = Arc::new(Mutex::new(runtime));
                    let write = |from, to| {
                        let mut service = runtime.lock().unwrap();
                        let demux = service
                            .registry
                            .demux_runtime_mut(DemuxRuntimeId(demux_id))
                            .unwrap();
                        let mut bytes = Vec::new();
                        for cc in from..to {
                            let mut packet = packet_with_payload(pid as u16, true, &pes);
                            packet[3] |= cc;
                            bytes.extend_from_slice(&packet);
                        }
                        assert_eq!(
                            demux
                                .write_playback_dvr_queue_bytes_for_test(dvr_id, &bytes)
                                .unwrap(),
                            bytes.len()
                        );
                    };
                    let consume = || {
                        TunerServiceRuntime::consume_playback_dvr_for_object(
                            &runtime,
                            dvr_object_id,
                            generation,
                        )
                        .unwrap()
                        .snapshots
                    };
                    let verify = |snapshots: &[FilterEventDeliverySnapshot],
                                  count,
                                  pending_filters: &[i32]| {
                        for &filter in &filters {
                            let pending = pending_filters.contains(&filter);
                            let filtered = snapshots
                                .iter()
                                .filter(|item| item.filter_id == filter)
                                .collect::<Vec<_>>();
                            assert!(!filtered.is_empty());
                            let start_ids = filtered
                                .iter()
                                .filter_map(|item| {
                                    if let FilterEventDelivery::StartId(id) = item.event().clone() {
                                        Some(id)
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>();
                            assert_eq!(start_ids, if pending { vec![1] } else { vec![] },
                                "depth={depth}, packet_count={packet_count}, filter_count={filter_count}");
                            if pending {
                                assert_eq!(
                                    filtered[0].event().clone(),
                                    FilterEventDelivery::StartId(1)
                                );
                            }
                            assert_eq!(
                                filtered
                                    .iter()
                                    .filter(|item| matches!(
                                        item.event().clone(),
                                        FilterEventDelivery::Pes { .. }
                                    ))
                                    .count(),
                                count
                            );
                        }
                    };
                    write(0, packet_count as u8);
                    let snapshots = consume();
                    verify(&snapshots, packet_count, &filters);
                    // 先頭Filterの配送を未確定として残し、他のFilterだけ実配送成功後の入口で確定する。
                    for snapshot in &snapshots {
                        if matches!(snapshot.event(), FilterEventDelivery::StartId(_))
                            && snapshot.filter_id != filters[0]
                        {
                            complete_callback_for_test(&runtime, snapshot);
                        }
                    }
                    // 次の読出しでは未確定Filterの通知だけが再び先頭に現れる。
                    write(packet_count as u8, packet_count as u8 + 1);
                    let snapshots = consume();
                    verify(&snapshots, 1, &filters[..1]);
                    {
                        let service = runtime.lock().unwrap();
                        for &id in &filters {
                            assert_eq!(
                                service
                                    .registry
                                    .demux_runtime(DemuxRuntimeId(demux_id))
                                    .unwrap()
                                    .pending_filter_start_id(id)
                                    .unwrap(),
                                (id == filters[0]).then_some(1)
                            );
                        }
                    }
                    // 実際の受付・再検証・callback開始・成功確定の入口を通す。
                    for snapshot in snapshots {
                        if matches!(snapshot.event(), FilterEventDelivery::StartId(_)) {
                            complete_callback_for_test(&runtime, &snapshot);
                        }
                    }
                    {
                        let service = runtime.lock().unwrap();
                        for &id in &filters {
                            assert_eq!(
                                service
                                    .registry
                                    .demux_runtime(DemuxRuntimeId(demux_id))
                                    .unwrap()
                                    .pending_filter_start_id(id)
                                    .unwrap(),
                                None
                            );
                        }
                    }
                    write(packet_count as u8 + 1, packet_count as u8 + 2);
                    verify(&consume(), 1, &[]);
                }
            }
        }
    }

    #[test]
    fn consumed_report_observations_cannot_publish_callback_again() {
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsSection,
            0x123,
            FilterConfigKind::TsSection {
                check_crc: false,
                repeat: true,
                raw: true,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: Vec::new(),
                    mask: Vec::new(),
                    mode: Vec::new(),
                    table_id: None,
                    version: None,
                },
            },
        );
        let packet = packet_with_payload(
            0x123,
            true,
            &[0, 0x7f, 0x00, 0x05, 0xaa, 0xbb, 0xcc, 0xdd, 0xee],
        );
        let (report, snapshots) = push_and_project(&mut runtime, demux_id, &packet);
        assert!(report.observations().generated_events.iter().any(|event| matches!(event,
            PipelineGeneratedEvent::SectionPayloadReady { filter_id: id, .. } if *id == filter_id
        )));
        assert!(!snapshots.is_empty());
        assert!(runtime
            .filter_event_delivery_snapshots(&mut [report], &mut BTreeSet::new())
            .unwrap()
            .is_empty());
    }

    fn report_with_diagnostics(diagnostics: Vec<PipelineDiagnostic>) -> PipelineReport {
        let mut report = PipelineReport::default();
        report.extend_diagnostics(diagnostics);
        report
    }

    #[test]
    fn filter_fmq_failure_totals_count_and_survive_bounded_eviction() {
        use maleicacid_tuner_hal2_common::FmqFailureKind;
        use maleicacid_tuner_hal2_demux::{DemuxRuntimeError, DemuxRuntimeErrorKind};

        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsSection,
            0x123,
            FilterConfigKind::TsSection {
                check_crc: false,
                repeat: true,
                raw: true,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: Vec::new(),
                    mask: Vec::new(),
                    mode: Vec::new(),
                    table_id: None,
                    version: None,
                },
            },
        );
        let packet = packet_with_payload(0x123, true, &[0, 0, 1]);
        let pid = maleicacid_tuner_hal2_demux::ValidatedTsPacket::validate(&packet)
            .expect("valid TS packet")
            .pid();
        runtime.packet_pipeline_diagnostics = BoundedDiagnosticStore::new(1);
        for kind in [
            DemuxRuntimeErrorKind::QueueCapacityExceeded,
            DemuxRuntimeErrorKind::QueueRuntimeFailure,
            DemuxRuntimeErrorKind::FmqDeliveryFailed(FmqFailureKind::WriteFailed),
            DemuxRuntimeErrorKind::FmqDeliveryFailed(FmqFailureKind::ShortWrite),
            DemuxRuntimeErrorKind::FmqDeliveryFailed(FmqFailureKind::EventFlagWakeFailed),
            DemuxRuntimeErrorKind::FilterMissing,
        ] {
            runtime.record_packet_pipeline_diagnostics(
                demux_id,
                1,
                &report_with_diagnostics(vec![
                    PipelineDiagnostic::filter_queue_payload_delivery_failure(
                        pid,
                        filter_id,
                        DemuxRuntimeError::new(kind, Some(filter_id)),
                    ),
                ]),
                None,
            );
        }
        runtime.record_packet_pipeline_diagnostics(
            demux_id,
            1,
            &report_with_diagnostics(vec![PipelineDiagnostic::FilterQueueWakeDeferred {
                pid,
                filter_id,
            }]),
            None,
        );
        let totals = runtime.packet_delivery_failure_totals();
        assert_eq!(
            (
                totals.capacity_exceeded,
                totals.queue_runtime_failed,
                totals.write_failed,
                totals.short_write,
                totals.wake_failed,
                totals.other_failed,
            ),
            (1, 1, 1, 1, 2, 1)
        );
        assert_eq!(runtime.packet_pipeline_diagnostics().dropped_count(), 6);
        runtime.record_packet_pipeline_diagnostics(
            demux_id,
            1,
            &report_with_diagnostics(vec![PipelineDiagnostic::ResidualBytesDrop]),
            None,
        );
        assert_eq!(runtime.packet_delivery_failure_totals(), totals);
        runtime.packet_delivery_failure_totals.wake_failed = u64::MAX - 1;
        runtime.record_packet_pipeline_diagnostics(
            demux_id,
            1,
            &report_with_diagnostics(vec![PipelineDiagnostic::FilterQueueWakeDeferred {
                pid,
                filter_id,
            }]),
            None,
        );
        assert_eq!(
            runtime.packet_delivery_failure_totals().wake_failed,
            u64::MAX
        );
        runtime.record_packet_pipeline_diagnostics(
            demux_id,
            1,
            &report_with_diagnostics(vec![PipelineDiagnostic::FilterQueueWakeDeferred {
                pid,
                filter_id,
            }]),
            None,
        );
        assert_eq!(
            runtime.packet_delivery_failure_totals().wake_failed,
            u64::MAX
        );
        // 診断の実クリア入口であるservice boot resetを使用し、fieldへの直接代入で済ませない。
        let _ = runtime.boot_from_probe_results(std::iter::empty::<FrontendProbeOutcome>());
        assert_eq!(
            runtime.packet_delivery_failure_totals(),
            crate::diagnostics::PacketDeliveryFailureTotals::default()
        );
        assert!(runtime.packet_pipeline_diagnostics().records().is_empty());
    }

    #[test]
    fn record_dvr_gate_failure_remains_in_history_without_counting_filter_fmq_failure() {
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeError, DemuxRuntimeErrorKind, RecordIndexSettings,
        };
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsRecord,
            0x123,
            FilterConfigKind::TsRecord(RecordIndexSettings {
                ts_index_mask: maleicacid_tuner_hal2_demux::DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                sc_index_type: maleicacid_tuner_hal2_demux::RECORD_SC_TYPE_NONE,
                sc_index_mask: 0,
            }),
        );
        let packet = packet_with_payload(0x123, true, &[0, 0, 1]);
        let pid = ValidatedTsPacket::validate(&packet)
            .expect("valid TS packet")
            .pid();
        let failure = PipelineDiagnostic::filter_queue_payload_delivery_failure(
            pid,
            filter_id,
            DemuxRuntimeError::new(DemuxRuntimeErrorKind::QueueRuntimeFailure, Some(filter_id)),
        );
        runtime.record_packet_pipeline_diagnostics(
            demux_id,
            1,
            &report_with_diagnostics(vec![failure.clone()]),
            None,
        );
        assert_eq!(
            runtime.packet_delivery_failure_totals(),
            crate::diagnostics::PacketDeliveryFailureTotals::default()
        );
        assert_eq!(
            runtime.packet_pipeline_diagnostics().records()[0].diagnostic,
            failure
        );
    }

    #[test]
    fn record_index_pes_rejection_uses_existing_bounded_history() {
        use maleicacid_tuner_hal2_demux::{PesHeaderError, RecordIndexSettings};
        use maleicacid_tuner_hal2_domain_request::DvrDataFormat;
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsRecord,
            0x100,
            FilterConfigKind::TsRecord(RecordIndexSettings {
                ts_index_mask: maleicacid_tuner_hal2_demux::DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                sc_index_type: maleicacid_tuner_hal2_demux::RECORD_SC_TYPE_SC,
                sc_index_mask: 1 << 3,
            }),
        );
        let dvr = runtime.allocate_dvr_runtime(demux_id).unwrap().id.0;
        runtime
            .register_demux_dvr_runtime(
                demux_id,
                dvr,
                &OpenDvrRequest {
                    kind: DvrOpenKind::Record,
                    buffer_size: 4096,
                },
                true,
            )
            .unwrap();
        runtime
            .configure_dvr_runtime_request(
                dvr,
                DvrConfigureRequest {
                    kind: DvrConfigureKind::Record,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: TS_PACKET_SIZE as i64,
                    data_format: DvrDataFormat::Ts,
                    packet_size: TS_PACKET_SIZE as i64,
                },
            )
            .unwrap();
        runtime.attach_dvr_filter(dvr, filter_id).unwrap();
        runtime.transact_start_dvr_runtime(dvr).unwrap();
        runtime.packet_pipeline_diagnostics = BoundedDiagnosticStore::new(1);
        for (cc, trick, fixed) in [(0, 0x20, 0x80), (1, 0x21, 0x80), (2, 0x21, 0)] {
            let pes = [
                0, 0, 1, 0xe0, 0, 14, fixed, 0x88, 6, 0x21, 0, 1, 0, 15, trick, 0, 0, 1, 0xb3, 0x55,
            ];
            let mut packet = packet_with_payload(0x100, true, &pes);
            packet[3] |= cc;
            let (report, _) = push_and_project(&mut runtime, demux_id, &packet);
            runtime.record_packet_pipeline_diagnostics(
                demux_id,
                1,
                &report,
                ValidatedTsPacket::validate(&packet).ok(),
            );
        }
        let history = runtime.packet_pipeline_diagnostics();
        assert_eq!(history.dropped_count(), 1);
        assert_eq!(history.records().len(), 1);
        let record = &history.records()[0];
        assert_eq!((record.demux_id, record.demux_generation), (demux_id, 1));
        assert!(matches!(record.diagnostic,
            PipelineDiagnostic::RecordIndexPesHeaderRejected {
                pid, filter_id: id, reason: PesHeaderError::FixedFlags,
            } if id == filter_id && pid.to_i32_for_aidl_boundary() == 0x100
        ));
        assert_eq!(
            runtime.packet_delivery_failure_totals(),
            crate::diagnostics::PacketDeliveryFailureTotals::default()
        );
    }

    #[test]
    fn packet_drop_diagnostics_retain_generation_and_bounded_loss_count() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.packet_pipeline_diagnostics = BoundedDiagnosticStore::new(2);
        let report = report_with_diagnostics(vec![PipelineDiagnostic::ResidualBytesDrop]);
        let mut packet = packet_with_payload(0x123, true, &[0, 0, 1]);
        packet[1] |= 0x80;
        packet[3] |= 0x8a;
        packet[5] |= 0x80;
        runtime.record_packet_pipeline_diagnostics(7, 1, &report, None);
        runtime.record_packet_pipeline_diagnostics(
            7,
            2,
            &report,
            ValidatedTsPacket::validate(&packet).ok(),
        );
        runtime.record_packet_pipeline_diagnostics(7, 3, &report, None);
        let snapshot = runtime.packet_pipeline_diagnostics();
        assert_eq!(snapshot.dropped_count(), 1);
        assert_eq!(snapshot.records().len(), 2);
        assert_eq!(snapshot.records()[0].demux_generation, 2);
        let input = snapshot.records()[0].frontend_input.expect("input header");
        assert_eq!(input.pid.to_i32_for_aidl_boundary(), 0x123);
        assert_eq!((input.cc, input.tsc), (10, 2));
        assert!(input.tei && input.pusi && input.discontinuity);
        assert!(snapshot.records()[0].recorded_unix_us.is_some());
        assert!(snapshot.records()[1].frontend_input.is_none());
        assert_eq!(snapshot.records()[1].demux_id, 7);
        assert_eq!(
            snapshot.records()[1].diagnostic,
            PipelineDiagnostic::ResidualBytesDrop
        );
    }

    #[test]
    fn pes_boundary_observation_is_retained_in_existing_bounded_history() {
        use maleicacid_tuner_hal2_demux::{PacketHeaderObservation, PesPrefixObservation};
        let (mut runtime, demux_id, _filter_id) = configured_raw_filter(
            FilterOpenType::TsPes,
            0x100,
            FilterConfigKind::TsPes(PesSettings {
                stream_id: 0xffff,
                raw: true,
            }),
        );
        runtime.packet_pipeline_diagnostics = BoundedDiagnosticStore::new(2);
        for generation in 1..=3 {
            let packet = packet_with_payload(0x100, true, &[0, 0, 2, 0xe0, 0, 4, 0x80, 0, 0, 0x55]);
            let validated = ValidatedTsPacket::validate(&packet).unwrap();
            // 暗号処理そのものは試さず、異なる検証済み入力/処理後metadataの伝達だけを検査する。
            let mut original_header_fixture = packet;
            original_header_fixture[3] |= 0x80;
            let original = ValidatedTsPacket::validate(&original_header_fixture).unwrap();
            let input = PacketHeaderObservation::from_validated(&original);
            let report = runtime
                .registry
                .demux_runtime_mut(DemuxRuntimeId(demux_id))
                .unwrap()
                .push_validated_ts_packet_from_typed_request(
                    ValidatedPacketIngressRequest::new(
                        &validated,
                        TsInputOrigin::frontend(generation),
                    )
                    .with_input_observation(input),
                );
            runtime.record_packet_pipeline_diagnostics(
                demux_id,
                generation,
                &report,
                Some(original),
            );
        }
        let snapshot = runtime.packet_pipeline_diagnostics();
        assert_eq!(snapshot.dropped_count(), 1);
        assert_eq!(snapshot.records().len(), 2);
        for (record, generation) in snapshot.records().iter().zip(2..=3) {
            assert_eq!(record.demux_generation, generation);
            let PipelineDiagnostic::PesAssemblerDrop {
                boundary: Some(boundary),
                ..
            } = record.diagnostic
            else {
                panic!("PES境界診断がありません");
            };
            assert_eq!(boundary.start, Some(boundary.detected));
            assert_eq!(boundary.detected.input.cc, 0);
            assert_eq!(
                boundary.detected.input.clear_start_prefix,
                PesPrefixObservation::NotExamined
            );
            assert_eq!(boundary.detected.input.tsc, 2);
            let header = record.frontend_input.expect("変換前の入力ヘッダー");
            assert_eq!(header.tsc, boundary.detected.input.tsc);
            assert_eq!(header.cc, boundary.detected.input.cc);
            assert_eq!(header.pid, boundary.detected.input.pid);
            assert_eq!(boundary.detected.processed.tsc, 0);
            assert_eq!(
                boundary.detected.processed.clear_start_prefix,
                PesPrefixObservation::Invalid
            );
            assert_eq!(boundary.detected.processed.cc, boundary.detected.input.cc);
            assert_eq!(
                boundary.detected.processed.payload_offset,
                Some(TS_PACKET_SIZE - 10)
            );
            assert!(boundary.next_start.is_none());
        }
    }

    #[test]
    fn frontend_pes_diagnostic_limit_does_not_change_delivery_or_drop() {
        use crate::descrambler_key_table::DescramblerPacketKeys;
        use maleicacid_tuner_hal2_demux::{PesDropReason, PesHeaderError, PesPrefixObservation};

        let mut outcomes = Vec::new();
        let frontend_id = 1;
        let pid = 0x100;
        let valid = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let invalid = [0, 0, 2, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for limit in [0, 2] {
            let mut runtime = TunerServiceRuntime::new();
            runtime.boot_from_probe_results([crate::tests::available(
                frontend_id,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            )]);
            let (mut runtime, demux_id, filter_id) = configured_raw_filter_in(
                runtime,
                FilterOpenType::TsPes,
                pid,
                FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xffff,
                    raw: true,
                }),
            );
            runtime
                .set_demux_frontend_data_source(demux_id, frontend_id)
                .unwrap();
            runtime.packet_pipeline_diagnostics = BoundedDiagnosticStore::new(limit);

            let mut reports = Vec::new();
            for (cc, payload) in [(0, valid), (1, invalid), (2, valid)] {
                let mut packet = packet_with_payload(pid as u16, true, &payload);
                packet[3] |= cc;
                let mut delivered = runtime
                    .push_frontend_ts_packet_to_bound_demuxes(
                        FrontendRuntimeId(frontend_id),
                        &packet,
                        &DescramblerPacketKeys::default(),
                    )
                    .unwrap();
                assert_eq!(delivered.len(), 1);
                let mut report = delivered.remove(0);
                assert_eq!(*report.observations().accepted_packets, 1);
                if cc == 1 {
                    assert_eq!(*report.observations().dropped_packets, 1);
                    assert!(!report
                        .observations()
                        .generated_events
                        .iter()
                        .any(|event| matches!(
                            event,
                            PipelineGeneratedEvent::PesPacketReady { .. }
                        )));
                    let diagnostic = report
                        .observations()
                        .diagnostics
                        .iter()
                        .find(|diagnostic| {
                            matches!(
                                diagnostic,
                                PipelineDiagnostic::PesAssemblerDrop {
                                    reason: PesDropReason::MalformedPes(
                                        PesHeaderError::StartCodePrefix
                                    ),
                                    ..
                                }
                            )
                        })
                        .expect("既存のPES破棄診断");
                    let PipelineDiagnostic::PesAssemblerDrop { boundary, .. } = diagnostic else {
                        panic!("PES破棄診断がありません");
                    };
                    if limit == 0 {
                        assert!(boundary.is_none());
                        assert!(runtime.packet_pipeline_diagnostics().records().is_empty());
                    } else {
                        let observed = boundary.expect("有効時の境界診断");
                        assert_eq!(observed.start, Some(observed.detected));
                        assert!(observed.next_start.is_none());
                        assert_eq!(observed.detected.input, observed.detected.processed);
                        let input = observed.detected.input;
                        assert_eq!(input.pid.to_i32_for_aidl_boundary(), pid);
                        assert_eq!((input.cc, input.tsc), (cc, 0));
                        assert!(input.pusi && !input.tei && !input.discontinuity);
                        assert_eq!(input.payload_offset, Some(TS_PACKET_SIZE - payload.len()));
                        assert_eq!(input.clear_start_prefix, PesPrefixObservation::Invalid);
                        let history = runtime.packet_pipeline_diagnostics();
                        let record = history
                            .records()
                            .iter()
                            .find(|record| {
                                matches!(
                                    record.diagnostic,
                                    PipelineDiagnostic::PesAssemblerDrop {
                                        boundary: Some(stored),
                                        ..
                                    } if stored == observed
                                )
                            })
                            .expect("同じ境界診断が履歴に残る");
                        assert_eq!(record.demux_id, demux_id);
                        let header = record.frontend_input.expect("入力ヘッダー");
                        assert_eq!(
                            (
                                header.pid,
                                header.cc,
                                header.tei,
                                header.pusi,
                                header.discontinuity,
                                header.tsc
                            ),
                            (
                                input.pid,
                                input.cc,
                                input.tei,
                                input.pusi,
                                input.discontinuity,
                                input.tsc
                            ),
                        );
                    }
                } else {
                    assert_eq!(*report.observations().dropped_packets, 0);
                    assert!(report
                        .observations()
                        .generated_events
                        .iter()
                        .any(|event| matches!(
                            event,
                            PipelineGeneratedEvent::PesPacketReady {
                                filter_id: event_filter_id,
                                packet,
                                ..
                            } if *event_filter_id == filter_id && packet.raw_bytes == payload
                        )));
                }
                // 独立した実行では所有元が異なる。各実行の複製不能な受領票を個別に消費しながら、公開イベントの全付随情報を比較する。
                let notices: Vec<_> = report
                    .take_callback_orders()
                    .into_iter()
                    .map(|order| {
                        (
                            order.filter_id(),
                            order.generation(),
                            Some(order.event().clone()),
                        )
                    })
                    .collect();
                let observations = report.observations();
                let mut diagnostics = observations.diagnostics.to_vec();
                for diagnostic in &mut diagnostics {
                    if let PipelineDiagnostic::PesAssemblerDrop { boundary, .. } = diagnostic {
                        *boundary = None;
                    }
                }
                reports.push((
                    *observations.accepted_packets,
                    *observations.dropped_packets,
                    *observations.malformed_packets,
                    observations.drop_reasons.to_vec(),
                    observations.assembly_suppression_reasons.to_vec(),
                    observations.delivery_actions.to_vec(),
                    observations.generated_events.to_vec(),
                    diagnostics,
                    notices,
                ));
            }
            outcomes.push(reports);
        }
        // 境界診断だけを除いた実経路の報告全体（配送、破棄、既存診断）を照合する。
        assert_eq!(outcomes[0], outcomes[1]);
    }

    #[test]
    fn raw_pes_fmq_commit_projects_data_ready_without_typed_event() {
        let pid = 0x0100;
        let (mut runtime, demux_id, filter_id) = configured_raw_filter(
            FilterOpenType::TsPes,
            pid,
            FilterConfigKind::TsPes(PesSettings {
                stream_id: 0xffff,
                raw: true,
            }),
        );
        let pes = [0x00, 0x00, 0x01, 0xe0, 0x00, 0x04, 0x80, 0x00, 0x00, 0xde];

        let (report, snapshots) = push_and_project(
            &mut runtime,
            demux_id,
            &packet_with_payload(pid as u16, true, &pes),
        );

        assert!(report
            .observations()
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::PesPacketReady {
                    filter_id: event_filter_id,
                    raw: true,
                    packet,
                    ..
                } if *event_filter_id == filter_id && packet.raw_bytes.as_slice() == pes.as_slice()
            )));
        assert_data_ready_without_typed_event(&snapshots);
    }
}

impl Default for TunerServiceRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TunerServiceRuntime {
    pub(crate) fn default_max_number_of_frontends(&self, system: FrontendSystem) -> i32 {
        match i32::try_from(
            self.registry
                .frontend_ids()
                .into_iter()
                .filter(|id| {
                    self.registry
                        .frontend(*id)
                        .is_some_and(|entry| entry.system == system)
                })
                .count(),
        ) {
            Ok(count) => count,
            Err(_) => i32::MAX,
        }
    }

    pub(crate) fn current_max_number_of_frontends(&self, system: FrontendSystem) -> i32 {
        match self.frontend_current_max.get(&system) {
            Some(max_number) => *max_number,
            None => self.default_max_number_of_frontends(system),
        }
    }

    pub(crate) fn set_current_max_number_of_frontends(
        &mut self,
        system: FrontendSystem,
        max_number: i32,
    ) {
        self.frontend_current_max.insert(system, max_number);
    }

    pub(crate) fn active_frontend_lease_count(&self, system: FrontendSystem) -> i32 {
        match i32::try_from(
            self.object_table
                .active_public_runtime_ids(AidlObjectKind::Frontend)
                .filter_map(|id| i32::try_from(id.0).ok())
                .filter(|id| {
                    self.registry
                        .frontend(FrontendRuntimeId(*id))
                        .is_some_and(|entry| entry.system == system)
                })
                .count(),
        ) {
            Ok(count) => count,
            Err(_) => i32::MAX,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_active_frontend_lease(&self, frontend_id: i32) -> bool {
        self.object_table
            .active_entry_for_runtime(AidlObjectKind::Frontend, LedgerId(i64::from(frontend_id)))
            .is_some()
    }

    pub(crate) fn has_active_frontend_group_lease(&self, exclusive_group_id: i32) -> bool {
        self.object_table
            .active_public_runtime_ids(AidlObjectKind::Frontend)
            .filter_map(|id| i32::try_from(id.0).ok())
            .any(|id| {
                self.registry
                    .frontend(FrontendRuntimeId(id))
                    .is_some_and(|entry| entry.capability.exclusive_group_id == exclusive_group_id)
            })
    }

    pub fn new() -> Self {
        Self::from_capability_snapshot(CapabilitySnapshot::product_default())
    }

    pub fn try_new() -> Result<Self, HalError> {
        let (capability_snapshot, _) = CapabilitySnapshot::compose_for_frontends(&[])?;
        Ok(Self::from_capability_snapshot(capability_snapshot))
    }

    fn from_capability_snapshot(capability_snapshot: CapabilitySnapshot) -> Self {
        let frontend_worker_cleanup_diagnostics = SharedFrontendWorkerCleanupDiagnostics::default();
        let frontend_workers =
            crate::frontend_worker_txn::frontend_worker_registry_with_diagnostics(
                frontend_worker_cleanup_diagnostics.clone(),
            );
        Self {
            state: ServiceState::Booting,
            failure_state: ServiceFailureState {
                flags: Arc::new(AtomicU64::new(0)),
            },
            capability_snapshot,
            capacity_ledger: CapacityLedger::default(),
            release_only_filter_av_backings: BTreeMap::new(),
            release_only_filter_types: BTreeMap::new(),
            registry: RuntimeRegistry::default(),
            object_table: RuntimeObjectTable::default(),
            diagnostics: BoundedDiagnosticStore::default(),
            descrambler_diagnostics: BoundedDiagnosticStore::default(),
            child_open_rollback_diagnostics: BoundedDiagnosticStore::default(),
            dvr_post_commit_notification_diagnostics:
                SharedDvrPostCommitNotificationDiagnostics::default(),
            dvr_status_notifier_cleanup_diagnostics:
                SharedDvrStatusNotifierCleanupDiagnostics::default(),
            queue_descriptor_query_diagnostics: BoundedDiagnosticStore::default(),
            filter_callback_delivery_diagnostics: BoundedDiagnosticStore::default(),
            frontend_callback_delivery_diagnostics: BoundedDiagnosticStore::default(),
            demux_transaction_diagnostics: BoundedDiagnosticStore::default(),
            packet_pipeline_diagnostics: BoundedDiagnosticStore::default(),
            packet_delivery_failure_totals: Default::default(),
            object_cleanup_diagnostics: SharedObjectCleanupDiagnostics::default(),
            frontend_worker_cleanup_diagnostics,
            next_demux_transaction_diagnostic_id: 1,
            demux_transaction_diagnostic_id_saturation_reported: false,
            callback_artifact_runtime_split_diagnostics:
                SharedCallbackArtifactRuntimeSplitDiagnostics::default(),
            filter_event_dispatcher: None,
            callback_registry: RuntimeCallbackRegistry::default(),
            frontend_workers,
            playback_consume_txns: BTreeMap::new(),
            frontend_worker_reaper: None,
            frontend_current_max: BTreeMap::new(),
            next_aidl_generation: 0,
            next_aidl_object_id: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_capability_snapshot_for_test(
        capability_snapshot: CapabilitySnapshot,
    ) -> Self {
        Self::from_capability_snapshot(capability_snapshot)
    }

    #[cfg(test)]
    pub(crate) fn set_worker_reaper_deadline_for_test(&mut self, deadline_ms: u64) {
        self.capability_snapshot.worker_reaper_deadline_ms = deadline_ms;
    }

    pub fn state(&self) -> ServiceState {
        if self.failure_state.snapshot().service_critical {
            ServiceState::ServiceCritical
        } else {
            self.state
        }
    }

    pub(crate) fn frontend_worker_reaper_handle(
        &self,
    ) -> Option<crate::frontend_worker_txn::FrontendWorkerReaperHandle> {
        self.frontend_worker_reaper.clone()
    }

    pub(crate) fn install_frontend_worker_reaper_handle(
        &mut self,
        handle: crate::frontend_worker_txn::FrontendWorkerReaperHandle,
    ) {
        self.frontend_worker_reaper = Some(handle);
    }

    pub(crate) fn frontend_worker_reaper_capacity(&self) -> usize {
        self.registry.frontend_count().max(1).saturating_mul(2)
    }

    pub fn mark_service_critical(&mut self) {
        self.failure_state.mark_critical();
    }

    pub fn failure_state(&self) -> ServiceFailureState {
        self.failure_state.clone()
    }

    pub fn lock_shared<'a>(
        runtime: &'a Mutex<Self>,
        operation: &'static str,
    ) -> Result<std::sync::MutexGuard<'a, Self>, HalError> {
        runtime
            .lock()
            .map_err(|poisoned| Self::runtime_lock_poisoned(poisoned, operation))
    }

    pub fn try_lock_shared<'a>(
        runtime: &'a Mutex<Self>,
        operation: &'static str,
    ) -> Result<Option<std::sync::MutexGuard<'a, Self>>, HalError> {
        match runtime.try_lock() {
            Ok(guard) => Ok(Some(guard)),
            Err(std::sync::TryLockError::WouldBlock) => Ok(None),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                Err(Self::runtime_lock_poisoned(poisoned, operation))
            }
        }
    }

    /// 回収の共通期限で状態ロックの再取得を試行し、取得待ちで期限を延長しない。
    /// 既に取得可能なら最終照会後も追加の待機なしで検証できる。
    pub fn lock_shared_by<'a>(
        runtime: &'a Mutex<Self>,
        deadline: std::time::Instant,
        operation: &'static str,
        cleanup_operation: &'static str,
    ) -> Result<std::sync::MutexGuard<'a, Self>, HalError> {
        if let Some(guard) = Self::try_lock_shared(runtime, operation)? {
            return Ok(guard);
        }
        let mut acquired = None;
        if !crate::WorkerRuntime::wait_for_reaper_release(deadline, || {
            acquired = Self::try_lock_shared(runtime, operation)?;
            Ok(if acquired.is_some() {
                crate::WorkerReaperRelease::Released(Some(std::time::Instant::now()))
            } else {
                crate::WorkerReaperRelease::Contended
            })
        })? {
            return Err(HalError::cleanup_failed(
                cleanup_operation,
                "runtimeを期限内に再取得できませんでした",
            ));
        }
        acquired.ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "runtimeの再取得に成功しましたがguardがありません",
            )
        })
    }

    fn runtime_lock_poisoned(
        poisoned: std::sync::PoisonError<std::sync::MutexGuard<'_, Self>>,
        operation: &'static str,
    ) -> HalError {
        // 汚染済み内容で処理を再開しない。不変の診断参照だけ取り出し、guardを解放する。
        let failure_state = poisoned.get_ref().failure_state();
        drop(poisoned);
        failure_state.record_runtime_lock_poison();
        HalError::ServiceRuntimeLockPoisoned { operation }
    }

    pub fn mark_shared_service_critical(runtime: &Mutex<Self>) {
        match runtime.lock() {
            Ok(mut guard) => guard.mark_service_critical(),
            Err(poisoned) => {
                // 通常処理へguardを返さず、同じ所有者の異常時状態だけを確定する。
                let failure_state = poisoned.get_ref().failure_state();
                drop(poisoned);
                failure_state.record_runtime_lock_poison();
            }
        }
    }

    pub const fn capability_snapshot(&self) -> CapabilitySnapshot {
        self.capability_snapshot
    }

    #[cfg(test)]
    fn reserve_filter_capacity_for_test(
        &mut self,
        filter_id: i32,
        open_type: FilterOpenType,
        buffer_size: i32,
    ) -> Result<(), HalError> {
        self.capacity_ledger.reserve_filter(
            self.capability_snapshot,
            filter_id,
            open_type,
            buffer_size,
        )
    }

    #[cfg(test)]
    fn release_filter_capacity_for_test(&mut self, filter_id: i32) -> Result<(), HalError> {
        self.capacity_ledger.release_filter(filter_id)
    }

    #[cfg(test)]
    fn reserve_dvr_capacity_for_test(
        &mut self,
        dvr_id: i32,
        buffer_size: i32,
    ) -> Result<(), HalError> {
        self.capacity_ledger
            .reserve_dvr(self.capability_snapshot, dvr_id, buffer_size)
    }

    #[cfg(test)]
    fn release_dvr_capacity_for_test(&mut self, dvr_id: i32) -> Result<(), HalError> {
        self.capacity_ledger.release_dvr(dvr_id)
    }

    pub(crate) fn registry(&self) -> &RuntimeRegistry {
        &self.registry
    }

    pub(crate) fn try_begin_frontend_demux_start(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Option<crate::registry::FrontendDemuxStartGuard>, HalError> {
        self.registry.try_begin_frontend_demux_start(frontend_id)
    }

    pub(crate) fn registry_mut(&mut self) -> &mut RuntimeRegistry {
        &mut self.registry
    }

    #[cfg(test)]
    pub(crate) fn registry_mut_for_test(&mut self) -> &mut RuntimeRegistry {
        &mut self.registry
    }

    #[cfg(test)]
    pub(crate) fn diagnostics(&self) -> &[StartupDiagnosticRecord] {
        self.diagnostics.as_slice()
    }

    #[cfg(test)]
    pub(crate) fn descrambler_diagnostics(&self) -> &[DescramblerDiagnosticRecord] {
        self.descrambler_diagnostics.as_slice()
    }

    pub fn frontend_backend_diagnostic_snapshots(
        &self,
    ) -> Result<Vec<crate::diagnostics::FrontendBackendDiagnosticSnapshot>, HalError> {
        let mut snapshots = Vec::new();
        for frontend_id in self.registry.frontend_ids() {
            let frontend = self.registry.frontend_runtime(frontend_id).ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "backend診断読取り中にfrontend runtimeがありません",
                )
            })?;
            for backend in [
                FrontendBackendKind::Px4CharDevice,
                FrontendBackendKind::LinuxDvb,
            ] {
                snapshots.push(
                    crate::diagnostics::FrontendBackendDiagnosticSnapshot::from_frontend(
                        frontend, backend,
                    ),
                );
            }
        }
        Ok(snapshots)
    }

    pub fn runtime_object_diagnostic_snapshots(
        &self,
    ) -> Vec<crate::object_table::RuntimeObjectDiagnosticSnapshot> {
        self.object_table.active_diagnostic_snapshots()
    }

    pub fn frontend_diagnostic_snapshots(
        &self,
    ) -> Result<Vec<crate::diagnostics::FrontendDiagnosticSnapshot>, HalError> {
        self.registry
            .frontend_ids()
            .into_iter()
            .map(|frontend_id| {
                let frontend = self.registry.frontend_runtime(frontend_id).ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontend診断読取り中にfrontend runtimeがありません",
                    )
                })?;
                Ok(crate::diagnostics::FrontendDiagnosticSnapshot::from_frontend(frontend))
            })
            .collect()
    }

    pub fn startup_diagnostic_snapshot(&self) -> StartupDiagnosticSnapshot {
        StartupDiagnosticSnapshot::new(
            self.diagnostics.as_slice().to_vec(),
            self.diagnostics.dropped_count(),
        )
    }

    pub(crate) fn record_lnb_backend_failure_diagnostic(
        &mut self,
        record: LnbBackendFailureDiagnosticRecord,
    ) {
        self.diagnostics
            .push(StartupDiagnosticRecord::lnb_backend_failure(record));
    }

    pub fn descrambler_diagnostic_snapshot(&self) -> DescramblerDiagnosticSnapshot {
        DescramblerDiagnosticSnapshot::new(
            self.descrambler_diagnostics.as_slice().to_vec(),
            self.descrambler_diagnostics.dropped_count(),
        )
    }

    pub fn child_open_rollback_diagnostic_snapshot(&self) -> ChildOpenRollbackDiagnosticSnapshot {
        ChildOpenRollbackDiagnosticSnapshot::new(
            self.child_open_rollback_diagnostics.as_slice().to_vec(),
            self.child_open_rollback_diagnostics.dropped_count(),
        )
    }

    pub fn dvr_post_commit_notification_diagnostics(
        &self,
    ) -> Result<DvrPostCommitNotificationDiagnosticSnapshot, HalError> {
        self.dvr_post_commit_notification_diagnostics.snapshot()
    }

    pub fn dvr_post_commit_notification_diagnostic_sink(
        &self,
    ) -> SharedDvrPostCommitNotificationDiagnostics {
        self.dvr_post_commit_notification_diagnostics.clone()
    }

    pub fn dvr_status_notifier_cleanup_diagnostics(
        &self,
    ) -> Result<DvrStatusNotifierCleanupDiagnosticSnapshot, HalError> {
        self.dvr_status_notifier_cleanup_diagnostics.snapshot()
    }

    pub fn dvr_status_notifier_cleanup_diagnostic_sink(
        &self,
    ) -> SharedDvrStatusNotifierCleanupDiagnostics {
        self.dvr_status_notifier_cleanup_diagnostics.clone()
    }

    #[cfg(test)]
    pub(crate) fn queue_descriptor_query_diagnostics(
        &self,
    ) -> &[QueueDescriptorQueryDiagnosticRecord] {
        self.queue_descriptor_query_diagnostics.as_slice()
    }

    pub fn queue_descriptor_query_diagnostic_snapshot(
        &self,
    ) -> QueueDescriptorQueryDiagnosticSnapshot {
        QueueDescriptorQueryDiagnosticSnapshot::new(
            self.queue_descriptor_query_diagnostics.as_slice().to_vec(),
            self.queue_descriptor_query_diagnostics.dropped_count(),
        )
    }

    #[cfg(test)]
    pub(crate) fn filter_callback_delivery_diagnostics(
        &self,
    ) -> &[FilterCallbackDeliveryDiagnosticRecord] {
        self.filter_callback_delivery_diagnostics.as_slice()
    }

    pub fn filter_callback_delivery_diagnostic_snapshot(
        &self,
    ) -> FilterCallbackDeliveryDiagnosticSnapshot {
        FilterCallbackDeliveryDiagnosticSnapshot::new(
            self.filter_callback_delivery_diagnostics
                .as_slice()
                .to_vec(),
            self.filter_callback_delivery_diagnostics.dropped_count(),
        )
    }

    #[cfg(test)]
    pub(crate) fn frontend_callback_delivery_diagnostics(
        &self,
    ) -> &[FrontendCallbackDeliveryDiagnosticRecord] {
        self.frontend_callback_delivery_diagnostics.as_slice()
    }

    pub fn frontend_callback_delivery_diagnostic_snapshot(
        &self,
    ) -> FrontendCallbackDeliveryDiagnosticSnapshot {
        FrontendCallbackDeliveryDiagnosticSnapshot::new(
            self.frontend_callback_delivery_diagnostics
                .as_slice()
                .to_vec(),
            self.frontend_callback_delivery_diagnostics.dropped_count(),
        )
    }

    pub fn demux_transaction_diagnostics(&self) -> DemuxTransactionDiagnosticSnapshot {
        DemuxTransactionDiagnosticSnapshot::new(
            self.demux_transaction_diagnostics.as_slice().to_vec(),
            self.demux_transaction_diagnostics.dropped_count(),
        )
    }

    pub fn packet_delivery_failure_totals(
        &self,
    ) -> crate::diagnostics::PacketDeliveryFailureTotals {
        self.packet_delivery_failure_totals
    }

    pub fn packet_pipeline_diagnostics(
        &self,
    ) -> crate::diagnostics::DiagnosticSnapshot<crate::diagnostics::PacketPipelineDiagnosticRecord>
    {
        crate::diagnostics::DiagnosticSnapshot::new(
            self.packet_pipeline_diagnostics.as_slice().to_vec(),
            self.packet_pipeline_diagnostics.dropped_count(),
        )
    }

    pub fn object_cleanup_diagnostics(&self) -> Result<ObjectCleanupDiagnosticSnapshot, HalError> {
        self.object_cleanup_diagnostics.snapshot()
    }

    pub fn object_cleanup_diagnostic_sink(&self) -> SharedObjectCleanupDiagnostics {
        self.object_cleanup_diagnostics.clone()
    }

    pub fn frontend_worker_cleanup_diagnostics(
        &self,
    ) -> Result<FrontendWorkerCleanupDiagnosticSnapshot, HalError> {
        self.frontend_worker_cleanup_diagnostics.snapshot()
    }

    pub fn frontend_worker_cleanup_diagnostic_sink(
        &self,
    ) -> SharedFrontendWorkerCleanupDiagnostics {
        self.frontend_worker_cleanup_diagnostics.clone()
    }

    pub fn callback_artifact_runtime_split_diagnostics(
        &self,
    ) -> Result<CallbackArtifactRuntimeSplitDiagnosticSnapshot, HalError> {
        self.callback_artifact_runtime_split_diagnostics.snapshot()
    }

    #[cfg(test)]
    pub(crate) fn register_descrambler_key_token(
        &mut self,
        token: DescramblerKeyToken,
    ) -> Result<(), HalError> {
        self.registry
            .descrambler_key_table_mut()
            .insert_test_key(token, DescramblerKeySlotId(1));
        Ok(())
    }

    pub(crate) fn register_prepared_aidl_object_for_runtime_auto_generation(
        &mut self,
        object_kind: AidlObjectKind,
        runtime_id: i64,
        owner: RuntimeOwnerRelation,
    ) -> Result<RuntimeObjectEntry, RuntimeObjectTableError> {
        let generation = self.allocate_aidl_generation()?;
        let object_id = self.allocate_aidl_object_id()?;
        let entry = RuntimeObjectEntry {
            last_reference_ended: false,
            object_kind,
            object_id,
            generation,
            ledger_id: LedgerId(runtime_id),
            ledger_generation: LedgerGeneration(generation.0),
            owner,
            lifecycle: RuntimeObjectLifecycle::Prepared,
        };
        self.object_table.insert_prepared(entry.clone())?;
        Ok(entry)
    }

    pub fn commit_prepared_child_object(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<RuntimeObjectEntry, HalError> {
        if self
            .object_table
            .entry(object_id)
            .is_some_and(|entry| entry.owner == RuntimeOwnerRelation::Root)
        {
            return Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "root object cannot be committed by child open",
            ));
        }
        let entry = self
            .object_table
            .commit_prepared(object_id, generation)
            .map_err(object_table_error_to_hal)?;
        // Binder artifactのstage成功後だけ呼ばれる公開確定点。同じruntime lock内で
        // callback登録を確定し、失敗したprepared openには登録を残さない。
        let registration_api = match entry.object_kind() {
            AidlObjectKind::Filter => Some(AidlApi::DemuxOpenFilter),
            AidlObjectKind::Dvr => Some(AidlApi::DemuxOpenDvr),
            _ => None,
        };
        if let Some(api) = registration_api {
            let prepared = crate::callback_registry::CallbackRegistrationUseCase::prepare(
                entry.object_kind(),
                object_id,
                generation,
                api,
            );
            crate::callback_registry::CallbackRegistrationUseCase::commit(
                &mut self.callback_registry,
                prepared,
            );
        }
        Ok(entry)
    }

    pub(crate) fn record_child_open_rollback_diagnostic(
        &mut self,
        record: ChildOpenRollbackDiagnosticRecord,
    ) {
        self.child_open_rollback_diagnostics.push(record);
    }

    pub(crate) fn record_dvr_post_commit_notification_diagnostic(
        &mut self,
        record: DvrPostCommitNotificationDiagnosticRecord,
    ) {
        if let Err(error) = self.dvr_post_commit_notification_diagnostics.record(record) {
            self.diagnostics.push(
                StartupDiagnosticRecord::dvr_post_commit_notification_diagnostic_record_failed(
                    error,
                ),
            );
        }
    }

    pub(crate) fn record_queue_descriptor_query_diagnostic(
        &mut self,
        record: QueueDescriptorQueryDiagnosticRecord,
    ) {
        self.queue_descriptor_query_diagnostics.push(record);
    }

    pub(crate) fn record_filter_callback_delivery_diagnostic(
        &mut self,
        record: FilterCallbackDeliveryDiagnosticRecord,
    ) {
        self.filter_callback_delivery_diagnostics.push(record);
    }

    pub(crate) fn record_frontend_callback_delivery_diagnostic(
        &mut self,
        record: FrontendCallbackDeliveryDiagnosticRecord,
    ) {
        self.frontend_callback_delivery_diagnostics.push(record);
    }

    pub(crate) fn allocate_demux_transaction_diagnostic_id(
        &mut self,
    ) -> DemuxTransactionDiagnosticId {
        let id = DemuxTransactionDiagnosticId(self.next_demux_transaction_diagnostic_id);
        if let Some(next) = self.next_demux_transaction_diagnostic_id.checked_add(1) {
            self.next_demux_transaction_diagnostic_id = next;
        } else if !self.demux_transaction_diagnostic_id_saturation_reported {
            self.demux_transaction_diagnostic_id_saturation_reported = true;
            eprintln!(
                "maleicacid-tuner-hal2-diagnostic: diagnostic_counter_saturated counter=demux_transaction_diagnostic_id owner=service_runtime"
            );
        }
        id
    }

    pub(crate) fn record_demux_transaction_diagnostic(
        &mut self,
        record: DemuxTransactionDiagnosticRecord,
    ) {
        self.demux_transaction_diagnostics.push(record);
    }

    pub(crate) fn discard_playback_consume_for_queue_cleanup(&mut self, dvr_id: i32) -> usize {
        self.playback_consume_txns
            .get_mut(&dvr_id)
            .map(|txn| txn.discard_for_boundary())
            .unwrap_or(0)
    }

    pub fn record_object_cleanup_diagnostic(
        &mut self,
        record: ObjectCleanupDiagnosticRecord,
    ) -> Result<(), HalError> {
        self.object_cleanup_diagnostics.record(record)
    }

    pub(crate) fn record_callback_artifact_runtime_split_diagnostic(
        &mut self,
        record: CallbackArtifactRuntimeSplitDiagnosticRecord,
    ) -> Result<(), HalError> {
        self.callback_artifact_runtime_split_diagnostics
            .record(record)
    }

    pub fn callback_artifact_runtime_split_diagnostic_sink(
        &self,
    ) -> SharedCallbackArtifactRuntimeSplitDiagnostics {
        self.callback_artifact_runtime_split_diagnostics.clone()
    }

    pub fn install_filter_event_dispatcher(
        &mut self,
        dispatcher: Arc<dyn FilterEventDispatcher>,
    ) -> Result<(), HalError> {
        if self.filter_event_dispatcher.is_some() {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter event dispatcher is already installed for this runtime",
            ));
        }
        self.filter_event_dispatcher = Some(FilterEventDispatcherHandle::new(dispatcher));
        Ok(())
    }

    fn filter_event_dispatcher(&self) -> Result<Arc<dyn FilterEventDispatcher>, HalError> {
        self.filter_event_dispatcher
            .as_ref()
            .map(FilterEventDispatcherHandle::dispatcher)
            .ok_or(HalError::NotInitialized {
                resource: "Filter event dispatcher",
            })
    }

    fn record_descrambler_diagnostic(&mut self, record: DescramblerDiagnosticRecord) {
        self.descrambler_diagnostics.push(record);
    }

    pub fn finish_filter_child_open_artifact_retain_failure_use_case(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        filter_id: i32,
        primary_error: HalError,
    ) -> Result<(), HalError> {
        match self
            .child_open_txn()
            .rollback_filter_child_open_after_aidl_failure(object_id, generation, filter_id)
        {
            Ok(()) => Err(primary_error),
            Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                "filter child callback retain failure rollback failed",
                primary_error,
                cleanup_error,
            )),
        }
    }

    pub fn finish_dvr_child_open_artifact_retain_failure_use_case(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        dvr_id: i32,
        primary_error: HalError,
    ) -> Result<(), HalError> {
        match self
            .child_open_txn()
            .rollback_dvr_child_open_after_aidl_failure(object_id, generation, dvr_id)
        {
            Ok(()) => Err(primary_error),
            Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                "DVR child callback retain failure rollback failed",
                primary_error,
                cleanup_error,
            )),
        }
    }

    pub fn finish_filter_child_open_object_construction_failure_use_case(
        &mut self,
        primary_error: HalError,
        cleanup_result: Result<(), HalError>,
    ) -> Result<(), HalError> {
        match cleanup_result {
            Ok(()) => Err(primary_error),
            Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                "filter object construction failure cleanup failed",
                primary_error,
                cleanup_error,
            )),
        }
    }

    pub fn finish_dvr_child_open_object_construction_failure_use_case(
        &mut self,
        primary_error: HalError,
        cleanup_result: Result<(), HalError>,
    ) -> Result<(), HalError> {
        match cleanup_result {
            Ok(()) => Err(primary_error),
            Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                "DVR object construction failure cleanup failed",
                primary_error,
                cleanup_error,
            )),
        }
    }

    pub fn begin_filter_child_open_object_failure_cleanup_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        filter_id: i32,
    ) -> OwnerCallbackCleanupUseCaseOutcome<()> {
        let primary_result = self
            .child_open_txn()
            .rollback_filter_child_open_after_aidl_failure(owner_id, owner_generation, filter_id);
        let command = OwnerCallbackCleanupArtifactCommand::new(
            AidlObjectKind::Filter,
            owner_id,
            owner_generation,
            Some(AidlApi::DemuxOpenFilter),
            "filter child callback rollback failed",
        );
        OwnerCallbackCleanupUseCaseOutcome::new(command, primary_result)
    }

    pub fn begin_dvr_child_open_object_failure_cleanup_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        dvr_id: i32,
    ) -> OwnerCallbackCleanupUseCaseOutcome<()> {
        let primary_result = self
            .child_open_txn()
            .rollback_dvr_child_open_after_aidl_failure(owner_id, owner_generation, dvr_id);
        let command = OwnerCallbackCleanupArtifactCommand::new(
            AidlObjectKind::Dvr,
            owner_id,
            owner_generation,
            Some(AidlApi::DemuxOpenDvr),
            "DVR child callback rollback failed",
        );
        OwnerCallbackCleanupUseCaseOutcome::new(command, primary_result)
    }

    pub fn frontend_callback_delivery_ready(
        &self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
    ) -> bool {
        aidl_object_live(self, owner_id, owner_generation, AidlObjectKind::Frontend).is_ok()
            && self.has_callback_registration(
                AidlObjectKind::Frontend,
                owner_id,
                owner_generation,
                AidlApi::FrontendSetCallback,
            )
    }

    pub fn begin_frontend_callback_death_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
    ) -> Result<OwnerCallbackCleanupUseCaseOutcome<()>, HalError> {
        aidl_object_live(self, owner_id, owner_generation, AidlObjectKind::Frontend)?;
        let command = self.plan_owner_callback_cleanup_artifact_command(
            AidlObjectKind::Frontend,
            owner_id,
            owner_generation,
            Some(AidlApi::FrontendSetCallback),
            "死亡したfrontend callbackの解除に失敗しました",
        );
        Ok(OwnerCallbackCleanupUseCaseOutcome::new(command, Ok(())))
    }

    pub fn execute_callback_unregistration_for_object_use_case(
        &mut self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
        dispatch: ObjectMethodExecutionToken,
    ) -> OwnerCallbackCleanupUseCaseOutcome<()> {
        let primary_result = match (owner_kind, registration_api) {
            (AidlObjectKind::Frontend, AidlApi::FrontendSetCallback) => self
                .validate_frontend_callback_registration_for_object(
                    owner_id,
                    owner_generation,
                    dispatch,
                ),
            (AidlObjectKind::Lnb, AidlApi::LnbSetCallback) => self
                .clear_lnb_callback_registration_for_object(owner_id, owner_generation, dispatch),
            _ => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                format!(
                    "unsupported callback unregistration target: {:?}/{:?}",
                    owner_kind, registration_api
                ),
            )),
        };
        let command = self.plan_owner_callback_cleanup_artifact_command(
            owner_kind,
            owner_id,
            owner_generation,
            Some(registration_api),
            "callback artifact unregister failed after domain unregister",
        );
        OwnerCallbackCleanupUseCaseOutcome::new(command, primary_result)
    }

    pub fn execute_callback_registration_after_artifact_result_for_object_use_case(
        &mut self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
        artifact_retain_result: Result<(), HalError>,
        dispatch: ObjectMethodExecutionToken,
    ) -> CallbackRegistrationArtifactOutcome {
        let mut rollback_command = None;
        let primary_result = match artifact_retain_result {
            Err(error) => Err(error),
            Ok(()) => {
                let prepared = crate::callback_registry::CallbackRegistrationUseCase::prepare(
                    owner_kind,
                    owner_id,
                    owner_generation,
                    registration_api,
                );
                let commit_result = match (owner_kind, registration_api) {
                    (AidlObjectKind::Frontend, AidlApi::FrontendSetCallback) => self
                        .validate_frontend_callback_registration_for_object(
                            owner_id,
                            owner_generation,
                            dispatch,
                        ),
                    (AidlObjectKind::Lnb, AidlApi::LnbSetCallback) => self
                        .commit_lnb_callback_registration_for_object(
                            owner_id,
                            owner_generation,
                            dispatch,
                        ),
                    _ => Err(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        format!(
                            "unsupported callback registration target: {:?}/{:?}",
                            owner_kind, registration_api
                        ),
                    )),
                };
                if commit_result.is_ok() {
                    crate::callback_registry::CallbackRegistrationUseCase::commit(
                        &mut self.callback_registry,
                        prepared,
                    );
                } else {
                    rollback_command = Some(self.plan_owner_callback_cleanup_artifact_command(
                        owner_kind,
                        owner_id,
                        owner_generation,
                        Some(registration_api),
                        "callback artifact rollback failed after domain registration failure",
                    ));
                }
                commit_result
            }
        };
        CallbackRegistrationArtifactOutcome::new(
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
            rollback_command,
            primary_result,
            true,
        )
    }

    pub fn record_callback_artifact_after_owner_ready_use_case(
        &mut self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
        artifact_retain_result: Result<(), HalError>,
    ) -> CallbackRegistrationArtifactOutcome {
        let mut rollback_command = None;
        let primary_result = match artifact_retain_result {
            Err(error) => Err(error),
            Ok(()) => {
                let prepared = crate::callback_registry::CallbackRegistrationUseCase::prepare(
                    owner_kind,
                    owner_id,
                    owner_generation,
                    registration_api,
                );
                let record_result = aidl_object_live(self, owner_id, owner_generation, owner_kind)
                    .map(|_| {
                        crate::callback_registry::CallbackRegistrationUseCase::commit(
                            &mut self.callback_registry,
                            prepared,
                        );
                    });
                if record_result.is_err() {
                    rollback_command = Some(self.plan_owner_callback_cleanup_artifact_command(
                        owner_kind,
                        owner_id,
                        owner_generation,
                        Some(registration_api),
                        "callback artifact rollback failed before runtime registration",
                    ));
                }
                record_result
            }
        };
        CallbackRegistrationArtifactOutcome::new(
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
            rollback_command,
            primary_result,
            false,
        )
    }

    pub fn finish_owner_callback_cleanup_outcome<T>(
        &mut self,
        outcome: OwnerCallbackCleanupUseCaseOutcome<T>,
        artifact_cleanup_result: Result<CallbackArtifactCleanupResult, HalError>,
    ) -> Result<T, HalError> {
        let (command, primary_result) = outcome.into_parts();
        self.finish_owner_callback_cleanup_use_case(
            command,
            primary_result,
            artifact_cleanup_result,
        )
    }

    pub fn finish_object_close_callback_cleanup_outcome(
        &mut self,
        command: ObjectArtifactCleanupCommand,
        artifact_cleanup_result: Result<CallbackArtifactCleanupResult, HalError>,
    ) -> Result<(), HalError> {
        let command = command
            .owner_callback_cleanup_command(self)
            .map_err(crate::object_close_txn::ObjectCloseCleanupFailure::into_error)?;
        self.finish_owner_callback_cleanup_use_case_with_phase(
            CallbackArtifactRuntimeSplitPhase::ObjectCloseCleanupFinish,
            command,
            Ok(()),
            artifact_cleanup_result,
        )
    }

    pub fn finish_callback_registration_after_artifact_result_use_case(
        &mut self,
        outcome: CallbackRegistrationArtifactOutcome,
        rollback_result: Option<Result<CallbackArtifactCleanupResult, HalError>>,
    ) -> Result<(), HalError> {
        let (finish_command, rollback_command, primary_result) = outcome.into_parts();
        match rollback_command {
            Some(command) => {
                let cleanup_result = rollback_result.unwrap_or_else(|| {
                    Err(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "callback registration rollback command was not executed by AIDL artifact bridge",
                    ))
                });
                self.finish_owner_callback_cleanup_use_case_with_phase(
                    CallbackArtifactRuntimeSplitPhase::RegistrationRollbackFinish,
                    command,
                    primary_result,
                    cleanup_result,
                )
            }
            None => match primary_result {
                Ok(()) => Ok(()),
                Err(artifact_error) => Err(self.record_callback_artifact_cleanup_split_failure(
                    CallbackArtifactRuntimeSplitPhase::RegistrationRollbackFinish,
                    &finish_command,
                    artifact_error,
                )),
            },
        }
    }

    fn mark_callback_registration_unhealthy(
        &mut self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
    ) -> CallbackRegistryUpdate {
        self.callback_registry.mark_unhealthy(
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
        )
    }

    pub(crate) fn mark_frontend_callback_delivery_failed_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
    ) -> Result<(), HalError> {
        match self.mark_callback_registration_unhealthy(
            AidlObjectKind::Frontend,
            owner_id,
            owner_generation,
            AidlApi::FrontendSetCallback,
        ) {
            CallbackRegistryUpdate::Updated => Ok(()),
            CallbackRegistryUpdate::Missing => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend callback registry entry missing while marking unhealthy",
            )),
        }
    }

    pub(crate) fn mark_filter_callback_delivery_failed_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        if self.mark_callback_registration_unhealthy(
            AidlObjectKind::Filter,
            owner_id,
            owner_generation,
            AidlApi::DemuxOpenFilter,
        ) == CallbackRegistryUpdate::Missing
        {
            let error = HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter callback registry entry missing while marking unhealthy",
            );
            self.record_filter_callback_delivery_diagnostic(
                FilterCallbackDeliveryDiagnosticRecord::new(
                    FilterCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting,
                    owner_id,
                    owner_generation,
                    error.clone(),
                ),
            );
            failures.push_error(error);
        }
        if let Err(error) =
            self.mark_filter_callback_unhealthy_for_object(owner_id, owner_generation)
        {
            self.record_filter_callback_delivery_diagnostic(
                FilterCallbackDeliveryDiagnosticRecord::new(
                    FilterCallbackDeliveryDiagnosticPhase::RuntimeCallbackAccounting,
                    owner_id,
                    owner_generation,
                    error.clone(),
                ),
            );
            failures.push_error(error);
        }
        failures.into_result()
    }

    pub(crate) fn mark_dvr_callback_delivery_failed_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        diagnostic_phase: DvrPostCommitNotificationPhase,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        if self.mark_callback_registration_unhealthy(
            AidlObjectKind::Dvr,
            owner_id,
            owner_generation,
            AidlApi::DemuxOpenDvr,
        ) == CallbackRegistryUpdate::Missing
        {
            let error = HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR callback registry entry missing while marking unhealthy",
            );
            self.record_dvr_post_commit_notification_diagnostic(
                DvrPostCommitNotificationDiagnosticRecord::new(
                    diagnostic_phase,
                    DvrPostCommitNotificationFailureKind::CallbackRegistryAccounting,
                    owner_id,
                    owner_generation,
                    error.clone(),
                ),
            );
            failures.push_error(error);
        }
        if let Err(error) = self.mark_dvr_callback_unhealthy_for_object(owner_id, owner_generation)
        {
            self.record_dvr_post_commit_notification_diagnostic(
                DvrPostCommitNotificationDiagnosticRecord::new(
                    diagnostic_phase,
                    DvrPostCommitNotificationFailureKind::CallbackRegistryAccounting,
                    owner_id,
                    owner_generation,
                    error.clone(),
                ),
            );
            failures.push_error(error);
        }
        failures.into_result()
    }

    pub fn finish_dvr_post_commit_notification_failure_use_case(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        phase: DvrPostCommitNotificationPhase,
        primary: HalError,
    ) -> Result<(), HalError> {
        // PostCommitCallbackFailureTxnに局所callback healthと診断を委ねる。
        // callback起動失敗だけではサービス全体の整合性喪失の証拠にならない。
        self.finish_callback_delivery_failure_use_case(CallbackDeliveryFailureReport::dvr(
            object_id,
            generation,
            CallbackDeliveryFailurePhase::PostCommitNotification,
            phase,
            primary,
        ))
    }

    pub fn finish_callback_delivery_failure_use_case(
        &mut self,
        report: CallbackDeliveryFailureReport,
    ) -> Result<(), HalError> {
        let classified =
            crate::worker_failure_classifier::WorkerFailureClassifier::classify_callback(report);
        crate::post_commit_callback_failure_txn::PostCommitCallbackFailureTxn::new(self)
            .execute(classified)
    }

    pub fn finish_filter_callback_delivery_failure_use_case(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
    ) -> HalError {
        let classified =
            crate::worker_failure_classifier::WorkerFailureClassifier::classify_filter_callback(
                FilterCallbackFailureReport {
                    owner_id,
                    owner_generation,
                    phase,
                    primary,
                },
            );
        crate::post_commit_callback_failure_txn::PostCommitCallbackFailureTxn::new(self)
            .execute_filter(classified)
    }

    pub(crate) fn commit_filter_callback_failure_effects(
        &mut self,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        phase: CallbackDeliveryFailurePhase,
        primary: HalError,
        health_effect: crate::post_commit_callback_failure_txn::CallbackHealthEffect,
    ) -> HalError {
        self.record_filter_callback_delivery_diagnostic(
            FilterCallbackDeliveryDiagnosticRecord::new(
                filter_callback_failure_diagnostic_phase(phase),
                owner_id,
                owner_generation,
                primary.clone(),
            ),
        );
        if health_effect
            == crate::post_commit_callback_failure_txn::CallbackHealthEffect::MarkUnhealthy
        {
            if let Err(cleanup) =
                self.mark_filter_callback_delivery_failed_use_case(owner_id, owner_generation)
            {
                return compose_primary_cleanup_failure(
                    "callback delivery failure accounting failed",
                    primary,
                    cleanup,
                );
            }
        }
        primary
    }

    pub(crate) fn commit_post_callback_failure_effects(
        &mut self,
        report: CallbackDeliveryFailureReport,
        health_effect: crate::post_commit_callback_failure_txn::CallbackHealthEffect,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        match report {
            CallbackDeliveryFailureReport::Dvr {
                owner_id,
                owner_generation,
                phase,
                dvr_post_commit_phase,
                primary,
            } => {
                self.record_dvr_post_commit_notification_diagnostic(
                    DvrPostCommitNotificationDiagnosticRecord::new(
                        dvr_post_commit_phase,
                        dvr_post_commit_notification_failure_kind(phase),
                        owner_id,
                        owner_generation,
                        primary.clone(),
                    ),
                );
                if health_effect
                    == crate::post_commit_callback_failure_txn::CallbackHealthEffect::MarkUnhealthy
                {
                    if let Err(error) = self.mark_dvr_callback_delivery_failed_use_case(
                        owner_id,
                        owner_generation,
                        dvr_post_commit_phase,
                    ) {
                        failures.push_error(error);
                    }
                }
                match failures.into_result() {
                    Ok(()) => Ok(()),
                    Err(cleanup) => Err(compose_primary_cleanup_failure(
                        "callback delivery failure accounting failed",
                        primary,
                        cleanup,
                    )),
                }
            }
            CallbackDeliveryFailureReport::FrontendEvent {
                owner_id,
                owner_generation,
                frontend_id,
                frontend_generation,
                phase,
                primary,
            } => {
                let record = if phase == CallbackDeliveryFailurePhase::CallbackArtifactLookup {
                    FrontendCallbackDeliveryDiagnosticRecord::callback_artifact_lookup(
                        owner_id,
                        owner_generation,
                        primary.clone(),
                    )
                } else {
                    FrontendCallbackDeliveryDiagnosticRecord::frontend_event_delivery(
                        owner_id,
                        owner_generation,
                        frontend_id,
                        frontend_generation,
                        primary.clone(),
                    )
                };
                self.record_frontend_callback_delivery_diagnostic(record);
                if health_effect
                    == crate::post_commit_callback_failure_txn::CallbackHealthEffect::MarkUnhealthy
                {
                    if let Err(error) = self
                        .mark_frontend_callback_delivery_failed_use_case(owner_id, owner_generation)
                    {
                        self.record_frontend_callback_delivery_diagnostic(
                            FrontendCallbackDeliveryDiagnosticRecord::callback_registry_accounting(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                frontend_generation,
                                error.clone(),
                            ),
                        );
                        failures.push_error(error);
                    }
                }
                match failures.into_result() {
                    Ok(()) => Err(primary),
                    Err(cleanup) => Err(compose_primary_cleanup_failure(
                        "callback delivery failure accounting failed",
                        primary,
                        cleanup,
                    )),
                }
            }
            CallbackDeliveryFailureReport::FrontendScanEnd {
                owner_id,
                owner_generation,
                frontend_id,
                scan_generation,
                phase,
                primary,
            } => {
                self.record_frontend_callback_delivery_diagnostic(
                    match frontend_callback_failure_diagnostic_phase(phase) {
                        FrontendCallbackDeliveryDiagnosticPhase::CallbackArtifactLookup => {
                            FrontendCallbackDeliveryDiagnosticRecord::callback_artifact_lookup(
                                owner_id,
                                owner_generation,
                                primary.clone(),
                            )
                        }
                        FrontendCallbackDeliveryDiagnosticPhase::FrontendEventDelivery => {
                            FrontendCallbackDeliveryDiagnosticRecord::frontend_event_delivery(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                scan_generation,
                                primary.clone(),
                            )
                        }
                        FrontendCallbackDeliveryDiagnosticPhase::ScanEndDelivery => {
                            FrontendCallbackDeliveryDiagnosticRecord::scan_end_delivery(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                scan_generation,
                                primary.clone(),
                            )
                        }
                        FrontendCallbackDeliveryDiagnosticPhase::ScanSessionAccounting => {
                            FrontendCallbackDeliveryDiagnosticRecord::scan_session_accounting(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                scan_generation,
                                primary.clone(),
                            )
                        }
                        FrontendCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting => {
                            FrontendCallbackDeliveryDiagnosticRecord::callback_registry_accounting(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                scan_generation,
                                primary.clone(),
                            )
                        }
                    },
                );
                if let Err(error) = self
                    .frontend_txn()
                    .mark_frontend_scan_session_callback_failed(
                        FrontendRuntimeId(frontend_id),
                        scan_generation,
                    )
                {
                    self.record_frontend_callback_delivery_diagnostic(
                        FrontendCallbackDeliveryDiagnosticRecord::scan_session_accounting(
                            owner_id,
                            owner_generation,
                            frontend_id,
                            scan_generation,
                            error.clone(),
                        ),
                    );
                    failures.push_error(error);
                }
                if health_effect
                    == crate::post_commit_callback_failure_txn::CallbackHealthEffect::MarkUnhealthy
                {
                    if let Err(error) = self
                        .mark_frontend_callback_delivery_failed_use_case(owner_id, owner_generation)
                    {
                        self.record_frontend_callback_delivery_diagnostic(
                            FrontendCallbackDeliveryDiagnosticRecord::callback_registry_accounting(
                                owner_id,
                                owner_generation,
                                frontend_id,
                                scan_generation,
                                error.clone(),
                            ),
                        );
                        failures.push_error(error);
                    }
                }
                match failures.into_result() {
                    Ok(()) => Err(primary),
                    Err(cleanup) => Err(compose_primary_cleanup_failure(
                        "callback delivery failure accounting failed",
                        primary,
                        cleanup,
                    )),
                }
            }
        }
    }

    pub(crate) fn plan_owner_callback_cleanup_artifact_command(
        &self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: Option<AidlApi>,
        cleanup_failure_message: &'static str,
    ) -> OwnerCallbackCleanupArtifactCommand {
        OwnerCallbackCleanupArtifactCommand {
            owner_kind,
            owner_id,
            owner_generation,
            registration_api,
            cleanup_failure_message,
        }
    }

    pub fn plan_callback_registration_runtime_finish_lock_failure_cleanup_command(
        &self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
    ) -> OwnerCallbackCleanupArtifactCommand {
        self.plan_owner_callback_cleanup_artifact_command(
            owner_kind,
            owner_id,
            owner_generation,
            Some(registration_api),
            "callback artifact rollback failed after runtime registration finish lock failure",
        )
    }

    pub(crate) fn finish_owner_callback_cleanup_use_case<T>(
        &mut self,
        command: OwnerCallbackCleanupArtifactCommand,
        primary_result: Result<T, HalError>,
        artifact_cleanup_result: Result<CallbackArtifactCleanupResult, HalError>,
    ) -> Result<T, HalError> {
        self.finish_owner_callback_cleanup_use_case_with_phase(
            CallbackArtifactRuntimeSplitPhase::OwnerCleanupFinish,
            command,
            primary_result,
            artifact_cleanup_result,
        )
    }

    fn finish_owner_callback_cleanup_use_case_with_phase<T>(
        &mut self,
        phase: CallbackArtifactRuntimeSplitPhase,
        command: OwnerCallbackCleanupArtifactCommand,
        primary_result: Result<T, HalError>,
        artifact_cleanup_result: Result<CallbackArtifactCleanupResult, HalError>,
    ) -> Result<T, HalError> {
        let artifact_error = artifact_cleanup_result.err();

        let value = match (primary_result, artifact_error.clone()) {
            (Ok(value), None) => value,
            (Ok(_), Some(cleanup_error)) => {
                let cleanup_error = self.record_callback_artifact_cleanup_split_failure(
                    phase,
                    &command,
                    cleanup_error,
                );
                let cleanup_error = match self.mark_owner_callback_cleanup_failed(phase, &command) {
                    Ok(()) => cleanup_error,
                    Err(mark_error) => compose_primary_cleanup_failure(
                        command.cleanup_failure_message,
                        cleanup_error,
                        mark_error,
                    ),
                };
                return Err(cleanup_error);
            }
            (Err(primary_error), None) => {
                let primary_error = match self.mark_owner_callback_cleanup_failed(phase, &command) {
                    Ok(()) => primary_error,
                    Err(mark_error) => compose_primary_cleanup_failure(
                        command.cleanup_failure_message,
                        primary_error,
                        mark_error,
                    ),
                };
                return Err(primary_error);
            }
            (Err(primary_error), Some(cleanup_error)) => {
                let cleanup_error = self.record_callback_artifact_cleanup_split_failure(
                    phase,
                    &command,
                    cleanup_error,
                );
                let primary_error = compose_primary_cleanup_failure(
                    command.cleanup_failure_message,
                    primary_error,
                    cleanup_error,
                );
                let primary_error = match self.mark_owner_callback_cleanup_failed(phase, &command) {
                    Ok(()) => primary_error,
                    Err(mark_error) => compose_primary_cleanup_failure(
                        command.cleanup_failure_message,
                        primary_error,
                        mark_error,
                    ),
                };
                return Err(primary_error);
            }
        };

        match self
            .callback_registry
            .clear_owner(command.owner_id, command.owner_generation)
        {
            CallbackRegistryUpdate::Updated => Ok(value),
            CallbackRegistryUpdate::Missing => {
                let registry_error = callback_runtime_registry_missing_error(
                    &command,
                    "clearing owner callback runtime registry",
                );
                let registry_error = self.record_callback_runtime_registry_missing_split_failure(
                    phase,
                    &command,
                    registry_error,
                );
                Err(registry_error)
            }
        }
    }

    fn record_callback_artifact_cleanup_split_failure(
        &mut self,
        phase: CallbackArtifactRuntimeSplitPhase,
        command: &OwnerCallbackCleanupArtifactCommand,
        cleanup_error: HalError,
    ) -> HalError {
        let Some(outcome) =
            CallbackArtifactRuntimeSplitOutcome::from_results(Some(cleanup_error.clone()), None)
        else {
            return cleanup_error;
        };
        match self.record_callback_artifact_runtime_split_diagnostic(
            CallbackArtifactRuntimeSplitDiagnosticRecord::owner(
                phase,
                command.owner_kind,
                command.owner_id,
                command.owner_generation,
                outcome,
            ),
        ) {
            Ok(()) => cleanup_error,
            Err(record_error) => compose_primary_cleanup_failure(
                "callback artifact/runtime split diagnostic record failed after artifact cleanup failure",
                cleanup_error,
                record_error,
            ),
        }
    }

    fn record_callback_runtime_registry_missing_split_failure(
        &mut self,
        phase: CallbackArtifactRuntimeSplitPhase,
        command: &OwnerCallbackCleanupArtifactCommand,
        registry_error: HalError,
    ) -> HalError {
        match self.record_callback_artifact_runtime_split_diagnostic(
            CallbackArtifactRuntimeSplitDiagnosticRecord::owner(
                phase,
                command.owner_kind,
                command.owner_id,
                command.owner_generation,
                CallbackArtifactRuntimeSplitOutcome::RuntimeRegistryMissing,
            ),
        ) {
            Ok(()) => registry_error,
            Err(record_error) => compose_primary_cleanup_failure(
                "callback artifact/runtime split diagnostic record failed after runtime registry missing",
                registry_error,
                record_error,
            ),
        }
    }

    fn mark_owner_callback_cleanup_failed(
        &mut self,
        phase: CallbackArtifactRuntimeSplitPhase,
        command: &OwnerCallbackCleanupArtifactCommand,
    ) -> Result<(), HalError> {
        let update = match command.registration_api {
            Some(api) => self.callback_registry.mark_unhealthy(
                command.owner_kind,
                command.owner_id,
                command.owner_generation,
                api,
            ),
            None => self
                .callback_registry
                .mark_owner_unhealthy(command.owner_id, command.owner_generation),
        };
        match update {
            CallbackRegistryUpdate::Updated => Ok(()),
            CallbackRegistryUpdate::Missing => {
                let registry_error = callback_runtime_registry_missing_error(
                    command,
                    "marking owner callback runtime registry unhealthy",
                );
                Err(self.record_callback_runtime_registry_missing_split_failure(
                    phase,
                    command,
                    registry_error,
                ))
            }
        }
    }

    pub(crate) fn object_table(&self) -> &RuntimeObjectTable {
        &self.object_table
    }

    pub(crate) fn object_table_mut(&mut self) -> &mut RuntimeObjectTable {
        &mut self.object_table
    }

    pub(crate) fn has_callback_registration(
        &self,
        owner_kind: AidlObjectKind,
        owner_id: AidlObjectId,
        owner_generation: AidlObjectGeneration,
        registration_api: AidlApi,
    ) -> bool {
        self.callback_registry
            .registration_for(owner_kind, owner_id, owner_generation, registration_api)
            .is_some()
    }

    pub fn finish_service_boot_reset_after_artifact_result_use_case(
        &mut self,
        outcome: ServiceBootOutcome,
        dvr_notifier_result: Result<(), HalError>,
        artifact_result: Result<(), HalError>,
        drop_leak_result: Result<(), HalError>,
        callback_fallback_clear_result: Result<(), HalError>,
        diagnostic_clear_result: Result<(), HalError>,
    ) -> Result<ServiceBootOutcome, HalError> {
        let mut record_error: Option<HalError> = None;
        for split_outcome in
            CallbackArtifactRuntimeSplitOutcome::service_boot_reset_from_attempt_results(
                dvr_notifier_result.clone(),
                artifact_result.clone(),
                drop_leak_result.clone(),
                callback_fallback_clear_result.clone(),
                diagnostic_clear_result.clone(),
                Ok(()),
            )
        {
            if let Err(error) = self.record_callback_artifact_runtime_split_diagnostic(
                CallbackArtifactRuntimeSplitDiagnosticRecord::service_boot_reset(split_outcome),
            ) {
                record_error = Some(match record_error {
                    Some(primary) => compose_primary_cleanup_failure(
                        "service boot split diagnostic record failed repeatedly",
                        primary,
                        error,
                    ),
                    None => error,
                });
            }
        }
        let mut reset_failures = FirstErrorCollector::new();
        reset_failures.push_result(dvr_notifier_result);
        reset_failures.push_result(artifact_result);
        reset_failures.push_result(drop_leak_result);
        reset_failures.push_result(callback_fallback_clear_result);
        reset_failures.push_result(diagnostic_clear_result);
        let result = match reset_failures.into_result() {
            Ok(()) => Ok(outcome),
            Err(error) => Err(error),
        };
        match (result, record_error) {
            (Ok(outcome), None) => Ok(outcome),
            (Ok(_), Some(record_error)) => Err(record_error),
            (Err(primary), None) => Err(primary),
            (Err(primary), Some(record_error)) => Err(compose_primary_cleanup_failure(
                "service boot split diagnostic record failed after artifact/drop-leak failure",
                primary,
                record_error,
            )),
        }
    }

    pub fn boot_from_probe_results<I>(&mut self, results: I) -> ServiceBootOutcome
    where
        I: IntoIterator<Item = FrontendProbeOutcome>,
    {
        self.boot_from_probe_results_with_diagnostic_clear_result(results)
            .0
    }

    pub fn boot_from_probe_results_with_diagnostic_clear_result<I>(
        &mut self,
        results: I,
    ) -> (ServiceBootOutcome, Result<(), HalError>)
    where
        I: IntoIterator<Item = FrontendProbeOutcome>,
    {
        if self.state() != ServiceState::Booting {
            return (
                ServiceBootOutcome::Degraded,
                Err(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "公開済みサービスの能力snapshotを再構成できません",
                )),
            );
        }
        if self.frontend_workers.has_cleanup_obligations() {
            return (
                ServiceBootOutcome::Degraded,
                Err(HalError::cleanup_failed(
                    "frontendワーカー群",
                    "未完後片付けのためboot resetできません",
                )),
            );
        }
        self.state = ServiceState::Booting;
        self.registry.clear_frontends_and_lnbs();
        self.registry.clear_transient_objects();
        self.object_table.clear();
        self.capacity_ledger.clear();
        self.release_only_filter_av_backings.clear();
        self.release_only_filter_types.clear();
        self.diagnostics.clear();
        self.descrambler_diagnostics.clear();
        self.child_open_rollback_diagnostics.clear();
        let mut diagnostic_clear_failures = FirstErrorCollector::new();
        if let Err(error) = self.dvr_post_commit_notification_diagnostics.clear() {
            self.diagnostics.push(
                StartupDiagnosticRecord::dvr_post_commit_notification_diagnostic_clear_failed(
                    error.clone(),
                ),
            );
            diagnostic_clear_failures.push_error(error);
        }
        if let Err(error) = self.dvr_status_notifier_cleanup_diagnostics.clear() {
            self.diagnostics.push(
                StartupDiagnosticRecord::dvr_status_notifier_cleanup_diagnostic_clear_failed(
                    error.clone(),
                ),
            );
            diagnostic_clear_failures.push_error(error);
        }
        self.queue_descriptor_query_diagnostics.clear();
        self.filter_callback_delivery_diagnostics.clear();
        self.frontend_callback_delivery_diagnostics.clear();
        self.demux_transaction_diagnostics.clear();
        self.packet_pipeline_diagnostics.clear();
        self.packet_delivery_failure_totals = Default::default();
        if let Err(error) = self.object_cleanup_diagnostics.clear() {
            self.diagnostics.push(
                StartupDiagnosticRecord::object_cleanup_diagnostic_clear_failed(error.clone()),
            );
            diagnostic_clear_failures.push_error(error);
        }
        if let Err(error) = self.frontend_worker_cleanup_diagnostics.clear() {
            self.diagnostics.push(
                StartupDiagnosticRecord::frontend_worker_cleanup_diagnostic_clear_failed(
                    error.clone(),
                ),
            );
            diagnostic_clear_failures.push_error(error);
        }
        if let Err(error) = self.callback_artifact_runtime_split_diagnostics.clear() {
            self.diagnostics.push(
                StartupDiagnosticRecord::callback_artifact_runtime_split_diagnostic_clear_failed(
                    error.clone(),
                ),
            );
            diagnostic_clear_failures.push_error(error);
        }
        let diagnostic_clear_result = diagnostic_clear_failures.into_result();
        self.callback_registry = RuntimeCallbackRegistry::default();
        self.frontend_workers =
            crate::frontend_worker_txn::frontend_worker_registry_with_diagnostics(
                self.frontend_worker_cleanup_diagnostics.clone(),
            );
        self.frontend_current_max.clear();
        self.next_aidl_generation = 0;
        self.next_aidl_object_id = 0;

        for transaction in missing_adapter_transactions() {
            self.diagnostics
                .push(StartupDiagnosticRecord::runtime_dispatch_missing(
                    transaction,
                ));
        }

        for result in results {
            match result {
                FrontendProbeOutcome::Available {
                    id,
                    backend,
                    system,
                    path,
                    lnb_physical_key,
                    lnb_profile,
                    satellite_power_topology,
                    capability,
                } => {
                    let entry = FrontendRegistryEntry {
                        id,
                        backend,
                        system,
                        device_path: path.clone(),
                        lnb_profile,
                        satellite_power_topology,
                        capability,
                    };
                    // 必要なLNBの検証・採番・確定が済んだ候補だけをfrontend選抜に含める。
                    match self
                        .registry
                        .register_probe_candidate(entry, lnb_physical_key)
                    {
                        Ok(()) => {}
                        Err(
                            RegistryCommitError::InvalidFrontendCapability { .. }
                            | RegistryCommitError::InvalidFrontendLnbProfile { .. },
                        ) => {
                            self.diagnostics
                                .push(StartupDiagnosticRecord::capability_suppressed(
                                    backend,
                                    path,
                                    CapabilitySuppressionReason::InvalidCapabilityProfile,
                                ));
                        }
                        Err(RegistryCommitError::RuntimeIdExhausted {
                            kind: RuntimeRegistryKind::Lnb,
                        }) => {
                            self.diagnostics
                                .push(StartupDiagnosticRecord::capability_suppressed(
                                    backend,
                                    path,
                                    CapabilitySuppressionReason::RuntimeCapacityExhausted,
                                ));
                        }
                        Err(RegistryCommitError::DuplicateLnbId { .. }) => {
                            self.diagnostics
                                .push(StartupDiagnosticRecord::duplicate_lnb_id(backend, path));
                        }
                        Err(_) => {
                            self.diagnostics
                                .push(StartupDiagnosticRecord::duplicate_frontend_id(
                                    backend, path,
                                ));
                        }
                    }
                }
                FrontendProbeOutcome::DeviceProbeFailed {
                    backend,
                    path,
                    error,
                } => {
                    self.diagnostics
                        .push(StartupDiagnosticRecord::DeviceProbeFailed {
                            backend,
                            path,
                            error,
                        });
                }
                FrontendProbeOutcome::DeviceMissing { backend, path } => {
                    self.diagnostics
                        .push(StartupDiagnosticRecord::device_missing(backend, path));
                }
                FrontendProbeOutcome::DeviceOpenFailed {
                    backend,
                    path,
                    error,
                } => {
                    self.diagnostics
                        .push(StartupDiagnosticRecord::device_open_failed(
                            backend, path, error,
                        ));
                }
                FrontendProbeOutcome::CapabilitySuppressed {
                    backend,
                    path,
                    reason,
                } => {
                    self.diagnostics
                        .push(StartupDiagnosticRecord::capability_suppressed(
                            backend, path, reason,
                        ));
                }
            }
        }

        let probed_ids = self.registry.frontend_ids();
        let composition = CapabilitySnapshot::compose_for_frontends(&probed_ids);
        let (snapshot, retained_ids) = match composition {
            Ok(composition) => composition,
            Err(error) => {
                self.state = ServiceState::Degraded;
                let result = fail_after_cleanup(
                    "起動能力の構成と診断初期化が失敗しました",
                    error,
                    diagnostic_clear_result,
                );
                return (ServiceBootOutcome::Degraded, result);
            }
        };
        if retained_ids != probed_ids {
            for id in probed_ids {
                if !retained_ids.contains(&id) {
                    if let Some(entry) = self.registry.frontend(id) {
                        self.diagnostics
                            .push(StartupDiagnosticRecord::capability_suppressed(
                                entry.backend,
                                entry.device_path.clone(),
                                CapabilitySuppressionReason::RuntimeCapacityExhausted,
                            ));
                    }
                }
            }
            self.registry = match self.registry.selected_probe_registry(&retained_ids) {
                Ok(registry) => registry,
                Err(primary) => {
                    self.state = ServiceState::Degraded;
                    return (
                        ServiceBootOutcome::Degraded,
                        fail_after_cleanup(
                            "起動能力の確定と診断初期化が失敗しました",
                            primary,
                            diagnostic_clear_result,
                        ),
                    );
                }
            };
        }
        self.capability_snapshot = snapshot;

        for system in [
            FrontendSystem::IsdbT,
            FrontendSystem::IsdbS,
            FrontendSystem::IsdbS3,
            FrontendSystem::DvbS,
        ] {
            let count = self.default_max_number_of_frontends(system);
            self.frontend_current_max.insert(system, count);
        }

        if self.registry.frontend_count() > 0 && self.diagnostics.is_empty() {
            self.state = ServiceState::Ready;
            (ServiceBootOutcome::Ready, diagnostic_clear_result)
        } else {
            self.state = ServiceState::Degraded;
            (ServiceBootOutcome::Degraded, diagnostic_clear_result)
        }
    }

    pub fn dispatch_target(
        &mut self,
        transaction: RuntimeTransactionName,
    ) -> Option<ServiceRuntimeDispatchTarget> {
        let target = dispatch_target_for(transaction);
        if target.is_none() {
            self.diagnostics
                .push(StartupDiagnosticRecord::runtime_dispatch_missing(
                    transaction,
                ));
        }
        target
    }

    fn allocate_aidl_generation(
        &mut self,
    ) -> Result<AidlObjectGeneration, RuntimeObjectTableError> {
        let next = self
            .next_aidl_generation
            .checked_add(1)
            .ok_or(RuntimeObjectTableError::GenerationOverflow)?;
        self.next_aidl_generation = next;
        Ok(AidlObjectGeneration(next))
    }

    fn allocate_aidl_object_id(&mut self) -> Result<AidlObjectId, RuntimeObjectTableError> {
        let next = self
            .next_aidl_object_id
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(RuntimeObjectTableError::ObjectIdOverflow)?;
        self.next_aidl_object_id = next;
        Ok(AidlObjectId(next))
    }

    #[cfg(any(test, feature = "aidl-service-test-support"))]
    pub(crate) fn register_aidl_object_for_runtime(
        &mut self,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        public_runtime_id: i64,
        owner: RuntimeOwnerRelation,
    ) -> Result<crate::object_table::RuntimeObjectEntry, RuntimeObjectTableError> {
        let entry = RuntimeObjectEntry {
            last_reference_ended: false,
            object_kind,
            object_id,
            generation,
            ledger_id: LedgerId(public_runtime_id),
            ledger_generation: LedgerGeneration(generation.0 as u64),
            owner,
            lifecycle: RuntimeObjectLifecycle::Live,
        };
        self.object_table.insert(entry.clone())?;
        Ok(entry)
    }

    pub(crate) fn unregister_aidl_object_after_registration_failure(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<RuntimeObjectEntry, RuntimeObjectTableError> {
        self.object_table.remove(object_id, generation)
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn project_callback_audio_batch_for_test(
        &mut self,
        demux_id: i32,
        audio_id: i32,
        healthy_id: i32,
    ) -> Vec<FilterEventDeliverySnapshot> {
        use maleicacid_tuner_hal2_demux::{AvSettings, FilterConfigKind, PesSettings};
        for config in [
            (
                audio_id,
                FilterOpenType::TsAudio,
                FilterConfigKind::TsAv(AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            ),
            (
                healthy_id,
                FilterOpenType::TsPes,
                FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xffff,
                    raw: false,
                }),
            ),
        ] {
            self.configure_filter_runtime_request(
                config.0,
                FilterConfig {
                    open_type: config.1,
                    tpid: 0x100,
                    kind: config.2,
                },
            )
            .unwrap();
            self.transact_start_filter_runtime(config.0).unwrap();
        }
        let packet = packet_with_payload(0x100, true, &callback_test_audio_pes());
        push_and_project(self, demux_id, &packet).1
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn substitute_filter_registry_owner_for_test(
        &mut self,
        filter_id: i32,
        owner_demux_id: Option<i32>,
    ) {
        let mut entry = self
            .registry
            .unregister_filter(FilterRuntimeId(filter_id))
            .unwrap();
        if let Some(owner_demux_id) = owner_demux_id {
            entry.owner_demux_id = owner_demux_id;
            self.registry.register_filter(entry).unwrap();
        }
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn active_av_allocations_for_test(&self, demux_id: i32, filter_id: i32) -> usize {
        self.registry
            .demux_runtime(DemuxRuntimeId(demux_id))
            .unwrap()
            .av_flow_diagnostic_snapshot(filter_id)
            .unwrap()
            .active_event_local
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn register_aidl_object_for_runtime_for_test(
        &mut self,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        public_runtime_id: i64,
        owner: RuntimeOwnerRelation,
    ) -> Result<RuntimeObjectEntry, RuntimeObjectTableError> {
        self.register_aidl_object_for_runtime(
            object_kind,
            object_id,
            generation,
            public_runtime_id,
            owner,
        )
    }

    #[cfg(feature = "aidl-service-test-support")]
    pub fn unregister_aidl_object_after_registration_failure_for_test(
        &mut self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<RuntimeObjectEntry, RuntimeObjectTableError> {
        self.unregister_aidl_object_after_registration_failure(object_id, generation)
    }

    fn public_runtime_unregister_id(entry: &RuntimeObjectEntry) -> Result<i32, HalError> {
        i32::try_from(entry.ledger_id.0).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                format!(
                    "public runtime id is outside i32 range during close cleanup: kind={:?}",
                    entry.object_kind
                ),
            )
        })
    }

    fn validate_public_runtime_for_terminal_aidl_entry(
        &self,
        entry: &RuntimeObjectEntry,
        context: &'static str,
        missing_detail: &'static str,
    ) -> Result<(), HalError> {
        let id = Self::public_runtime_unregister_id(entry)?;
        let exists = match entry.object_kind {
            AidlObjectKind::Demux => {
                let demux_id = DemuxRuntimeId(id);
                self.registry.demux(demux_id).is_some()
                    && self.registry.demux_runtime(demux_id).is_some()
            }
            AidlObjectKind::Filter => self
                .registry
                .filter(FilterRuntimeId(id))
                .and_then(|entry| {
                    self.registry
                        .demux_runtime(DemuxRuntimeId(entry.owner_demux_id))
                        .map(|demux| demux.filter_snapshot(id).is_ok())
                })
                .unwrap_or(false),
            AidlObjectKind::Dvr => self
                .registry
                .dvr(DvrRuntimeId(id))
                .and_then(|entry| {
                    self.registry
                        .demux_runtime(DemuxRuntimeId(entry.owner_demux_id))
                        .map(|demux| demux.dvr_snapshot(id).is_ok())
                })
                .unwrap_or(false),
            AidlObjectKind::Descrambler => {
                self.registry
                    .descrambler(DescramblerRuntimeId(id))
                    .is_some()
                    && self
                        .registry
                        .descrambler_runtime_exists(DescramblerRuntimeId(id))
            }
            _ => {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    format!(
                        "object kind does not own a public runtime unregister entry in this cleanup path: kind={:?} id={id}",
                        entry.object_kind
                    ),
                ));
            }
        };
        if exists {
            Ok(())
        } else {
            Err(HalError::cleanup_failed(
                context,
                format!("{missing_detail}: kind={:?} id={id}", entry.object_kind),
            ))
        }
    }

    pub fn validate_public_runtime_for_closed_aidl_entry(
        &self,
        entry: &RuntimeObjectEntry,
    ) -> Result<(), HalError> {
        self.validate_public_runtime_for_terminal_aidl_entry(
            entry,
            "public runtime unregister preflight after AIDL object close",
            "runtime entry missing before close cleanup commit",
        )
    }

    pub fn validate_public_runtime_for_drop_leak_aidl_entry(
        &self,
        entry: &RuntimeObjectEntry,
    ) -> Result<(), HalError> {
        self.validate_public_runtime_for_terminal_aidl_entry(
            entry,
            "public runtime unregister preflight after Drop leak quarantine",
            "runtime entry missing before Drop leak runtime unregister",
        )
    }

    fn unregister_public_runtime_for_terminal_aidl_entry(
        &mut self,
        entry: &RuntimeObjectEntry,
        context: &'static str,
        missing_detail: &'static str,
    ) -> Result<(), HalError> {
        let id = Self::public_runtime_unregister_id(entry)?;
        let removed = match entry.object_kind {
            AidlObjectKind::Demux => self.transact_unregister_demux_runtime(id)?.is_some(),
            AidlObjectKind::Filter => self.transact_unregister_filter_runtime(id)?.is_some(),
            AidlObjectKind::Dvr => self.transact_unregister_dvr_runtime(id)?.is_some(),
            AidlObjectKind::Descrambler => self
                .descrambler_session_cleanup_txn()
                .unregister_runtime(id)?
                .is_some(),
            _ => {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    format!(
                        "object kind does not own a public runtime unregister entry in this cleanup path: kind={:?} id={id}",
                        entry.object_kind
                    ),
                ));
            }
        };
        if removed {
            Ok(())
        } else {
            Err(HalError::cleanup_failed(
                context,
                format!("{missing_detail}: kind={:?} id={id}", entry.object_kind),
            ))
        }
    }

    pub(crate) fn unregister_public_runtime_for_closed_aidl_entry(
        &mut self,
        entry: &RuntimeObjectEntry,
    ) -> Result<(), HalError> {
        self.unregister_public_runtime_for_terminal_aidl_entry(
            entry,
            "public runtime unregister after AIDL object close",
            "runtime entry missing during close cleanup",
        )
    }

    pub(crate) fn unregister_public_runtime_for_drop_leak_aidl_entry(
        &mut self,
        entry: &RuntimeObjectEntry,
    ) -> Result<(), HalError> {
        self.unregister_public_runtime_for_terminal_aidl_entry(
            entry,
            "public runtime unregister after Drop leak quarantine",
            "runtime entry missing during Drop leak terminalization",
        )
    }
    pub fn plan_command_dispatch(
        &mut self,
        command_plan: CommandPlan,
        executable_request: Option<RuntimeExecutableRequest>,
    ) -> Result<RuntimeCommandDispatchPlan, RuntimeCommandDispatchError> {
        if self.state() == ServiceState::ServiceCritical {
            return Err(RuntimeCommandDispatchError::ServiceCritical);
        }
        let plan = RuntimeCommandDispatcher::plan(command_plan, executable_request);
        if let Err(
            RuntimeCommandDispatchError::MissingDispatchTarget { transaction }
            | RuntimeCommandDispatchError::RuntimeLockPoison { transaction },
        ) = &plan
        {
            self.diagnostics
                .push(StartupDiagnosticRecord::runtime_dispatch_missing(
                    *transaction,
                ));
        }
        plan
    }
}
