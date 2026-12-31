use std::sync::MutexGuard;

use android_hardware_common::aidl::android::hardware::common::NativeHandle::NativeHandle as CommonNativeHandle;
use android_hardware_common_fmq::aidl::android::hardware::common::fmq::GrantorDescriptor::GrantorDescriptor as CommonGrantorDescriptor;
use android_hardware_common_fmq::aidl::android::hardware::common::fmq::MQDescriptor::MQDescriptor as CommonMqDescriptor;
use android_hardware_common_fmq::aidl::android::hardware::common::fmq::SynchronizedReadWrite::SynchronizedReadWrite as CommonSynchronizedReadWrite;
use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
    AvStreamType::AvStreamType,
    DemuxCapabilities::DemuxCapabilities,
    DemuxFilterSettings::DemuxFilterSettings,
    DemuxFilterType::DemuxFilterType,
    DemuxInfo::DemuxInfo,
    DemuxPid::DemuxPid,
    DvrSettings::DvrSettings,
    DvrType::DvrType,
    FilterDelayHint::FilterDelayHint,
    FrontendCapabilities::FrontendCapabilities,
    FrontendInfo::FrontendInfo,
    FrontendIsdbsCapabilities::FrontendIsdbsCapabilities,
    FrontendIsdbsCoderate::FrontendIsdbsCoderate,
    FrontendIsdbsModulation::FrontendIsdbsModulation,
    FrontendIsdbtBandwidth::FrontendIsdbtBandwidth,
    FrontendIsdbtCapabilities::FrontendIsdbtCapabilities,
    FrontendIsdbtCoderate::FrontendIsdbtCoderate,
    FrontendIsdbtGuardInterval::FrontendIsdbtGuardInterval,
    FrontendIsdbtMode::FrontendIsdbtMode,
    FrontendIsdbtModulation::FrontendIsdbtModulation,
    FrontendIsdbtTimeInterleaveMode::FrontendIsdbtTimeInterleaveMode,
    FrontendScanType::FrontendScanType,
    FrontendSettings::FrontendSettings,
    FrontendStatus::FrontendStatus,
    FrontendStatusReadiness::FrontendStatusReadiness,
    FrontendStatusType::FrontendStatusType,
    FrontendType::FrontendType,
    IDemux::{BnDemux, IDemux},
    IDescrambler::{BnDescrambler, IDescrambler},
    IDvr::IDvr,
    IDvrCallback::IDvrCallback,
    IFilter::IFilter,
    IFilterCallback::IFilterCallback,
    IFrontend::{BnFrontend, IFrontend},
    IFrontendCallback::IFrontendCallback,
    ILnb::{BnLnb, ILnb},
    ILnbCallback::ILnbCallback,
    ITimeFilter::ITimeFilter,
    ITuner::ITuner,
    LnbPosition::LnbPosition,
    LnbTone::LnbTone,
    LnbVoltage::LnbVoltage,
};
use binder::{
    BinderFeatures, Interface, ParcelFileDescriptor, Result as BinderResult, Status, Strong,
};
use maleicacid_tuner_hal2_binder_adapter::{
    aidl_frontend_settings_to_request, aidl_scan_type_to_mode, build_dvr_configure_request,
    build_dvr_open_request, build_filter_av_stream_type_request, build_filter_delay_hint_request,
    build_filter_summary_for_open_type, build_lnb_satellite_position_request,
    build_lnb_tone_request, build_lnb_voltage_request, build_open_filter_request, AidlApi,
    AidlObjectGeneration, AidlObjectId, AidlObjectKind, DvrFilterLinkRequest,
    FilterSetDataSourceRequest,
};
use maleicacid_tuner_hal2_common::{
    fail_after_cleanup, FrontendBackendKind, FrontendSystem, HalError, HalInternalKind,
    HalInvalidArgumentKind,
};
use maleicacid_tuner_hal2_demux::QueueDescriptorSnapshot;
use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
use maleicacid_tuner_hal2_service_runtime::{
    apply_lnb_satellite_position_object_use_case, apply_lnb_tone_object_use_case,
    apply_lnb_voltage_object_use_case, lnb_profile_supports_voltage_status,
    send_lnb_diseqc_object_use_case, set_frontend_lnb_object_use_case, FrontendTuneScanTxn,
    ObjectFrontendStatusReadinessValue, ObjectFrontendStatusType, ObjectFrontendStatusValue,
    ObjectQueryRequest, ObjectQueryResponse, RootCommandRequest, RootDemuxCapabilitiesSnapshot,
    RootDemuxInfoSnapshot, RootFrontendInfoSnapshot, RootQueryRequest, RootQueryResponse,
    RuntimeObjectEntry, TunerServiceRuntime,
};

use crate::child_object_open::{
    open_dvr_child_for_owner_object_with_request_builder,
    open_filter_child_for_owner_object_with_request_builder,
};
use crate::demux_object::DemuxAidlObject;
use crate::descrambler_object::DescramblerAidlObject;
use crate::dvr_callback_delivery::{
    deliver_started_dvr_status, is_playback_dvr, start_dvr_status_notifier,
    stop_dvr_status_notifier,
};
use crate::dvr_object::DvrAidlObject;
use crate::error_bridge::{status_from_hal_error, status_unknown_error};
use crate::filter_callback_delivery::AidlFilterEventDispatcher;
use crate::filter_object::FilterAidlObject;
use crate::frontend_callback_delivery::{scan_notifier, tune_notifier};
use crate::frontend_object::FrontendAidlObject;
use crate::lnb_object::LnbAidlObject;
use crate::object_handle::AidlObjectHandle;
use crate::object_runtime::{
    close_object_after_close_preflight, execute_filter_av_handle_release_use_case,
    execute_object_query_use_case, execute_object_query_use_case_with_aidl_input_conversion,
    execute_object_runtime_use_case, execute_object_runtime_use_case_with_request_builder,
    execute_shared_object_runtime_use_case,
    execute_shared_object_runtime_use_case_with_request_builder,
    plan_unavailable_object_method_use_case,
};
use crate::service_context::{AidlServiceContext, SharedAidlServiceContext};

mod demux_methods;
mod descrambler_methods;
mod dvr_methods;
mod filter_methods;
mod frontend_methods;
mod lnb_methods;
mod support;

use self::support::public_api_call;

type TunerQueueDesc = CommonMqDescriptor<i8, CommonSynchronizedReadWrite>;
type TunerNativeHandle = CommonNativeHandle;

#[derive(Clone)]
pub struct TunerAidlService {
    context: SharedAidlServiceContext,
}

impl Interface for TunerAidlService {
    fn dump(
        &self,
        writer: &mut dyn std::io::Write,
        _args: &[&std::ffi::CStr],
    ) -> Result<(), binder::StatusCode> {
        // 取得入口から戻る時点でruntimeのロックは解放済み。出力先へのI/Oは保持中に行わない。
        let snapshot = self.context.diagnostic_snapshot();
        writeln!(writer, "{snapshot:#?}").map_err(|_| binder::StatusCode::FAILED_TRANSACTION)?;
        if snapshot.retrieval_failed() {
            Err(binder::StatusCode::FAILED_TRANSACTION)
        } else {
            Ok(())
        }
    }
}

fn tuner_hal2_demux_capabilities_from_snapshot(
    snapshot: RootDemuxCapabilitiesSnapshot,
) -> DemuxCapabilities {
    DemuxCapabilities {
        numDemux: snapshot.num_demux,
        numRecord: snapshot.num_record,
        numPlayback: snapshot.num_playback,
        numTsFilter: snapshot.num_ts_filter,
        numSectionFilter: snapshot.num_section_filter,
        numAudioFilter: snapshot.num_audio_filter,
        numVideoFilter: snapshot.num_video_filter,
        numPesFilter: snapshot.num_pes_filter,
        numPcrFilter: snapshot.num_pcr_filter,
        numBytesInSectionFilter: snapshot.num_bytes_in_section_filter,
        filterCaps: snapshot.filter_caps,
        linkCaps: snapshot.link_caps,
        bTimeFilter: snapshot.has_time_filter,
    }
}

fn tuner_hal2_demux_info_from_snapshot(snapshot: RootDemuxInfoSnapshot) -> DemuxInfo {
    DemuxInfo {
        filterTypes: snapshot.filter_types,
    }
}

fn frontend_system_from_type(frontend_type: FrontendType) -> Result<FrontendSystem, HalError> {
    match frontend_type {
        FrontendType::ISDBS => Ok(FrontendSystem::IsdbS),
        FrontendType::ISDBT => Ok(FrontendSystem::IsdbT),
        _ => Err(HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "frontend type is not present in the immutable capability snapshot",
        )),
    }
}

fn finish_hal_cleanup_after_primary<T>(
    context: &'static str,
    primary: HalError,
    cleanup: Result<(), HalError>,
) -> BinderResult<T> {
    fail_after_cleanup(context, primary, cleanup).map_err(status_from_hal_error)
}

fn tuner_queue_desc_from_snapshot(snapshot: QueueDescriptorSnapshot) -> TunerQueueDesc {
    let (grantors, fds, ints, quantum, flags) = snapshot.into_parts();
    let mut desc = TunerQueueDesc::default();
    desc.grantors = grantors
        .into_iter()
        .map(|grantor| CommonGrantorDescriptor {
            fdIndex: grantor.fd_index(),
            offset: grantor.offset(),
            extent: grantor.extent(),
        })
        .collect();
    desc.handle = CommonNativeHandle {
        fds: fds.into_iter().map(ParcelFileDescriptor::new).collect(),
        ints,
    };
    desc.quantum = quantum;
    desc.flags = flags;
    desc
}

impl TunerAidlService {
    pub fn new(runtime: TunerServiceRuntime) -> Result<Self, HalError> {
        Self::from_context(AidlServiceContext::shared(runtime))
    }

    pub fn from_context(context: SharedAidlServiceContext) -> Result<Self, HalError> {
        {
            let runtime_handle = context.runtime();
            let mut runtime =
                maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
                    runtime_handle.as_ref(),
                    "service runtime lock poisoned while installing filter event dispatcher",
                )?;
            runtime.install_filter_event_dispatcher(std::sync::Arc::new(
                AidlFilterEventDispatcher::new(&context)?,
            ))?;
        }
        Ok(Self { context })
    }

    #[cfg(test)]
    fn new_without_filter_event_dispatcher_for_test(runtime: TunerServiceRuntime) -> Self {
        Self {
            context: AidlServiceContext::shared(runtime),
        }
    }

    pub(crate) fn lock_runtime(&self) -> Result<MutexGuard<'_, TunerServiceRuntime>, Status> {
        self.context.lock_runtime()
    }

    fn handle_from_runtime_entry(entry: &RuntimeObjectEntry) -> AidlObjectHandle {
        AidlObjectHandle::new(entry.object_kind(), entry.object_id(), entry.generation())
    }

    fn rollback_root_object_entry_after_aidl_failure_hal(
        &self,
        entry: RuntimeObjectEntry,
        unregister_runtime: bool,
    ) -> Result<(), HalError> {
        let runtime = self.context.runtime();
        let mut guard = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "service runtime lock poisoned",
        )?;
        guard
            .root_open_txn()
            .rollback_root_object_entry_after_aidl_failure(entry, unregister_runtime)
    }

    fn frontend_object_from_entry(
        &self,
        entry: RuntimeObjectEntry,
    ) -> BinderResult<Strong<dyn IFrontend>> {
        if i32::try_from(entry.public_runtime_id().0).is_err() {
            return finish_hal_cleanup_after_primary(
                "frontend root object runtime id conversion rollback failed",
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime id is outside i32 range",
                ),
                self.rollback_root_object_entry_after_aidl_failure_hal(entry.clone(), false),
            );
        }
        let handle = Self::handle_from_runtime_entry(&entry);
        match FrontendAidlObject::new(handle, self.context.clone()) {
            Ok(object) => Ok(BnFrontend::new_binder(object, BinderFeatures::default())),
            Err(_) => finish_hal_cleanup_after_primary(
                "frontend root object construction rollback failed",
                HalError::internal(HalInternalKind::InvariantViolation, "object kind mismatch"),
                self.rollback_root_object_entry_after_aidl_failure_hal(entry, false),
            ),
        }
    }

    fn demux_object_from_entry(
        &self,
        entry: RuntimeObjectEntry,
        unregister_runtime_on_failure: bool,
    ) -> BinderResult<(Strong<dyn IDemux>, i32)> {
        let public_id = match i32::try_from(entry.public_runtime_id().0) {
            Ok(public_id) => public_id,
            Err(_) => {
                return finish_hal_cleanup_after_primary(
                    "demux root object runtime id conversion rollback failed",
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "demux runtime id is outside i32 range",
                    ),
                    self.rollback_root_object_entry_after_aidl_failure_hal(
                        entry.clone(),
                        unregister_runtime_on_failure,
                    ),
                );
            }
        };
        let handle = Self::handle_from_runtime_entry(&entry);
        match DemuxAidlObject::new(handle, self.context.clone()) {
            Ok(object) => Ok((
                BnDemux::new_binder(object, BinderFeatures::default()),
                public_id,
            )),
            Err(_) => finish_hal_cleanup_after_primary(
                "demux root object construction rollback failed",
                HalError::internal(HalInternalKind::InvariantViolation, "object kind mismatch"),
                self.rollback_root_object_entry_after_aidl_failure_hal(
                    entry,
                    unregister_runtime_on_failure,
                ),
            ),
        }
    }

    fn descrambler_object_from_entry(
        &self,
        entry: RuntimeObjectEntry,
    ) -> BinderResult<Strong<dyn IDescrambler>> {
        if i32::try_from(entry.public_runtime_id().0).is_err() {
            return finish_hal_cleanup_after_primary(
                "descrambler root object runtime id conversion rollback failed",
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "descrambler runtime id is outside i32 range",
                ),
                self.rollback_root_object_entry_after_aidl_failure_hal(entry.clone(), true),
            );
        }
        let handle = Self::handle_from_runtime_entry(&entry);
        match DescramblerAidlObject::new(handle, self.context.clone()) {
            Ok(object) => Ok(BnDescrambler::new_binder(object, BinderFeatures::default())),
            Err(_) => finish_hal_cleanup_after_primary(
                "descrambler root object construction rollback failed",
                HalError::internal(HalInternalKind::InvariantViolation, "object kind mismatch"),
                self.rollback_root_object_entry_after_aidl_failure_hal(entry, true),
            ),
        }
    }

    fn lnb_object_from_handle(&self, handle: AidlObjectHandle) -> Strong<dyn ILnb> {
        let object = LnbAidlObject::from_root_open(handle, self.context.clone());
        BnLnb::new_binder(object, BinderFeatures::default())
    }
}

fn frontend_type_from_system(system: FrontendSystem) -> Result<FrontendType, HalError> {
    match system {
        FrontendSystem::IsdbT => Ok(FrontendType::ISDBT),
        FrontendSystem::IsdbS => Ok(FrontendType::ISDBS),
        FrontendSystem::IsdbS3 | FrontendSystem::DvbS => Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "unsupported frontend system escaped the immutable capability snapshot",
        )),
    }
}

fn frontend_type_from_snapshot(
    snapshot: &RootFrontendInfoSnapshot,
) -> Result<FrontendType, HalError> {
    frontend_type_from_system(snapshot.system)
}

fn frontend_status_caps_for_snapshot(
    snapshot: &RootFrontendInfoSnapshot,
) -> Vec<FrontendStatusType> {
    // optional telemetryは保守的に扱う。tune/scan backend runtime接続前は決定的な状態fieldだけをadvertiseする。
    // LNB voltageは、systemがISDB-Sであるだけではなく、frontend exportとexported LNBがprobe/registry由来の同じ固定LNB profileを共有する場合だけadvertiseする。
    let mut caps = vec![FrontendStatusType::DEMOD_LOCK];
    if snapshot.backend == FrontendBackendKind::LinuxDvb {
        caps.push(FrontendStatusType::RF_LOCK);
    }
    if lnb_profile_supports_voltage_status(snapshot.lnb_profile) {
        caps.push(FrontendStatusType::LNB_VOLTAGE);
    }
    if snapshot.backend == FrontendBackendKind::Px4CharDevice
        && snapshot.system == FrontendSystem::IsdbS
    {
        caps.push(FrontendStatusType::STREAM_ID_LIST);
    }
    caps
}

fn isdbt_mode_caps() -> i32 {
    FrontendIsdbtMode::AUTO.0
}
fn isdbt_bandwidth_caps() -> i32 {
    FrontendIsdbtBandwidth::AUTO.0 | FrontendIsdbtBandwidth::BANDWIDTH_6MHZ.0
}
fn isdbt_modulation_caps() -> i32 {
    FrontendIsdbtModulation::AUTO.0
}
fn isdbt_coderate_caps() -> i32 {
    FrontendIsdbtCoderate::AUTO.0
}
fn isdbt_guard_interval_caps() -> i32 {
    FrontendIsdbtGuardInterval::AUTO.0
}
fn isdbt_time_interleave_caps() -> i32 {
    FrontendIsdbtTimeInterleaveMode::AUTO.0
}
fn isdbs_modulation_caps() -> i32 {
    FrontendIsdbsModulation::AUTO.0
}
fn isdbs_coderate_caps() -> i32 {
    FrontendIsdbsCoderate::AUTO.0
}

fn frontend_caps_for_snapshot(
    snapshot: &RootFrontendInfoSnapshot,
) -> Result<FrontendCapabilities, HalError> {
    match frontend_type_from_snapshot(snapshot)? {
        FrontendType::ISDBT => Ok(FrontendCapabilities::IsdbtCaps(FrontendIsdbtCapabilities {
            modeCap: isdbt_mode_caps(),
            bandwidthCap: isdbt_bandwidth_caps(),
            modulationCap: isdbt_modulation_caps(),
            coderateCap: isdbt_coderate_caps(),
            guardIntervalCap: isdbt_guard_interval_caps(),
            timeInterleaveCap: isdbt_time_interleave_caps(),
            isSegmentAuto: snapshot
                .capability
                .isdbt_segment
                .is_some_and(|capability| capability.is_segment_auto),
            isFullSegment: snapshot
                .capability
                .isdbt_segment
                .is_some_and(|capability| capability.is_full_segment),
        })),
        FrontendType::ISDBS => Ok(FrontendCapabilities::IsdbsCaps(FrontendIsdbsCapabilities {
            modulationCap: isdbs_modulation_caps(),
            coderateCap: isdbs_coderate_caps(),
        })),
        _ => Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "unsupported AIDL frontend type escaped the capability projection",
        )),
    }
}

fn frontend_info_from_snapshot(
    snapshot: &RootFrontendInfoSnapshot,
) -> Result<FrontendInfo, HalError> {
    let scalar = snapshot.capability.scalar;
    let frontend_type = frontend_type_from_snapshot(snapshot)?;
    let frontend_caps = frontend_caps_for_snapshot(snapshot)?;
    Ok(FrontendInfo {
        r#type: frontend_type,
        minFrequency: scalar.min_frequency_hz,
        maxFrequency: scalar.max_frequency_hz,
        minSymbolRate: scalar.min_symbol_rate,
        maxSymbolRate: scalar.max_symbol_rate,
        acquireRange: scalar.acquire_range_hz,
        exclusiveGroupId: snapshot.capability.exclusive_group_id,
        statusCaps: frontend_status_caps_for_snapshot(snapshot),
        frontendCaps: frontend_caps,
    })
}

impl ITuner for TunerAidlService {
    fn getFrontendIds(&self) -> BinderResult<Vec<i32>> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::FrontendIds)
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::FrontendIds(ids) => Ok(ids),
            _ => Err(status_unknown_error(
                "unexpected root query response for getFrontendIds",
            )),
        }
    }

    fn openFrontendById(&self, frontend_id: i32) -> BinderResult<Strong<dyn IFrontend>> {
        let open_result = self
            .lock_runtime()?
            .root_open_txn()
            .open_frontend_root_object_for_id(
                frontend_id,
                public_api_call(AidlObjectKind::Tuner, AidlApi::TunerOpenFrontendById, None),
            );
        let entry = match open_result {
            Ok(entry) => entry,
            Err(error) => {
                log::error!("openFrontendById failed: frontend_id={frontend_id} error={error:?}");
                return Err(status_from_hal_error(error));
            }
        };
        self.frontend_object_from_entry(entry)
    }

    fn openDemux(&self, demux_id: &mut Vec<i32>) -> BinderResult<Strong<dyn IDemux>> {
        demux_id.clear();
        let entry = self
            .lock_runtime()?
            .root_open_txn()
            .open_demux_root_object(public_api_call(
                AidlObjectKind::Tuner,
                AidlApi::TunerOpenDemux,
                None,
            ))
            .map_err(status_from_hal_error)?;
        let (object, id) = self.demux_object_from_entry(entry, true)?;
        demux_id.push(id);
        Ok(object)
    }

    fn getDemuxCaps(&self) -> BinderResult<DemuxCapabilities> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::DemuxCapabilities)
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::DemuxCapabilities(snapshot) => {
                Ok(tuner_hal2_demux_capabilities_from_snapshot(snapshot))
            }
            _ => Err(status_unknown_error(
                "unexpected root query response for getDemuxCaps",
            )),
        }
    }

    fn openDescrambler(&self) -> BinderResult<Strong<dyn IDescrambler>> {
        let entry = self
            .lock_runtime()?
            .root_open_txn()
            .open_descrambler_root_object(public_api_call(
                AidlObjectKind::Tuner,
                AidlApi::TunerOpenDescrambler,
                None,
            ))
            .map_err(status_from_hal_error)?;
        self.descrambler_object_from_entry(entry)
    }

    fn getFrontendInfo(&self, frontend_id: i32) -> BinderResult<FrontendInfo> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::FrontendInfo { frontend_id })
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::FrontendInfo(snapshot) => {
                frontend_info_from_snapshot(&snapshot).map_err(status_from_hal_error)
            }
            _ => Err(status_unknown_error(
                "unexpected root query response for getFrontendInfo",
            )),
        }
    }

    fn getLnbIds(&self) -> BinderResult<Vec<i32>> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::LnbIds)
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::LnbIds(ids) => Ok(ids),
            _ => Err(status_unknown_error(
                "unexpected root query response for getLnbIds",
            )),
        }
    }

    fn openLnbById(&self, lnb_id: i32) -> BinderResult<Strong<dyn ILnb>> {
        let entry = self
            .lock_runtime()?
            .root_open_txn()
            .open_lnb_root_object_for_id(
                lnb_id,
                public_api_call(AidlObjectKind::Tuner, AidlApi::TunerOpenLnbById, None),
            )
            .map_err(status_from_hal_error)?;
        Ok(self.lnb_object_from_handle(Self::handle_from_runtime_entry(&entry)))
    }

    fn openLnbByName(
        &self,
        lnb_name: &str,
        lnb_id: &mut Vec<i32>,
    ) -> BinderResult<Strong<dyn ILnb>> {
        lnb_id.clear();
        let (id, entry) = self
            .lock_runtime()?
            .root_open_txn()
            .open_lnb_root_object_by_name(
                lnb_name,
                public_api_call(AidlObjectKind::Tuner, AidlApi::TunerOpenLnbByName, None),
            )
            .map_err(status_from_hal_error)?;
        let object = self.lnb_object_from_handle(Self::handle_from_runtime_entry(&entry));
        lnb_id.push(id);
        Ok(object)
    }

    fn setLna(&self, _b_enable: bool) -> BinderResult<()> {
        self.lock_runtime()?
            .execute_root_command(RootCommandRequest::SetLna { enabled: _b_enable })
            .map_err(status_from_hal_error)
    }

    fn setMaxNumberOfFrontends(
        &self,
        _frontend_type: FrontendType,
        max_number: i32,
    ) -> BinderResult<()> {
        self.lock_runtime()?
            .execute_root_command(RootCommandRequest::SetMaxNumberOfFrontends {
                frontend_system: frontend_system_from_type(_frontend_type)
                    .map_err(status_from_hal_error)?,
                max_number,
            })
            .map_err(status_from_hal_error)
    }

    fn getMaxNumberOfFrontends(&self, _frontend_type: FrontendType) -> BinderResult<i32> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::MaxNumberOfFrontends {
                frontend_system: frontend_system_from_type(_frontend_type)
                    .map_err(status_from_hal_error)?,
            })
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::MaxNumberOfFrontends(value) => Ok(value),
            _ => Err(status_unknown_error(
                "unexpected root query response for getMaxNumberOfFrontends",
            )),
        }
    }

    fn isLnaSupported(&self) -> BinderResult<bool> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::LnaSupported)
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::LnaSupported(supported) => Ok(supported),
            _ => Err(status_unknown_error(
                "unexpected root query response for isLnaSupported",
            )),
        }
    }

    fn getDemuxIds(&self) -> BinderResult<Vec<i32>> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::DemuxIds)
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::DemuxIds(ids) => Ok(ids),
            _ => Err(status_unknown_error(
                "unexpected root query response for getDemuxIds",
            )),
        }
    }

    fn openDemuxById(&self, demux_id: i32) -> BinderResult<Strong<dyn IDemux>> {
        let entry = self
            .lock_runtime()?
            .root_open_txn()
            .open_demux_root_object_by_id(
                demux_id,
                public_api_call(AidlObjectKind::Tuner, AidlApi::TunerOpenDemuxById, None),
            )
            .map_err(status_from_hal_error)?;
        self.demux_object_from_entry(entry, false)
            .map(|(object, _id)| object)
    }

    fn getDemuxInfo(&self, demux_id: i32) -> BinderResult<DemuxInfo> {
        match self
            .lock_runtime()?
            .execute_root_query(RootQueryRequest::DemuxInfo { demux_id })
            .map_err(status_from_hal_error)?
        {
            RootQueryResponse::DemuxInfo(snapshot) => {
                Ok(tuner_hal2_demux_info_from_snapshot(snapshot))
            }
            _ => Err(status_unknown_error(
                "unexpected root query response for getDemuxInfo",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_domain_request::{DvrOpenKind, OpenDvrRequest};
    use maleicacid_tuner_hal2_service_runtime::{ObjectMethodUseCase, RuntimeOwnerRelation};

    #[test]
    fn known_lnb_voltage_enums_use_physical_lifetime_before_profile_rejection() {
        use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::Result::Result as TunerResult;
        use maleicacid_tuner_hal2_common::LnbPhysicalRailKey;
        use maleicacid_tuner_hal2_service_runtime::{
            FrontendCapabilitySnapshot, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, LnbBackendFailureClass, LnbRegistryProfile,
            RuntimeObjectLifecycleSnapshot, SatellitePowerTopology, ServiceBootOutcome,
            StartupDiagnosticRecord,
        };

        let directory =
            std::env::temp_dir().join(format!("tuner-lnb-voltage-enums-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let device_path = directory.join("frontend0");
        // 実機を使わずopenは成立し、機器ioctlだけが失敗する制御nodeを用意する。
        std::fs::File::create(&device_path).unwrap();
        let unsupported_voltages = [
            LnbVoltage::VOLTAGE_5V,
            LnbVoltage::VOLTAGE_12V,
            LnbVoltage::VOLTAGE_13V,
            LnbVoltage::VOLTAGE_14V,
            LnbVoltage::VOLTAGE_18V,
            LnbVoltage::VOLTAGE_19V,
        ];

        for (backend, profile, id, group) in [
            (
                FrontendBackendKind::LinuxDvb,
                LnbRegistryProfile::EarthPt1FixedLnb,
                2_000_001,
                0x2000_0000,
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                LnbRegistryProfile::Px4Device15VOnly,
                1_010_001,
                0x1000_0000,
            ),
        ] {
            let mut runtime = TunerServiceRuntime::new();
            assert_eq!(
                runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                    id: FrontendRuntimeId(id),
                    backend,
                    system: FrontendSystem::IsdbS,
                    path: device_path.clone(),
                    lnb_physical_key: LnbPhysicalRailKey::new(backend, device_path.clone()),
                    lnb_profile: Some(profile),
                    satellite_power_topology: SatellitePowerTopology::InternalFixed15V,
                    capability: FrontendCapabilitySnapshot {
                        scalar: FrontendScalarCapability {
                            min_frequency_hz: 1_049_480_000,
                            max_frequency_hz: 2_053_000_000,
                            min_symbol_rate: 28_860_000,
                            max_symbol_rate: 28_860_000,
                            acquire_range_hz: 0,
                        },
                        exclusive_group_id: group,
                        isdbt_segment: None,
                    },
                }]),
                ServiceBootOutcome::Ready
            );
            let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(runtime);
            let lnb_ids = service.getLnbIds().unwrap();
            assert_eq!(lnb_ids.len(), 1);
            let lnb = service.openLnbById(lnb_ids[0]).unwrap();
            for voltage in unsupported_voltages {
                assert_eq!(
                    lnb.setVoltage(voltage)
                        .unwrap_err()
                        .service_specific_error(),
                    TunerResult::UNAVAILABLE.0
                );
            }
            assert_eq!(
                lnb.setVoltage(LnbVoltage(99))
                    .unwrap_err()
                    .service_specific_error(),
                TunerResult::INVALID_ARGUMENT.0
            );
            // 公開15Vの実適用失敗で物理状態だけを隔離し、公開ILnbはLiveを保持する。
            assert_eq!(
                lnb.setVoltage(LnbVoltage::VOLTAGE_15V)
                    .unwrap_err()
                    .service_specific_error(),
                TunerResult::UNKNOWN_ERROR.0
            );
            let (objects_before, diagnostics_before) = {
                let runtime = service.lock_runtime().unwrap();
                (
                    runtime.runtime_object_diagnostic_snapshots(),
                    runtime.startup_diagnostic_snapshot(),
                )
            };
            assert_eq!(objects_before.len(), 1);
            assert_eq!(
                objects_before[0].lifecycle(),
                RuntimeObjectLifecycleSnapshot::Live
            );
            assert!(diagnostics_before
                .records()
                .iter()
                .any(|diagnostic| matches!(
                    diagnostic,
                    StartupDiagnosticRecord::LnbBackendFailure { record }
                        if record.class == LnbBackendFailureClass::Indeterminate
                            && record.lnb_id == lnb_ids[0]
                )));
            for voltage in unsupported_voltages.into_iter().chain([
                LnbVoltage::NONE,
                LnbVoltage::VOLTAGE_11V,
                LnbVoltage::VOLTAGE_15V,
            ]) {
                assert_eq!(
                    lnb.setVoltage(voltage)
                        .unwrap_err()
                        .service_specific_error(),
                    TunerResult::INVALID_STATE.0
                );
            }
            let runtime = service.lock_runtime().unwrap();
            assert_eq!(
                runtime.runtime_object_diagnostic_snapshots(),
                objects_before
            );
            let diagnostics_after = runtime.startup_diagnostic_snapshot();
            assert_eq!(diagnostics_after.records(), diagnostics_before.records());
            assert_eq!(
                diagnostics_after.dropped_count(),
                diagnostics_before.dropped_count()
            );
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn binder_dump_writes_the_canonical_snapshot_after_unlocking() {
        struct UnlockedWriter {
            runtime: crate::service_context::SharedTunerRuntime,
            bytes: Vec<u8>,
        }
        impl std::io::Write for UnlockedWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                assert!(
                    self.runtime.try_lock().is_ok(),
                    "runtimeロック保持中にdump出力が行われました"
                );
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        use maleicacid_tuner_hal2_service_runtime::{
            FrontendCapabilitySnapshot, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, IsdbtSegmentCapability, SatellitePowerTopology,
            ServiceBootOutcome,
        };
        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(7),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 110_642_857,
                        max_frequency_hz: 767_642_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0000,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(runtime);
        let expected = service.context.diagnostic_snapshot();
        assert!(!expected.frontend_backend.as_ref().unwrap().is_empty());
        assert_eq!(expected.frontend.as_ref().unwrap()[0].frontend_id, 7);
        assert!(!expected.retrieval_failed());
        let mut writer = UnlockedWriter {
            runtime: service.context.runtime(),
            bytes: Vec::new(),
        };
        Interface::dump(&service, &mut writer, &[]).unwrap();
        assert_eq!(
            String::from_utf8(writer.bytes).unwrap(),
            format!("{expected:#?}\n")
        );
    }

    #[test]
    fn demux_frontend_bind_rejection_does_not_prevent_a_later_valid_bind() {
        use maleicacid_tuner_hal2_service_runtime::{
            FrontendCapabilitySnapshot, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, IsdbtSegmentCapability, SatellitePowerTopology,
            ServiceBootOutcome,
        };

        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(7),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 473_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0007,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(runtime);
        let _frontend = service.openFrontendById(7).expect("Frontendを開く");
        let mut demux_ids = Vec::new();
        let demux = service.openDemux(&mut demux_ids).expect("Demuxを開く");

        assert!(
            demux.setFrontendDataSource(99).is_err(),
            "無効なFrontend IDへの接続を成功として公開してはならない"
        );
        demux
            .setFrontendDataSource(7)
            .expect("拒否済み要求の後でも有効なFrontendへ接続できる");
        demux
            .setFrontendDataSource(7)
            .expect("同じFrontendへの再接続は冪等に成功する");
    }

    #[test]
    fn binder_dump_exposes_nonzero_fmq_failure_totals_from_real_ts_delivery() {
        use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
            DemuxFilterEvent::DemuxFilterEvent,
            DemuxFilterMainType::DemuxFilterMainType,
            DemuxFilterStatus::DemuxFilterStatus,
            DemuxFilterSubType::DemuxFilterSubType,
            DemuxTsFilterSettings::DemuxTsFilterSettings,
            DemuxTsFilterSettingsFilterSettings::DemuxTsFilterSettingsFilterSettings,
            DemuxTsFilterType::DemuxTsFilterType,
            IFilterCallback::{BnFilterCallback, IFilterCallback},
        };
        use maleicacid_tuner_hal2_device::FrontendLivePacketSink;
        use maleicacid_tuner_hal2_service_runtime::{
            FilterEventDeliverySnapshot, FilterEventDispatcher, FrontendCapabilitySnapshot,
            FrontendDemuxPacketSink, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, IsdbtSegmentCapability, SatellitePowerTopology,
            ServiceBootOutcome,
        };
        use std::sync::{Arc, Mutex};

        struct SilentFilterCallback;
        impl Interface for SilentFilterCallback {}
        impl IFilterCallback for SilentFilterCallback {
            fn onFilterEvent(&self, _events: &[DemuxFilterEvent]) -> BinderResult<()> {
                Ok(())
            }
            fn onFilterStatus(&self, _status: DemuxFilterStatus) -> BinderResult<()> {
                Ok(())
            }
        }

        struct DiscardFilterEvents;
        impl FilterEventDispatcher for DiscardFilterEvents {
            fn wake(&self) -> Result<(), HalError> {
                Ok(())
            }
            fn dispatch(
                &self,
                _runtime: &Arc<Mutex<TunerServiceRuntime>>,
                _events: Vec<FilterEventDeliverySnapshot>,
            ) -> Result<(), HalError> {
                Ok(())
            }
        }

        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(7),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 473_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0007,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        let service = TunerAidlService::new(runtime).expect("Filter dispatcherの登録に成功する");
        let _frontend = service.openFrontendById(7).expect("Frontendを開く");
        let mut demux_ids = Vec::new();
        let demux = service.openDemux(&mut demux_ids).expect("Demuxを開く");
        demux
            .setFrontendDataSource(7)
            .expect("FrontendとDemuxを接続する");
        let callback =
            BnFilterCallback::new_binder(SilentFilterCallback, BinderFeatures::default());
        let filter = demux
            .openFilter(
                &DemuxFilterType {
                    mainType: DemuxFilterMainType::TS,
                    subType: DemuxFilterSubType::TsFilterType(DemuxTsFilterType::TS),
                },
                188,
                &callback,
            )
            .expect("TS Raw Filterを開く");
        filter
            .configure(&DemuxFilterSettings::Ts(DemuxTsFilterSettings {
                tpid: 0x30,
                filterSettings: DemuxTsFilterSettingsFilterSettings::Noinit(false),
            }))
            .expect("TS Raw Filterを構成する");
        filter.start().expect("TS Raw Filterを開始する");

        // Filter FMQは188 bytes。実TS payloadを2個送ることで容量不足を発生させ、
        // productionの同一診断ownerを通じて累積値を更新する。
        let mut sink = FrontendDemuxPacketSink::new(
            service.context.runtime(),
            7,
            0,
            Arc::new(DiscardFilterEvents),
        );
        for counter in 0..3u8 {
            let mut packet = [0xffu8; 188];
            packet[0] = 0x47;
            packet[1] = 0;
            packet[2] = 0x30;
            packet[3] = 0x10 | counter;
            sink.deliver_ts_packet(&packet)
                .expect("本番TS→Filter FMQ経路を配送する");
        }

        let snapshot = service.context.diagnostic_snapshot();
        assert!(!snapshot.retrieval_failed());
        let totals = snapshot.packet_delivery_failure_totals.unwrap();
        assert_eq!(totals.capacity_exceeded, 2);
        assert_eq!(totals.queue_runtime_failed, 0);
        assert_eq!(totals.write_failed, 0);
        let mut output = Vec::new();
        Interface::dump(&service, &mut output, &[]).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.contains("capacity_exceeded: 2"));
        assert!(rendered.contains("queue_runtime_failed: 0"));
    }

    #[test]
    fn binder_dump_retains_fmq_worker_and_callback_failures() {
        use maleicacid_tuner_hal2_common::{compose_primary_cleanup_failure, FmqFailureKind};
        use maleicacid_tuner_hal2_device::FrontendWorkerKind;
        use maleicacid_tuner_hal2_service_runtime::{
            FilterCallbackDeliveryDiagnosticPhase, FilterCallbackDeliveryDiagnosticRecord,
            FrontendCallbackDeliveryDiagnosticRecord, FrontendWorkerCleanupDiagnosticKind,
            FrontendWorkerCleanupDiagnosticRecord, FrontendWorkerCleanupExecutionReport,
            FrontendWorkerCleanupStepOutcome, FrontendWorkerCleanupTarget,
            FrontendWorkerCleanupWorkerGeneration, WorkerFailureCategory,
        };
        for kind in [
            FmqFailureKind::WriteFailed,
            FmqFailureKind::ShortWrite,
            FmqFailureKind::EventFlagWakeFailed,
        ] {
            let failure = compose_primary_cleanup_failure(
                "FMQ配送巻戻し",
                HalError::FmqDeliveryFailed {
                    kind,
                    object_id: Some(17),
                },
                HalError::cleanup_failed("rollback", "queue解放失敗"),
            );
            let runtime = TunerServiceRuntime::new();
            let target =
                FrontendWorkerCleanupTarget::object(7, AidlObjectId(17), AidlObjectGeneration(2));
            let mut report = FrontendWorkerCleanupExecutionReport::new();
            report.push(FrontendWorkerCleanupStepOutcome::WorkerTerminal {
                target,
                worker_kind: FrontendWorkerKind::Tune,
                worker_generation: FrontendWorkerCleanupWorkerGeneration::Known(3),
                category: WorkerFailureCategory::Fmq,
                result: Err(failure.clone()),
            });
            runtime
                .frontend_worker_cleanup_diagnostic_sink()
                .record(FrontendWorkerCleanupDiagnosticRecord::new(
                    FrontendWorkerCleanupDiagnosticKind::WorkerTerminal,
                    target,
                    report,
                    Some(failure.clone()),
                ))
                .unwrap();
            let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(runtime);
            let filter_record = FilterCallbackDeliveryDiagnosticRecord::new(
                FilterCallbackDeliveryDiagnosticPhase::EventDelivery,
                AidlObjectId(17),
                AidlObjectGeneration(2),
                failure.clone(),
            );
            service
                .context
                .record_filter_callback_delivery_failure_fallback(filter_record.clone())
                .unwrap();
            let frontend_record = FrontendCallbackDeliveryDiagnosticRecord::frontend_event_delivery(
                AidlObjectId(17),
                AidlObjectGeneration(2),
                7,
                3,
                HalError::callback_failed("onEvent", "Binder transactionに失敗しました"),
            );
            service
                .context
                .record_frontend_callback_delivery_failure_fallback(frontend_record.clone())
                .unwrap();
            let snapshot = service.context.diagnostic_snapshot();
            assert!(!snapshot.retrieval_failed());
            assert_eq!(
                snapshot.filter_callback.as_ref().unwrap().records(),
                &[filter_record]
            );
            assert_eq!(
                snapshot.frontend_callback.as_ref().unwrap().records(),
                &[frontend_record]
            );
            let cleanup = snapshot.frontend_worker_cleanup.as_ref().unwrap();
            assert_eq!(cleanup.records()[0].target(), target);
            assert_eq!(cleanup.records()[0].public_error(), Some(&failure));
            assert_eq!(
                cleanup.records()[0].report().outcomes()[0].result(),
                Err(failure)
            );
            assert_eq!(cleanup.dropped_count(), 0);
            assert_eq!(cleanup.record_failure_count(), 0);
            let mut bytes = Vec::new();
            Interface::dump(&service, &mut bytes, &[]).unwrap();
            assert_eq!(
                String::from_utf8(bytes).unwrap(),
                format!("{snapshot:#?}\n")
            );
        }
    }

    #[test]
    fn binder_dump_preserves_fallback_when_runtime_query_fails() {
        use maleicacid_tuner_hal2_service_runtime::FrontendCallbackDeliveryDiagnosticRecord;
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(
            TunerServiceRuntime::new(),
        );
        let record = FrontendCallbackDeliveryDiagnosticRecord::callback_artifact_lookup(
            AidlObjectId(17),
            AidlObjectGeneration(2),
            HalError::callback_failed("onEvent", "callback検索に失敗しました"),
        );
        service
            .context
            .record_frontend_callback_delivery_failure_fallback(record.clone())
            .unwrap();
        let runtime = service.context.runtime();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = runtime.lock().unwrap();
            panic!("診断取得用runtimeを汚染");
        }));
        let snapshot = service.context.diagnostic_snapshot();
        assert!(snapshot.retrieval_failed());
        assert!(matches!(
            &snapshot.frontend,
            Err(HalError::ServiceRuntimeLockPoisoned { .. })
        ));
        let callbacks = snapshot.frontend_callback.as_ref().unwrap();
        assert!(callbacks.runtime_snapshot_missing());
        assert_eq!(callbacks.records(), &[record]);
        assert_eq!(callbacks.fallback_record_count(), 1);
        let mut bytes = Vec::new();
        assert_eq!(
            Interface::dump(&service, &mut bytes, &[]),
            Err(binder::StatusCode::FAILED_TRANSACTION)
        );
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            format!("{snapshot:#?}\n")
        );
    }

    #[test]
    fn binder_dump_reports_output_failure() {
        struct BrokenWriter;
        impl std::io::Write for BrokenWriter {
            fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(
            TunerServiceRuntime::new(),
        );
        assert_eq!(
            Interface::dump(&service, &mut BrokenWriter, &[]),
            Err(binder::StatusCode::FAILED_TRANSACTION)
        );
    }

    #[test]
    fn dropped_frontend_object_releases_lease_for_reopen() {
        use maleicacid_tuner_hal2_service_runtime::{
            FrontendCapabilitySnapshot, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, IsdbtSegmentCapability, SatellitePowerTopology,
            ServiceBootOutcome,
        };

        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(7),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 473_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0007,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(runtime);

        let first = service.openFrontendById(7).expect("最初のopenが成功する");
        assert!(service.openFrontendById(7).is_err());
        drop(first);

        service
            .openFrontendById(7)
            .expect("owner Drop cleanup後にfrontendを再openできる");
    }

    #[test]
    fn unsupported_frontend_system_never_falls_back_to_isdbt() {
        for system in [FrontendSystem::IsdbS3, FrontendSystem::DvbS] {
            assert!(matches!(
                frontend_type_from_system(system),
                Err(HalError::Internal {
                    kind: HalInternalKind::InvariantViolation,
                    ..
                })
            ));
        }
    }

    #[test]
    fn configure_ip_cid_returns_unavailable_for_any_value() {
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(
            TunerServiceRuntime::new(),
        );
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(10),
            AidlObjectGeneration(1),
        );
        {
            let mut runtime = service.lock_runtime().unwrap();
            runtime
                .register_aidl_object_for_runtime_for_test(
                    AidlObjectKind::Filter,
                    AidlObjectId(10),
                    AidlObjectGeneration(1),
                    10,
                    RuntimeOwnerRelation::Root,
                )
                .unwrap();
        }
        let filter = FilterAidlObject::new(handle, service.context.clone()).unwrap();
        assert!(filter.configureIpCid(-1).is_err());
    }

    #[test]
    fn configure_monitor_event_zero_succeeds_nonzero_unavailable() {
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(
            TunerServiceRuntime::new(),
        );
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(11),
            AidlObjectGeneration(1),
        );
        {
            let mut runtime = service.lock_runtime().unwrap();
            runtime
                .register_aidl_object_for_runtime_for_test(
                    AidlObjectKind::Filter,
                    AidlObjectId(11),
                    AidlObjectGeneration(1),
                    11,
                    RuntimeOwnerRelation::Root,
                )
                .unwrap();
        }
        let filter = FilterAidlObject::new(handle, service.context.clone()).unwrap();
        assert!(filter.configureMonitorEvent(0).is_ok());
        assert!(filter.configureMonitorEvent(1).is_err());
    }

    #[test]
    fn dvr_close_rejects_second_close_and_closed_object_rejects_start() {
        let service = TunerAidlService::new_without_filter_event_dispatcher_for_test(
            TunerServiceRuntime::new(),
        );
        let runtime = service.context.runtime();
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_demux_root_object(public_api_call(
                    AidlObjectKind::Tuner,
                    AidlApi::TunerOpenDemux,
                    None,
                ))
                .unwrap()
        };
        let dvr_open = ObjectMethodUseCase::execute_after_live(
            &runtime,
            demux_entry.object_id(),
            demux_entry.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                let request = OpenDvrRequest {
                    kind: DvrOpenKind::Playback,
                    buffer_size: 188,
                };
                Ok((AidlMethodCall::DemuxOpenDvr(request.clone()), request))
            },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_dvr_child_runtime_for_demux_object(
                        demux_entry.object_id(),
                        demux_entry.generation(),
                        request,
                        dispatch,
                    )
            },
        )
        .unwrap();
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Dvr,
            dvr_open.runtime_entry.object_id(),
            dvr_open.runtime_entry.generation(),
        );
        let dvr = DvrAidlObject::new(handle, service.context.clone()).unwrap();

        assert!(dvr.close().is_ok());
        assert!(dvr.close().is_err());
        assert!(dvr.start().is_err());
    }

    #[test]
    fn every_published_frontend_advertises_current_demod_lock_readback() {
        let capability = maleicacid_tuner_hal2_service_runtime::FrontendCapabilitySnapshot {
            scalar: maleicacid_tuner_hal2_service_runtime::FrontendScalarCapability {
                min_frequency_hz: 1,
                max_frequency_hz: 2,
                min_symbol_rate: 0,
                max_symbol_rate: 0,
                acquire_range_hz: 0,
            },
            exclusive_group_id: 1,
            isdbt_segment: None,
        };
        let px4 = RootFrontendInfoSnapshot {
            id: 1,
            backend: FrontendBackendKind::Px4CharDevice,
            system: FrontendSystem::IsdbT,
            lnb_profile: None,
            capability,
        };
        let dvb = RootFrontendInfoSnapshot {
            backend: FrontendBackendKind::LinuxDvb,
            ..px4
        };

        assert!(frontend_status_caps_for_snapshot(&px4).contains(&FrontendStatusType::DEMOD_LOCK));
        assert!(frontend_status_caps_for_snapshot(&dvb).contains(&FrontendStatusType::DEMOD_LOCK));
        assert!(!frontend_status_caps_for_snapshot(&px4).contains(&FrontendStatusType::RF_LOCK));
        assert!(frontend_status_caps_for_snapshot(&dvb).contains(&FrontendStatusType::RF_LOCK));
    }
}
