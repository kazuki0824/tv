use std::sync::{Arc, Mutex};

use crate::registry::{FrontendRuntimeId, LnbRegistryProfile};
use maleicacid_tuner_hal2_common::{
    FrontendBackendKind, FrontendSystem, HalError, HalInternalKind, HalInvalidArgumentKind,
    HalInvalidStateKind,
};
use maleicacid_tuner_hal2_device::{FrontendRuntimeState, FrontendSignalState};
use maleicacid_tuner_hal2_domain_request::{
    AidlApi, AidlMethodAdapter, AidlMethodCall, AidlObjectGeneration, AidlObjectId, AidlObjectKind,
};

use crate::{
    boot::{map_queue_descriptor_query_error, QueueDescriptorExportPlan, RuntimeObjectPublicEntry},
    diagnostics::QueueDescriptorQueryDiagnosticRecord,
    method_dispatch::plan_object_method_dispatch,
    object_lifecycle::aidl_object_live,
    TunerServiceRuntime,
};
use maleicacid_tuner_hal2_demux::QueueDescriptorQueryError;

const TUNER_INVALID_TIMESTAMP: i64 = -1;

pub type SharedObjectMethodRuntime = Arc<Mutex<TunerServiceRuntime>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ObjectMethodUseCaseTarget {
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    object_kind: AidlObjectKind,
}

impl ObjectMethodUseCaseTarget {
    const fn new(
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
    ) -> Self {
        Self {
            object_id,
            generation,
            object_kind,
        }
    }

    pub const fn object_id(self) -> AidlObjectId {
        self.object_id
    }
    pub const fn generation(self) -> AidlObjectGeneration {
        self.generation
    }
    pub const fn object_kind(self) -> AidlObjectKind {
        self.object_kind
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObjectQueryRequest {
    FilterGetQueueDesc,
    FilterGetId,
    FilterGetId64Bit,
    DvrGetQueueDesc,
    FrontendGetStatus {
        status_types: Vec<ObjectFrontendStatusType>,
    },
    FrontendGetHardwareInfo,
    FrontendGetFrontendStatusReadiness {
        status_types: Vec<ObjectFrontendStatusType>,
    },
    DemuxGetAvSyncHwId {
        filter_object_id: AidlObjectId,
        filter_generation: AidlObjectGeneration,
    },
    DemuxGetAvSyncTime {
        av_sync_hw_id: i32,
    },
}

impl ObjectQueryRequest {
    fn method(&self) -> AidlMethodCall {
        match self {
            Self::FilterGetQueueDesc => AidlMethodCall::FilterGetQueueDesc,
            Self::FilterGetId => AidlMethodCall::FilterGetId,
            Self::FilterGetId64Bit => AidlMethodCall::FilterGetId64Bit,
            Self::DvrGetQueueDesc => AidlMethodCall::DvrGetQueueDesc,
            Self::FrontendGetStatus { .. } => AidlMethodCall::PublicApi {
                object: AidlObjectKind::Frontend,
                api: AidlApi::FrontendGetStatus,
            },
            Self::FrontendGetHardwareInfo => AidlMethodCall::PublicApi {
                object: AidlObjectKind::Frontend,
                api: AidlApi::FrontendGetHardwareInfo,
            },
            Self::FrontendGetFrontendStatusReadiness { .. } => AidlMethodCall::PublicApi {
                object: AidlObjectKind::Frontend,
                api: AidlApi::FrontendGetFrontendStatusReadiness,
            },
            Self::DemuxGetAvSyncHwId { .. } => AidlMethodCall::PublicApi {
                object: AidlObjectKind::Demux,
                api: AidlApi::DemuxGetAvSyncHwId,
            },
            Self::DemuxGetAvSyncTime { .. } => AidlMethodCall::PublicApi {
                object: AidlObjectKind::Demux,
                api: AidlApi::DemuxGetAvSyncTime,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectFrontendStatusType {
    DemodLock,
    RfLock,
    LnbVoltage,
    StreamIdList,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObjectFrontendStatusValue {
    DemodLocked(bool),
    RfLocked(bool),
    LnbVoltageNone,
    LnbVoltage11V,
    LnbVoltage15V,
    StreamIdList(Vec<i32>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectFrontendStatusReadinessValue {
    Stable,
    Unstable,
    Unavailable,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectFrontendStatusSnapshot {
    pub backend: FrontendBackendKind,
    pub system: FrontendSystem,
    pub lnb_profile: Option<LnbRegistryProfile>,
    pub runtime_state: FrontendRuntimeState,
    pub signal_state: FrontendSignalState,
    pub lnb_voltage: Option<maleicacid_tuner_hal2_lnb::LnbVoltage>,
}

pub fn lnb_profile_supports_voltage_status(profile: Option<LnbRegistryProfile>) -> bool {
    matches!(
        profile,
        Some(LnbRegistryProfile::Px4Device15VOnly | LnbRegistryProfile::EarthPt1FixedLnb)
    )
}

fn stream_id_list_supported(snapshot: ObjectFrontendStatusSnapshot) -> bool {
    snapshot.backend == FrontendBackendKind::Px4CharDevice
        && snapshot.system == FrontendSystem::IsdbS
}

fn object_frontend_status_value(
    snapshot: ObjectFrontendStatusSnapshot,
    status_type: ObjectFrontendStatusType,
    stream_id_list: Option<&[i32]>,
) -> Result<ObjectFrontendStatusValue, HalError> {
    if matches!(
        snapshot.runtime_state,
        FrontendRuntimeState::Closing | FrontendRuntimeState::Failed
    ) {
        return Err(HalError::Unsupported(
            "frontend status snapshot is unavailable after a fatal runtime transition",
        ));
    }
    match status_type {
        ObjectFrontendStatusType::DemodLock => Ok(ObjectFrontendStatusValue::DemodLocked(
            matches!(snapshot.signal_state, FrontendSignalState::Locked),
        )),
        ObjectFrontendStatusType::RfLock if snapshot.backend == FrontendBackendKind::LinuxDvb => {
            Ok(ObjectFrontendStatusValue::RfLocked(matches!(
                snapshot.signal_state,
                FrontendSignalState::SignalDetected | FrontendSignalState::Locked
            )))
        }
        ObjectFrontendStatusType::RfLock => Err(HalError::Unsupported(
            "frontend RF lock status is unsupported",
        )),
        ObjectFrontendStatusType::LnbVoltage
            if lnb_profile_supports_voltage_status(snapshot.lnb_profile) =>
        {
            match snapshot.lnb_voltage {
                Some(maleicacid_tuner_hal2_lnb::LnbVoltage::None) => {
                    Ok(ObjectFrontendStatusValue::LnbVoltageNone)
                }
                Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage11V) => {
                    Ok(ObjectFrontendStatusValue::LnbVoltage11V)
                }
                Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V) => {
                    Ok(ObjectFrontendStatusValue::LnbVoltage15V)
                }
                None => Err(HalError::Unsupported(
                    "frontend LNB voltage is not currently confirmed",
                )),
            }
        }
        ObjectFrontendStatusType::LnbVoltage => Err(HalError::Unsupported(
            "frontend LNB voltage status is unsupported",
        )),
        ObjectFrontendStatusType::StreamIdList if stream_id_list_supported(snapshot) => {
            let stream_ids = stream_id_list.ok_or(HalError::Unsupported(
                "frontend stream-id list is not available for the current generation",
            ))?;
            Ok(ObjectFrontendStatusValue::StreamIdList(stream_ids.to_vec()))
        }
        ObjectFrontendStatusType::StreamIdList => Err(HalError::Unsupported(
            "frontend stream-id list status is unsupported",
        )),
        ObjectFrontendStatusType::Unsupported => {
            Err(HalError::Unsupported("frontend status type is unsupported"))
        }
    }
}

fn object_frontend_readiness_value(
    snapshot: ObjectFrontendStatusSnapshot,
    status_type: ObjectFrontendStatusType,
    stream_id_list: Option<&[i32]>,
    stream_id_list_pending: bool,
) -> ObjectFrontendStatusReadinessValue {
    if matches!(status_type, ObjectFrontendStatusType::LnbVoltage)
        && !lnb_profile_supports_voltage_status(snapshot.lnb_profile)
    {
        return ObjectFrontendStatusReadinessValue::Unsupported;
    }
    if matches!(status_type, ObjectFrontendStatusType::StreamIdList)
        && !stream_id_list_supported(snapshot)
    {
        return ObjectFrontendStatusReadinessValue::Unsupported;
    }
    if matches!(status_type, ObjectFrontendStatusType::Unsupported)
        || matches!(status_type, ObjectFrontendStatusType::RfLock)
            && snapshot.backend != FrontendBackendKind::LinuxDvb
    {
        return ObjectFrontendStatusReadinessValue::Unsupported;
    }
    if matches!(
        snapshot.runtime_state,
        FrontendRuntimeState::Closing | FrontendRuntimeState::Failed
    ) {
        return ObjectFrontendStatusReadinessValue::Unavailable;
    }
    match status_type {
        ObjectFrontendStatusType::LnbVoltage => {
            if snapshot.lnb_voltage.is_some() {
                ObjectFrontendStatusReadinessValue::Stable
            } else {
                ObjectFrontendStatusReadinessValue::Unavailable
            }
        }
        ObjectFrontendStatusType::StreamIdList => {
            if snapshot.signal_state == FrontendSignalState::Locked && stream_id_list.is_some() {
                ObjectFrontendStatusReadinessValue::Stable
            } else if stream_id_list_pending
                && matches!(
                    snapshot.runtime_state,
                    FrontendRuntimeState::Tuning { .. } | FrontendRuntimeState::Scanning { .. }
                )
            {
                ObjectFrontendStatusReadinessValue::Unstable
            } else {
                ObjectFrontendStatusReadinessValue::Unavailable
            }
        }
        ObjectFrontendStatusType::DemodLock | ObjectFrontendStatusType::RfLock => {
            match snapshot.signal_state {
                FrontendSignalState::Locked | FrontendSignalState::NoSignal => {
                    ObjectFrontendStatusReadinessValue::Stable
                }
                FrontendSignalState::SignalDetected | FrontendSignalState::Unknown => {
                    ObjectFrontendStatusReadinessValue::Unstable
                }
            }
        }
        ObjectFrontendStatusType::Unsupported => ObjectFrontendStatusReadinessValue::Unsupported,
    }
}

#[derive(Debug)]
pub enum ObjectQueryResponse {
    QueueDescriptor(maleicacid_tuner_hal2_demux::QueueDescriptorSnapshot),
    PublicId(i32),
    PublicId64(i64),
    FrontendStatus(Vec<ObjectFrontendStatusValue>),
    FrontendHardwareInfo(String),
    FrontendStatusReadiness(Vec<ObjectFrontendStatusReadinessValue>),
    AvSyncHwId(i32),
    AvSyncTime(i64),
}

enum ObjectQueryExecution {
    Immediate(ObjectQueryResponse),
    QueueDescriptor(QueueDescriptorExportPlan),
}

fn prepare_object_query_request(
    query: &crate::boot::RuntimeQuery<'_>,
    target: ObjectMethodUseCaseTarget,
    request: ObjectQueryRequest,
) -> Result<ObjectQueryExecution, HalError> {
    match request {
        ObjectQueryRequest::FilterGetQueueDesc => query
            .filter_queue_descriptor_export_plan_for_aidl_object(
                target.object_id(),
                target.generation(),
            )
            .map(ObjectQueryExecution::QueueDescriptor),
        ObjectQueryRequest::FilterGetId => query
            .public_runtime_id_for_object_method(
                target.object_id(),
                target.generation(),
                AidlObjectKind::Filter,
            )
            .map(ObjectQueryResponse::PublicId)
            .map(ObjectQueryExecution::Immediate),
        ObjectQueryRequest::FilterGetId64Bit => query
            .public_runtime_id_for_object_method(
                target.object_id(),
                target.generation(),
                AidlObjectKind::Filter,
            )
            .map(i64::from)
            .map(ObjectQueryResponse::PublicId64)
            .map(ObjectQueryExecution::Immediate),
        ObjectQueryRequest::DvrGetQueueDesc => query
            .dvr_queue_descriptor_export_plan_for_aidl_object(
                target.object_id(),
                target.generation(),
            )
            .map(ObjectQueryExecution::QueueDescriptor),
        ObjectQueryRequest::FrontendGetStatus { status_types } => {
            let (snapshot, stream_id_list, _) = query
                .frontend_status_query_for_aidl_object(target.object_id(), target.generation())?;
            Ok(ObjectQueryExecution::Immediate(
                ObjectQueryResponse::FrontendStatus(
                    status_types
                        .into_iter()
                        .filter(|status_type| {
                            matches!(status_type, ObjectFrontendStatusType::DemodLock)
                                || matches!(status_type, ObjectFrontendStatusType::RfLock)
                                    && snapshot.backend == FrontendBackendKind::LinuxDvb
                                || matches!(status_type, ObjectFrontendStatusType::LnbVoltage)
                                    && lnb_profile_supports_voltage_status(snapshot.lnb_profile)
                                || matches!(status_type, ObjectFrontendStatusType::StreamIdList)
                                    && stream_id_list_supported(snapshot)
                        })
                        .map(|status_type| {
                            object_frontend_status_value(snapshot, status_type, stream_id_list)
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            ))
        }
        ObjectQueryRequest::FrontendGetHardwareInfo => {
            let entry =
                query.frontend_entry_for_aidl_object(target.object_id(), target.generation())?;
            let hardware_info = entry.hardware_info();
            if hardware_info.is_empty() {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "advertised frontend has empty probe-derived hardware information",
                ));
            }
            Ok(ObjectQueryExecution::Immediate(
                ObjectQueryResponse::FrontendHardwareInfo(hardware_info),
            ))
        }
        ObjectQueryRequest::FrontendGetFrontendStatusReadiness { status_types } => {
            let (snapshot, stream_id_list, stream_id_list_pending) = query
                .frontend_status_query_for_aidl_object(target.object_id(), target.generation())?;
            Ok(ObjectQueryExecution::Immediate(
                ObjectQueryResponse::FrontendStatusReadiness(
                    status_types
                        .into_iter()
                        .map(|status_type| {
                            object_frontend_readiness_value(
                                snapshot,
                                status_type,
                                stream_id_list,
                                stream_id_list_pending,
                            )
                        })
                        .collect(),
                ),
            ))
        }
        ObjectQueryRequest::DemuxGetAvSyncHwId {
            filter_object_id,
            filter_generation,
        } => {
            let filter_entry = query.public_entry_for_object_method(
                filter_object_id,
                filter_generation,
                AidlObjectKind::Filter,
            )?;
            let owner_object_id = match filter_entry.owner() {
                crate::RuntimeOwnerRelation::Demux { demux, .. } => demux,
                _ => {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "filter owner demux is not live",
                    ))
                }
            };
            if owner_object_id != target.object_id() {
                return Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "filter does not belong to this demux",
                ));
            }
            query.ensure_media_filter_for_demux_object(
                target.object_id(),
                target.generation(),
                filter_object_id,
                filter_generation,
            )?;
            let filter_id = query.public_runtime_id_for_object_method(
                filter_object_id,
                filter_generation,
                AidlObjectKind::Filter,
            )?;
            let demux_id = query.public_runtime_id_for_object_method(
                target.object_id(),
                target.generation(),
                AidlObjectKind::Demux,
            )?;
            query
                .av_sync_hw_id_for_media_filter(demux_id, filter_id)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "no live PCR filter is associated with this demux",
                    )
                })
                .map(ObjectQueryResponse::AvSyncHwId)
                .map(ObjectQueryExecution::Immediate)
        }
        ObjectQueryRequest::DemuxGetAvSyncTime { av_sync_hw_id } => {
            if av_sync_hw_id < 0 {
                return Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "AV sync hardware id must be non-negative",
                ));
            }
            let pcr_filter_id = query
                .pcr_filter_id_for_av_sync_hw_id_for_demux_object(
                    target.object_id(),
                    target.generation(),
                    av_sync_hw_id,
                )?
                .ok_or_else(|| {
                    HalError::invalid_argument(
                        HalInvalidArgumentKind::NumericRange,
                        "AV sync hardware id is not owned by this demux",
                    )
                })?;
            if !query.is_live_pcr_filter_for_demux_object(
                target.object_id(),
                target.generation(),
                pcr_filter_id,
            )? {
                return Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "AV sync hardware id must refer to a live PCR filter owned by this demux",
                ));
            }
            let demux_id = query.public_runtime_id_for_object_method(
                target.object_id(),
                target.generation(),
                AidlObjectKind::Demux,
            )?;
            let timestamp = match query
                .pcr_clock_time_90khz_for_demux(demux_id, pcr_filter_id)
                .and_then(|value| i64::try_from(value).ok())
            {
                Some(timestamp) => timestamp,
                None => TUNER_INVALID_TIMESTAMP,
            };
            Ok(ObjectQueryExecution::Immediate(
                ObjectQueryResponse::AvSyncTime(timestamp),
            ))
        }
    }
}

fn finish_object_query_execution(
    runtime: &SharedObjectMethodRuntime,
    execution: ObjectQueryExecution,
) -> Result<ObjectQueryResponse, HalError> {
    match execution {
        ObjectQueryExecution::Immediate(response) => Ok(response),
        ObjectQueryExecution::QueueDescriptor(plan) => {
            finish_queue_descriptor_export(runtime, plan)
        }
    }
}

fn finish_queue_descriptor_export(
    runtime: &SharedObjectMethodRuntime,
    plan: QueueDescriptorExportPlan,
) -> Result<ObjectQueryResponse, HalError> {
    let object_kind = plan.object_kind();
    let object_id = plan.object_id();
    let generation = plan.generation();
    let runtime_id = plan.runtime_id();
    let mut guard = TunerServiceRuntime::lock_shared(
        runtime.as_ref(),
        "queue descriptor出力中にservice runtimeのロックが汚染されました",
    )?;
    aidl_object_live(&guard, object_id, generation, object_kind)?;
    match plan.export_descriptor() {
        Ok(snapshot) => Ok(ObjectQueryResponse::QueueDescriptor(snapshot)),
        Err(error) => {
            guard.record_queue_descriptor_query_diagnostic(
                QueueDescriptorQueryDiagnosticRecord::new(
                    object_kind,
                    object_id,
                    generation,
                    runtime_id,
                    error,
                ),
            );
            Err(map_queue_descriptor_query_error(
                QueueDescriptorQueryError::Runtime(error),
            ))
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
pub struct ObjectMethodExecutionToken {
    target: ObjectMethodUseCaseTarget,
}

impl ObjectMethodExecutionToken {
    fn new(target: ObjectMethodUseCaseTarget) -> Self {
        Self { target }
    }

    pub(crate) fn consume_for_object(
        self,
        runtime: &TunerServiceRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
    ) -> Result<RuntimeObjectPublicEntry, HalError> {
        if self.target != ObjectMethodUseCaseTarget::new(object_id, generation, object_kind) {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "object method execution token target mismatch",
            ));
        }
        let entry = runtime
            .object_table()
            .entry_for_kind(object_id, generation, object_kind)
            .map_err(crate::error_mapping::object_table_error_to_hal)?;
        RuntimeObjectPublicEntry::from_checked_entry(entry)
            .map_err(|error| error.into_hal_for_object_method())
    }

    pub(crate) fn consume_for_frontend(
        self,
        runtime: &TunerServiceRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<FrontendRuntimeId, HalError> {
        let entry =
            self.consume_for_object(runtime, object_id, generation, AidlObjectKind::Frontend)?;
        Ok(runtime
            .query()
            .frontend_entry_for_public_id(FrontendRuntimeId(entry.public_id()))?
            .id)
    }
}

#[derive(Debug)]
pub enum ObjectMethodUseCaseBuildError<E> {
    Runtime(HalError),
    Builder(E),
}

fn plan_and_dispatch_method(
    runtime: &mut TunerServiceRuntime,
    target: ObjectMethodUseCaseTarget,
    method: AidlMethodCall,
) -> Result<AidlApi, HalError> {
    let plan = AidlMethodAdapter::plan(method)?;
    if plan.command_plan.object() != target.object_kind() {
        return Err(HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "AIDL method/object kind mismatch",
        ));
    }
    let api = plan.command_plan.api();
    plan_object_method_dispatch(runtime, plan.command_plan, plan.executable_request)?;
    Ok(api)
}

/// object methodのvalidation、planning、dispatch、一回限り実行権限発行を所有する正規call-local owner。
///
/// この型は意図的にstatelessとし、永続stateはobject tableと対応domain ownerだけが保持する。
pub struct ObjectMethodUseCase;

impl ObjectMethodUseCase {
    pub fn execute_query_after_live(
        runtime: &SharedObjectMethodRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        request: ObjectQueryRequest,
    ) -> Result<ObjectQueryResponse, HalError> {
        let target = ObjectMethodUseCaseTarget::new(object_id, generation, object_kind);
        let execution = {
            let mut runtime = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "service runtimeのロックが汚染されています",
            )?;
            aidl_object_live(
                &runtime,
                target.object_id(),
                target.generation(),
                target.object_kind(),
            )?;
            let method = request.method();
            plan_and_dispatch_method(&mut runtime, target, method)?;
            let query = runtime.query();
            prepare_object_query_request(&query, target, request)?
        };
        finish_object_query_execution(runtime, execution)
    }

    pub fn execute_query_after_live_with_aidl_input_conversion<E, Build>(
        runtime: &SharedObjectMethodRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        method: AidlMethodCall,
        build: Build,
    ) -> Result<ObjectQueryResponse, ObjectMethodUseCaseBuildError<E>>
    where
        Build: FnOnce() -> Result<ObjectQueryRequest, E>,
    {
        let target = ObjectMethodUseCaseTarget::new(object_id, generation, object_kind);
        let execution = {
            let mut runtime = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "service runtimeのロックが汚染されています",
            )
            .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            aidl_object_live(
                &runtime,
                target.object_id(),
                target.generation(),
                target.object_kind(),
            )
            .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            plan_and_dispatch_method(&mut runtime, target, method)
                .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            let request = build().map_err(ObjectMethodUseCaseBuildError::Builder)?;
            let query = runtime.query();
            prepare_object_query_request(&query, target, request)
                .map_err(ObjectMethodUseCaseBuildError::Runtime)?
        };
        finish_object_query_execution(runtime, execution)
            .map_err(ObjectMethodUseCaseBuildError::Runtime)
    }

    pub fn execute_after_live<T, E, B, Build, Execute>(
        runtime: &SharedObjectMethodRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        build: Build,
        execute: Execute,
    ) -> Result<T, ObjectMethodUseCaseBuildError<E>>
    where
        Build: FnOnce() -> Result<(AidlMethodCall, B), E>,
        Execute:
            FnOnce(&mut TunerServiceRuntime, ObjectMethodExecutionToken, B) -> Result<T, HalError>,
    {
        let target = ObjectMethodUseCaseTarget::new(object_id, generation, object_kind);
        let mut runtime = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "service runtimeのロックが汚染されています",
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
        aidl_object_live(
            &runtime,
            target.object_id(),
            target.generation(),
            target.object_kind(),
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
        let (method, request) = build().map_err(ObjectMethodUseCaseBuildError::Builder)?;
        plan_and_dispatch_method(&mut runtime, target, method)
            .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
        execute(
            &mut runtime,
            ObjectMethodExecutionToken::new(target),
            request,
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)
    }

    pub fn execute_shared_after_live<T, E, B, Build, Execute>(
        runtime: &SharedObjectMethodRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        build: Build,
        execute: Execute,
    ) -> Result<T, ObjectMethodUseCaseBuildError<E>>
    where
        Build: FnOnce() -> Result<(AidlMethodCall, B), E>,
        Execute:
            FnOnce(SharedObjectMethodRuntime, ObjectMethodExecutionToken, B) -> Result<T, HalError>,
    {
        let target = ObjectMethodUseCaseTarget::new(object_id, generation, object_kind);
        let request = {
            let mut runtime_guard = TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "service runtimeのロックが汚染されています",
            )
            .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            aidl_object_live(
                &runtime_guard,
                target.object_id(),
                target.generation(),
                target.object_kind(),
            )
            .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            let (method, request) = build().map_err(ObjectMethodUseCaseBuildError::Builder)?;
            plan_and_dispatch_method(&mut runtime_guard, target, method)
                .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
            request
        };
        execute(
            Arc::clone(runtime),
            ObjectMethodExecutionToken::new(target),
            request,
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)
    }

    pub fn preflight_after_live<E, F>(
        runtime: &SharedObjectMethodRuntime,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        object_kind: AidlObjectKind,
        build: F,
    ) -> Result<AidlApi, ObjectMethodUseCaseBuildError<E>>
    where
        F: FnOnce() -> Result<AidlMethodCall, E>,
    {
        let target = ObjectMethodUseCaseTarget::new(object_id, generation, object_kind);
        let mut runtime = TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "service runtimeのロックが汚染されています",
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
        aidl_object_live(
            &runtime,
            target.object_id(),
            target.generation(),
            target.object_kind(),
        )
        .map_err(ObjectMethodUseCaseBuildError::Runtime)?;
        let method = build().map_err(ObjectMethodUseCaseBuildError::Builder)?;
        plan_and_dispatch_method(&mut runtime, target, method)
            .map_err(ObjectMethodUseCaseBuildError::Runtime)
    }
}

#[cfg(test)]
mod execution_token_tests {
    use super::*;

    fn invoke_dvr_link(
        shared: &SharedObjectMethodRuntime,
        (dvr, generation): (AidlObjectId, AidlObjectGeneration),
        (filter, source_generation): (AidlObjectId, AidlObjectGeneration),
        attach: bool,
    ) -> Result<(), ObjectMethodUseCaseBuildError<HalError>> {
        use maleicacid_tuner_hal2_domain_request::DvrFilterLinkRequest;
        let request = DvrFilterLinkRequest {
            filter_id: filter.0,
            filter_generation: source_generation.0,
        };
        let mut invoked = false;
        let result = ObjectMethodUseCase::execute_after_live(
            shared,
            dvr,
            generation,
            AidlObjectKind::Dvr,
            || {
                Ok((
                    if attach {
                        AidlMethodCall::DvrAttachFilter(request)
                    } else {
                        AidlMethodCall::DvrDetachFilter(request)
                    },
                    (),
                ))
            },
            |runtime, token, ()| {
                invoked = true;
                if attach {
                    runtime.attach_dvr_filter_for_object(
                        dvr,
                        generation,
                        filter,
                        source_generation,
                        token,
                    )
                } else {
                    runtime.detach_dvr_filter_for_object(
                        dvr,
                        generation,
                        filter,
                        source_generation,
                        token,
                    )
                }
            },
        );
        assert!(invoked);
        result
    }

    fn invoke_descrambler_pid(
        shared: &SharedObjectMethodRuntime,
        (descrambler, generation): (AidlObjectId, AidlObjectGeneration),
        source_filter: Option<(AidlObjectId, AidlObjectGeneration)>,
        pid: u16,
        add: bool,
    ) -> Result<(), ObjectMethodUseCaseBuildError<HalError>> {
        let mut invoked = false;
        let result = ObjectMethodUseCase::execute_after_live(
            shared,
            descrambler,
            generation,
            AidlObjectKind::Descrambler,
            || {
                Ok((
                    if add {
                        AidlMethodCall::DescramblerAddPid(pid)
                    } else {
                        AidlMethodCall::DescramblerRemovePid(pid)
                    },
                    (),
                ))
            },
            |runtime, token, ()| {
                invoked = true;
                match (add, source_filter) {
                    (true, Some((filter, source_generation))) => runtime
                        .add_descrambler_pid_for_object(
                            descrambler,
                            generation,
                            pid,
                            filter,
                            source_generation,
                            token,
                        ),
                    (false, Some((filter, source_generation))) => runtime
                        .remove_descrambler_pid_for_object(
                            descrambler,
                            generation,
                            pid,
                            filter,
                            source_generation,
                            token,
                        ),
                    (true, None) => runtime.add_descrambler_pid_demux_input_for_object(
                        descrambler,
                        generation,
                        pid,
                        token,
                    ),
                    (false, None) => runtime.remove_descrambler_pid_demux_input_for_object(
                        descrambler,
                        generation,
                        pid,
                        token,
                    ),
                }
            },
        );
        assert!(invoked);
        result
    }

    #[test]
    fn token_consumption_projects_live_entry_and_preserves_typed_validation_errors() {
        use crate::RuntimeOwnerRelation;

        let demux = AidlObjectId(10);
        let generation = AidlObjectGeneration(1);
        let filter = AidlObjectId(11);
        let owner = RuntimeOwnerRelation::Demux { demux, generation };
        for (public_id, stale, wrong_target) in [
            (42, false, false),
            (i64::from(i32::MAX) + 1, false, false),
            (42, true, false),
            (42, false, true),
        ] {
            let mut runtime = TunerServiceRuntime::new();
            runtime
                .register_aidl_object_for_runtime(
                    AidlObjectKind::Demux,
                    demux,
                    generation,
                    7,
                    RuntimeOwnerRelation::Root,
                )
                .unwrap();
            runtime
                .register_aidl_object_for_runtime(
                    AidlObjectKind::Filter,
                    filter,
                    generation,
                    public_id,
                    owner,
                )
                .unwrap();
            let shared = Arc::new(Mutex::new(runtime));
            let result = ObjectMethodUseCase::execute_shared_after_live(
                &shared,
                filter,
                generation,
                AidlObjectKind::Filter,
                || Ok::<_, HalError>((AidlMethodCall::FilterStart, ())),
                |shared, token, ()| {
                    let mut runtime = shared.lock().unwrap();
                    if stale {
                        runtime
                            .unregister_aidl_object_after_registration_failure(filter, generation)
                            .unwrap();
                    }
                    token.consume_for_object(
                        &runtime,
                        if wrong_target { demux } else { filter },
                        generation,
                        AidlObjectKind::Filter,
                    )
                },
            );
            if stale || wrong_target {
                assert!(matches!(
                    result,
                    Err(ObjectMethodUseCaseBuildError::Runtime(
                        HalError::InvalidState {
                            kind: HalInvalidStateKind::InvalidLifecycle,
                            ..
                        }
                    ))
                ));
            } else if public_id > i64::from(i32::MAX) {
                assert!(matches!(
                    result,
                    Err(ObjectMethodUseCaseBuildError::Runtime(HalError::Internal {
                        kind: HalInternalKind::InvariantViolation,
                        ..
                    }))
                ));
            } else {
                let entry = result.unwrap();
                assert_eq!(entry.public_id(), 42);
                assert_eq!(entry.owner(), owner);
            }
        }
    }
    #[test]
    fn source_object_validation_is_shared_by_dvr_and_descrambler_method_pairs() {
        use crate::RuntimeOwnerRelation;
        let generation = AidlObjectGeneration(1);
        let stale = AidlObjectGeneration(2);
        let demux = AidlObjectId(10);
        let other_demux = AidlObjectId(20);
        let dvr = AidlObjectId(11);
        let descrambler = AidlObjectId(12);
        let filter = AidlObjectId(21);
        let mut runtime = TunerServiceRuntime::new();
        for (kind, id, public_id, owner) in [
            (AidlObjectKind::Demux, demux, 1, RuntimeOwnerRelation::Root),
            (
                AidlObjectKind::Demux,
                other_demux,
                2,
                RuntimeOwnerRelation::Root,
            ),
            (
                AidlObjectKind::Dvr,
                dvr,
                3,
                RuntimeOwnerRelation::Demux { demux, generation },
            ),
            (
                AidlObjectKind::Descrambler,
                descrambler,
                4,
                RuntimeOwnerRelation::Root,
            ),
            (
                AidlObjectKind::Filter,
                filter,
                5,
                RuntimeOwnerRelation::Demux {
                    demux: other_demux,
                    generation,
                },
            ),
        ] {
            runtime
                .register_aidl_object_for_runtime(kind, id, generation, public_id, owner)
                .unwrap();
        }
        let shared = Arc::new(Mutex::new(runtime));
        for attach in [true, false] {
            for source_generation in [generation, stale] {
                let result = invoke_dvr_link(
                    &shared,
                    (dvr, generation),
                    (filter, source_generation),
                    attach,
                );
                if source_generation == stale {
                    assert!(matches!(
                        result,
                        Err(ObjectMethodUseCaseBuildError::Runtime(
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ))
                    ));
                } else {
                    assert!(matches!(
                        result,
                        Err(ObjectMethodUseCaseBuildError::Runtime(
                            HalError::InvalidArgument {
                                kind: HalInvalidArgumentKind::NumericRange,
                                ..
                            }
                        ))
                    ));
                }
            }
        }
        for add in [true, false] {
            let result = invoke_descrambler_pid(
                &shared,
                (descrambler, generation),
                Some((filter, stale)),
                200,
                add,
            );
            assert!(matches!(
                result,
                Err(ObjectMethodUseCaseBuildError::Runtime(
                    HalError::InvalidState {
                        kind: HalInvalidStateKind::InvalidLifecycle,
                        ..
                    }
                ))
            ));
        }
    }
    #[test]
    fn dvr_public_attach_and_detach_mutate_the_selected_record_filter_relation() {
        use maleicacid_tuner_hal2_demux::FilterOpenType;
        use maleicacid_tuner_hal2_domain_request::{
            DvrConfigureKind, DvrConfigureRequest, DvrDataFormat, DvrOpenKind,
        };
        let shared = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (demux, demux_id) = shared
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .unwrap();
        let dvr = crate::tests::open_committed_test_dvr(&shared, &demux, DvrOpenKind::Record);
        // 対象と異なる公開IDを持つFilterを生成するため、最初のFilterを保持する。
        crate::tests::open_committed_test_filter(&shared, &demux, FilterOpenType::TsRaw, false);
        let filter = crate::tests::open_committed_test_filter(
            &shared,
            &demux,
            FilterOpenType::TsRecord,
            false,
        );
        let dvr_id = i32::try_from(dvr.public_runtime_id().0).unwrap();
        let filter_id = i32::try_from(filter.public_runtime_id().0).unwrap();
        assert_ne!(dvr_id, filter_id);
        shared
            .lock()
            .unwrap()
            .transact_configure_dvr_runtime_request(
                dvr_id,
                DvrConfigureRequest {
                    kind: DvrConfigureKind::Record,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: 0,
                    data_format: DvrDataFormat::Ts,
                    packet_size: 188,
                },
            )
            .unwrap();
        let relation = || {
            shared
                .lock()
                .unwrap()
                .registry()
                .demux_runtime(crate::registry::DemuxRuntimeId(demux_id))
                .unwrap()
                .dvr_snapshot(dvr_id)
                .unwrap()
                .attached_record_filters
        };
        assert!(relation().is_empty());
        for attach in [true, false] {
            invoke_dvr_link(
                &shared,
                (dvr.object_id(), dvr.generation()),
                (filter.object_id(), filter.generation()),
                attach,
            )
            .unwrap();
            assert_eq!(
                relation(),
                if attach {
                    [filter_id].into_iter().collect()
                } else {
                    Default::default()
                }
            );
        }
    }

    #[test]
    fn descrambler_public_add_and_remove_mutate_the_selected_source_pid_claim() {
        use maleicacid_tuner_hal2_demux::{
            FilterConfig, FilterConfigKind, FilterOpenType, PesSettings,
        };
        use maleicacid_tuner_hal2_descrambler::DescramblerPidClaim;
        let shared = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (demux, demux_id) = shared
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .unwrap();
        let (descrambler, descrambler_id) = shared
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Descrambler)
            .unwrap();
        // 対象と異なる公開IDを持つFilterを生成するため、最初のFilterを保持する。
        crate::tests::open_committed_test_filter(&shared, &demux, FilterOpenType::TsRaw, false);
        let filter =
            crate::tests::open_committed_test_filter(&shared, &demux, FilterOpenType::TsPes, false);
        let filter_id = i32::try_from(filter.public_runtime_id().0).unwrap();
        assert_ne!(descrambler_id, filter_id);
        {
            let mut runtime = shared.lock().unwrap();
            runtime
                .transact_configure_filter_runtime_request(
                    filter_id,
                    FilterConfig {
                        open_type: FilterOpenType::TsPes,
                        tpid: 200,
                        kind: FilterConfigKind::TsPes(PesSettings {
                            stream_id: 0xffff,
                            raw: false,
                        }),
                    },
                )
                .unwrap();
            runtime
                .descrambler_mutation_context()
                .set_descrambler_demux_source(descrambler_id, demux_id)
                .unwrap();
        }
        let (demux_generation, expected_claim) = {
            let runtime = shared.lock().unwrap();
            let demux_runtime = runtime
                .registry()
                .demux_runtime(crate::registry::DemuxRuntimeId(demux_id))
                .unwrap();
            (
                demux_runtime.generation(),
                DescramblerPidClaim::from_source_filter(
                    200,
                    filter_id,
                    demux_runtime.filter_snapshot(filter_id).unwrap().generation,
                )
                .unwrap(),
            )
        };
        let resolved_claims = || {
            let runtime = shared.lock().unwrap();
            let descrambler_runtime = runtime
                .registry()
                .descrambler_runtime(crate::registry::DescramblerRuntimeId(descrambler_id))
                .unwrap();
            (
                descrambler_runtime.has_pid_claim(expected_claim.pid()),
                descrambler_runtime
                    .resolved_claim_set_for_demux(demux_id, demux_generation, |_| None)
                    .map(|claim_set| claim_set.into_parts().0),
            )
        };
        assert_eq!(resolved_claims(), (false, None));
        for add in [true, false] {
            invoke_descrambler_pid(
                &shared,
                (descrambler.object_id(), descrambler.generation()),
                Some((filter.object_id(), filter.generation())),
                200,
                add,
            )
            .unwrap();
            let (has_claim, claims) = resolved_claims();
            assert_eq!(has_claim, add);
            assert_eq!(
                claims.as_deref(),
                add.then_some(std::slice::from_ref(&expected_claim)),
            );
        }
    }
    #[test]
    fn descrambler_public_demux_input_add_and_remove_preserve_other_pid_claims() {
        use maleicacid_tuner_hal2_descrambler::DescramblerPidClaim;
        let shared = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (demux_id, descrambler, descrambler_id, demux_generation) = {
            let mut runtime = shared.lock().unwrap();
            let (_, demux_id) = runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .unwrap();
            let (descrambler, descrambler_id) = runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Descrambler)
                .unwrap();
            runtime
                .descrambler_mutation_context()
                .set_descrambler_demux_source(descrambler_id, demux_id)
                .unwrap();
            let generation = runtime
                .registry()
                .demux_runtime(crate::registry::DemuxRuntimeId(demux_id))
                .unwrap()
                .generation();
            (demux_id, descrambler, descrambler_id, generation)
        };
        let invoke = |pid, add| {
            invoke_descrambler_pid(
                &shared,
                (descrambler.object_id(), descrambler.generation()),
                None,
                pid,
                add,
            )
            .unwrap();
        };
        let assert_claims = |pids: &[u16]| {
            let runtime = shared.lock().unwrap();
            let descrambler_runtime = runtime
                .registry()
                .descrambler_runtime(crate::registry::DescramblerRuntimeId(descrambler_id))
                .unwrap();
            assert!(descrambler_runtime.is_bound_to_demux(demux_id, demux_generation));
            let mut actual = descrambler_runtime
                .resolved_claim_set_for_demux(demux_id, demux_generation, |_| None)
                .map(|set| set.into_parts().0)
                .unwrap_or_default();
            let mut expected: Vec<_> = pids
                .iter()
                .map(|pid| DescramblerPidClaim::from_demux_input(*pid).unwrap())
                .collect();
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected);
        };
        assert_claims(&[]);
        invoke(200, true);
        assert_claims(&[200]);
        for pid in [0, 0x1ffe] {
            invoke(pid, true);
            assert_claims(&[200, pid]);
            invoke(pid, true);
            assert_claims(&[200, pid]);
            invoke(pid, false);
            assert_claims(&[200]);
            invoke(pid, false);
            assert_claims(&[200]);
        }
        invoke(200, false);
        assert_claims(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_demux::{
        FilterConfig, FilterConfigKind, FilterOpenType, OpenFilterRequest,
    };
    use maleicacid_tuner_hal2_domain_request::RuntimeExecutableRequest;

    fn snapshot(
        lnb_profile: Option<LnbRegistryProfile>,
        runtime_state: FrontendRuntimeState,
        signal_state: FrontendSignalState,
    ) -> ObjectFrontendStatusSnapshot {
        ObjectFrontendStatusSnapshot {
            backend: FrontendBackendKind::LinuxDvb,
            system: FrontendSystem::IsdbT,
            lnb_profile,
            runtime_state,
            signal_state,
            lnb_voltage: lnb_profile.map(|_| maleicacid_tuner_hal2_lnb::LnbVoltage::None),
        }
    }

    #[test]
    fn frontend_status_value_uses_dto_snapshot_without_registry_entry() {
        let locked = snapshot(
            None,
            FrontendRuntimeState::Idle,
            FrontendSignalState::Locked,
        );
        let unlocked = snapshot(
            None,
            FrontendRuntimeState::Idle,
            FrontendSignalState::NoSignal,
        );

        assert_eq!(
            object_frontend_status_value(locked, ObjectFrontendStatusType::DemodLock, None),
            Ok(ObjectFrontendStatusValue::DemodLocked(true))
        );
        assert_eq!(
            object_frontend_status_value(unlocked, ObjectFrontendStatusType::DemodLock, None),
            Ok(ObjectFrontendStatusValue::DemodLocked(false))
        );
    }

    #[test]
    fn frontend_status_rejects_unsupported_without_shortening_response() {
        let error = object_frontend_status_value(
            snapshot(
                None,
                FrontendRuntimeState::Idle,
                FrontendSignalState::Locked,
            ),
            ObjectFrontendStatusType::Unsupported,
            None,
        )
        .expect_err("unsupported frontend status must not be silently dropped");
        assert!(matches!(error, HalError::Unsupported(_)));
    }

    #[test]
    fn stream_id_readiness_is_stable_only_after_px4_satellite_tmcc_commit() {
        let px4_satellite = ObjectFrontendStatusSnapshot {
            backend: FrontendBackendKind::Px4CharDevice,
            system: FrontendSystem::IsdbS,
            lnb_profile: Some(LnbRegistryProfile::Px4Device15VOnly),
            runtime_state: FrontendRuntimeState::Tuning { generation: 7 },
            signal_state: FrontendSignalState::Locked,
            lnb_voltage: Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V),
        };
        assert_eq!(
            object_frontend_readiness_value(
                px4_satellite,
                ObjectFrontendStatusType::StreamIdList,
                None,
                true,
            ),
            ObjectFrontendStatusReadinessValue::Unstable
        );
        assert!(matches!(
            object_frontend_status_value(
                px4_satellite,
                ObjectFrontendStatusType::StreamIdList,
                None,
            ),
            Err(HalError::Unsupported(_))
        ));
        assert_eq!(
            object_frontend_readiness_value(
                px4_satellite,
                ObjectFrontendStatusType::StreamIdList,
                Some(&[0x4010, 0x4011]),
                false,
            ),
            ObjectFrontendStatusReadinessValue::Stable
        );
        assert_eq!(
            object_frontend_status_value(
                px4_satellite,
                ObjectFrontendStatusType::StreamIdList,
                Some(&[0x4010, 0x4011]),
            ),
            Ok(ObjectFrontendStatusValue::StreamIdList(vec![
                0x4010, 0x4011
            ]))
        );
    }

    #[test]
    fn public_unadvertised_stream_id_query_omits_status_and_preserves_readiness_order() {
        use ObjectFrontendStatusReadinessValue::{Unstable, Unsupported};
        use ObjectFrontendStatusType::{DemodLock, StreamIdList};
        for (id, backend, system, path, lnb_profile) in [
            (
                1_020_002,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/pxmlt5video1",
                None,
            ),
            (
                2_000_002,
                FrontendBackendKind::LinuxDvb,
                FrontendSystem::IsdbT,
                "/dev/dvb/adapter0/frontend0",
                None,
            ),
            (
                2_000_001,
                FrontendBackendKind::LinuxDvb,
                FrontendSystem::IsdbS,
                "/dev/dvb/adapter0/frontend1",
                Some(LnbRegistryProfile::NoPower),
            ),
        ] {
            let mut service = TunerServiceRuntime::new();
            service.boot_from_probe_results([crate::tests::available(
                id,
                backend,
                system,
                path,
                lnb_profile,
            )]);
            let (object, _) = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(id))
                .unwrap();
            let runtime = Arc::new(Mutex::new(service));
            let query = |request| {
                ObjectMethodUseCase::execute_query_after_live(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Frontend,
                    request,
                )
                .unwrap()
            };
            let status_types = vec![StreamIdList, DemodLock, StreamIdList];
            assert!(matches!(
                query(ObjectQueryRequest::FrontendGetStatus { status_types: status_types.clone() }),
                ObjectQueryResponse::FrontendStatus(values)
                    if values == vec![ObjectFrontendStatusValue::DemodLocked(false)]
            ));
            assert!(
                matches!(
                    query(ObjectQueryRequest::FrontendGetFrontendStatusReadiness { status_types }),
                    ObjectQueryResponse::FrontendStatusReadiness(values)
                        if values == vec![Unsupported, Unstable, Unsupported]
                ),
                "backend={backend:?}, system={system:?}"
            );
        }
    }

    #[test]
    fn public_stream_id_query_borrows_current_list_and_preserves_response_order() {
        use crate::frontend_ops::{
            FrontendOperationEvent, FrontendOperationEventAcceptance, FrontendTuneScanTxn,
        };
        use maleicacid_tuner_hal2_common::{
            FrontendIsdbtPartialReceptionRequirement, FrontendRuntimeId, FrontendTuneRequest,
        };
        use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
        use ObjectFrontendStatusReadinessValue::{Stable, Unavailable, Unstable};
        use ObjectFrontendStatusType::{DemodLock, StreamIdList};
        for scan in [false, true] {
            let id = FrontendRuntimeId(1_020_001);
            let mut service = TunerServiceRuntime::new();
            service.boot_from_probe_results([crate::tests::available(
                id.0,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbS,
                "/dev/pxmlt5video0",
                Some(LnbRegistryProfile::NoPower),
            )]);
            let (object, _) = service
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(id.0))
                .unwrap();
            let request = FrontendTuneRequest {
                system: FrontendSystem::IsdbS,
                frequency: 1_049_480_000,
                end_frequency: None,
                stream_id: None,
                stream_id_kind: None,
                bandwidth_hz: None,
                symbol_rate: Some(28_860_000),
                isdbt_layer_settings: Vec::new(),
                partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            };
            let start = |service: &mut TunerServiceRuntime| {
                if scan {
                    crate::tests::commit_single_candidate_auto_scan_for_test(
                        service, id.0, &request,
                    )
                } else {
                    crate::tests::commit_tune_for_test(service, id.0, request.clone())
                }
            };
            let runtime = Arc::new(Mutex::new(service));
            let accept_stream_ids = |operation_generation, stream_ids| {
                FrontendTuneScanTxn::accept_operation_event(
                    &runtime,
                    id,
                    operation_generation,
                    FrontendOperationEvent::StreamIdList { stream_ids },
                )
                .unwrap()
            };
            let query = |request| {
                ObjectMethodUseCase::execute_query_after_live(
                    &runtime,
                    object.object_id(),
                    object.generation(),
                    AidlObjectKind::Frontend,
                    request,
                )
            };
            let status =
                |status_types| query(ObjectQueryRequest::FrontendGetStatus { status_types });
            let readiness = || {
                query(ObjectQueryRequest::FrontendGetFrontendStatusReadiness {
                    status_types: vec![StreamIdList],
                })
            };
            let assert_unavailable = || {
                assert!(
                    matches!(readiness().unwrap(),
                        ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![Unavailable]
                    ),
                    "scan={scan}: 操作外の一覧は未確定状態ではない"
                );
                assert!(matches!(
                    status(vec![StreamIdList, DemodLock, StreamIdList]),
                    Err(HalError::Unsupported(_))
                ));
            };
            assert_unavailable();
            let old_generation = start(&mut runtime.lock().unwrap());
            runtime
                .lock()
                .unwrap()
                .frontend_txn()
                .record_frontend_signal_state(id, old_generation, FrontendSignalState::Locked)
                .unwrap();
            assert_eq!(
                accept_stream_ids(old_generation, vec![0x4444]),
                FrontendOperationEventAcceptance::Accepted
            );
            assert!(matches!(
                status(vec![StreamIdList]).unwrap(),
                ObjectQueryResponse::FrontendStatus(v)
                    if v == vec![ObjectFrontendStatusValue::StreamIdList(vec![0x4444])]
            ));
            assert!(matches!(
                readiness().unwrap(),
                ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![Stable]
            ));
            let generation = start(&mut runtime.lock().unwrap());
            assert!(generation > old_generation);

            for (signal, ids, expected_readiness) in [
                (FrontendSignalState::NoSignal, None, Unstable),
                (FrontendSignalState::SignalDetected, None, Unstable),
                (FrontendSignalState::Locked, None, Unstable),
                (FrontendSignalState::NoSignal, None, Unavailable),
                (FrontendSignalState::Locked, None, Unstable),
                (
                    FrontendSignalState::Locked,
                    Some(vec![0x4010, 0x4011]),
                    Stable,
                ),
                (FrontendSignalState::NoSignal, None, Unavailable),
                (FrontendSignalState::SignalDetected, None, Unavailable),
                (FrontendSignalState::Locked, None, Unstable),
                (
                    FrontendSignalState::Locked,
                    Some(vec![0x4020, 0x4021]),
                    Stable,
                ),
                (FrontendSignalState::SignalDetected, None, Unavailable),
                (FrontendSignalState::Locked, None, Unstable),
                (FrontendSignalState::Locked, Some(vec![0x4030]), Stable),
            ] {
                runtime
                    .lock()
                    .unwrap()
                    .frontend_txn()
                    .record_frontend_signal_state(id, generation, signal)
                    .unwrap();
                if let Some(ids) = &ids {
                    assert_eq!(
                        accept_stream_ids(generation, ids.clone()),
                        FrontendOperationEventAcceptance::Accepted
                    );
                }
                {
                    let guard = runtime.lock().unwrap();
                    let read = guard.query();
                    let (_, borrowed, pending) = read
                        .frontend_status_query_for_aidl_object(
                            object.object_id(),
                            object.generation(),
                        )
                        .unwrap();
                    assert_eq!(borrowed, ids.as_deref());
                    assert_eq!(pending, expected_readiness == Unstable);
                    if let Some(borrowed) = borrowed {
                        assert!(std::ptr::eq(
                            borrowed,
                            read.frontend_runtime(id).unwrap().stream_id_list().unwrap()
                        ));
                    }
                }
                // 新世代がロック済みでも、旧世代の通知を受付けてはならない。
                // 未確定の一覧と確定済み一覧の両方で、通知直後の公開値を調べる。
                let stale_acceptance = (signal == FrontendSignalState::Locked)
                    .then(|| accept_stream_ids(old_generation, vec![0x4444]));
                assert!(
                    matches!(status(Vec::new()).unwrap(), ObjectQueryResponse::FrontendStatus(v) if v.is_empty())
                );
                assert!(
                    matches!(status(vec![DemodLock]).unwrap(), ObjectQueryResponse::FrontendStatus(v) if v == vec![ObjectFrontendStatusValue::DemodLocked(signal == FrontendSignalState::Locked)])
                );
                let status_readiness = readiness().unwrap();
                let response = status(vec![StreamIdList, DemodLock, StreamIdList]);
                if let Some(ids) = ids {
                    assert!(
                        matches!(response.unwrap(), ObjectQueryResponse::FrontendStatus(v) if v == vec![ObjectFrontendStatusValue::StreamIdList(ids.clone()), ObjectFrontendStatusValue::DemodLocked(true), ObjectFrontendStatusValue::StreamIdList(ids)])
                    );
                } else {
                    assert!(
                        matches!(response, Err(HalError::Unsupported(_))),
                        "scan={scan}: 未確定の一覧を返した: {response:?}"
                    );
                }
                assert!(matches!(
                    status_readiness,
                    ObjectQueryResponse::FrontendStatusReadiness(v) if v == vec![expected_readiness]
                ));
                if let Some(acceptance) = stale_acceptance {
                    assert_eq!(acceptance, FrontendOperationEventAcceptance::DiscardedStale);
                }
            }
            // 実際の公開停止入口から確定一覧を失効させ、取得済みの場合も操作外となることを確認する。
            ObjectMethodUseCase::execute_shared_after_live(
                &runtime,
                object.object_id(),
                object.generation(),
                AidlObjectKind::Frontend,
                || {
                    Ok::<_, HalError>((
                        if scan {
                            AidlMethodCall::FrontendStopScan
                        } else {
                            AidlMethodCall::FrontendStopTune
                        },
                        (),
                    ))
                },
                |shared, token, ()| {
                    if scan {
                        FrontendTuneScanTxn::stop_scan(
                            shared,
                            object.object_id(),
                            object.generation(),
                            FrontendWorkerCancelReason::StopRequested,
                            token,
                        )
                    } else {
                        FrontendTuneScanTxn::stop_tune(
                            shared,
                            object.object_id(),
                            object.generation(),
                            FrontendWorkerCancelReason::StopRequested,
                            token,
                        )
                    }
                },
            )
            .unwrap();
            assert_unavailable();
        }
    }

    #[test]
    fn av_sync_time_returns_invalid_timestamp_before_first_pcr() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .expect("demux root open succeeds")
        };
        let pcr_open = ObjectMethodUseCase::execute_after_live(
            &runtime,
            demux_entry.object_id(),
            demux_entry.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> {
                let request = OpenFilterRequest {
                    open_type: FilterOpenType::TsPcr,
                    buffer_size: 4096,
                    callback_present: false,
                };
                Ok((
                    AidlMethodCall::DemuxOpenFilter(RuntimeExecutableRequest::OpenFilter(
                        request.clone(),
                    )),
                    request,
                ))
            },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_filter_child_runtime_for_demux_object(
                        demux_entry.object_id(),
                        demux_entry.generation(),
                        &request,
                        dispatch,
                    )
            },
        )
        .expect("PCR filter child open succeeds");
        {
            let mut guard = runtime.lock().unwrap();
            guard
                .transact_configure_filter_runtime_request(
                    pcr_open.filter_id,
                    FilterConfig {
                        open_type: FilterOpenType::TsPcr,
                        tpid: 0x0100,
                        kind: FilterConfigKind::TsRaw,
                    },
                )
                .expect("PCR filter configure succeeds");
            guard
                .transact_start_filter_runtime(pcr_open.filter_id)
                .unwrap();
        }
        let response = ObjectMethodUseCase::execute_query_after_live(
            &runtime,
            demux_entry.object_id(),
            demux_entry.generation(),
            AidlObjectKind::Demux,
            ObjectQueryRequest::DemuxGetAvSyncTime {
                av_sync_hw_id: pcr_open.filter_id,
            },
        )
        .unwrap();
        assert!(matches!(response, ObjectQueryResponse::AvSyncTime(-1)));
    }

    #[test]
    fn frontend_readiness_reports_unsupported_lnb_voltage_from_dto_snapshot() {
        let value = object_frontend_readiness_value(
            snapshot(
                None,
                FrontendRuntimeState::Idle,
                FrontendSignalState::Locked,
            ),
            ObjectFrontendStatusType::LnbVoltage,
            None,
            true,
        );
        assert_eq!(value, ObjectFrontendStatusReadinessValue::Unsupported);
    }

    #[test]
    fn frontend_status_reports_committed_lnb_voltage() {
        let mut value = snapshot(
            Some(LnbRegistryProfile::Px4Device15VOnly),
            FrontendRuntimeState::Idle,
            FrontendSignalState::NoSignal,
        );
        value.lnb_voltage = Some(maleicacid_tuner_hal2_lnb::LnbVoltage::Voltage15V);
        assert_eq!(
            object_frontend_status_value(value, ObjectFrontendStatusType::LnbVoltage, None),
            Ok(ObjectFrontendStatusValue::LnbVoltage15V)
        );
    }

    #[test]
    fn dvb_rf_lock_uses_carrier_or_demod_lock_snapshot() {
        let carrier = snapshot(
            None,
            FrontendRuntimeState::Tuning { generation: 4 },
            FrontendSignalState::SignalDetected,
        );
        let no_signal = snapshot(
            None,
            FrontendRuntimeState::Tuning { generation: 4 },
            FrontendSignalState::NoSignal,
        );
        assert_eq!(
            object_frontend_status_value(carrier, ObjectFrontendStatusType::RfLock, None),
            Ok(ObjectFrontendStatusValue::RfLocked(true))
        );
        assert_eq!(
            object_frontend_status_value(no_signal, ObjectFrontendStatusType::RfLock, None),
            Ok(ObjectFrontendStatusValue::RfLocked(false))
        );
    }

    #[test]
    fn px4_demod_lock_status_is_exposed_from_current_readback_snapshot() {
        let px4 = ObjectFrontendStatusSnapshot {
            backend: FrontendBackendKind::Px4CharDevice,
            system: FrontendSystem::IsdbT,
            lnb_profile: None,
            runtime_state: FrontendRuntimeState::Tuning { generation: 7 },
            signal_state: FrontendSignalState::Locked,
            lnb_voltage: None,
        };
        assert_eq!(
            object_frontend_status_value(px4, ObjectFrontendStatusType::DemodLock, None),
            Ok(ObjectFrontendStatusValue::DemodLocked(true))
        );
        assert_eq!(
            object_frontend_readiness_value(px4, ObjectFrontendStatusType::DemodLock, None, true),
            ObjectFrontendStatusReadinessValue::Stable
        );
    }
}
