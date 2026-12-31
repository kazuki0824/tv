use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

use android_hardware_common::aidl::android::hardware::common::NativeHandle::NativeHandle;
use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
    DemuxFilterEvent::DemuxFilterEvent, DemuxFilterMediaEvent::DemuxFilterMediaEvent,
    DemuxFilterPesEvent::DemuxFilterPesEvent, DemuxFilterScIndexMask::DemuxFilterScIndexMask,
    DemuxFilterSectionEvent::DemuxFilterSectionEvent, DemuxFilterStatus::DemuxFilterStatus,
    DemuxFilterTsRecordEvent::DemuxFilterTsRecordEvent, DemuxPid::DemuxPid,
};
use binder::ParcelFileDescriptor;
use maleicacid_tuner_hal2_binder_adapter::AidlObjectKind;
use maleicacid_tuner_hal2_common::{
    fail_after_cleanup, FirstErrorCollector, HalError, HalErrorDetail, HalInternalKind,
};
use maleicacid_tuner_hal2_demux::{
    FilterStatusEvent, TsRecordEventData, RECORD_SC_TYPE_SC, RECORD_SC_TYPE_SC_AVC,
    RECORD_SC_TYPE_SC_HEVC, RECORD_SC_TYPE_SC_VVC,
};
use maleicacid_tuner_hal2_service_runtime::{
    collect_filter_callback_av_recovery_result, CallbackDeliveryFailurePhase,
    CallbackDeliveryFailureReport, ClassifiedWorkerTerminalResult,
    FilterCallbackCompletionRejection, FilterCallbackDeferError,
    FilterCallbackDeliveryDiagnosticPhase, FilterCallbackDeliveryDiagnosticRecord,
    FilterCallbackDispatchPlan, FilterEventDelivery, FilterEventDeliverySnapshot,
    FilterEventDispatcher, TunerServiceRuntime, WorkerContext, WorkerFailureClassifier,
    WorkerRuntime, WorkerTerminalResult,
};

use crate::object_handle::AidlObjectHandle;
use crate::service_context::{AidlServiceContext, SharedAidlServiceContext};

pub struct AidlFilterEventDispatcher {
    context: Weak<AidlServiceContext>,
    delay_worker: Option<WorkerRuntime<()>>,
}

enum AidlFilterCallbackDelivery {
    Event(DemuxFilterEvent),
    Status(DemuxFilterStatus),
}

impl AidlFilterEventDispatcher {
    pub fn new(context: &SharedAidlServiceContext) -> Result<Self, HalError> {
        let worker_context = Arc::downgrade(context);
        let observer_context = Arc::downgrade(context);
        let delay_worker = WorkerRuntime::spawn_observed(
            "maleicacid-filter-delay-delivery".to_string(),
            0,
            1,
            move |control| run_filter_delay_delivery(worker_context, control),
            move |terminal: &WorkerTerminalResult<()>| {
                if let ClassifiedWorkerTerminalResult::Failure { category, error } =
                    WorkerFailureClassifier::classify_terminal(
                        terminal.clone(),
                        "Filter遅延配送ワーカーがpanicしました",
                    )
                {
                    log::error!("Filter遅延配送が終了しました: 分類={category:?} エラー={error:?}");
                    if let Some(context) = observer_context.upgrade() {
                        TunerServiceRuntime::mark_shared_service_critical(
                            context.runtime().as_ref(),
                        );
                    }
                }
            },
        )
        .map_err(|error| HalError::Io {
            backend: "filter遅延配送",
            operation: "スレッド生成",
            path: None,
            errno: error.raw_os_error(),
            detail: HalErrorDetail::new(error.to_string()),
        })?;
        Ok(Self {
            context: Arc::downgrade(context),
            delay_worker: Some(delay_worker),
        })
    }

    fn without_worker(context: &SharedAidlServiceContext) -> Self {
        Self {
            context: Arc::downgrade(context),
            delay_worker: None,
        }
    }
}

impl Drop for AidlFilterEventDispatcher {
    fn drop(&mut self) {
        if let Some(worker) = self.delay_worker.as_ref() {
            worker.request_stop();
        }
    }
}

pub(crate) fn dispatch_filter_event_snapshots(
    context: &SharedAidlServiceContext,
    snapshots: Vec<FilterEventDeliverySnapshot>,
) -> Result<(), HalError> {
    if snapshots.is_empty() {
        return Ok(());
    }
    let runtime = context.runtime();
    AidlFilterEventDispatcher::without_worker(context).dispatch(&runtime, snapshots)
}

fn release_undelivered_media(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    batch: &[FilterEventDeliverySnapshot],
    mut recorded_error: Option<HalError>,
) -> Result<(), HalError> {
    let Some(media) = batch
        .iter()
        .find(|snapshot| matches!(snapshot.event(), FilterEventDelivery::Media(_)))
    else {
        return recorded_error.map_or(Ok(()), Err);
    };
    let result = (|| {
        let mut service = TunerServiceRuntime::lock_shared(runtime, "未配送AVの返却")?;
        service.discard_undelivered_filter_media_batch(batch)
    })();
    // 配送失敗とは別に、回収自体が失敗した場合だけ記録する。service lockは解放済み。
    let release_result = match result {
        Ok(()) => Ok(()),
        Err(error)
            if recorded_error
                .as_ref()
                .is_some_and(|prior| prior == &error || prior.primary_error() == &error) =>
        {
            Err(error)
        }
        Err(error) => finish_filter_callback_delivery_failure(
            context,
            runtime,
            AidlObjectHandle::new(
                AidlObjectKind::Filter,
                media.object_id(),
                media.generation(),
            ),
            CallbackDeliveryFailurePhase::RuntimePolicySkip,
            error,
        ),
    };
    // 配送側の先頭エラーと独立して実際の回収失敗を保持する。
    collect_filter_callback_av_recovery_result(release_result, &mut recorded_error);
    recorded_error.map_or(Ok(()), Err)
}

// 保留処理の先頭エラーは状態lock内で確定済み。移管先の起床失敗は別の後処理失敗として保持する。
fn wake_after_callback_defer(
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    deferred: bool,
    defer_result: Result<(), HalError>,
) -> Result<(), HalError> {
    let wake_result = if deferred {
        maleicacid_tuner_hal2_service_runtime::notify_filter_delivery_change(runtime)
    } else {
        Ok(())
    };
    match defer_result {
        Ok(()) => wake_result,
        Err(primary) => fail_after_cleanup(
            "filter callback defer failed and wake failed",
            primary,
            wake_result,
        ),
    }
}

fn finish_undelivered_length_recovery(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    handle: AidlObjectHandle,
    prior: Option<HalError>,
    recovery: Result<(), HalError>,
) -> Result<(), HalError> {
    if let Err(error) = recovery {
        // 合成結果全体を比較し、新しい起床失敗を含む結果を既報の主因だけで除外しない。
        if !prior
            .as_ref()
            .is_some_and(|previous| previous == &error || previous.primary_error() == &error)
        {
            let result = finish_filter_callback_delivery_failure(
                context,
                runtime,
                handle,
                CallbackDeliveryFailurePhase::RuntimePolicySkip,
                error,
            );
            return prior.map_or(result, Err);
        }
    }
    prior.map_or(Ok(()), Err)
}

// 未開始の長さ票はFMQのbyte列と不可分。計画・開始前の失敗でも正本の保留経路へ戻す。
// Binder開始済みと境界失効済みの票は同じservice入口で失効と判定される。
fn settle_undelivered_callbacks(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    batch: Vec<FilterEventDeliverySnapshot>,
    recorded_error: Option<HalError>,
) -> Result<(), HalError> {
    let is_length_order = |snapshot: &FilterEventDeliverySnapshot| {
        snapshot.has_callback_order()
            && matches!(
                snapshot.event(),
                FilterEventDelivery::Section { .. } | FilterEventDelivery::Pes { .. }
            )
    };
    let mut failures = FirstErrorCollector::new();
    let prior = release_undelivered_media(context, runtime, &batch, recorded_error).err();
    if let Some(first) = batch.iter().find(|snapshot| is_length_order(snapshot)) {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            first.object_id(),
            first.generation(),
        );
        let mut deferred = false;
        let result = (|| {
            let mut service = TunerServiceRuntime::lock_shared(runtime, "未配送長さ通知の保留")?;
            for snapshot in batch.into_iter().filter(is_length_order) {
                match service.defer_filter_callback_snapshot(snapshot) {
                    Ok(transferred) => deferred |= transferred,
                    Err(FilterCallbackDeferError::Failed(error)) => {
                        // 登録不整合を報告しても正本の保留移管は成立し得る。
                        deferred = true;
                        failures.push_error(error);
                    }
                    Err(FilterCallbackDeferError::ForeignOwner { snapshot, .. }) => {
                        // 同一runtimeが発行した票のみを処理する。別発行元へは移管しない。
                        let _foreign_snapshot = snapshot;
                        failures.push_error(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "同一service内のcallback保留移管で発行元が一致しません",
                        ));
                    }
                }
            }
            Ok(())
        })();
        failures.push_result(result);
        let recovery = wake_after_callback_defer(runtime, deferred, failures.into_result());
        return finish_undelivered_length_recovery(context, runtime, handle, prior, recovery);
    }
    prior.map_or(Ok(()), Err)
}

fn run_filter_delay_delivery(
    weak_context: Weak<AidlServiceContext>,
    control: WorkerContext,
) -> Result<(), HalError> {
    loop {
        if control.stop_requested() {
            return Ok(());
        }
        let Some(context) = weak_context.upgrade() else {
            return Ok(());
        };
        let runtime = context.runtime();
        let polled = {
            let mut guard =
                maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
                    runtime.as_ref(),
                    "service runtime lock poisoned while polling delayed filter events",
                )?;
            guard.poll_filter_delay_delivery()
        };
        let (snapshots, deadline) = match polled {
            Ok(batch) => batch.into_parts(),
            Err(failure) => {
                let (error, snapshots) = failure.into_parts();
                // 抽出失敗でも既に取得済みの正常な票を既存配送経路へ渡す。
                return fail_after_cleanup(
                    "filter delay extraction and committed callback delivery failed",
                    error,
                    dispatch_filter_event_snapshots(&context, snapshots),
                );
            }
        };
        if !snapshots.is_empty() {
            let _recorded_failure = dispatch_filter_event_snapshots(&context, snapshots);
            continue;
        }
        drop(runtime);
        drop(context);
        if control.stop_requested() {
            return Ok(());
        }
        control.wait_until(deadline);
    }
}

fn aidl_media_timestamp_90khz(
    is_present: bool,
    value: Option<u64>,
    field_name: &'static str,
) -> Result<i64, HalError> {
    if is_present && value.is_none() {
        return Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            format!("filter media event {field_name} presence has no value"),
        ));
    }
    let Some(value) = value else {
        return Ok(0);
    };
    if value >= (1_u64 << 33) {
        return Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            format!("filter media event {field_name} exceeds the 33-bit MPEG timestamp domain"),
        ));
    }
    i64::try_from(value).map_err(|_| {
        HalError::internal(
            HalInternalKind::InvariantViolation,
            format!("filter media event {field_name} does not fit i64"),
        )
    })
}

fn event_from_snapshot(
    snapshot: &FilterEventDeliverySnapshot,
) -> Result<AidlFilterCallbackDelivery, HalError> {
    match snapshot.event().clone() {
        FilterEventDelivery::StartId(start_id) => Ok(AidlFilterCallbackDelivery::Event(
            DemuxFilterEvent::StartId(start_id),
        )),
        FilterEventDelivery::Status(status) => {
            Ok(AidlFilterCallbackDelivery::Status(match status {
                FilterStatusEvent::DataReady => DemuxFilterStatus::DATA_READY,
                FilterStatusEvent::LowWater => DemuxFilterStatus::LOW_WATER,
                FilterStatusEvent::HighWater => DemuxFilterStatus::HIGH_WATER,
                FilterStatusEvent::Overflow => DemuxFilterStatus::OVERFLOW,
            }))
        }
        FilterEventDelivery::Media(event) => {
            let data_length = i64::try_from(event.data_length).map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter media event length does not fit i64",
                )
            })?;
            let offset = i64::try_from(event.offset).map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter media event offset does not fit i64",
                )
            })?;
            let pts = aidl_media_timestamp_90khz(
                event.metadata.is_pts_present,
                event.metadata.pts_90khz,
                "PTS",
            )?;
            let dts = aidl_media_timestamp_90khz(
                event.metadata.is_dts_present,
                event.metadata.dts_90khz,
                "DTS",
            )?;
            let av_memory = match event.event_local_file {
                Some(file) => NativeHandle {
                    fds: vec![ParcelFileDescriptor::new(file.try_clone().map_err(
                        |_| {
                            HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "event-local AV handle duplication failed",
                            )
                        },
                    )?)],
                    // JNIはintsの存在をCodec2 global INFO indexとして解釈する。
                    // 対応する有効なindexを発行しないため、int配列は空にする。
                    ints: vec![],
                },
                None => Default::default(),
            };
            Ok(AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Media(
                DemuxFilterMediaEvent {
                    streamId: i32::from(event.metadata.stream_id),
                    isPtsPresent: event.metadata.is_pts_present,
                    pts,
                    isDtsPresent: event.metadata.is_dts_present,
                    dts,
                    dataLength: data_length,
                    offset,
                    avDataId: event.data_id.0,
                    avMemory: av_memory,
                    isPesPrivateData: event.metadata.is_pes_private_data,
                    ..Default::default()
                },
            )))
        }
        FilterEventDelivery::Section {
            data_length,
            table_id,
            version,
            section_num,
        } => {
            let data_length = i64::try_from(data_length).map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter section event length does not fit i64",
                )
            })?;
            Ok(AidlFilterCallbackDelivery::Event(
                DemuxFilterEvent::Section(DemuxFilterSectionEvent {
                    tableId: table_id,
                    version,
                    sectionNum: section_num,
                    dataLength: data_length,
                    ..Default::default()
                }),
            ))
        }
        FilterEventDelivery::Pes {
            stream_id,
            data_length,
        } => {
            let data_length = i32::try_from(data_length).map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter PES event length does not fit i32",
                )
            })?;
            Ok(AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Pes(
                DemuxFilterPesEvent {
                    streamId: stream_id,
                    dataLength: data_length,
                    ..Default::default()
                },
            )))
        }
        FilterEventDelivery::RecordIndex(event) => Ok(AidlFilterCallbackDelivery::Event(
            DemuxFilterEvent::TsRecord(DemuxFilterTsRecordEvent {
                pid: DemuxPid::TPid(event.pid.to_i32_for_aidl_boundary()),
                tsIndexMask: event.ts_index_mask,
                scIndexMask: aidl_sc_index_mask_from_record_event(event),
                byteNumber: event.byte_number,
                pts: event.pts,
                firstMbInSlice: event.first_mb_in_slice,
            }),
        )),
    }
}

fn aidl_sc_index_mask_from_record_event(event: TsRecordEventData) -> DemuxFilterScIndexMask {
    match event.sc_index_type {
        RECORD_SC_TYPE_SC => DemuxFilterScIndexMask::ScIndex(event.sc_index_mask_bits),
        RECORD_SC_TYPE_SC_AVC => DemuxFilterScIndexMask::ScAvc(event.sc_index_mask_bits),
        RECORD_SC_TYPE_SC_HEVC => DemuxFilterScIndexMask::ScHevc(event.sc_index_mask_bits),
        RECORD_SC_TYPE_SC_VVC => DemuxFilterScIndexMask::ScVvc(event.sc_index_mask_bits),
        _ => DemuxFilterScIndexMask::ScIndex(0),
    }
}

fn filter_callback_diagnostic_phase(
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

fn finish_filter_callback_delivery_failure(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    handle: AidlObjectHandle,
    phase: CallbackDeliveryFailurePhase,
    primary: HalError,
) -> Result<(), HalError> {
    match TunerServiceRuntime::lock_shared(runtime, "filter callback失敗") {
        Ok(mut runtime) => runtime.finish_callback_delivery_failure_use_case(
            CallbackDeliveryFailureReport::filter(
                handle.object_id(),
                handle.generation(),
                phase,
                primary,
            ),
        ),
        Err(lock_error) => {
            let primary = maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                "filter callback失敗時のruntimeロック",
                primary,
                lock_error,
            );
            let record = FilterCallbackDeliveryDiagnosticRecord::new(
                filter_callback_diagnostic_phase(phase),
                handle.object_id(),
                handle.generation(),
                primary.clone(),
            );
            let Some(context) = context else {
                return Err(primary);
            };
            match context.record_filter_callback_delivery_failure_fallback(record) {
                Ok(()) => Err(primary),
                Err(record_error) => Err(
                    maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                        "filter callback delivery fallback diagnostic record failed",
                        primary,
                        record_error,
                    ),
                ),
            }
        }
    }
}

fn take_callback_event_batch(
    first: FilterEventDeliverySnapshot,
    pending: &mut VecDeque<FilterEventDeliverySnapshot>,
) -> Vec<FilterEventDeliverySnapshot> {
    let batchable = matches!(
        first.event(),
        FilterEventDelivery::Media(_)
            | FilterEventDelivery::Section { .. }
            | FilterEventDelivery::Pes { .. }
            | FilterEventDelivery::RecordIndex(_)
    );
    let object_id = first.object_id();
    let generation = first.generation();
    let filter_id = first.filter_id();
    let delivery_generation = first.delivery_generation();
    let mut batch = vec![first];
    if batchable {
        while pending.front().is_some_and(|next| {
            next.object_id() == object_id
                && next.generation() == generation
                && next.filter_id() == filter_id
                && next.delivery_generation() == delivery_generation
                && batch
                    .last()
                    .is_some_and(|last| last.immediately_precedes(next))
                && matches!(
                    next.event(),
                    FilterEventDelivery::Media(_)
                        | FilterEventDelivery::Section { .. }
                        | FilterEventDelivery::Pes { .. }
                        | FilterEventDelivery::RecordIndex(_)
                )
        }) {
            if let Some(next) = pending.pop_front() {
                batch.push(next);
            }
        }
    }
    batch
}

// 配送計画と保留への移管は同じservice lock内で確定し、起床通知だけを解放後に行う。
fn plan_current_callback_batch(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    handle: AidlObjectHandle,
    batch: &mut Vec<FilterEventDeliverySnapshot>,
) -> Result<FilterCallbackDispatchPlan, HalError> {
    let result: Result<FilterCallbackDispatchPlan, HalError> = (|| {
        let Some(first) = batch.first() else {
            return Ok(FilterCallbackDispatchPlan::Stale);
        };
        let mut service =
            TunerServiceRuntime::lock_shared(runtime.as_ref(), "filter callback配送計画")?;
        let plan = service.plan_filter_callback_dispatch(first)?;
        if matches!(plan, FilterCallbackDispatchPlan::Deferred) {
            // 途中で失敗しても未処理の票を呼出し元の未配送回収に残す。
            let mut remaining = std::mem::take(batch).into_iter();
            let mut deferred = false;
            let mut failures = FirstErrorCollector::new();
            while let Some(event) = remaining.next() {
                match service.defer_filter_callback_snapshot(event) {
                    Ok(transferred) => deferred |= transferred,
                    Err(error) => {
                        let primary = match error {
                            FilterCallbackDeferError::Failed(error) => {
                                deferred = true;
                                error
                            }
                            FilterCallbackDeferError::ForeignOwner { snapshot, .. } => {
                                // 別発行元の票は未処理の回収経路へ残す。
                                batch.push(*snapshot);
                                HalError::internal(
                                    HalInternalKind::InvariantViolation,
                                    "同一service内のcallback保留移管で発行元が一致しません",
                                )
                            }
                        };
                        batch.extend(remaining);
                        failures.push_error(primary);
                        break;
                    }
                }
            }
            let defer_result = failures.into_result();
            drop(service);
            wake_after_callback_defer(runtime, deferred, defer_result)?;
        }
        Ok(plan)
    })();
    match result {
        Err(primary) => {
            // 初回計画も再計画も同じ入口で一度だけ記録する。runtime lockは既に解放済み。
            finish_filter_callback_delivery_failure(
                context,
                runtime,
                handle,
                CallbackDeliveryFailurePhase::RuntimePolicySkip,
                primary.clone(),
            )?;
            Err(primary)
        }
        Ok(plan) => Ok(plan),
    }
}

// 同一設定でstartIdだけが置換された場合は、FMQに対応する通知を失わない。
// 明示的なflush/closeで順序票が失効した場合は従来どおり破棄する。
fn retry_current_callback_batch(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    handle: AidlObjectHandle,
    mut batch: Vec<FilterEventDeliverySnapshot>,
    pending: &mut VecDeque<FilterEventDeliverySnapshot>,
) -> Result<(), HalError> {
    // 置換済み・配送済みstartIdは再送しない。通常通知だけが順序票を保持する。
    if !batch
        .first()
        .is_some_and(|first| first.has_callback_order())
    {
        return settle_undelivered_callbacks(context, runtime, batch, None);
    }
    match plan_current_callback_batch(context, runtime, handle, &mut batch) {
        Ok(FilterCallbackDispatchPlan::Stale) => {
            settle_undelivered_callbacks(context, runtime, batch, None)
        }
        Ok(FilterCallbackDispatchPlan::Deferred) => Ok(()),
        Ok(plan) => {
            for event in batch.into_iter().rev() {
                pending.push_front(event);
            }
            if let FilterCallbackDispatchPlan::StartId(start) = plan {
                pending.push_front(start);
            }
            Ok(())
        }
        Err(error) => settle_undelivered_callbacks(context, runtime, batch, Some(error)),
    }
}

// この配送経路はruntimeから取得したpermitを同じruntimeへ返す。
// 完了不能なら通常のBinder失敗と同じくpermitのDropで試行を終了する。
fn finish_rejected_issuer_callback(rejection: FilterCallbackCompletionRejection) -> HalError {
    let error = rejection.error().clone();
    drop(rejection.permit);
    error
}

// Binder呼出し前の失敗が終端となるのは、受付済みの試行がまだ有効な場合だけ。
// 並行configureで置換された通常通知は配送計画を再評価する。
fn fail_before_callback_call(
    context: Option<&SharedAidlServiceContext>,
    runtime: &Arc<Mutex<TunerServiceRuntime>>,
    handle: AidlObjectHandle,
    permit: maleicacid_tuner_hal2_service_runtime::FilterCallbackDeliveryPermit,
    batch: Vec<FilterEventDeliverySnapshot>,
    pending: &mut VecDeque<FilterEventDeliverySnapshot>,
) -> Result<(), HalError> {
    let begun =
        TunerServiceRuntime::lock_shared(runtime.as_ref(), "filter callback failure authority")
            .and_then(|service| {
                service
                    .fail_filter_callback_before_call(permit)
                    .map_err(finish_rejected_issuer_callback)
            });
    match begun {
        Ok(true) => settle_undelivered_callbacks(context, runtime, batch, None),
        Ok(false) => retry_current_callback_batch(context, runtime, handle, batch, pending),
        Err(primary) => {
            // 開始前失敗の精算自体に失敗した場合も、未記録のruntime障害として扱う。
            let recorded = finish_filter_callback_delivery_failure(
                context,
                runtime,
                handle,
                CallbackDeliveryFailurePhase::RuntimePolicySkip,
                primary.clone(),
            )
            .and(Err::<(), _>(primary));
            settle_undelivered_callbacks(context, runtime, batch, recorded.err())
        }
    }
}

impl FilterEventDispatcher for AidlFilterEventDispatcher {
    fn wake(&self) -> Result<(), HalError> {
        let worker = self.delay_worker.as_ref().ok_or(HalError::NotInitialized {
            resource: "Filter delay worker",
        })?;
        // 起床と終了確定の同期はWorkerRuntimeが所有し、ここでは二重判定しない。
        worker.wake()
    }

    fn dispatch(
        &self,
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        snapshots: Vec<FilterEventDeliverySnapshot>,
    ) -> Result<(), HalError> {
        let mut failure = None;
        let mut collect = |result| collect_filter_callback_av_recovery_result(result, &mut failure);
        let mut pending: VecDeque<_> = snapshots.into();
        while let Some(snapshot) = pending.pop_front() {
            let handle = AidlObjectHandle::new(
                AidlObjectKind::Filter,
                snapshot.object_id(),
                snapshot.generation(),
            );
            // startIdとstatusは単独配送。通常eventは同一Filter/世代の連続分だけ集約する。
            let mut batch = take_callback_event_batch(snapshot, &mut pending);
            let context = self.context.upgrade();
            let plan = plan_current_callback_batch(context.as_ref(), runtime, handle, &mut batch);
            match plan {
                Ok(FilterCallbackDispatchPlan::Ready) => {}
                Ok(FilterCallbackDispatchPlan::StartId(start)) => {
                    for event in batch.into_iter().rev() {
                        pending.push_front(event);
                    }
                    pending.push_front(start);
                    continue;
                }
                Ok(FilterCallbackDispatchPlan::Deferred) => continue,
                Ok(FilterCallbackDispatchPlan::Stale) => {
                    collect(settle_undelivered_callbacks(
                        context.as_ref(),
                        runtime,
                        batch,
                        None,
                    ));
                    continue;
                }
                Err(error) => {
                    collect(settle_undelivered_callbacks(
                        context.as_ref(),
                        runtime,
                        batch,
                        Some(error),
                    ));
                    continue;
                }
            }
            // 同じFilterのcallback開始を直列化する権限。待機にもBinderにもservice lockを持たない。
            let mut permit =
                match TunerServiceRuntime::begin_filter_callback_delivery(runtime, &batch[0]) {
                    Ok(Some(permit)) => permit,
                    Ok(None) => {
                        collect(retry_current_callback_batch(
                            context.as_ref(),
                            runtime,
                            handle,
                            batch,
                            &mut pending,
                        ));
                        continue;
                    }
                    Err(primary) => {
                        let recorded = finish_filter_callback_delivery_failure(
                            context.as_ref(),
                            runtime,
                            handle,
                            CallbackDeliveryFailurePhase::RuntimePolicySkip,
                            primary,
                        );
                        collect(settle_undelivered_callbacks(
                            context.as_ref(),
                            runtime,
                            batch,
                            recorded.err(),
                        ));
                        continue;
                    }
                };
            let Some(context) = context else {
                collect(Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "AIDL service context is not available for filter callback delivery",
                )));
                collect(fail_before_callback_call(
                    None,
                    runtime,
                    handle,
                    permit,
                    batch,
                    &mut pending,
                ));
                continue;
            };
            let callback = match context.filter_callback_for_owner(handle) {
                Ok(Some(callback)) => Ok(callback),
                Ok(None) => Err(HalError::callback_failed(
                    "IFilterCallback.onFilterEvent",
                    "filter callback artifact is not registered",
                )),
                Err(error) => Err(error.into_hal_error("IFilterCallback.onFilterEvent")),
            };
            let callback = match callback {
                Ok(callback) => callback,
                Err(primary) => {
                    collect(finish_filter_callback_delivery_failure(
                        Some(&context),
                        runtime,
                        handle,
                        CallbackDeliveryFailurePhase::CallbackArtifactLookup,
                        primary,
                    ));
                    collect(fail_before_callback_call(
                        Some(&context),
                        runtime,
                        handle,
                        permit,
                        batch,
                        &mut pending,
                    ));
                    continue;
                }
            };
            let mut callback_events = Vec::new();
            let mut callback_status = None;
            let requires_complete_batch = matches!(
                batch[0].event(),
                FilterEventDelivery::StartId(_)
                    | FilterEventDelivery::Section { .. }
                    | FilterEventDelivery::Pes { .. }
            );
            let mut required_failure = None;
            batch.retain(|snapshot| {
                if required_failure.is_some() {
                    return true;
                }
                match event_from_snapshot(snapshot) {
                    Ok(AidlFilterCallbackDelivery::Event(event)) => callback_events.push(event),
                    Ok(AidlFilterCallbackDelivery::Status(status)) => {
                        callback_status = Some(status)
                    }
                    Err(primary) if requires_complete_batch => {
                        required_failure = Some(primary);
                    }
                    Err(primary) => {
                        // 独立したMedia/Recordの変換失敗は従来の項目別回収契約を維持する。
                        // まとめて扱う必要があるのはバイト長通知だけ。
                        collect(release_undelivered_media(
                            Some(&context),
                            runtime,
                            std::slice::from_ref(snapshot),
                            None,
                        ));
                        collect(finish_filter_callback_delivery_failure(
                            Some(&context),
                            runtime,
                            handle,
                            CallbackDeliveryFailurePhase::EventConversion,
                            primary,
                        ));
                        return false;
                    }
                }
                true
            });
            if let Some(primary) = required_failure {
                collect(finish_filter_callback_delivery_failure(
                    Some(&context),
                    runtime,
                    handle,
                    CallbackDeliveryFailurePhase::EventConversion,
                    primary,
                ));
                collect(fail_before_callback_call(
                    Some(&context),
                    runtime,
                    handle,
                    permit,
                    batch,
                    &mut pending,
                ));
                continue;
            }
            // artifact取得とevent変換の間にflush等が確定しても旧eventを開始しない。
            let ready =
                TunerServiceRuntime::lock_shared(runtime.as_ref(), "filter callback開始直前")
                    .and_then(|service| match batch.first() {
                        Some(first) if first.has_callback_order() => {
                            service.begin_filter_callback_batch_call(&mut permit, &batch)
                        }
                        Some(_) => service.begin_filter_callback_delivery_call(&mut permit),
                        None => Ok(false),
                    });
            match ready {
                Ok(true) => {}
                Ok(false) => {
                    drop(permit);
                    collect(retry_current_callback_batch(
                        Some(&context),
                        runtime,
                        handle,
                        batch,
                        &mut pending,
                    ));
                    continue;
                }
                Err(primary) => {
                    let recorded = finish_filter_callback_delivery_failure(
                        Some(&context),
                        runtime,
                        handle,
                        CallbackDeliveryFailurePhase::RuntimePolicySkip,
                        primary,
                    );
                    collect(settle_undelivered_callbacks(
                        Some(&context),
                        runtime,
                        batch,
                        recorded.err(),
                    ));
                    continue;
                }
            }
            let operation = if callback_status.is_some() {
                "IFilterCallback.onFilterStatus"
            } else {
                "IFilterCallback.onFilterEvent"
            };
            let delivery_result = match callback_status {
                Some(status) => callback.onFilterStatus(status),
                None if !callback_events.is_empty() => callback.onFilterEvent(&callback_events),
                None => continue,
            };
            if let Err(error) = delivery_result {
                let primary =
                    HalError::callback_failed(operation, format!("binder failure: {error:?}"));
                collect(finish_filter_callback_delivery_failure(
                    Some(&context),
                    runtime,
                    handle,
                    CallbackDeliveryFailurePhase::BinderDelivery,
                    primary,
                ));
                continue;
            }
            {
                let commit_result = TunerServiceRuntime::lock_shared(
                    runtime.as_ref(),
                    "filter callback配送の確定中にservice runtimeのロックが汚染されました",
                )
                .and_then(|mut runtime| {
                    runtime
                        .commit_filter_callback_delivery(permit)
                        .map_err(finish_rejected_issuer_callback)
                });
                if let Err(error) = commit_result {
                    collect(finish_filter_callback_delivery_failure(
                        Some(&context),
                        runtime,
                        handle,
                        CallbackDeliveryFailurePhase::PostDeliveryCommit,
                        error,
                    ));
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_binder_adapter::{AidlObjectGeneration, AidlObjectId};
    use maleicacid_tuner_hal2_demux::{AvDataId, AvMediaEventDescriptor, AvMediaEventMetadata};

    #[test]
    fn deferred_callback_wake_failure_preserves_first_error_and_distinct_diagnostic() {
        use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::IFilterCallback::{
            BnFilterCallback, IFilterCallback,
        };
        use binder::{BinderFeatures, Interface};
        use maleicacid_tuner_hal2_demux::{FilterOpenType, OpenFilterRequest};
        use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlMethodCall};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct SilentFilterCallback;
        impl Interface for SilentFilterCallback {}
        impl IFilterCallback for SilentFilterCallback {
            fn onFilterEvent(&self, _events: &[DemuxFilterEvent]) -> binder::Result<()> {
                Ok(())
            }

            fn onFilterStatus(&self, _status: DemuxFilterStatus) -> binder::Result<()> {
                Ok(())
            }
        }

        struct WakeProbe {
            error: Option<HalError>,
            calls: AtomicUsize,
        }
        impl FilterEventDispatcher for WakeProbe {
            fn wake(&self) -> Result<(), HalError> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.error.clone().map_or(Ok(()), Err)
            }

            fn dispatch(
                &self,
                _runtime: &Arc<Mutex<TunerServiceRuntime>>,
                _snapshots: Vec<FilterEventDeliverySnapshot>,
            ) -> Result<(), HalError> {
                panic!("保留移管では直接配送しない")
            }
        }

        let defer_error =
            HalError::internal(HalInternalKind::InvariantViolation, "Filter保留移管失敗");
        let wake_error = HalError::internal(HalInternalKind::InvariantViolation, "Filter起床失敗");
        let prior_error = HalError::internal(HalInternalKind::InvariantViolation, "既報の配送失敗");

        for transfer in [false, true] {
            for prior in [None, Some(defer_error.clone()), Some(prior_error.clone())] {
                for defer_failed in [false, true] {
                    for wake_failed in [false, true] {
                        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                        let probe = Arc::new(WakeProbe {
                            error: wake_failed.then(|| wake_error.clone()),
                            calls: AtomicUsize::new(0),
                        });
                        runtime
                            .lock()
                            .unwrap()
                            .install_filter_event_dispatcher(probe.clone())
                            .unwrap();
                        let context =
                            AidlServiceContext::from_shared_runtime_for_test(Arc::clone(&runtime));

                        // 実際の公開child openとcallback登録を通し、診断時に
                        // callbackの不健康化を受理できる生存ownerを用意する。
                        let demux = runtime
                            .lock()
                            .unwrap()
                            .root_open_txn()
                            .open_demux_root_object(AidlMethodCall::PublicApi {
                                object: AidlObjectKind::Tuner,
                                api: AidlApi::TunerOpenDemux,
                            })
                            .unwrap();
                        let callback = BnFilterCallback::new_binder(
                            SilentFilterCallback,
                            BinderFeatures::default(),
                        );
                        let _filter = crate::child_object_open::open_filter_child_for_owner_object_with_request_builder(
                            &context,
                            AidlObjectHandle::new(AidlObjectKind::Demux, demux.object_id(), demux.generation()),
                            || Ok(OpenFilterRequest {
                                open_type: FilterOpenType::TsSection,
                                buffer_size: 4096,
                                callback_present: true,
                            }),
                            &callback,
                        ).unwrap();
                        let filter = runtime
                            .lock()
                            .unwrap()
                            .runtime_object_diagnostic_snapshots()
                            .into_iter()
                            .find(|entry| entry.object_kind() == AidlObjectKind::Filter)
                            .unwrap();
                        let handle = AidlObjectHandle::new(
                            AidlObjectKind::Filter,
                            filter.object_id(),
                            filter.generation(),
                        );
                        assert!(context.filter_callback_for_owner(handle).unwrap().is_some());

                        if let Some(error) = prior.clone() {
                            assert_eq!(
                                finish_filter_callback_delivery_failure(
                                    Some(&context),
                                    &runtime,
                                    handle,
                                    CallbackDeliveryFailurePhase::RuntimePolicySkip,
                                    error.clone(),
                                ),
                                Err(error),
                            );
                        }
                        let defer_result = if defer_failed {
                            Err(defer_error.clone())
                        } else {
                            Ok(())
                        };
                        let recovery = wake_after_callback_defer(&runtime, transfer, defer_result);
                        let wake_failed = transfer && wake_failed;
                        let expected = match (defer_failed, wake_failed) {
                            (false, false) => Ok(()),
                            (false, true) => Err(wake_error.clone()),
                            (true, false) => Err(defer_error.clone()),
                            (true, true) => Err(HalError::composed_failure(
                                "filter callback defer failed and wake failed",
                                defer_error.clone(),
                                wake_error.clone(),
                            )),
                        };
                        assert_eq!(probe.calls.load(Ordering::Relaxed), usize::from(transfer));
                        assert_eq!(recovery, expected);
                        let result = finish_undelivered_length_recovery(
                            Some(&context),
                            &runtime,
                            handle,
                            prior.clone(),
                            recovery,
                        );
                        assert_eq!(result, prior.clone().map_or_else(|| expected.clone(), Err));
                        let diagnostics = context
                            .filter_callback_delivery_diagnostic_snapshot()
                            .unwrap();
                        let records = diagnostics.records();
                        let before = usize::from(prior.is_some());
                        if let Some(error) = prior.as_ref() {
                            assert_eq!(&records[0].error, error);
                        }
                        let new_record = (defer_failed || wake_failed)
                            && !(prior.as_ref() == Some(&defer_error)
                                && defer_failed
                                && !wake_failed);
                        assert_eq!(records.len(), before + usize::from(new_record));
                        if new_record {
                            let record = &records[before];
                            let error = expected.unwrap_err();
                            assert_eq!(record.error, error);
                            assert_eq!(record.object_id, handle.object_id());
                            assert_eq!(record.generation, handle.generation());
                            assert_eq!(
                                record.phase,
                                FilterCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn post_delivery_commit_failure_survives_runtime_poison_in_fallback_diagnostics() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let context = AidlServiceContext::from_shared_runtime_for_test(Arc::clone(&runtime));
        let poisoned = Arc::clone(&runtime);
        assert!(std::thread::spawn(move || {
            let _guard = poisoned.lock().unwrap();
            panic!("状態確定時のpoisonを注入");
        })
        .join()
        .is_err());
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(31),
            AidlObjectGeneration(4),
        );
        let primary = HalError::internal(HalInternalKind::InvariantViolation, "startId確定失敗");
        let error = finish_filter_callback_delivery_failure(
            Some(&context),
            &runtime,
            handle,
            CallbackDeliveryFailurePhase::PostDeliveryCommit,
            primary.clone(),
        )
        .unwrap_err();
        assert_eq!(error.primary_error(), &primary);
        assert_eq!(
            error.cleanup_error(),
            Some(&HalError::ServiceRuntimeLockPoisoned {
                operation: "filter callback失敗",
            })
        );
        let snapshot = context
            .filter_callback_delivery_diagnostic_snapshot()
            .unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(
            snapshot.records()[0].phase,
            FilterCallbackDeliveryDiagnosticPhase::PostDeliveryCommit
        );
        assert_eq!(snapshot.records()[0].object_id, handle.object_id());
        assert_eq!(snapshot.records()[0].generation, handle.generation());
        assert_eq!(snapshot.records()[0].error, error);
        assert!(runtime.is_poisoned());
    }

    #[test]
    fn initial_callback_plan_failure_is_recorded_once_but_stale_is_not() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let context = AidlServiceContext::from_shared_runtime_for_test(Arc::clone(&runtime));
        let event = || {
            snapshot(FilterEventDelivery::Pes {
                stream_id: 0xe0,
                data_length: 12,
            })
        };

        // 発行済み順序票を持たない通常通知はStale。診断対象ではない。
        dispatch_filter_event_snapshots(&context, vec![event()]).unwrap();
        assert!(context
            .filter_callback_delivery_diagnostic_snapshot()
            .unwrap()
            .records()
            .is_empty());

        let poisoned = Arc::clone(&runtime);
        assert!(std::thread::spawn(move || {
            let _guard = poisoned.lock().unwrap();
            panic!("配送計画時のpoisonを注入");
        })
        .join()
        .is_err());
        let error = dispatch_filter_event_snapshots(&context, vec![event()]).unwrap_err();
        let diagnostics = context
            .filter_callback_delivery_diagnostic_snapshot()
            .unwrap();
        assert_eq!(diagnostics.records().len(), 1);
        let record = &diagnostics.records()[0];
        assert_eq!(record.object_id, AidlObjectId(1));
        assert_eq!(record.generation, AidlObjectGeneration(2));
        assert_eq!(
            record.phase,
            FilterCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting
        );
        assert_eq!(record.error, error);

        // 計画失敗に加えてMedia回収ロックも失敗した場合は、別の回収エラーだけ追加記録する。
        let media = snapshot(FilterEventDelivery::Media(AvMediaEventDescriptor {
            data_id: AvDataId(7),
            offset: 0,
            data_length: 188,
            metadata: AvMediaEventMetadata::default(),
            event_local_file: None,
        }));
        assert!(dispatch_filter_event_snapshots(&context, vec![media]).is_err());
        let diagnostics = context
            .filter_callback_delivery_diagnostic_snapshot()
            .unwrap();
        assert_eq!(diagnostics.records().len(), 3);
        assert_eq!(diagnostics.records()[1].error, error);
        assert_eq!(
            diagnostics.records()[2].error.primary_error(),
            &HalError::ServiceRuntimeLockPoisoned {
                operation: "未配送AVの返却"
            },
        );
    }

    #[test]
    fn projected_av_batch_keeps_later_recovery_failure_in_delivery_and_diagnostics() {
        use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::IFilterCallback::{
            BnFilterCallback, IFilterCallback,
        };
        use binder::{BinderFeatures, Interface};
        use maleicacid_tuner_hal2_demux::{
            AvHandleReleaseDescriptor, FilterOpenType, OpenFilterRequest,
        };
        use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlMethodCall};
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn av_recovery_count(error: &HalError) -> usize {
            match error {
                HalError::AvBackingFailure { .. } => 1,
                HalError::ComposedFailure {
                    primary, cleanup, ..
                } => av_recovery_count(primary) + av_recovery_count(cleanup),
                _ => 0,
            }
        }
        fn check_av_recovery(error: &HalError, expected: &HalError, missing: bool) {
            fn actual(error: &HalError) -> Option<&HalError> {
                match error {
                    HalError::AvBackingFailure { .. } => Some(error),
                    HalError::ComposedFailure {
                        primary, cleanup, ..
                    } => actual(primary).or_else(|| actual(cleanup)),
                    _ => None,
                }
            }
            assert_eq!(actual(error), missing.then_some(expected));
            assert_eq!(av_recovery_count(error), usize::from(missing));
        }

        struct PesProbe(Arc<AtomicUsize>);
        impl Interface for PesProbe {}
        impl IFilterCallback for PesProbe {
            fn onFilterEvent(&self, events: &[DemuxFilterEvent]) -> binder::Result<()> {
                self.0.fetch_add(
                    events
                        .iter()
                        .filter(|event| matches!(event, DemuxFilterEvent::Pes(_)))
                        .count(),
                    Ordering::Relaxed,
                );
                Ok(())
            }

            fn onFilterStatus(&self, _status: DemuxFilterStatus) -> binder::Result<()> {
                Ok(())
            }
        }

        for replan in [false, true] {
            for fault in 0..3 {
                for missing in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let context =
                        AidlServiceContext::from_shared_runtime_for_test(Arc::clone(&runtime));
                    let demux = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_demux_root_object(AidlMethodCall::PublicApi {
                            object: AidlObjectKind::Tuner,
                            api: AidlApi::TunerOpenDemux,
                        })
                        .unwrap();
                    let demux_id = i32::try_from(
                        runtime
                            .lock()
                            .unwrap()
                            .runtime_object_diagnostic_snapshots()
                            .into_iter()
                            .find(|entry| entry.object_id() == demux.object_id())
                            .unwrap()
                            .public_runtime_id()
                            .0,
                    )
                    .unwrap();
                    let calls = Arc::new(AtomicUsize::new(0));
                    let callback = BnFilterCallback::new_binder(
                        PesProbe(Arc::clone(&calls)),
                        BinderFeatures::default(),
                    );
                    let open = |open_type| {
                        crate::child_object_open::open_filter_child_for_owner_object_with_request_builder(
                        &context, AidlObjectHandle::new(AidlObjectKind::Demux, demux.object_id(), demux.generation()),
                        || Ok(OpenFilterRequest { open_type, buffer_size: 4096, callback_present: true }), &callback,
                    ).unwrap()
                    };
                    let audio = open(FilterOpenType::TsAudio);
                    let healthy = open(FilterOpenType::TsPes);
                    let audio_id = audio.getId().unwrap();
                    let healthy_id = healthy.getId().unwrap();
                    let snapshots = runtime
                        .lock()
                        .unwrap()
                        .project_callback_audio_batch_for_test(demux_id, audio_id, healthy_id);
                    let (mut media, healthy_events): (Vec<_>, Vec<_>) = snapshots
                        .into_iter()
                        .partition(|snapshot| snapshot.filter_id() == audio_id);
                    media.retain(|snapshot| {
                        matches!(snapshot.event(), FilterEventDelivery::Media(_))
                    });
                    assert_eq!(media.len(), 4);
                    assert!(media
                        .windows(2)
                        .all(|pair| pair[0].immediately_precedes(&pair[1])));
                    let handle = AidlObjectHandle::new(
                        AidlObjectKind::Filter,
                        media[0].object_id(),
                        media[0].generation(),
                    );
                    if replan {
                        assert!(matches!(
                            plan_current_callback_batch(
                                Some(&context),
                                &runtime,
                                handle,
                                &mut media
                            )
                            .unwrap(),
                            FilterCallbackDispatchPlan::Ready
                                | FilterCallbackDispatchPlan::StartId(_)
                        ));
                    }
                    {
                        let mut service = runtime.lock().unwrap();
                        for (index, snapshot) in media.iter().enumerate() {
                            if missing == Some(index)
                                || (missing == Some(4) && matches!(index, 0 | 3))
                            {
                                let FilterEventDelivery::Media(event) = snapshot.event() else {
                                    panic!("実Media配送票であること");
                                };
                                service
                                    .release_filter_av_handle_for_any_lifecycle(
                                        handle.object_id(),
                                        handle.generation(),
                                        AvHandleReleaseDescriptor::Empty,
                                        event.data_id.0,
                                    )
                                    .unwrap();
                            }
                        }
                        match fault {
                            0 => {
                                service
                                    .unregister_aidl_object_after_registration_failure_for_test(
                                        handle.object_id(),
                                        handle.generation(),
                                    )
                                    .unwrap();
                            }
                            1 => service.substitute_filter_registry_owner_for_test(
                                audio_id,
                                Some(i32::MAX),
                            ),
                            _ => service.substitute_filter_registry_owner_for_test(audio_id, None),
                        }
                    }
                    let error = if replan {
                        let mut pending = VecDeque::from(healthy_events);
                        let result = retry_current_callback_batch(
                            Some(&context),
                            &runtime,
                            handle,
                            media,
                            &mut pending,
                        );
                        dispatch_filter_event_snapshots(&context, pending.into()).unwrap();
                        result.unwrap_err()
                    } else {
                        media.extend(healthy_events);
                        dispatch_filter_event_snapshots(&context, media).unwrap_err()
                    };
                    let expected_av = HalError::AvBackingFailure {
                        filter_id: Some(audio_id),
                    };
                    check_av_recovery(&error, &expected_av, missing.is_some());
                    let expected_primary = match fault {
                        0 => HalError::invalid_state(
                            maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                            "未配送AVのobjectがありません",
                        ),
                        1 => HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "live filter demux is missing",
                        ),
                        _ => HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "live filter registry entry is missing during callback delivery",
                        ),
                    };
                    assert_eq!(error.primary_error(), &expected_primary);
                    let diagnostics = context
                        .filter_callback_delivery_diagnostic_snapshot()
                        .unwrap();
                    let records = diagnostics.records();
                    // 診断記録後のunhealthy化も実失敗し得る。既存の会計診断は残し、
                    // AV回収失敗はその手前の既存診断に一度だけ保持する。
                    let expected_count = match fault {
                        0 => 2,
                        1 => 4,
                        _ => 2 + 2 * usize::from(missing.is_some()),
                    };
                    assert_eq!(records.len(), expected_count);
                    assert_eq!(records[0].error.primary_error(), &expected_primary);
                    if fault == 0 {
                        check_av_recovery(&records[0].error, &expected_av, missing.is_some());
                    } else if fault == 1 {
                        check_av_recovery(&records[2].error, &expected_av, missing.is_some());
                    } else if missing.is_some() {
                        assert_eq!(records[2].error, expected_av);
                    }
                    assert_eq!(
                        records
                            .iter()
                            .map(|record| av_recovery_count(&record.error))
                            .sum::<usize>(),
                        usize::from(missing.is_some())
                    );
                    for (index, record) in records.iter().enumerate() {
                        assert_eq!(record.object_id, handle.object_id());
                        assert_eq!(record.generation, handle.generation());
                        assert_eq!(
                            record.phase,
                            if index % 2 == 0 {
                                FilterCallbackDeliveryDiagnosticPhase::CallbackRegistryAccounting
                            } else {
                                FilterCallbackDeliveryDiagnosticPhase::RuntimeCallbackAccounting
                            }
                        );
                    }
                    assert_eq!(
                        runtime
                            .lock()
                            .unwrap()
                            .active_av_allocations_for_test(demux_id, audio_id),
                        0
                    );
                    assert_eq!(calls.load(Ordering::Relaxed), 1);
                }
            }
        }
    }

    #[test]
    fn previously_recorded_recovery_error_is_not_repeated() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let context = AidlServiceContext::from_shared_runtime_for_test(Arc::clone(&runtime));
        let media = snapshot(FilterEventDelivery::Media(AvMediaEventDescriptor {
            data_id: AvDataId(7),
            offset: 0,
            data_length: 188,
            metadata: AvMediaEventMetadata::default(),
            event_local_file: None,
        }));
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            media.object_id(),
            media.generation(),
        );
        let expected = maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle;
        let error = HalError::invalid_state(expected, "未配送AVのobjectがありません");
        let recorded = finish_filter_callback_delivery_failure(
            Some(&context),
            &runtime,
            handle,
            CallbackDeliveryFailurePhase::RuntimePolicySkip,
            error.clone(),
        )
        .unwrap_err();
        let before = context
            .filter_callback_delivery_diagnostic_snapshot()
            .unwrap()
            .records()
            .len();
        assert_eq!(
            release_undelivered_media(Some(&context), &runtime, &[media], Some(recorded.clone())),
            Err(recorded)
        );
        assert_eq!(
            context
                .filter_callback_delivery_diagnostic_snapshot()
                .unwrap()
                .records()
                .len(),
            before
        );
    }

    fn snapshot(event: FilterEventDelivery) -> FilterEventDeliverySnapshot {
        FilterEventDeliverySnapshot::for_aidl_test(
            AidlObjectId(1),
            AidlObjectGeneration(2),
            3,
            event,
        )
    }

    #[test]
    fn delayed_events_batch_without_crossing_start_id_or_status() {
        let snapshots = vec![
            snapshot(FilterEventDelivery::StartId(8)),
            snapshot(FilterEventDelivery::Section {
                data_length: 30,
                table_id: 0x42,
                version: 1,
                section_num: 0,
            }),
            snapshot(FilterEventDelivery::Pes {
                stream_id: 0xe0,
                data_length: 70,
            }),
            snapshot(FilterEventDelivery::Status(FilterStatusEvent::DataReady)),
            snapshot(FilterEventDelivery::Section {
                data_length: 50,
                table_id: 0x42,
                version: 1,
                section_num: 0,
            }),
        ];
        let mut pending: VecDeque<_> = snapshots.into();
        let mut batches = Vec::new();
        while let Some(first) = pending.pop_front() {
            batches.push(take_callback_event_batch(first, &mut pending));
        }
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            [1, 2, 1, 1]
        );
        assert!(matches!(
            batches[0][0].event(),
            FilterEventDelivery::StartId(8)
        ));
        assert!(matches!(
            batches[2][0].event(),
            FilterEventDelivery::Status(FilterStatusEvent::DataReady)
        ));
        let converted = batches
            .remove(1)
            .into_iter()
            .map(|snapshot| event_from_snapshot(&snapshot))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(converted.len(), 2);
        assert!(converted
            .iter()
            .all(|event| matches!(event, AidlFilterCallbackDelivery::Event(_))));
    }

    #[test]
    fn regular_event_batch_respects_filter_and_aidl_generation() {
        let first = snapshot(FilterEventDelivery::Section {
            data_length: 10,
            table_id: 0x42,
            version: 1,
            section_num: 0,
        });
        let second = snapshot(FilterEventDelivery::Section {
            data_length: 20,
            table_id: 0x42,
            version: 1,
            section_num: 0,
        });
        let different_filter = FilterEventDeliverySnapshot::for_aidl_test(
            AidlObjectId(1),
            AidlObjectGeneration(2),
            4,
            FilterEventDelivery::Section {
                data_length: 30,
                table_id: 0x42,
                version: 1,
                section_num: 0,
            },
        );
        let different_generation = FilterEventDeliverySnapshot::for_aidl_test(
            AidlObjectId(1),
            AidlObjectGeneration(3),
            3,
            FilterEventDelivery::Section {
                data_length: 40,
                table_id: 0x42,
                version: 1,
                section_num: 0,
            },
        );
        let mut pending = vec![first, second, different_filter, different_generation]
            .into_iter()
            .collect::<VecDeque<_>>();
        let mut batches = Vec::new();
        while let Some(first) = pending.pop_front() {
            batches.push(take_callback_event_batch(first, &mut pending));
        }
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1, 1]);
    }

    #[test]
    fn event_local_av_handle_does_not_supply_invalid_codec2_global_info_index() {
        let file = std::fs::File::open("/dev/null").unwrap();
        let event = AvMediaEventDescriptor {
            data_id: AvDataId(7),

            offset: 0,
            data_length: 188,
            metadata: AvMediaEventMetadata::default(),
            event_local_file: Some(file),
        };
        let result = event_from_snapshot(&snapshot(FilterEventDelivery::Media(event))).unwrap();
        let AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Media(media)) = result else {
            panic!("AV snapshot must become a media event");
        };
        assert_eq!(media.avMemory.fds.len(), 1);
        assert!(media.avMemory.ints.is_empty());
    }

    #[test]
    fn media_section_and_pes_snapshots_keep_delivery_lengths() {
        let media = event_from_snapshot(&snapshot(FilterEventDelivery::Media(
            AvMediaEventDescriptor {
                data_id: AvDataId(7),

                offset: 12,
                data_length: 188,
                metadata: AvMediaEventMetadata::default(),
                event_local_file: None,
            },
        )))
        .unwrap();
        assert!(matches!(
            media,
            AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Media(DemuxFilterMediaEvent {
                avDataId: 7,
                offset: 12,
                dataLength: 188,
                ..
            }))
        ));

        let section = event_from_snapshot(&snapshot(FilterEventDelivery::Section {
            data_length: 64,
            table_id: 200,
            version: 17,
            section_num: 3,
        }))
        .unwrap();
        assert!(matches!(
            section,
            AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Section(DemuxFilterSectionEvent {
                dataLength: 64,
                tableId: 200,
                version: 17,
                sectionNum: 3,
                ..
            }))
        ));

        let pes = event_from_snapshot(&snapshot(FilterEventDelivery::Pes {
            stream_id: 256,
            data_length: 1024,
        }))
        .unwrap();
        assert!(matches!(
            pes,
            AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Pes(DemuxFilterPesEvent {
                streamId: 256,
                dataLength: 1024,
                ..
            }))
        ));
    }

    #[test]
    fn start_id_snapshot_projects_to_the_start_id_union_variant() {
        let delivery = event_from_snapshot(&snapshot(FilterEventDelivery::StartId(7))).unwrap();
        assert!(matches!(
            delivery,
            AidlFilterCallbackDelivery::Event(DemuxFilterEvent::StartId(7))
        ));
    }

    fn projected_media_event(
        metadata: AvMediaEventMetadata,
    ) -> Result<DemuxFilterMediaEvent, HalError> {
        match event_from_snapshot(&snapshot(FilterEventDelivery::Media(
            AvMediaEventDescriptor {
                data_id: AvDataId(7),

                offset: 12,
                data_length: 188,
                metadata,
                event_local_file: None,
            },
        )))? {
            AidlFilterCallbackDelivery::Event(DemuxFilterEvent::Media(event)) => Ok(event),
            _ => panic!("media snapshot must project to a media event"),
        }
    }

    #[test]
    fn media_event_preserves_explicit_pes_pts() {
        let event = projected_media_event(AvMediaEventMetadata::from_pes(
            0xe0,
            Some(90_001),
            None,
            false,
        ))
        .unwrap();

        assert_eq!(event.streamId, 0xe0);
        assert!(event.isPtsPresent);
        assert_eq!(event.pts, 90_001);
        assert!(!event.isDtsPresent);
        assert_eq!(event.dts, 0);
    }

    #[test]
    fn media_event_preserves_explicit_pes_pts_and_dts() {
        let event = projected_media_event(AvMediaEventMetadata::from_pes(
            0xe0,
            Some(180_001),
            Some(90_001),
            false,
        ))
        .unwrap();

        assert_eq!(event.streamId, 0xe0);
        assert!(event.isPtsPresent);
        assert_eq!(event.pts, 180_001);
        assert!(event.isDtsPresent);
        assert_eq!(event.dts, 90_001);
    }

    #[test]
    fn media_event_preserves_legal_pes_timestamp_absence() {
        let event =
            projected_media_event(AvMediaEventMetadata::from_pes(0xc0, None, None, false)).unwrap();

        assert_eq!(event.streamId, 0xc0);
        assert!(!event.isPtsPresent);
        assert_eq!(event.pts, 0);
        assert!(!event.isDtsPresent);
        assert_eq!(event.dts, 0);
    }

    #[test]
    fn media_event_keeps_non_header_authoritative_pts_provenance() {
        let event = projected_media_event(AvMediaEventMetadata {
            stream_id: 0xc0,
            is_pts_present: false,
            pts_90khz: Some(270_001),
            is_dts_present: false,
            dts_90khz: None,
            is_pes_private_data: false,
        })
        .unwrap();

        assert_eq!(event.streamId, 0xc0);
        assert!(!event.isPtsPresent);
        assert_eq!(event.pts, 270_001);
    }

    #[test]
    fn media_event_preserves_authoritative_pes_private_data_presence() {
        let event =
            projected_media_event(AvMediaEventMetadata::from_pes(0xe0, None, None, true)).unwrap();

        assert!(event.isPesPrivateData);
    }

    #[test]
    fn filter_status_snapshots_map_to_aidl_status_callbacks() {
        for (status, expected) in [
            (FilterStatusEvent::DataReady, DemuxFilterStatus::DATA_READY),
            (FilterStatusEvent::LowWater, DemuxFilterStatus::LOW_WATER),
            (FilterStatusEvent::HighWater, DemuxFilterStatus::HIGH_WATER),
            (FilterStatusEvent::Overflow, DemuxFilterStatus::OVERFLOW),
        ] {
            let delivery =
                event_from_snapshot(&snapshot(FilterEventDelivery::Status(status))).unwrap();
            assert!(matches!(
                delivery,
                AidlFilterCallbackDelivery::Status(actual) if actual == expected
            ));
        }
    }
}
