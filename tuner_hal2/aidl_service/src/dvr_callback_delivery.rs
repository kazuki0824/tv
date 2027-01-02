#[cfg(test)]
use std::sync::Mutex;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
    IDvrCallback::IDvrCallback, PlaybackStatus::PlaybackStatus, RecordStatus::RecordStatus,
};
use binder::Strong;
use maleicacid_tuner_hal2_binder_adapter::{AidlObjectGeneration, AidlObjectId};
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, fail_after_cleanup, HalError, HalErrorDetail, HalInternalKind,
};
use maleicacid_tuner_hal2_demux::DvrStatusEvent;
use maleicacid_tuner_hal2_service_runtime::{
    CallbackDeliveryFailurePhase, CallbackDeliveryFailureReport, CapabilitySnapshot,
    ClassifiedWorkerTerminalResult, DvrNotifierStart, DvrNotifierWorker,
    DvrPostCommitNotificationDiagnosticRecord, DvrPostCommitNotificationFailureKind,
    DvrPostCommitNotificationPhase, DvrStatusNotifierCleanupDiagnosticRecord,
    DvrStatusPollSnapshot, ObjectArtifactCleanupCommand, ObjectCloseCleanupFailure,
    TunerServiceRuntime, WorkerBodyCompletionObservation, WorkerFailureClassifier,
    WorkerReaperRelease, WorkerRuntime, WorkerRuntimeOwnerFailure, WorkerRuntimeSupervisor,
    WorkerRuntimeSupervisorAction, WorkerRuntimeSupervisorActiveEntry,
    WorkerRuntimeSupervisorReapingEntry, WorkerRuntimeSupervisorStartDisposition,
    WorkerRuntimeSupervisorStartOperation, WorkerRuntimeSupervisorStopDisposition,
    WorkerTerminalResult,
};

use crate::filter_callback_delivery::dispatch_filter_event_snapshots;
use crate::object_handle::AidlObjectHandle;
use crate::service_context::{SharedAidlServiceContext, SharedTunerRuntime};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct DvrStatusNotifierKey {
    object_id: i64,
    generation: u64,
}

impl DvrStatusNotifierKey {
    fn new(handle: AidlObjectHandle) -> Self {
        Self {
            object_id: handle.object_id().0,
            generation: handle.generation().0,
        }
    }
}

pub(crate) struct DvrStatusNotifier {
    worker: DvrNotifierWorker,
}

struct DvrStatusNotifierReaperJob {
    key: DvrStatusNotifierKey,
    handle: AidlObjectHandle,
    notifier: DvrStatusNotifier,
    transferred_at: Instant,
    deadline_reported: bool,
    restart_requested: bool,
    transfer_reason: DvrStatusNotifierTransferReason,
}

impl WorkerRuntimeSupervisorActiveEntry for DvrStatusNotifier {
    fn supervisor_body_completion(&self) -> WorkerBodyCompletionObservation {
        self.worker.observe_body_completion()
    }

    fn supervisor_request_stop(&self) {
        self.worker.request_stop();
    }
}

struct DvrStatusNotifierStartOperation {
    context: SharedAidlServiceContext,
    handle: AidlObjectHandle,
    supervisor: Weak<DvrStatusNotifierSupervisor>,
}

impl WorkerRuntimeSupervisorStartOperation<DvrStatusNotifier> for DvrStatusNotifierStartOperation {
    fn start(self) -> Result<DvrStatusNotifier, HalError> {
        spawn_dvr_status_notifier(&self.context, self.handle, self.supervisor)
    }
}

impl DvrStatusNotifierReaperJob {
    fn from_supervisor_transfer(
        key: DvrStatusNotifierKey,
        notifier: DvrStatusNotifier,
        transfer_reason: DvrStatusNotifierTransferReason,
    ) -> Self {
        Self {
            key,
            handle: AidlObjectHandle::new(
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
                AidlObjectId(key.object_id),
                AidlObjectGeneration(key.generation),
            ),
            notifier,
            transferred_at: Instant::now(),
            deadline_reported: false,
            restart_requested: false,
            transfer_reason,
        }
    }
}

impl WorkerRuntimeSupervisorReapingEntry<DvrStatusNotifierKey, DvrStatusNotifier>
    for DvrStatusNotifierReaperJob
{
    type DeadlineTarget = AidlObjectHandle;

    fn from_terminal(key: DvrStatusNotifierKey, active: DvrStatusNotifier) -> Self {
        Self::from_supervisor_transfer(key, active, DvrStatusNotifierTransferReason::WorkerTerminal)
    }

    fn from_stop(key: DvrStatusNotifierKey, active: DvrStatusNotifier) -> Self {
        Self::from_supervisor_transfer(key, active, DvrStatusNotifierTransferReason::Stop)
    }

    fn from_reset(key: DvrStatusNotifierKey, active: DvrStatusNotifier) -> Self {
        Self::from_supervisor_transfer(key, active, DvrStatusNotifierTransferReason::Reset)
    }

    fn supervisor_is_finished(
        &self,
        deadline: Option<Instant>,
    ) -> Result<bool, WorkerRuntimeOwnerFailure> {
        self.notifier.worker.is_finished_by(deadline)
    }

    fn supervisor_set_restart_requested(&mut self, requested: bool) -> bool {
        std::mem::replace(&mut self.restart_requested, requested) != requested
    }

    fn supervisor_deadline_reported(&self) -> bool {
        self.deadline_reported
    }

    fn supervisor_mark_deadline_reported(&mut self) {
        self.deadline_reported = true;
    }

    fn supervisor_transferred_at(&self) -> Instant {
        self.transferred_at
    }

    fn supervisor_deadline_target(&self) -> Self::DeadlineTarget {
        self.handle
    }
}

impl maleicacid_tuner_hal2_service_runtime::WorkerRuntimeSupervisorReapingEvidence
    for DvrStatusNotifierReaperJob
{
    type Evidence = maleicacid_tuner_hal2_service_runtime::DvrNotifierStopIdentity;

    fn supervisor_reaping_evidence(&self) -> Self::Evidence {
        self.notifier.worker.stop_identity()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DvrStatusNotifierTransferReason {
    Stop,
    Reset,
    WorkerTerminal,
}

pub(crate) struct DvrStatusNotifierSupervisor {
    runtime: WorkerRuntimeSupervisor<
        DvrStatusNotifierKey,
        DvrStatusNotifier,
        DvrStatusNotifierReaperJob,
    >,
}

impl DvrStatusNotifierSupervisor {
    pub(crate) fn from_snapshot(snapshot: CapabilitySnapshot) -> Self {
        Self {
            runtime: WorkerRuntime::supervisor(
                snapshot.cleanup_reaper_capacity,
                Duration::from_millis(snapshot.worker_reaper_deadline_ms),
            ),
        }
    }

    fn start_or_request_restart(
        self: &Arc<Self>,
        context: &SharedAidlServiceContext,
        handle: AidlObjectHandle,
    ) -> Result<(), HalError> {
        if let Some(terminal) = self.runtime.worker_terminal_result()? {
            mark_dvr_notifier_service_critical(context);
            return Err(
                match WorkerFailureClassifier::classify_terminal(
                    terminal,
                    "DVR通知回収ワーカーがpanicしたか、終了待ちに失敗しました",
                ) {
                    ClassifiedWorkerTerminalResult::Failure { error, .. } => error,
                    ClassifiedWorkerTerminalResult::Normal(())
                    | ClassifiedWorkerTerminalResult::StopRequested => HalError::cleanup_failed(
                        "DVR通知回収ワーカー",
                        "回収ワーカーは既に終了しています",
                    ),
                },
            );
        }
        let key = DvrStatusNotifierKey::new(handle);
        match self.runtime.start_supervised(
            key,
            DvrStatusNotifierStartOperation {
                context: Arc::clone(context),
                handle,
                supervisor: Arc::downgrade(self),
            },
        )? {
            WorkerRuntimeSupervisorStartDisposition::Started
            | WorkerRuntimeSupervisorStartDisposition::Active
            | WorkerRuntimeSupervisorStartDisposition::ReapingPending => Ok(()),
            WorkerRuntimeSupervisorStartDisposition::StartPending => Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "DVR状態通知ワーカーの開始処理が完了していません",
            )),
        }
    }

    fn signal_stop(
        &self,
        handle: AidlObjectHandle,
        try_only: bool,
    ) -> Result<Option<WorkerRuntimeSupervisorStopDisposition>, HalError> {
        let key = DvrStatusNotifierKey::new(handle);
        if try_only {
            self.runtime.try_request_supervised_stop(key)
        } else {
            self.runtime.request_supervised_stop(key).map(Some)
        }
    }

    fn signal_all_for_reset(&self) -> Result<(), HalError> {
        self.runtime.request_supervised_reset()
    }
}

fn dvr_status_event_to_hal_callback(
    callback: &Strong<dyn IDvrCallback>,
    event: DvrStatusEvent,
) -> binder::Result<()> {
    match event {
        DvrStatusEvent::RecordDataReady => callback.onRecordStatus(RecordStatus::DATA_READY),
        DvrStatusEvent::RecordLowWater => callback.onRecordStatus(RecordStatus::LOW_WATER),
        DvrStatusEvent::RecordHighWater => callback.onRecordStatus(RecordStatus::HIGH_WATER),
        DvrStatusEvent::RecordOverflow => callback.onRecordStatus(RecordStatus::OVERFLOW),
        DvrStatusEvent::PlaybackSpaceEmpty => {
            callback.onPlaybackStatus(PlaybackStatus::SPACE_EMPTY)
        }
        DvrStatusEvent::PlaybackSpaceAlmostEmpty => {
            callback.onPlaybackStatus(PlaybackStatus::SPACE_ALMOST_EMPTY)
        }
        DvrStatusEvent::PlaybackSpaceAlmostFull => {
            callback.onPlaybackStatus(PlaybackStatus::SPACE_ALMOST_FULL)
        }
        DvrStatusEvent::PlaybackSpaceFull => callback.onPlaybackStatus(PlaybackStatus::SPACE_FULL),
    }
}

#[derive(Clone, Debug)]
enum DvrCallbackArtifactLookup {
    Present,
    Missing,
    StoreFailure(HalError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DvrStatusCallbackDeliveryOutcome {
    Delivered,
    ArtifactMissing,
    StoreFailure,
    BinderFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DvrCallbackNotifierAvailability {
    Available,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DvrStatusNotificationPreflight {
    Ready,
    NotStarted,
    CallbackMissing,
    CallbackUnhealthy,
    StatusReportingDisabled,
}

impl DvrStatusNotificationPreflight {
    fn should_skip_delivery(self) -> bool {
        !matches!(self, Self::Ready)
    }
}

fn dvr_callback_artifact_lookup(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    delivery_context: &'static str,
) -> DvrCallbackArtifactLookup {
    match context.dvr_callback_for_owner(handle) {
        Ok(Some(_)) => DvrCallbackArtifactLookup::Present,
        Ok(None) => DvrCallbackArtifactLookup::Missing,
        Err(error) => {
            DvrCallbackArtifactLookup::StoreFailure(error.into_hal_error(delivery_context))
        }
    }
}

fn poll_dvr_status_snapshot(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
) -> Result<DvrStatusPollSnapshot, HalError> {
    let guard = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
        runtime.as_ref(),
        "DVR状態の照会中にservice runtimeのロックが汚染されました",
    )?;
    guard.dvr_status_poll_snapshot_for_aidl_object(handle.object_id(), handle.generation())
}

fn dvr_status_metadata_snapshot(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
) -> Result<DvrStatusPollSnapshot, HalError> {
    let guard = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
        runtime.as_ref(),
        "DVR状態メタデータの照会中にservice runtimeのロックが汚染されました",
    )?;
    guard.dvr_status_metadata_snapshot_for_aidl_object(handle.object_id(), handle.generation())
}

pub fn is_playback_dvr(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<bool, HalError> {
    dvr_status_metadata_snapshot(&context.runtime(), handle).map(|snapshot| snapshot.is_playback)
}

// 消費・起床の失敗でも確定済みFilter eventの直接配送を試行する。
// 配送失敗は既存Filter callback診断に記録され、消費・wake失敗と混同しない。
fn wake_and_dispatch_playback_filter_events(
    consume_result: Result<(), HalError>,
    wake: impl FnOnce() -> Result<(), HalError>,
    dispatch: impl FnOnce() -> Result<(), HalError>,
) -> Result<(), HalError> {
    let wake_result = wake();
    let _recorded_delivery_failure = dispatch();
    match consume_result {
        Ok(()) => wake_result,
        Err(primary) => fail_after_cleanup(
            "Playback consume failed and Filter wake failed",
            primary,
            wake_result,
        ),
    }
}

fn consume_playback_dvr_once(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<(), HalError> {
    let runtime = context.runtime();
    let (events, consume_result) = match TunerServiceRuntime::consume_playback_dvr_for_object(
        &runtime,
        handle.object_id(),
        handle.generation(),
    ) {
        Ok(batch) => {
            let (snapshots, _) = batch.into_parts();
            (snapshots, Ok(()))
        }
        Err(failure) => {
            let (error, snapshots) = failure.into_parts();
            (snapshots, Err(error))
        }
    };
    wake_and_dispatch_playback_filter_events(
        consume_result,
        || maleicacid_tuner_hal2_service_runtime::notify_filter_delivery_change(&runtime),
        || dispatch_filter_event_snapshots(context, events),
    )
}

fn record_dvr_artifact_lookup_failure(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    dvr_phase: DvrPostCommitNotificationPhase,
    primary: HalError,
) {
    record_dvr_callback_delivery_failure(
        context,
        handle,
        CallbackDeliveryFailurePhase::CallbackArtifactLookup,
        dvr_phase,
        primary,
    );
}

fn dvr_status_notification_preflight(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    snapshot: &DvrStatusPollSnapshot,
    dvr_phase: DvrPostCommitNotificationPhase,
    delivery_context: &'static str,
) -> Result<DvrStatusNotificationPreflight, HalError> {
    if !snapshot.started {
        return Ok(DvrStatusNotificationPreflight::NotStarted);
    }
    if !snapshot.callback_present {
        record_dvr_artifact_lookup_failure(
            context,
            handle,
            dvr_phase,
            HalError::callback_failed(delivery_context, "DVR callbackが登録されていません"),
        );
        return Ok(DvrStatusNotificationPreflight::CallbackMissing);
    }
    if snapshot.callback_unhealthy {
        record_dvr_callback_delivery_failure(
            context,
            handle,
            CallbackDeliveryFailurePhase::RuntimePolicySkip,
            dvr_phase,
            HalError::callback_failed(delivery_context, "DVR callbackは利用できない状態です"),
        );
        return Ok(DvrStatusNotificationPreflight::CallbackUnhealthy);
    }
    if !snapshot.status_reporting_enabled {
        record_dvr_callback_delivery_failure(
            context,
            handle,
            CallbackDeliveryFailurePhase::RuntimePolicySkip,
            dvr_phase,
            HalError::callback_failed(delivery_context, "DVR状態通知は無効です"),
        );
        return Ok(DvrStatusNotificationPreflight::StatusReportingDisabled);
    }
    Ok(DvrStatusNotificationPreflight::Ready)
}

fn dvr_callback_notifier_availability(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<DvrCallbackNotifierAvailability, HalError> {
    match dvr_callback_artifact_lookup(context, handle, "IDvrCallback.notifier_preflight") {
        DvrCallbackArtifactLookup::Present => Ok(DvrCallbackNotifierAvailability::Available),
        DvrCallbackArtifactLookup::Missing => {
            record_dvr_callback_delivery_failure(
                context,
                handle,
                CallbackDeliveryFailurePhase::NotifierPreflight,
                DvrPostCommitNotificationPhase::StatusNotifierStart,
                HalError::callback_failed(
                    "IDvrCallback.notifier_preflight",
                    "notifier起動前にDVR callback artifactが見つかりません",
                ),
            );
            Ok(DvrCallbackNotifierAvailability::Unavailable)
        }
        DvrCallbackArtifactLookup::StoreFailure(error) => {
            record_dvr_callback_delivery_failure(
                context,
                handle,
                CallbackDeliveryFailurePhase::NotifierPreflight,
                DvrPostCommitNotificationPhase::StatusNotifierStart,
                error,
            );
            Ok(DvrCallbackNotifierAvailability::Unavailable)
        }
    }
}

fn record_dvr_callback_delivery_failure(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    phase: CallbackDeliveryFailurePhase,
    dvr_phase: DvrPostCommitNotificationPhase,
    primary: HalError,
) {
    let finish_result = (|| -> Result<(), HalError> {
        let runtime = context.runtime();
        let mut guard = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "DVR callback配送失敗の完了処理中にservice runtimeのロックが汚染されました",
        )?;
        if phase == CallbackDeliveryFailurePhase::PostCommitNotification {
            guard.finish_dvr_post_commit_notification_failure_use_case(
                handle.object_id(),
                handle.generation(),
                dvr_phase,
                primary.clone(),
            )
        } else {
            guard.finish_callback_delivery_failure_use_case(CallbackDeliveryFailureReport::dvr(
                handle.object_id(),
                handle.generation(),
                phase,
                dvr_phase,
                primary.clone(),
            ))
        }
    })();
    if let Err(accounting_error) = finish_result {
        record_post_commit_accounting_failure_fallback(
            context,
            handle,
            dvr_phase,
            DvrPostCommitNotificationFailureKind::CallbackRegistryAccounting,
            primary,
            "確定後のDVR callback配送記録に失敗しました",
            accounting_error,
        );
    }
}

fn record_post_commit_accounting_failure_fallback(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    phase: DvrPostCommitNotificationPhase,
    failure_kind: DvrPostCommitNotificationFailureKind,
    primary: HalError,
    accounting_context: &'static str,
    accounting_error: HalError,
) {
    let fallback_error =
        compose_primary_cleanup_failure(accounting_context, primary, accounting_error);
    let fallback_record_result = context.record_dvr_post_commit_notification_diagnostic_fallback(
        DvrPostCommitNotificationDiagnosticRecord::new(
            phase,
            failure_kind,
            handle.object_id(),
            handle.generation(),
            fallback_error,
        ),
    );
    let Ok(()) = fallback_record_result else {
        // 記録失敗は既存storeのcounterへ計上済み。ここで診断処理を終え、
        // commit済みの公開結果を取り消したり、同じ失敗を二重計上したりしない。
        return;
    };
}

fn record_dvr_status_notifier_lifecycle_outcome(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    record: DvrStatusNotifierCleanupDiagnosticRecord,
) {
    let phase = record.phase();
    if let Err(error) = context.record_dvr_status_notifier_cleanup_diagnostic(record) {
        record_post_commit_accounting_failure_fallback(
            context,
            handle,
            phase,
            DvrPostCommitNotificationFailureKind::NotifierCleanup,
            error,
            "DVR status notifierのライフサイクル診断に失敗しました",
            HalError::cleanup_failed(
                "DVR status notifierのライフサイクル診断",
                "録画に失敗しました",
            ),
        );
    }
}

fn record_superseded_dvr_notifier_cleanup_failure(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    primary: HalError,
) {
    record_dvr_callback_delivery_failure(
        context,
        handle,
        CallbackDeliveryFailurePhase::NotifierCleanup,
        DvrPostCommitNotificationPhase::StatusNotifierStop,
        primary,
    );
}

pub fn record_dvr_notifier_cleanup_outcome(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    phase: DvrPostCommitNotificationPhase,
    outcome: Result<(), HalError>,
) {
    let Err(primary) = outcome else {
        return;
    };
    record_dvr_callback_delivery_failure(
        context,
        handle,
        CallbackDeliveryFailurePhase::NotifierCleanup,
        phase,
        primary,
    );
}

fn deliver_dvr_status_event(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    event: DvrStatusEvent,
    delivery_context: &'static str,
    dvr_phase: DvrPostCommitNotificationPhase,
) -> Result<DvrStatusCallbackDeliveryOutcome, HalError> {
    let callback = match context.dvr_callback_for_owner(handle) {
        Ok(Some(callback)) => callback,
        Ok(None) => {
            record_dvr_artifact_lookup_failure(
                context,
                handle,
                dvr_phase,
                HalError::callback_failed(
                    delivery_context,
                    "DVR callback artifactが見つかりません",
                ),
            );
            return Ok(DvrStatusCallbackDeliveryOutcome::ArtifactMissing);
        }
        Err(error) => {
            let primary = error.into_hal_error(delivery_context);
            record_dvr_artifact_lookup_failure(context, handle, dvr_phase, primary);
            return Ok(DvrStatusCallbackDeliveryOutcome::StoreFailure);
        }
    };
    if let Err(error) = dvr_status_event_to_hal_callback(&callback, event) {
        let primary = HalError::callback_failed(
            delivery_context,
            format!("Binder呼び出しに失敗しました: {error:?}"),
        );
        record_dvr_callback_delivery_failure(
            context,
            handle,
            CallbackDeliveryFailurePhase::BinderDelivery,
            dvr_phase,
            primary,
        );
        return Ok(DvrStatusCallbackDeliveryOutcome::BinderFailure);
    }
    Ok(DvrStatusCallbackDeliveryOutcome::Delivered)
}

fn dvr_status_notifier_loop(
    context: SharedAidlServiceContext,
    handle: AidlObjectHandle,
    cancel: maleicacid_tuner_hal2_service_runtime::WorkerContext,
) -> Result<(), HalError> {
    let runtime = context.runtime();
    let initial_snapshot = dvr_status_metadata_snapshot(&runtime, handle)?;
    let mut callback_delivery_active = false;
    if initial_snapshot.callback_present && initial_snapshot.status_reporting_enabled {
        let initial_preflight = dvr_status_notification_preflight(
            &context,
            handle,
            &initial_snapshot,
            DvrPostCommitNotificationPhase::StatusNotifierRuntimeFailure,
            "IDvrCallback.poll_status.initial",
        )?;
        callback_delivery_active = !initial_preflight.should_skip_delivery();
    }
    loop {
        if cancel.stop_requested() {
            return Ok(());
        }
        if initial_snapshot.is_playback {
            consume_playback_dvr_once(&context, handle)?;
        }
        let snapshot = poll_dvr_status_snapshot(&runtime, handle)?;
        if !snapshot.started {
            return Ok(());
        }
        if callback_delivery_active {
            let preflight = dvr_status_notification_preflight(
                &context,
                handle,
                &snapshot,
                DvrPostCommitNotificationPhase::StatusNotifierRuntimeFailure,
                "IDvrCallback.poll_status.terminal",
            )?;
            callback_delivery_active = !preflight.should_skip_delivery();
        }
        if callback_delivery_active {
            if let Some(event) = snapshot.event {
                let delivery_outcome = deliver_dvr_status_event(
                    &context,
                    handle,
                    event,
                    "IDvrCallback.poll_status",
                    DvrPostCommitNotificationPhase::StatusNotifierRuntimeFailure,
                )?;
                match delivery_outcome {
                    DvrStatusCallbackDeliveryOutcome::Delivered => {}
                    DvrStatusCallbackDeliveryOutcome::ArtifactMissing
                    | DvrStatusCallbackDeliveryOutcome::StoreFailure
                    | DvrStatusCallbackDeliveryOutcome::BinderFailure => {
                        callback_delivery_active = false;
                    }
                }
            }
        }
        if !snapshot.is_playback && !callback_delivery_active {
            return Ok(());
        }
        let interval_ms = if snapshot.interval_ms == 0 {
            10
        } else {
            snapshot.interval_ms
        };
        cancel.wait_until(Some(
            Instant::now()
                .checked_add(Duration::from_millis(interval_ms))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "DVR状態通知の期限が上限を超えました",
                    )
                })?,
        ));
    }
}

fn run_dvr_status_notifier_with_terminal_diagnostic(
    context: SharedAidlServiceContext,
    handle: AidlObjectHandle,
    cancel: maleicacid_tuner_hal2_service_runtime::WorkerContext,
) -> Result<(), HalError> {
    let terminal_error = match dvr_status_notifier_loop(Arc::clone(&context), handle, cancel) {
        Ok(()) => {
            record_dvr_status_notifier_lifecycle_outcome(
                &context,
                handle,
                DvrStatusNotifierCleanupDiagnosticRecord::WorkerTerminal {
                    object_id: handle.object_id(),
                    generation: handle.generation(),
                    terminal: ClassifiedWorkerTerminalResult::Normal(()),
                },
            );
            return Ok(());
        }
        Err(error) => error,
    };
    record_dvr_status_notifier_lifecycle_outcome(
        &context,
        handle,
        DvrStatusNotifierCleanupDiagnosticRecord::WorkerTerminal {
            object_id: handle.object_id(),
            generation: handle.generation(),
            terminal: WorkerFailureClassifier::classify_terminal(
                WorkerTerminalResult::RuntimeFailure(terminal_error.clone()),
                "DVR状態通知ワーカーがpanicしました",
            ),
        },
    );
    record_dvr_callback_delivery_failure(
        &context,
        handle,
        CallbackDeliveryFailurePhase::NotifierTerminal,
        DvrPostCommitNotificationPhase::StatusNotifierRuntimeFailure,
        terminal_error.clone(),
    );
    Err(terminal_error)
}

pub fn record_dvr_post_commit_notification_outcome(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    phase: DvrPostCommitNotificationPhase,
    outcome: Result<(), HalError>,
) {
    let Err(primary) = outcome else {
        return;
    };
    record_dvr_callback_delivery_failure(
        context,
        handle,
        CallbackDeliveryFailurePhase::PostCommitNotification,
        phase,
        primary,
    );
}

pub fn deliver_started_dvr_status(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<(), HalError> {
    let runtime = context.runtime();
    let snapshot = poll_dvr_status_snapshot(&runtime, handle)?;
    if !snapshot.started {
        return Ok(());
    }
    if !snapshot.callback_present || !snapshot.status_reporting_enabled {
        return Ok(());
    }
    let preflight = dvr_status_notification_preflight(
        context,
        handle,
        &snapshot,
        DvrPostCommitNotificationPhase::InitialStatusDelivery,
        "IDvrCallback.start_status",
    )?;
    if preflight.should_skip_delivery() {
        return Ok(());
    }
    let Some(event) = snapshot.event else {
        return Ok(());
    };
    match deliver_dvr_status_event(
        context,
        handle,
        event,
        "IDvrCallback.start_status",
        DvrPostCommitNotificationPhase::InitialStatusDelivery,
    )? {
        DvrStatusCallbackDeliveryOutcome::Delivered
        | DvrStatusCallbackDeliveryOutcome::ArtifactMissing
        | DvrStatusCallbackDeliveryOutcome::StoreFailure
        | DvrStatusCallbackDeliveryOutcome::BinderFailure => Ok(()),
    }
}

fn spawn_dvr_status_notifier(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    supervisor: Weak<DvrStatusNotifierSupervisor>,
) -> Result<DvrStatusNotifier, HalError> {
    let runtime = context.runtime();
    let registration = {
        let mut runtime = TunerServiceRuntime::lock_shared(&runtime, "DVR通知workerの登録")?;
        DvrNotifierStart::register(&mut runtime, handle.object_id(), handle.generation())?
    };
    let thread_context = Arc::clone(context);
    let worker = match registration.spawn(
        format!(
            "tuner-hal2-dvr-status-{}-{}",
            handle.object_id().0,
            handle.generation().0
        ),
        move |cancel| {
            run_dvr_status_notifier_with_terminal_diagnostic(thread_context, handle, cancel)
        },
        move || {
            if let Some(supervisor) = supervisor.upgrade() {
                supervisor.runtime.notify_worker();
            }
        },
    ) {
        Ok(worker) => worker,
        Err((error, registration)) => {
            let primary = HalError::Io {
                backend: "DVR状態通知",
                operation: "スレッド生成",
                path: None,
                errno: error.raw_os_error(),
                detail: HalErrorDetail::new(error.to_string()),
            };
            if let Err(error) =
                TunerServiceRuntime::lock_shared(&runtime, "DVR通知worker開始取消し")
                    .and_then(|mut runtime| registration.cancel_unstarted(&mut runtime))
            {
                return Err(compose_primary_cleanup_failure(
                    "DVR通知worker開始失敗",
                    primary,
                    error,
                ));
            }
            return Err(primary);
        }
    };
    Ok(DvrStatusNotifier { worker })
}

fn dvr_notifier_owner_generation_is_fenced(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> bool {
    let runtime = context.runtime();
    let Ok(runtime) = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
        &runtime,
        "DVR通知所有者世代",
    ) else {
        return false;
    };
    // metadata照会の失敗はDVR backend欠損やregistry不整合でも起きる。
    // ownerの世代/lifecycleだけを正本として、非Liveを明示的に確認する。
    use maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition;
    match maleicacid_tuner_hal2_service_runtime::aidl_object_cleanup_disposition(
        &runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
    ) {
        Ok(
            AidlObjectCleanupDisposition::Stale
            | AidlObjectCleanupDisposition::Closed
            | AidlObjectCleanupDisposition::Quarantined
            | AidlObjectCleanupDisposition::QuarantineAwaitingReport
            | AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
            | AidlObjectCleanupDisposition::QuarantineSupervised,
        ) => true,
        Ok(AidlObjectCleanupDisposition::RequiresIsolation) => {
            // 進行中のcloseが既に世代を遮断している。物理回収の結果はそのownerが確定する。
            maleicacid_tuner_hal2_service_runtime::related_cleanup_recovery_owners_use_case(
                &runtime,
                handle.object_id(),
                handle.generation(),
            )
            .is_ok_and(|owners| owners.into_iter().any(|(_, _, _, active)| active))
        }
        Ok(AidlObjectCleanupDisposition::NoCleanupPending) | Err(_) => false,
    }
}

fn mark_dvr_notifier_service_critical(context: &SharedAidlServiceContext) {
    let runtime = context.runtime();
    maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::mark_shared_service_critical(
        &runtime,
    );
}

fn record_dvr_notifier_cleanup_control_failure(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    error: HalError,
) {
    // この入口は診断専用。ownerのfence不成立とcleanup enqueue失敗は
    // 各正本入口が別途判定する。
    record_superseded_dvr_notifier_cleanup_failure(context, handle, error);
}

fn fence_dvr_notifier_owner_after_cleanup_failure(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) {
    if dvr_notifier_owner_generation_is_fenced(context, handle) {
        return;
    }
    if let Err(status) = crate::object_runtime::drop_leak_object(context, handle) {
        record_dvr_notifier_cleanup_control_failure(
            context,
            handle,
            HalError::cleanup_failed(
                "DVR notifier owner fencing",
                format!("Drop漏れ検出後の後片付けに失敗しました: {status:?}"),
            ),
        );
        if !dvr_notifier_owner_generation_is_fenced(context, handle) {
            mark_dvr_notifier_service_critical(context);
        }
        return;
    }
    if !dvr_notifier_owner_generation_is_fenced(context, handle) {
        record_dvr_notifier_cleanup_control_failure(
            context,
            handle,
            HalError::cleanup_failed(
                "DVR notifier owner fencing",
                "Drop後の後片付け後もowner世代が有効です",
            ),
        );
        mark_dvr_notifier_service_critical(context);
    }
}

fn enqueue_cleanup_retry_after_notifier_reap(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) {
    use maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition;
    match context.cleanup_retry_disposition(handle) {
        Ok(AidlObjectCleanupDisposition::RequiresIsolation) => {
            if let Err(error) = context.enqueue_cleanup_retry(handle) {
                // enqueueの正本所有者が既に全体停止の必要性を判定する。
                record_dvr_notifier_cleanup_control_failure(context, handle, error);
            }
        }
        Ok(
            AidlObjectCleanupDisposition::Stale
            | AidlObjectCleanupDisposition::Closed
            | AidlObjectCleanupDisposition::NoCleanupPending,
        ) => {}
        Ok(AidlObjectCleanupDisposition::Quarantined) => {
            // 世代fenceだけでは物理回収義務の所在を証明できない。
            record_dvr_notifier_cleanup_control_failure(
                context,
                handle,
                HalError::cleanup_failed(
                    "DVR notifier cleanup",
                    "隔離済みobjectの物理回収完了を証明できません",
                ),
            );
            if !dvr_notifier_owner_generation_is_fenced(context, handle) {
                mark_dvr_notifier_service_critical(context);
            }
        }
        Ok(
            AidlObjectCleanupDisposition::QuarantineAwaitingReport
            | AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
            | AidlObjectCleanupDisposition::QuarantineSupervised,
        ) => {
            // 未完の物理回収義務は既存の隔離ownerが保持する。
            // 報告待ち・Supervisor移管中は回収失敗ではない。
            if !dvr_notifier_owner_generation_is_fenced(context, handle) {
                record_dvr_notifier_cleanup_control_failure(
                    context,
                    handle,
                    HalError::cleanup_failed(
                        "DVR notifier cleanup",
                        "隔離済みobjectのowner世代をfenceできません",
                    ),
                );
                mark_dvr_notifier_service_critical(context);
            }
        }
        Err(error) => {
            record_dvr_notifier_cleanup_control_failure(context, handle, error);
            mark_dvr_notifier_service_critical(context);
        }
    }
}

fn finish_reaped_dvr_status_notifier(
    context: Option<SharedAidlServiceContext>,
    job: DvrStatusNotifierReaperJob,
) {
    let handle = job.handle;
    let restart_requested = job.restart_requested;
    let (terminal, join_completion) = job.notifier.worker.join(|error| {
        if let Some(context) = context.as_ref() {
            record_dvr_notifier_cleanup_control_failure(context, handle, error);
        }
    });
    let cleanup_result = match &terminal {
        ClassifiedWorkerTerminalResult::Normal(())
        | ClassifiedWorkerTerminalResult::StopRequested => Ok(()),
        ClassifiedWorkerTerminalResult::Failure { error, .. } => Err(error.clone()),
    };
    let Some(context) = context else {
        return;
    };
    let record = if restart_requested {
        DvrStatusNotifierCleanupDiagnosticRecord::SupersedeCleanup {
            object_id: AidlObjectId(job.key.object_id),
            generation: AidlObjectGeneration(job.key.generation),
            terminal,
        }
    } else {
        match job.transfer_reason {
            DvrStatusNotifierTransferReason::Stop => {
                DvrStatusNotifierCleanupDiagnosticRecord::ReaperCompletion {
                    object_id: AidlObjectId(job.key.object_id),
                    generation: AidlObjectGeneration(job.key.generation),
                    terminal,
                }
            }
            DvrStatusNotifierTransferReason::Reset => {
                DvrStatusNotifierCleanupDiagnosticRecord::ResetNotifierCleanup {
                    object_id: AidlObjectId(job.key.object_id),
                    generation: AidlObjectGeneration(job.key.generation),
                    terminal,
                }
            }
            DvrStatusNotifierTransferReason::WorkerTerminal => {
                DvrStatusNotifierCleanupDiagnosticRecord::ReaperCompletion {
                    object_id: AidlObjectId(job.key.object_id),
                    generation: AidlObjectGeneration(job.key.generation),
                    terminal,
                }
            }
        }
    };
    record_dvr_status_notifier_lifecycle_outcome(&context, handle, record);

    // 実join完了だけが回収義務を満たす。join失敗は同世代の登録へ保持し、
    // Supervisorから回収jobを取り出しただけでclose成功にはしない。
    let runtime = context.runtime();
    let completion =
        TunerServiceRuntime::lock_shared(&runtime, "DVR notifier Supervisor回収完了通知")
            .and_then(|mut runtime| join_completion.finish(&mut runtime));
    if let Err(error) = completion {
        record_dvr_notifier_cleanup_control_failure(&context, handle, error);
        mark_dvr_notifier_service_critical(&context);
    }

    let restart = restart_requested && cleanup_result.is_ok();
    if let Err(error) = cleanup_result {
        record_superseded_dvr_notifier_cleanup_failure(&context, handle, error);
        fence_dvr_notifier_owner_after_cleanup_failure(&context, handle);
    }

    if restart {
        if let Err(error) = start_dvr_status_notifier(&context, handle) {
            record_superseded_dvr_notifier_cleanup_failure(&context, handle, error);
            fence_dvr_notifier_owner_after_cleanup_failure(&context, handle);
        }
    }
    enqueue_cleanup_retry_after_notifier_reap(&context, handle);
}

fn handle_dvr_status_notifier_reaper_deadline(
    context: Option<SharedAidlServiceContext>,
    handle: AidlObjectHandle,
) {
    let Some(context) = context else {
        return;
    };
    let deadline_error = HalError::cleanup_failed(
        "DVR status notifier reaper deadline",
        "設定されたワーカー回収期限までにワーカーが終了しませんでした",
    );
    record_dvr_status_notifier_lifecycle_outcome(
        &context,
        handle,
        DvrStatusNotifierCleanupDiagnosticRecord::ReaperDeadline {
            object_id: handle.object_id(),
            generation: handle.generation(),
            error: deadline_error,
        },
    );

    if dvr_notifier_owner_generation_is_fenced(&context, handle) {
        return;
    }
    fence_dvr_notifier_owner_after_cleanup_failure(&context, handle);
}

pub(crate) fn start_dvr_status_notifier_reaper(
    context: Weak<crate::service_context::AidlServiceContext>,
    supervisor: Arc<DvrStatusNotifierSupervisor>,
) -> Result<(), HalError> {
    let weak_supervisor = Arc::downgrade(&supervisor);
    let observer_context = context.clone();
    supervisor.runtime.start_worker(
        "tuner-hal2-dvr-notifier-reaper",
        move |control| {
            while !control.stop_requested() {
                let Some(supervisor) = weak_supervisor.upgrade() else {
                    return Ok(());
                };
                let (action, deadline) = supervisor.runtime.take_supervisor_action()?;
                // 待機中に管理部の所有権を保持しない。所有者の消滅で停止・起床できる。
                drop(supervisor);
                match action {
                    Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                        finish_reaped_dvr_status_notifier(context.upgrade(), job);
                    }
                    Some(WorkerRuntimeSupervisorAction::Deadline(handle)) => {
                        handle_dvr_status_notifier_reaper_deadline(context.upgrade(), handle);
                    }
                    Some(WorkerRuntimeSupervisorAction::PendingFailure {
                        target: handle,
                        error,
                        deadline_reached,
                    }) => {
                        if let Some(context) = context.upgrade() {
                            record_dvr_notifier_cleanup_control_failure(
                                &context,
                                handle,
                                error.into_hal("DVR notifier"),
                            );
                        }
                        if deadline_reached {
                            handle_dvr_status_notifier_reaper_deadline(context.upgrade(), handle);
                        }
                        control.wait_until(deadline);
                    }
                    None => control.wait_until(deadline),
                }
            }
            Ok(())
        },
        move |terminal: &WorkerTerminalResult<()>| {
            if let ClassifiedWorkerTerminalResult::Failure { category, error } =
                WorkerFailureClassifier::classify_terminal(
                    terminal.clone(),
                    "DVR通知回収ワーカーがpanicしたか、終了待ちに失敗しました",
                )
            {
                log::error!(
                    "DVR notifier reaperに失敗しました: 分類={category:?} エラー={error:?}"
                );
                if let Some(context) = observer_context.upgrade() {
                    mark_dvr_notifier_service_critical(&context);
                }
            }
        },
    )
}

pub fn start_dvr_status_notifier(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<(), HalError> {
    let runtime = context.runtime();
    let snapshot = dvr_status_metadata_snapshot(&runtime, handle)?;
    if !snapshot.started {
        return Ok(());
    }
    if !snapshot.is_playback || (snapshot.callback_present && snapshot.status_reporting_enabled) {
        let preflight = dvr_status_notification_preflight(
            context,
            handle,
            &snapshot,
            DvrPostCommitNotificationPhase::StatusNotifierStart,
            "IDvrCallback.notifier_start",
        )?;
        if preflight.should_skip_delivery() && !snapshot.is_playback {
            return Ok(());
        }
    }
    if !snapshot.is_playback
        && dvr_callback_notifier_availability(context, handle)?
            != DvrCallbackNotifierAvailability::Available
    {
        return Ok(());
    }
    context
        .dvr_status_notifier_supervisor()
        .start_or_request_restart(context, handle)
}

pub fn stop_dvr_status_notifier(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> Result<(), HalError> {
    context
        .dvr_status_notifier_supervisor()
        .signal_stop(handle, false)
        .map(|_| ())
}

pub(crate) fn finish_dvr_status_notifier_cleanup(
    context: &SharedAidlServiceContext,
    command: &ObjectArtifactCleanupCommand,
    wait_deadline: Option<Instant>,
) -> Result<(), HalError> {
    let handle = AidlObjectHandle::new(
        command.object_kind(),
        command.object_id(),
        command.generation(),
    );
    finish_dvr_status_notifier_cleanup_with(&context.runtime(), command, wait_deadline, || {
        context
            .dvr_status_notifier_supervisor()
            .signal_stop(handle, true)
    })
}

fn finish_dvr_status_notifier_cleanup_with(
    runtime: &SharedTunerRuntime,
    command: &ObjectArtifactCleanupCommand,
    wait_deadline: Option<Instant>,
    mut signal_stop: impl FnMut() -> Result<Option<WorkerRuntimeSupervisorStopDisposition>, HalError>,
) -> Result<(), HalError> {
    // closeの実行権限と回収状態を同じruntime lock区間で照合する。
    // fence成立後は新しいworkerを登録できないため、回収義務がなければ
    // 監督やruntimeへ再照会する必要はない。
    let initial = {
        let guard = match wait_deadline {
            Some(deadline) => TunerServiceRuntime::lock_shared_by(
                runtime,
                deadline,
                "DVR通知worker停止前の実行照合",
                "DVR状態通知ワーカーの後片付け",
            ),
            None => TunerServiceRuntime::lock_shared(runtime, "DVR通知worker停止前の実行照合"),
        }?;
        command
            .dvr_notifier_cleanup_release(&guard)
            .map_err(ObjectCloseCleanupFailure::into_error)?
    };
    if let WorkerReaperRelease::Released(at) = initial {
        if let (Some(deadline), Some(at)) = (wait_deadline, at) {
            if at > deadline {
                return Err(HalError::cleanup_failed(
                    "DVR状態通知ワーカーの後片付け",
                    "設定されたワーカー回収期限までに回収完了票を受理できませんでした",
                ));
            }
        }
        return Ok(());
    }
    // 停止移管の確認後は同じclose実行権限による回収完了票の照会だけを行う。
    // 完了・回収中の停止応答では再開始要求も解除済み。開始中・競合だけを再照会する。
    let mut stop_handoff = None;
    let mut observe = || {
        let disposition = match stop_handoff {
            Some(disposition) => Some(disposition),
            None => {
                let disposition = signal_stop()?;
                if matches!(
                    disposition,
                    Some(
                        WorkerRuntimeSupervisorStopDisposition::Complete
                            | WorkerRuntimeSupervisorStopDisposition::ReapingPending
                    )
                ) {
                    stop_handoff = disposition;
                }
                disposition
            }
        };
        let Some(runtime) =
            TunerServiceRuntime::try_lock_shared(runtime, "DVR通知worker回収完了確認")?
        else {
            let release = match disposition {
                Some(
                    WorkerRuntimeSupervisorStopDisposition::StartPending
                    | WorkerRuntimeSupervisorStopDisposition::ReapingPending
                    | WorkerRuntimeSupervisorStopDisposition::Complete,
                ) => WorkerReaperRelease::Pending,
                _ => WorkerReaperRelease::Contended,
            };
            return Ok((release, disposition));
        };
        let release = command
            .dvr_notifier_cleanup_release(&runtime)
            .map_err(ObjectCloseCleanupFailure::into_error)?;
        if release == WorkerReaperRelease::Released(None) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "停止前に確認したDVR通知workerの登録が回収完了票なしで消失しました",
            ));
        }
        // 現世代の正常回収・未起動取消し票は古い監督応答より優先する。
        // 票が未受理なら開始中と回収移管済みの区別を保持する。
        let release = match (release, disposition) {
            (WorkerReaperRelease::Released(at), _) => WorkerReaperRelease::Released(at),
            (_, None) => WorkerReaperRelease::Contended,
            (_, Some(_)) => WorkerReaperRelease::Pending,
        };
        Ok((release, disposition))
    };
    if let Some(deadline) = wait_deadline {
        if WorkerRuntime::wait_for_reaper_release(deadline, || {
            observe().map(|(release, _)| release)
        })? {
            return Ok(());
        }
        return Err(HalError::cleanup_failed(
            "DVR状態通知ワーカーの後片付け",
            "設定されたワーカー回収期限までに回収完了票を受理できませんでした",
        ));
    }
    // 自律retry・隔離では同期待機しない。監督への移管、または取得済み回収票の
    // 実join完了待ちを確認できた場合だけExecutingを返す。
    match observe()? {
        (WorkerReaperRelease::Released(_), _) => Ok(()),
        (WorkerReaperRelease::Contended, _) => Err(HalError::Busy {
            path: None,
            detail: HalErrorDetail::new("DVR通知workerの停止または回収完了票の照会が競合しました"),
        }),
        (
            WorkerReaperRelease::Pending,
            Some(WorkerRuntimeSupervisorStopDisposition::StartPending),
        ) => Err(HalError::Busy {
            path: None,
            detail: HalErrorDetail::new("DVR通知workerの開始処理の完了待ちです"),
        }),
        (
            WorkerReaperRelease::Pending,
            Some(
                WorkerRuntimeSupervisorStopDisposition::Complete
                | WorkerRuntimeSupervisorStopDisposition::ReapingPending,
            ),
        ) => Err(HalError::WorkerCleanupFailed {
            kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing,
        }),
        (WorkerReaperRelease::Pending, None) => Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "停止状態を確認せずにDVR通知ワーカーの未回収を報告しました",
        )),
    }
}

/// 物理隔離終了後に未確認の停止受付だけを既存cleanup監督から再照会する。
pub(crate) fn confirm_quarantined_dvr_notifiers(
    runtime: &SharedTunerRuntime,
    supervisor: &DvrStatusNotifierSupervisor,
    root: AidlObjectHandle,
) -> Result<(), HalError> {
    use maleicacid_tuner_hal2_service_runtime::{
        confirm_quarantined_dvr_notifier_stop, quarantined_dvr_notifier_stop_targets,
    };
    let targets = {
        let runtime = TunerServiceRuntime::lock_shared(runtime, "DVR停止受付の再確認")?;
        quarantined_dvr_notifier_stop_targets(&runtime, root.object_id(), root.generation())
    };
    for (id, generation) in targets {
        let handle = AidlObjectHandle::new(
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            id,
            generation,
        );
        let receipt = supervisor
            .runtime
            .try_request_supervised_stop_receipt(DvrStatusNotifierKey::new(handle))?;
        let mut runtime = TunerServiceRuntime::lock_shared(runtime, "DVR停止受付の確定")?;
        confirm_quarantined_dvr_notifier_stop(
            &mut runtime,
            root.object_id(),
            root.generation(),
            (id, generation),
            receipt,
        )?;
    }
    Ok(())
}

pub fn stop_all_dvr_status_notifiers(
    context: &crate::service_context::AidlServiceContext,
) -> Result<(), HalError> {
    let result = context
        .dvr_status_notifier_supervisor()
        .signal_all_for_reset();
    if let Err(error) = result {
        return match context.record_dvr_status_notifier_cleanup_diagnostic(
            DvrStatusNotifierCleanupDiagnosticRecord::ResetStoreRecoveredAfterPoison {
                error: error.clone(),
            },
        ) {
            Ok(()) => Err(error),
            Err(record_error) => Err(compose_primary_cleanup_failure(
                "DVR status notifier reset storeの復旧診断に失敗しました",
                error,
                record_error,
            )),
        };
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
        IDvrCallback::{BnDvrCallback, IDvrCallback},
        PlaybackStatus::PlaybackStatus,
        RecordStatus::RecordStatus,
    };
    use binder::{BinderFeatures, Interface, StatusCode};
    use maleicacid_tuner_hal2_domain_request::{
        AidlApi, AidlMethodCall, AidlObjectKind, DvrConfigureKind, DvrConfigureRequest,
        DvrDataFormat, DvrOpenKind, OpenDvrRequest,
    };
    use maleicacid_tuner_hal2_service_runtime::{
        quarantine_object_drop_leak_use_case, AidlObjectCleanupDisposition,
        ObjectArtifactCleanupCommand, ObjectArtifactCleanupExecutor, ObjectCloseCleanupFailure,
        ObjectCloseRuntimeExecutor, ObjectDomainCleanupCommand, ObjectDomainCleanupExecutor,
        ObjectRuntimeCleanupCommand,
    };

    use maleicacid_tuner_hal2_service_runtime::ObjectMethodUseCase;
    use maleicacid_tuner_hal2_service_runtime::RootOpenRequest;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    };

    #[derive(Default)]
    struct CallbackState {
        playback_statuses: Mutex<Vec<PlaybackStatus>>,
        record_statuses: Mutex<Vec<RecordStatus>>,
        fail_delivery: AtomicBool,
    }

    struct TestDvrCallback {
        state: Arc<CallbackState>,
    }

    impl Interface for TestDvrCallback {}

    impl IDvrCallback for TestDvrCallback {
        fn onPlaybackStatus(&self, status: PlaybackStatus) -> binder::Result<()> {
            if self.state.fail_delivery.load(Ordering::Relaxed) {
                return Err(StatusCode::FAILED_TRANSACTION.into());
            }
            self.state.playback_statuses.lock().unwrap().push(status);
            Ok(())
        }

        fn onRecordStatus(&self, status: RecordStatus) -> binder::Result<()> {
            if self.state.fail_delivery.load(Ordering::Relaxed) {
                return Err(StatusCode::FAILED_TRANSACTION.into());
            }
            self.state.record_statuses.lock().unwrap().push(status);
            Ok(())
        }
    }

    fn new_test_callback(state: Arc<CallbackState>) -> Strong<dyn IDvrCallback> {
        BnDvrCallback::new_binder(TestDvrCallback { state }, BinderFeatures::default())
    }

    fn open_dvr_for_test(
        context: &SharedAidlServiceContext,
        demux: AidlObjectHandle,
        kind: DvrOpenKind,
    ) -> (AidlObjectHandle, Arc<CallbackState>) {
        let runtime = context.runtime();
        let dvr_open = ObjectMethodUseCase::execute_after_live(
            &runtime,
            demux.object_id(),
            demux.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                let request = OpenDvrRequest {
                    kind,
                    buffer_size: 188,
                };
                Ok((AidlMethodCall::DemuxOpenDvr(request.clone()), request))
            },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_dvr_child_runtime_for_demux_object(
                        demux.object_id(),
                        demux.generation(),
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
        let state = Arc::new(CallbackState::default());
        let callback = new_test_callback(Arc::clone(&state));
        let artifact = context
            .prepare_dvr_callback_artifact(handle, &callback)
            .unwrap();
        context
            .commit_child_callback_artifact(handle, AidlApi::DemuxOpenDvr, artifact)
            .unwrap();
        runtime
            .lock()
            .unwrap()
            .commit_prepared_child_object(handle.object_id(), handle.generation())
            .expect("DVRを公開確定する");
        (handle, state)
    }

    fn build_started_playback_dvr_context() -> (
        SharedAidlServiceContext,
        SharedTunerRuntime,
        AidlObjectHandle,
        Arc<CallbackState>,
    ) {
        let runtime = Arc::new(Mutex::new(
            maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::new(),
        ));
        let context = crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
            runtime.clone(),
        );
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_root_object(RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .unwrap()
        };
        let demux = AidlObjectHandle::new(
            AidlObjectKind::Demux,
            demux_entry.object_id(),
            demux_entry.generation(),
        );
        let (handle, state) = open_dvr_for_test(&context, demux, DvrOpenKind::Playback);
        ObjectMethodUseCase::execute_after_live(
            &runtime,
            handle.object_id(),
            handle.generation(),
            handle.object_kind(),
            || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                let request = DvrConfigureRequest {
                    kind: DvrConfigureKind::Playback,
                    status_mask: i32::from(PlaybackStatus::SPACE_EMPTY.0),
                    low_threshold_bytes: 0,
                    high_threshold_bytes: 188,
                    data_format: DvrDataFormat::Ts,
                    packet_size: 188,
                };
                Ok((AidlMethodCall::DvrConfigure(request.clone()), request))
            },
            |runtime, dispatch, request| {
                runtime.configure_dvr_runtime_for_object(
                    handle.object_id(),
                    handle.generation(),
                    request,
                    dispatch,
                )
            },
        )
        .unwrap();
        ObjectMethodUseCase::execute_after_live(
            &runtime,
            handle.object_id(),
            handle.generation(),
            handle.object_kind(),
            || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                Ok((AidlMethodCall::DvrStart, ()))
            },
            |runtime, dispatch, ()| {
                runtime.start_dvr_for_object(handle.object_id(), handle.generation(), dispatch)
            },
        )
        .unwrap();
        (context, runtime, handle, state)
    }

    #[test]
    fn status_event_to_hal_callback_routes_record_and_playback_statuses() {
        let state = Arc::new(CallbackState::default());
        let callback = new_test_callback(Arc::clone(&state));

        dvr_status_event_to_hal_callback(&callback, DvrStatusEvent::RecordHighWater).unwrap();
        dvr_status_event_to_hal_callback(&callback, DvrStatusEvent::PlaybackSpaceAlmostEmpty)
            .unwrap();

        assert_eq!(
            *state.record_statuses.lock().unwrap(),
            vec![RecordStatus::HIGH_WATER]
        );
        assert_eq!(
            *state.playback_statuses.lock().unwrap(),
            vec![PlaybackStatus::SPACE_ALMOST_EMPTY]
        );
    }

    #[test]
    fn public_close_waits_for_running_playback_notifier_with_or_without_callback() {
        use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::IDvr::IDvr;
        use maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition;

        for callback_present in [false, true] {
            for stop_first in [false, true] {
                let (context, runtime, handle) = build_started_playback_dvr_context();
                let callback =
                    callback_present.then(|| new_test_callback(Arc::new(CallbackState::default())));
                if let Some(callback) = &callback {
                    context
                        .retain_dvr_callback_for_test(handle, callback)
                        .unwrap();
                    record_dvr_callback_registration_for_test(&runtime, handle);
                }
                start_dvr_status_notifier(&context, handle).unwrap();
                let dvr = crate::DvrAidlObject::new(handle, context.clone()).unwrap();
                if stop_first {
                    dvr.stop().unwrap();
                }
                assert!(dvr.close().is_ok(), "最初のcloseが通知workerを回収する");
                assert_eq!(
                    context.cleanup_retry_disposition(handle),
                    Ok(AidlObjectCleanupDisposition::Closed)
                );
                assert!(dvr.close().is_err());
                assert!(dvr.start().is_err());
                assert!(
                    !runtime
                        .lock()
                        .unwrap()
                        .failure_state()
                        .snapshot()
                        .service_critical
                );
            }
        }
    }

    #[test]
    fn notifier_diagnostic_record_does_not_disable_healthy_dvr() {
        let (context, runtime, handle, _state) = build_started_playback_dvr_context();
        let failure_state = runtime.lock().unwrap().failure_state();
        record_dvr_notifier_cleanup_control_failure(
            &context,
            handle,
            HalError::cleanup_failed("DVR notifier", "診断のみの失敗"),
        );
        assert!(!failure_state.snapshot().service_critical);
        assert_eq!(
            context.cleanup_retry_disposition(handle),
            Ok(maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition::NoCleanupPending)
        );
    }

    #[test]
    fn notifier_reap_without_cleanup_obligation_keeps_service_ready() {
        let (context, runtime, handle, _state) = build_started_playback_dvr_context();
        let failure_state = runtime.lock().unwrap().failure_state();
        enqueue_cleanup_retry_after_notifier_reap(&context, handle);
        assert!(!failure_state.snapshot().service_critical);
    }

    #[test]
    fn notifier_failure_during_owned_close_keeps_service_ready() {
        use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
        use maleicacid_tuner_hal2_service_runtime::close_object_use_case;
        let (context, runtime, handle, _state) = build_started_playback_dvr_context();
        let mut guard = runtime.lock().unwrap();
        let plan = close_object_use_case(
            &mut guard,
            handle.object_id(),
            handle.generation(),
            handle.object_kind(),
            AidlMethodCall::DvrClose,
        )
        .unwrap();
        let _attempt = plan.begin_cleanup_attempt(&mut guard).unwrap();
        let failure_state = guard.failure_state();
        drop(guard);
        assert!(dvr_notifier_owner_generation_is_fenced(&context, handle));
        fence_dvr_notifier_owner_after_cleanup_failure(&context, handle);
        assert!(!failure_state.snapshot().service_critical);
    }

    struct RuntimeExecutor<'a>(&'a SharedTunerRuntime);
    impl ObjectCloseRuntimeExecutor for RuntimeExecutor<'_> {
        fn execute_runtime_cleanup(
            &mut self,
            command: ObjectRuntimeCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            command.execute(&mut self.0.lock().unwrap())
        }
    }
    struct NoDomainCleanup;
    impl ObjectDomainCleanupExecutor for NoDomainCleanup {
        fn execute_frontend_cleanup(
            &mut self,
            _: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            panic!("Frontendを使用していません")
        }

        fn execute_lnb_cleanup(&mut self, _: ObjectDomainCleanupCommand) -> Result<(), HalError> {
            panic!("LNBを使用していません")
        }

        fn execute_lnb_drop_leak_record(
            &mut self,
            _: ObjectDomainCleanupCommand,
        ) -> Result<(), HalError> {
            panic!("LNBを使用していません")
        }
    }

    struct TestNotifierExecutor<'a, F>(
        crate::object_runtime::AidlObjectArtifactCleanupExecutor<'a>,
        F,
    );
    impl<F: FnMut(ObjectArtifactCleanupCommand) -> Result<(), ObjectCloseCleanupFailure>>
        ObjectArtifactCleanupExecutor for TestNotifierExecutor<'_, F>
    {
        fn execute_callback_cleanup(
            &mut self,
            command: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            self.0.execute_callback_cleanup(command)
        }

        fn execute_dvr_status_notifier_cleanup(
            &mut self,
            command: ObjectArtifactCleanupCommand,
        ) -> Result<(), ObjectCloseCleanupFailure> {
            (self.1)(command)
        }
    }

    #[test]
    fn released_notifier_does_not_enter_supervisor_or_service_critical_on_contention() {
        use maleicacid_tuner_hal2_service_runtime::drop_leak_cleanup_supervised_targets;
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for parent in [false, true] {
                for receipt_order in [0, 1, 2, 3] {
                    for contention in [0, 1, 2] {
                        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                        let entry = runtime
                            .lock()
                            .unwrap()
                            .root_open_txn()
                            .open_root_object(RootOpenRequest::Demux)
                            .unwrap()
                            .0;
                        let demux = AidlObjectHandle::new(
                            AidlObjectKind::Demux,
                            entry.object_id(),
                            entry.generation(),
                        );
                        let context = crate::service_context::AidlServiceContext::from_shared_runtime_for_test(runtime.clone());
                        let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                        let mut receipt = if receipt_order != 0 {
                            let worker = DvrNotifierStart::register(
                                &mut runtime.lock().unwrap(),
                                dvr.object_id(),
                                dvr.generation(),
                            )
                            .unwrap()
                            .spawn("joined-notifier".into(), |_| Ok(()), || {})
                            .unwrap();
                            let (_, completion) = worker.join(|error| panic!("{error:?}"));
                            Some(completion)
                        } else {
                            None
                        };
                        if receipt_order == 1 {
                            receipt
                                .take()
                                .unwrap()
                                .finish(&mut runtime.lock().unwrap())
                                .unwrap();
                        }
                        let target = if parent { demux } else { dvr };
                        let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(plan) =
                            quarantine_object_drop_leak_use_case(&mut runtime.lock().unwrap(), target.object_id(), target.generation()).unwrap()
                        else { panic!("隔離planを準備できません") };
                        let report = plan.execute_terminalization_report_with_executor(
                            &mut RuntimeExecutor(&runtime),
                            &mut NoDomainCleanup,
                            &mut TestNotifierExecutor(crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context, None), |command: ObjectArtifactCleanupCommand| {
                                let mut calls = 0;
                                let mut held = None;
                                let result = finish_dvr_status_notifier_cleanup_with(
                                    &runtime,
                                    &command,
                                    None,
                                    || {
                                        calls += 1;
                                        if receipt_order == 2 {
                                            receipt
                                                .take()
                                                .unwrap()
                                                .finish(&mut runtime.lock().unwrap())
                                                .unwrap();
                                        }
                                        if contention == 2 {
                                            // 停止前に確認済みでも、従来は後段の照会で競合した。
                                            held = Some(runtime.lock().unwrap());
                                        }
                                        Ok(if contention == 1 {
                                            None
                                        } else {
                                            Some(WorkerRuntimeSupervisorStopDisposition::Complete)
                                        })
                                    },
                                );
                                drop(held);
                                assert_eq!(calls, usize::from(receipt_order >= 2));
                                if receipt_order == 3 {
                                    // 報告確定lockの取得前に実join票を受理する。
                                    receipt
                                        .take()
                                        .unwrap()
                                        .finish(&mut runtime.lock().unwrap())
                                        .unwrap();
                                }
                                result.map_err(|error| {
                                    ObjectCloseCleanupFailure::new(command.step(), error)
                                })
                            }),
                        );
                        let (result, report) = report.finish(&mut runtime.lock().unwrap());
                        assert!(matches!(result, Ok(false)));
                        assert!(report.first_error().is_none());
                        assert!(drop_leak_cleanup_supervised_targets(&report).is_none());
                        assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                        let mut runtime = runtime.lock().unwrap();
                        assert_eq!(
                            maleicacid_tuner_hal2_service_runtime::aidl_object_cleanup_disposition(
                                &runtime,
                                target.object_id(),
                                target.generation(),
                                target.object_kind()
                            )
                            .unwrap(),
                            AidlObjectCleanupDisposition::Closed
                        );
                        assert!(!runtime.failure_state().snapshot().service_critical);
                        assert!(runtime
                            .root_open_txn()
                            .open_root_object(RootOpenRequest::Demux)
                            .is_ok());
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_notifier_report_preserves_pending_or_failed_receipt() {
        use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
        for fail in [false, true] {
            let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
            let context = crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                runtime.clone(),
            );
            let entry = runtime
                .lock()
                .unwrap()
                .root_open_txn()
                .open_root_object(RootOpenRequest::Demux)
                .unwrap()
                .0;
            let demux =
                AidlObjectHandle::new(AidlObjectKind::Demux, entry.object_id(), entry.generation());
            let (first, _) = open_dvr_for_test(&context, demux, DvrOpenKind::Playback);
            let (second, _) = open_dvr_for_test(&context, demux, DvrOpenKind::Record);
            let receipt = |handle: AidlObjectHandle, fail| {
                let worker = DvrNotifierStart::register(
                    &mut runtime.lock().unwrap(),
                    handle.object_id(),
                    handle.generation(),
                )
                .unwrap()
                .spawn(
                    "混在回収試験".into(),
                    |_| Ok(()),
                    move || {
                        if fail {
                            panic!("実join失敗を注入")
                        }
                    },
                )
                .unwrap();
                worker.join(|error| panic!("{error:?}")).1
            };
            let mut first_receipt = Some(receipt(first, false));
            let mut second_receipt = Some(receipt(second, fail));
            let mut expected_error = None;
            let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(
                plan,
            ) = quarantine_object_drop_leak_use_case(
                &mut runtime.lock().unwrap(),
                demux.object_id(),
                demux.generation(),
            )
            .unwrap()
            else {
                panic!("隔離planを準備できません")
            };
            let report = plan.execute_terminalization_report_with_executor(
                &mut RuntimeExecutor(&runtime),
                &mut NoDomainCleanup,
                &mut TestNotifierExecutor(
                    crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context, None),
                    |command: ObjectArtifactCleanupCommand| {
                        let result = finish_dvr_status_notifier_cleanup_with(
                            &runtime,
                            &command,
                            None,
                            || {
                                if command.object_id() == first.object_id() {
                                    Ok(None)
                                } else {
                                    Ok(Some(WorkerRuntimeSupervisorStopDisposition::ReapingPending))
                                }
                            },
                        );
                        if command.object_id() == first.object_id() {
                            assert!(matches!(&result, Err(HalError::Busy { .. })));
                            first_receipt
                                .take()
                                .unwrap()
                                .finish(&mut runtime.lock().unwrap())
                                .unwrap();
                        } else {
                            assert!(matches!(
                                &result,
                                Err(HalError::WorkerCleanupFailed {
                                    kind: WorkerCleanupFailureKind::Executing
                                })
                            ));
                            if fail {
                                second_receipt
                                    .take()
                                    .unwrap()
                                    .finish(&mut runtime.lock().unwrap())
                                    .unwrap();
                                expected_error = Some(
                                    command
                                        .dvr_notifier_cleanup_release(&runtime.lock().unwrap())
                                        .unwrap_err()
                                        .into_error(),
                                );
                            }
                        }
                        result
                            .map_err(|error| ObjectCloseCleanupFailure::new(command.step(), error))
                    },
                ),
            );
            let (result, report) = report.finish(&mut runtime.lock().unwrap());
            for handle in [first, second] {
                assert!(context.dvr_callback_for_owner(handle).unwrap().is_none());
            }
            match expected_error {
                Some(expected) => {
                    assert!(
                        matches!(result, Err(maleicacid_tuner_hal2_service_runtime::ObjectCleanupFinishError::Failed(ref error)) if error == &expected)
                    );
                    assert_eq!(report.first_error().unwrap().into_error(), expected);
                    assert!(
                        runtime
                            .lock()
                            .unwrap()
                            .failure_state()
                            .snapshot()
                            .service_critical
                    );
                }
                None => {
                    assert!(matches!(result, Ok(true)));
                    assert_eq!(
                        report.first_error().unwrap().into_error(),
                        HalError::WorkerCleanupFailed {
                            kind: WorkerCleanupFailureKind::Executing
                        }
                    );
                    assert_eq!(
                        maleicacid_tuner_hal2_service_runtime::drop_leak_cleanup_supervised_targets(
                            &report
                        ),
                        Some(vec![(second.object_id(), second.generation())])
                    );
                    second_receipt
                        .take()
                        .unwrap()
                        .finish(&mut runtime.lock().unwrap())
                        .unwrap();
                    assert_eq!(
                        maleicacid_tuner_hal2_service_runtime::aidl_object_cleanup_disposition(
                            &runtime.lock().unwrap(),
                            demux.object_id(),
                            demux.generation(),
                            demux.object_kind()
                        )
                        .unwrap(),
                        AidlObjectCleanupDisposition::Closed
                    );
                    assert!(
                        !runtime
                            .lock()
                            .unwrap()
                            .failure_state()
                            .snapshot()
                            .service_critical
                    );
                }
            }
        }
    }

    #[test]
    fn cancellation_requires_current_registration_and_start_pending_is_not_completion() {
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for mode in [0, 1, 2, 3, 4] {
                let fixture = || {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let context =
                        crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                            runtime.clone(),
                        );
                    let entry = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .unwrap()
                        .0;
                    let demux = AidlObjectHandle::new(
                        AidlObjectKind::Demux,
                        entry.object_id(),
                        entry.generation(),
                    );
                    let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                    let registration = DvrNotifierStart::register(
                        &mut runtime.lock().unwrap(),
                        dvr.object_id(),
                        dvr.generation(),
                    )
                    .unwrap();
                    (context, dvr, registration)
                };
                let (context, dvr, registration) = fixture();
                let runtime = context.runtime();
                let (_foreign_context, foreign_dvr, foreign) = fixture();
                assert_eq!(dvr, foreign_dvr);
                let mut registration = Some(registration);
                let mut foreign = Some(foreign);
                let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(
                    plan,
                ) = quarantine_object_drop_leak_use_case(
                    &mut runtime.lock().unwrap(),
                    dvr.object_id(),
                    dvr.generation(),
                )
                .unwrap()
                else {
                    panic!("隔離planを準備できません")
                };
                let report = plan.execute_terminalization_report_with_executor(
                    &mut RuntimeExecutor(&runtime),
                    &mut NoDomainCleanup,
                    &mut TestNotifierExecutor(
                        crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(
                            &context, None,
                        ),
                        |command: ObjectArtifactCleanupCommand| {
                            let result = finish_dvr_status_notifier_cleanup_with(
                                &runtime,
                                &command,
                                None,
                                || {
                                    if mode == 1 {
                                        foreign
                                            .take()
                                            .unwrap()
                                            .cancel_unstarted(&mut runtime.lock().unwrap())
                                            .unwrap();
                                        assert!(matches!(
                                            command.dvr_notifier_cleanup_release(
                                                &runtime.lock().unwrap()
                                            ),
                                            Ok(WorkerReaperRelease::Pending)
                                        ));
                                    } else if mode != 3 {
                                        registration
                                            .take()
                                            .unwrap()
                                            .cancel_unstarted(&mut runtime.lock().unwrap())
                                            .unwrap();
                                    }
                                    if mode == 4 {
                                        return Err(HalError::ServiceRuntimeLockPoisoned {
                                            operation: "停止照会失敗を注入",
                                        });
                                    }
                                    Ok(if mode >= 2 {
                                        Some(WorkerRuntimeSupervisorStopDisposition::StartPending)
                                    } else {
                                        None
                                    })
                                },
                            );
                            result.map_err(|error| {
                                ObjectCloseCleanupFailure::new(command.step(), error)
                            })
                        },
                    ),
                );
                let (result, report) = report.finish(&mut runtime.lock().unwrap());
                assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                if mode == 0 || mode == 2 {
                    assert!(matches!(result, Ok(false)));
                    assert!(report.first_error().is_none());
                    assert!(
                        !runtime
                            .lock()
                            .unwrap()
                            .failure_state()
                            .snapshot()
                            .service_critical
                    );
                } else if mode == 4 {
                    assert!(result.is_err());
                    assert_eq!(
                        report.first_error().unwrap().into_error(),
                        HalError::ServiceRuntimeLockPoisoned {
                            operation: "停止照会失敗を注入"
                        }
                    );
                } else {
                    assert!(matches!(result, Ok(true)));
                    assert!(matches!(
                        report.first_error().unwrap().into_error(),
                        HalError::Busy { .. }
                    ));
                    assert_eq!(
                        maleicacid_tuner_hal2_service_runtime::aidl_object_cleanup_disposition(
                            &runtime.lock().unwrap(),
                            dvr.object_id(),
                            dvr.generation(),
                            dvr.object_kind()
                        )
                        .unwrap(),
                        AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
                    );
                    assert!(
                        !runtime
                            .lock()
                            .unwrap()
                            .failure_state()
                            .snapshot()
                            .service_critical
                    );
                }
                // 異なるownerの取消しでは現登録を消費しない。
                if let Some(registration) = registration.take() {
                    registration
                        .cancel_unstarted(&mut runtime.lock().unwrap())
                        .unwrap();
                }
            }
        }
    }

    struct TestNotifierStart<F> {
        operation: F,
        pause: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    }

    impl<F: FnOnce() -> Result<DvrStatusNotifier, HalError>>
        WorkerRuntimeSupervisorStartOperation<DvrStatusNotifier> for TestNotifierStart<F>
    {
        fn start(self) -> Result<DvrStatusNotifier, HalError> {
            if let Some((entered, resume)) = self.pause {
                entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(2)).unwrap();
            }
            (self.operation)()
        }
    }

    pub(crate) struct HeldNotifierStart {
        resume: std::sync::mpsc::Sender<()>,
        worker: std::thread::JoinHandle<WorkerRuntimeSupervisorStartDisposition>,
    }

    impl HeldNotifierStart {
        pub(crate) fn release(self) {
            self.resume.send(()).unwrap();
            assert_eq!(
                self.worker.join().unwrap(),
                WorkerRuntimeSupervisorStartDisposition::ReapingPending
            );
        }
    }

    // 実通知登録とworkerを準備し、物理隔離前の状態で試験へ渡す。
    pub(crate) fn start_dvr_stop_fixture_for_test(
        context: &SharedAidlServiceContext,
        kind: DvrOpenKind,
        parent: bool,
        start_pending: bool,
    ) -> (
        AidlObjectHandle,
        AidlObjectHandle,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        Option<HeldNotifierStart>,
    ) {
        use std::sync::mpsc;
        let runtime = context.runtime();
        let entry = runtime
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(RootOpenRequest::Demux)
            .unwrap()
            .0;
        let demux =
            AidlObjectHandle::new(AidlObjectKind::Demux, entry.object_id(), entry.generation());
        let (dvr, _) = open_dvr_for_test(context, demux, kind);
        let target = if parent { demux } else { dvr };
        let supervisor = context.dvr_status_notifier_supervisor();
        let weak = Arc::downgrade(&supervisor);
        let (stopped, observed_stop) = mpsc::channel();
        let (release, finish) = mpsc::channel();
        let worker = DvrNotifierStart::register(
            &mut runtime.lock().unwrap(),
            dvr.object_id(),
            dvr.generation(),
        )
        .unwrap()
        .spawn(
            "受付監督の停止受付再確認".into(),
            move |control| {
                while !control.stop_requested() {
                    control.wait_until(None);
                }
                // 実停止要求を観測しても、試験側が許可するまで実join票を発行しない。
                if stopped.send(()).is_ok() {
                    let _ = finish.recv_timeout(Duration::from_secs(5));
                }
                Ok(())
            },
            move || {
                if let Some(supervisor) = weak.upgrade() {
                    supervisor.runtime.notify_worker();
                }
            },
        )
        .unwrap();
        let (entered, start_entered) = mpsc::channel();
        let (resume, start_resume) = mpsc::channel();
        let startup = std::thread::spawn(move || {
            supervisor
                .runtime
                .start_supervised(
                    DvrStatusNotifierKey::new(dvr),
                    TestNotifierStart {
                        operation: move || Ok(DvrStatusNotifier { worker }),
                        pause: Some((entered, start_resume)),
                    },
                )
                .unwrap()
        });
        start_entered.recv_timeout(Duration::from_secs(2)).unwrap();
        let held_start = if start_pending {
            Some(HeldNotifierStart {
                resume,
                worker: startup,
            })
        } else {
            resume.send(()).unwrap();
            assert_eq!(
                startup.join().unwrap(),
                WorkerRuntimeSupervisorStartDisposition::Started
            );
            None
        };
        (target, dvr, observed_stop, release, held_start)
    }

    pub(crate) fn prepare_unconfirmed_stop_for_test(
        context: &SharedAidlServiceContext,
        kind: DvrOpenKind,
        parent: bool,
        start_pending: bool,
    ) -> (
        AidlObjectHandle,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        Option<HeldNotifierStart>,
    ) {
        let runtime = context.runtime();
        let (target, dvr, observed_stop, release, held_start) =
            start_dvr_stop_fixture_for_test(context, kind, parent, start_pending);
        let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(plan) =
            quarantine_object_drop_leak_use_case(
                &mut runtime.lock().unwrap(),
                target.object_id(),
                target.generation(),
            )
            .unwrap()
        else {
            panic!("隔離planを準備できません");
        };
        let report = plan.execute_terminalization_report_with_executor(
            &mut RuntimeExecutor(&runtime),
            &mut NoDomainCleanup,
            &mut TestNotifierExecutor(
                crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(context, None),
                |command: ObjectArtifactCleanupCommand| {
                    // 初回の停止受付だけを競合として注入し、物理隔離は正規の計画を実行する。
                    finish_dvr_status_notifier_cleanup_with(&runtime, &command, None, || Ok(None))
                        .map_err(|error| ObjectCloseCleanupFailure::new(command.step(), error))
                },
            ),
        );
        let (result, diagnostic) = report.finish(&mut runtime.lock().unwrap());
        assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
        assert!(matches!(result, Ok(true)));
        assert!(matches!(
            diagnostic.first_error().unwrap().into_error(),
            HalError::Busy { .. }
        ));
        assert_eq!(
            context.cleanup_retry_disposition(target).unwrap(),
            AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
        );
        (target, observed_stop, release, held_start)
    }

    #[test]
    fn late_receipt_and_unconfirmed_stop_keep_existing_quarantine_owner() {
        use maleicacid_tuner_hal2_service_runtime::{
            aidl_cleanup_recovery_requests, aidl_object_cleanup_disposition,
            quarantined_dvr_notifier_stop_targets,
        };
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for parent in [false, true] {
                // 0:実job取出し後の監督競合、1:Complete後のruntime競合、
                // 2:activeの停止照会競合から受付再確認、3:実job取出し後に受付再確認。
                for stop_case in [0, 1, 2, 3] {
                    for fail in [false, true] {
                        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                        let context =
                            crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                                runtime.clone(),
                            );
                        let entry = runtime
                            .lock()
                            .unwrap()
                            .root_open_txn()
                            .open_root_object(RootOpenRequest::Demux)
                            .unwrap()
                            .0;
                        let demux = AidlObjectHandle::new(
                            AidlObjectKind::Demux,
                            entry.object_id(),
                            entry.generation(),
                        );
                        let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                        let target = if parent { demux } else { dvr };
                        let worker = DvrNotifierStart::register(
                            &mut runtime.lock().unwrap(),
                            dvr.object_id(),
                            dvr.generation(),
                        )
                        .unwrap()
                        .spawn(
                            "隔離後の通知worker回収".into(),
                            |ctx| {
                                while !ctx.stop_requested() {
                                    ctx.wait_until(None);
                                }
                                Ok(())
                            },
                            move || {
                                if fail {
                                    panic!("実join失敗を注入")
                                }
                            },
                        )
                        .unwrap();
                        let supervisor = DvrStatusNotifierSupervisor::from_snapshot(
                            runtime.lock().unwrap().capability_snapshot(),
                        );
                        let key = DvrStatusNotifierKey::new(dvr);
                        supervisor
                            .runtime
                            .start_supervised(
                                key,
                                TestNotifierStart {
                                    operation: move || Ok(DvrStatusNotifier { worker }),
                                    pause: None,
                                },
                            )
                            .unwrap();
                        let join_receipt = || {
                            let deadline = Instant::now() + Duration::from_secs(2);
                            loop {
                                match supervisor.runtime.take_supervisor_action().unwrap().0 {
                                    Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                                        assert_eq!(job.key, key);
                                        return job
                                            .notifier
                                            .worker
                                            .join(|error| panic!("{error:?}"))
                                            .1;
                                    }
                                    None => {
                                        assert!(Instant::now() < deadline);
                                        std::thread::yield_now();
                                    }
                                    _ => panic!("実回収失敗"),
                                }
                            }
                        };
                        let receipt = if stop_case != 2 {
                            assert_eq!(
                                supervisor.signal_stop(dvr, false).unwrap(),
                                Some(WorkerRuntimeSupervisorStopDisposition::ReapingPending)
                            );
                            Some(join_receipt())
                        } else {
                            None
                        };
                        let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(plan) =
                            quarantine_object_drop_leak_use_case(&mut runtime.lock().unwrap(),target.object_id(),target.generation()).unwrap()
                        else { panic!("隔離planを準備できません") };
                        let report = plan.execute_terminalization_report_with_executor(
                            &mut RuntimeExecutor(&runtime), &mut NoDomainCleanup,
                            &mut TestNotifierExecutor(
                                crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context,None),
                                |command: ObjectArtifactCleanupCommand| {
                                let mut held = None;
                                let result = finish_dvr_status_notifier_cleanup_with(&runtime,&command,None,|| {
                                    if stop_case == 1 {
                                        let response = supervisor.signal_stop(dvr,false)?;
                                        assert_eq!(response,Some(WorkerRuntimeSupervisorStopDisposition::Complete));
                                        held = Some(runtime.lock().unwrap());
                                        Ok(response)
                                    } else {
                                        // 監督状態ロックの取得競合を注入する。実jobと実join票は正規経路。
                                        Ok(None)
                                    }
                                });
                                drop(held);
                                result.map_err(|error| ObjectCloseCleanupFailure::new(command.step(),error))
                            })
                        );
                        let (result, diagnostic) = report.finish(&mut runtime.lock().unwrap());
                        assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                        assert!(matches!(result, Ok(true)));
                        let disposition = || {
                            aidl_object_cleanup_disposition(
                                &runtime.lock().unwrap(),
                                target.object_id(),
                                target.generation(),
                                target.object_kind(),
                            )
                            .unwrap()
                        };
                        let targets = || {
                            quarantined_dvr_notifier_stop_targets(
                                &runtime.lock().unwrap(),
                                target.object_id(),
                                target.generation(),
                            )
                        };
                        if stop_case == 1 {
                            assert_eq!(
                                disposition(),
                                AidlObjectCleanupDisposition::QuarantineSupervised
                            );
                            assert!(targets().is_empty());
                            assert!(matches!(
                                diagnostic.first_error().unwrap().into_error(),
                                HalError::WorkerCleanupFailed { .. }
                            ));
                        } else {
                            assert_eq!(
                                disposition(),
                                AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
                            );
                            assert_eq!(targets(), vec![(dvr.object_id(), dvr.generation())]);
                            assert_eq!(
                                aidl_cleanup_recovery_requests(&runtime.lock().unwrap())
                                    .unwrap()
                                    .len(),
                                1
                            );
                            assert!(!disposition().recovery_settled());
                            assert!(matches!(
                                diagnostic.first_error().unwrap().into_error(),
                                HalError::Busy { .. }
                            ));
                        }
                        if stop_case >= 2 {
                            // 物理隔離は再実行せず、監督受付と正本の確定だけを行う。
                            confirm_quarantined_dvr_notifiers(&runtime, &supervisor, target)
                                .unwrap();
                            if stop_case == 3 {
                                // job取出し後の監督欠落は移管票ではない。現世代の実join票まで待つ。
                                assert_eq!(
                                    disposition(),
                                    AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation
                                );
                                assert_eq!(targets(), vec![(dvr.object_id(), dvr.generation())]);
                            } else {
                                assert_eq!(
                                    disposition(),
                                    AidlObjectCleanupDisposition::QuarantineSupervised
                                );
                                assert!(targets().is_empty());
                            }
                        }
                        receipt
                            .unwrap_or_else(join_receipt)
                            .finish(&mut runtime.lock().unwrap())
                            .unwrap();
                        assert_eq!(
                            disposition(),
                            if fail {
                                AidlObjectCleanupDisposition::QuarantineSupervised
                            } else {
                                AidlObjectCleanupDisposition::Closed
                            }
                        );
                        assert!(
                            !runtime
                                .lock()
                                .unwrap()
                                .failure_state()
                                .snapshot()
                                .service_critical
                        );
                        assert!(runtime
                            .lock()
                            .unwrap()
                            .root_open_txn()
                            .open_root_object(RootOpenRequest::Demux)
                            .is_ok());
                    }
                }
            }
        }
    }

    #[test]
    fn accepted_receipt_precedes_stale_start_pending_in_real_supervisor_cleanup() {
        use maleicacid_tuner_hal2_service_runtime::{
            close_object_use_case, finish_object_close_use_case,
        };
        use std::sync::mpsc;
        // 経路: 隔離(0)、通常再試行(1)、期限付きclose(2)。
        // 票: 正常join(0)、正規未起動取消し(1)、異常join(2)。
        // 順序: 応答直前(0)、照会後(1)、期限内受理後にcallerを遅延(2)、期限後受理(3)。
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for parent in [false, true] {
                for (path, receipt_kind, order) in [
                    (0, 0, 0),
                    (0, 0, 1),
                    (0, 1, 0),
                    (0, 1, 1),
                    (0, 2, 0),
                    (0, 2, 1),
                    (1, 0, 1),
                    (1, 1, 1),
                    (2, 0, 0),
                    (2, 0, 2),
                    (2, 0, 3),
                    (2, 1, 0),
                    (2, 1, 2),
                    (2, 1, 3),
                ] {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let entry = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .unwrap()
                        .0;
                    let demux = AidlObjectHandle::new(
                        AidlObjectKind::Demux,
                        entry.object_id(),
                        entry.generation(),
                    );
                    let context =
                        crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                            runtime.clone(),
                        );
                    let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                    let target = if parent { demux } else { dvr };
                    let registration = DvrNotifierStart::register(
                        &mut runtime.lock().unwrap(),
                        dvr.object_id(),
                        dvr.generation(),
                    )
                    .unwrap();
                    let supervisor = DvrStatusNotifierSupervisor::from_snapshot(
                        runtime.lock().unwrap().capability_snapshot(),
                    );
                    let key = DvrStatusNotifierKey::new(dvr);
                    let begin = || {
                        let mut guard = runtime.lock().unwrap();
                        close_object_use_case(
                            &mut guard,
                            target.object_id(),
                            target.generation(),
                            target.object_kind(),
                            if parent {
                                AidlMethodCall::DemuxClose
                            } else {
                                AidlMethodCall::DvrClose
                            },
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut guard)
                        .unwrap()
                    };
                    std::thread::scope(|scope| {
                        let (entered_tx, entered_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        let start_failure = HalError::Unsupported("通知worker開始失敗を注入");
                        let supervisor_ref = &supervisor;
                        let runtime_ref = &runtime;
                        let (notifier, cancelled) = if receipt_kind == 1 {
                            (None, Some(registration))
                        } else {
                            let worker = registration
                                .spawn(
                                    "開始中停止試験".into(),
                                    |ctx| {
                                        while !ctx.stop_requested() {
                                            ctx.wait_until(None);
                                        }
                                        Ok(())
                                    },
                                    move || {
                                        if receipt_kind == 2 {
                                            panic!("実join失敗を注入")
                                        }
                                    },
                                )
                                .unwrap();
                            (Some(DvrStatusNotifier { worker }), None)
                        };
                        let expected_start_failure = start_failure.clone();
                        let start = scope.spawn(move || {
                            supervisor_ref.runtime.start_supervised(
                                key,
                                TestNotifierStart {
                                    pause: Some((entered_tx, resume_rx)),
                                    operation: move || {
                                        if let Some(cancelled) = cancelled {
                                            cancelled
                                                .cancel_unstarted(&mut runtime_ref.lock().unwrap())
                                                .unwrap();
                                            Err(start_failure)
                                        } else {
                                            Ok(notifier.unwrap())
                                        }
                                    },
                                },
                            )
                        });
                        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        let mut start = Some(start);
                        let mut resume = Some(resume_tx);
                        let mut advance = || {
                            resume.take().unwrap().send(()).unwrap();
                            let started = start.take().unwrap().join().unwrap();
                            if receipt_kind == 1 {
                                assert_eq!(started, Err(expected_start_failure.clone()));
                            } else {
                                assert_eq!(
                                    started,
                                    Ok(WorkerRuntimeSupervisorStartDisposition::ReapingPending)
                                );
                                let limit = Instant::now() + Duration::from_secs(2);
                                loop {
                                    match supervisor.runtime.take_supervisor_action().unwrap().0 {
                                        Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                                            assert_eq!(job.key, key);
                                            job.notifier
                                                .worker
                                                .join(|error| panic!("{error:?}"))
                                                .1
                                                .finish(&mut runtime.lock().unwrap())
                                                .unwrap();
                                            break;
                                        }
                                        None => {
                                            assert!(Instant::now() < limit);
                                            std::thread::yield_now();
                                        }
                                        _ => panic!("監督の回収失敗"),
                                    }
                                }
                            }
                            assert_eq!(
                                supervisor.signal_stop(dvr, false).unwrap(),
                                Some(WorkerRuntimeSupervisorStopDisposition::Complete)
                            );
                        };
                        let mut expected_failure = None;
                        let mut stop_calls = 0;
                        let mut artifact = TestNotifierExecutor(
                            crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(
                                &context, None,
                            ),
                            |command: ObjectArtifactCleanupCommand| {
                                let deadline = (path == 2)
                                    .then(|| Instant::now() + Duration::from_millis(150));
                                let result = finish_dvr_status_notifier_cleanup_with(
                                    &runtime,
                                    &command,
                                    deadline,
                                    || {
                                        stop_calls += 1;
                                        // 実監督が開始中取消しを受理した後に回収票を確定する。
                                        let response = supervisor.signal_stop(dvr, true)?;
                                        assert_eq!(response, Some(WorkerRuntimeSupervisorStopDisposition::StartPending));
                                        if order != 1 {
                                            if order == 3 {
                                                std::thread::sleep(
                                                    deadline
                                                        .unwrap()
                                                        .saturating_duration_since(Instant::now())
                                                        + Duration::from_millis(10),
                                                );
                                            }
                                            advance();
                                            if let Some(deadline) = deadline {
                                                let WorkerReaperRelease::Released(Some(at)) =
                                                    command
                                                        .dvr_notifier_cleanup_release(
                                                            &runtime.lock().unwrap(),
                                                        )
                                                        .unwrap()
                                                else {
                                                    panic!("正常票を受理していません")
                                                };
                                                assert_eq!(at <= deadline, order != 3);
                                                if order == 2 {
                                                    std::thread::sleep(
                                                        deadline.saturating_duration_since(
                                                            Instant::now(),
                                                        ) + Duration::from_millis(10),
                                                    );
                                                }
                                            }
                                        }
                                        Ok(response)
                                    },
                                );
                                if order == 1 {
                                    advance();
                                }
                                if receipt_kind == 2 {
                                    expected_failure = Some(
                                        command
                                            .dvr_notifier_cleanup_release(&runtime.lock().unwrap())
                                            .unwrap_err()
                                            .into_error(),
                                    );
                                }
                                result.map_err(|error| {
                                    ObjectCloseCleanupFailure::new(command.step(), error)
                                })
                            },
                        );
                        if path == 0 {
                            let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(plan) =
                                quarantine_object_drop_leak_use_case(&mut runtime.lock().unwrap(), target.object_id(), target.generation()).unwrap()
                            else { panic!("隔離planを準備できません") };
                            let report = plan.execute_terminalization_report_with_executor(
                                &mut RuntimeExecutor(&runtime),
                                &mut NoDomainCleanup,
                                &mut artifact,
                            );
                            let (result, report) = report.finish(&mut runtime.lock().unwrap());
                            assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                            if let Some(expected) = expected_failure {
                                assert!(
                                    matches!(result, Err(maleicacid_tuner_hal2_service_runtime::ObjectCleanupFinishError::Failed(ref e)) if e == &expected)
                                );
                                assert_eq!(report.first_error().unwrap().into_error(), expected);
                            } else {
                                assert!(matches!(result, Ok(false)));
                                assert!(report.first_error().is_none());
                                assert!(
                                    !runtime
                                        .lock()
                                        .unwrap()
                                        .failure_state()
                                        .snapshot()
                                        .service_critical
                                );
                                assert!(runtime
                                    .lock()
                                    .unwrap()
                                    .root_open_txn()
                                    .open_root_object(RootOpenRequest::Demux)
                                    .is_ok());
                            }
                        } else {
                            let (completion, report) = begin()
                                .execute_cleanup_report_with_executor(
                                    &mut RuntimeExecutor(&runtime),
                                    &mut NoDomainCleanup,
                                    &mut artifact,
                                );
                            let result = finish_object_close_use_case(
                                &mut runtime.lock().unwrap(),
                                completion,
                            );
                            assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                            if path == 1 || order == 3 {
                                assert!(result.is_err());
                                let error = report.first_error().unwrap().into_error();
                                if path == 1 {
                                    assert!(matches!(error, HalError::Busy { .. }));
                                } else {
                                    assert!(matches!(error, HalError::CleanupFailed { .. }));
                                }
                                let (completion, report) = begin()
                                    .execute_cleanup_report_with_executor(
                                        &mut RuntimeExecutor(&runtime),
                                        &mut NoDomainCleanup,
                                        &mut TestNotifierExecutor(
crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context,None),
                                            |command: ObjectArtifactCleanupCommand| {
                                                finish_dvr_status_notifier_cleanup_with(
                                                    &runtime,
                                                    &command,
                                                    None,
                                                    || panic!("受理済みの票を再照会しません"),
                                                )
                                                .map_err(|error| {
                                                    ObjectCloseCleanupFailure::new(
                                                        command.step(),
                                                        error,
                                                    )
                                                })
                                            },
                                        ),
                                    );
                                assert!(report.first_error().is_none());
                                assert!(finish_object_close_use_case(
                                    &mut runtime.lock().unwrap(),
                                    completion
                                )
                                .is_ok());
                            } else {
                                assert!(result.is_ok());
                                assert!(report.first_error().is_none());
                            }
                            assert!(
                                !runtime
                                    .lock()
                                    .unwrap()
                                    .failure_state()
                                    .snapshot()
                                    .service_critical
                            );
                        }
                        assert_eq!(stop_calls, 1);
                    });
                }
            }
        }
    }

    #[test]
    fn ordinary_close_reads_receipt_after_confirmed_stop_handoff() {
        use maleicacid_tuner_hal2_service_runtime::{
            close_object_use_case, finish_object_close_use_case, DvrNotifierJoinCompletion,
        };
        use std::sync::mpsc;

        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for stop_state in [0, 1, 2] {
                for outcome in [0, 1, 2, 3] {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let entry = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .unwrap()
                        .0;
                    let demux = AidlObjectHandle::new(
                        AidlObjectKind::Demux,
                        entry.object_id(),
                        entry.generation(),
                    );
                    let context =
                        crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                            runtime.clone(),
                        );
                    let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                    let registration = DvrNotifierStart::register(
                        &mut runtime.lock().unwrap(),
                        dvr.object_id(),
                        dvr.generation(),
                    )
                    .unwrap();
                    let worker = registration
                        .spawn(
                            "停止移管後の通知worker".into(),
                            |ctx| {
                                while !ctx.stop_requested() {
                                    ctx.wait_until(None);
                                }
                                Ok(())
                            },
                            move || {
                                if outcome == 2 {
                                    panic!("実join失敗を注入");
                                }
                            },
                        )
                        .unwrap();
                    // 監督自身の実worker回収期限は製品値を使用し、close側の試験期限だけを短縮する。
                    let supervisor = DvrStatusNotifierSupervisor::from_snapshot(
                        runtime.lock().unwrap().capability_snapshot(),
                    );
                    let key = DvrStatusNotifierKey::new(dvr);
                    let join_receipt = || -> DvrNotifierJoinCompletion {
                        let deadline = Instant::now() + Duration::from_secs(2);
                        loop {
                            match supervisor.runtime.take_supervisor_action().unwrap().0 {
                                Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                                    assert_eq!(job.key, key);
                                    return job.notifier.worker.join(|error| panic!("{error:?}")).1;
                                }
                                None => {
                                    assert!(Instant::now() < deadline);
                                    std::thread::yield_now();
                                }
                                _ => panic!("監督の実回収に失敗しました"),
                            }
                        }
                    };
                    let begin = || {
                        let mut guard = runtime.lock().unwrap();
                        close_object_use_case(
                            &mut guard,
                            dvr.object_id(),
                            dvr.generation(),
                            dvr.object_kind(),
                            AidlMethodCall::DvrClose,
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut guard)
                        .unwrap()
                    };
                    std::thread::scope(|scope| {
                        let (entered_tx, entered_rx) = mpsc::channel();
                        let (resume_tx, resume_rx) = mpsc::channel();
                        let mut resume = Some(resume_tx);
                        let notifier = DvrStatusNotifier { worker };
                        let start = if stop_state == 2 {
                            // 実開始中に停止を要求し、開始中だけは再照会が必要であることを確認する。
                            let supervisor = &supervisor;
                            let start = scope.spawn(move || {
                                supervisor
                                    .runtime
                                    .start_supervised(
                                        key,
                                        TestNotifierStart {
                                            operation: move || Ok(notifier),
                                            pause: Some((entered_tx, resume_rx)),
                                        },
                                    )
                                    .unwrap()
                            });
                            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            Some(start)
                        } else {
                            supervisor
                                .runtime
                                .start_supervised(
                                    key,
                                    TestNotifierStart {
                                        operation: move || Ok(notifier),
                                        pause: None,
                                    },
                                )
                                .unwrap();
                            None
                        };
                        let pre_receipt = if stop_state == 1 {
                            // 監督から取出し済みでも、実回収票受理前は未完である。
                            assert_eq!(
                                supervisor.signal_stop(dvr, false).unwrap(),
                                Some(WorkerRuntimeSupervisorStopDisposition::ReapingPending),
                            );
                            Some(join_receipt())
                        } else {
                            None
                        };
                        let (handoff_tx, handoff_rx) = mpsc::channel::<Instant>();
                        let mut handoff = Some(handoff_tx);
                        let runtime_for_receipt = &runtime;
                        let collect = scope.spawn(move || {
                            let deadline = handoff_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            let receipt = pre_receipt.unwrap_or_else(join_receipt);
                            let accept_at = if outcome == 1 {
                                deadline + Duration::from_millis(30)
                            } else {
                                deadline - Duration::from_millis(35)
                            };
                            std::thread::sleep(accept_at.saturating_duration_since(Instant::now()));
                            if outcome == 3 {
                                // 実jobは回収済みでも受付がない場合は成功にしてはならない。
                                drop(receipt);
                            } else {
                                receipt
                                    .finish(&mut runtime_for_receipt.lock().unwrap())
                                    .unwrap();
                            }
                        });
                        let (completion, report) = begin().execute_cleanup_report_with_executor(
                            &mut RuntimeExecutor(&runtime),
                            &mut NoDomainCleanup,
                            &mut TestNotifierExecutor(crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context, None), |command: ObjectArtifactCleanupCommand| {
                                let deadline = Instant::now() + Duration::from_millis(100);
                                let mut starting = 0;
                                let mut confirmed = false;
                                let mut repeated = 0;
                                let result = finish_dvr_status_notifier_cleanup_with(
                                    &runtime, &command, Some(deadline), || {
                                        if confirmed {
                                            repeated += 1;
                                        }
                                        let disposition = supervisor.signal_stop(dvr, true)?;
                                        match disposition {
                                            Some(WorkerRuntimeSupervisorStopDisposition::StartPending) => {
                                                starting += 1;
                                                if let Some(resume) = resume.take() {
                                                    resume.send(()).unwrap();
                                                }
                                            }
                                            Some(WorkerRuntimeSupervisorStopDisposition::ReapingPending
                                                | WorkerRuntimeSupervisorStopDisposition::Complete) => {
                                                confirmed = true;
                                                if let Some(handoff) = handoff.take() {
                                                    handoff.send(deadline).unwrap();
                                                }
                                            }
                                            None => {}
                                        }
                                        Ok(disposition)
                                    },
                                );
                                assert!(confirmed);
                                assert_eq!(starting > 0, stop_state == 2);
                                assert_eq!(repeated, 0, "確定済み停止を再要求しました");
                                if outcome >= 2 {
                                    let expected = command
                                        .dvr_notifier_cleanup_release(&runtime.lock().unwrap())
                                        .unwrap_err()
                                        .into_error();
                                    assert_eq!(result, Err(expected));
                                }
                                result.map_err(|error| ObjectCloseCleanupFailure::new(command.step(), error))
                            }),
                        );
                        let result =
                            finish_object_close_use_case(&mut runtime.lock().unwrap(), completion);
                        assert_eq!(result.is_ok(), outcome == 0);
                        if outcome == 0 {
                            assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                        }
                        match outcome {
                            0 => assert!(report.first_error().is_none()),
                            1 => assert!(matches!(
                                report.first_error().unwrap().into_error(),
                                HalError::CleanupFailed { .. }
                            )),
                            2 => assert!(matches!(
                                report.first_error().unwrap().into_error(),
                                HalError::Internal {
                                    kind: HalInternalKind::InvariantViolation,
                                    ..
                                }
                            )),
                            _ => assert!(matches!(
                                report.first_error().unwrap().into_error(),
                                HalError::Internal {
                                    kind: HalInternalKind::WorkerPanicOrJoinFailure,
                                    ..
                                }
                            )),
                        }
                        collect.join().unwrap();
                        if let Some(start) = start {
                            assert_eq!(
                                start.join().unwrap(),
                                WorkerRuntimeSupervisorStartDisposition::ReapingPending
                            );
                        }
                        if outcome == 1 {
                            // 遅い実回収票は同じcloseの再試行で受理し、停止を再要求しない。
                            let (completion, report) = begin()
                                .execute_cleanup_report_with_executor(
                                &mut RuntimeExecutor(&runtime),
                                &mut NoDomainCleanup,
                                &mut TestNotifierExecutor(
                                    crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(
                                        &context, None,
                                    ),
                                    |command: ObjectArtifactCleanupCommand| {
                                        finish_dvr_status_notifier_cleanup_with(
                                            &runtime,
                                            &command,
                                            None,
                                            || panic!("受理済みの票を再照会しません"),
                                        )
                                        .map_err(|error| {
                                            ObjectCloseCleanupFailure::new(command.step(), error)
                                        })
                                    },
                                ),
                            );
                            assert!(report.first_error().is_none());
                            assert!(finish_object_close_use_case(
                                &mut runtime.lock().unwrap(),
                                completion
                            )
                            .is_ok());
                            assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                        }
                    });
                }
            }
        }
    }

    #[test]
    fn ordinary_close_uses_receipt_after_stop_contention_and_keeps_retry() {
        use maleicacid_tuner_hal2_service_runtime::{
            close_object_use_case, finish_object_close_use_case,
        };
        for kind in [DvrOpenKind::Playback, DvrOpenKind::Record] {
            for parent in [false, true] {
                for contention in [0, 1, 2] {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let context =
                        crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
                            runtime.clone(),
                        );
                    let entry = runtime
                        .lock()
                        .unwrap()
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .unwrap()
                        .0;
                    let demux = AidlObjectHandle::new(
                        AidlObjectKind::Demux,
                        entry.object_id(),
                        entry.generation(),
                    );
                    let (dvr, _) = open_dvr_for_test(&context, demux, kind);
                    let worker = DvrNotifierStart::register(
                        &mut runtime.lock().unwrap(),
                        dvr.object_id(),
                        dvr.generation(),
                    )
                    .unwrap()
                    .spawn("通常close回収".into(), |_| Ok(()), || {})
                    .unwrap();
                    let mut receipt = Some(worker.join(|error| panic!("{error:?}")).1);
                    let target = if parent { demux } else { dvr };
                    let begin = || {
                        let mut runtime = runtime.lock().unwrap();
                        close_object_use_case(
                            &mut runtime,
                            target.object_id(),
                            target.generation(),
                            target.object_kind(),
                            if parent {
                                AidlMethodCall::DemuxClose
                            } else {
                                AidlMethodCall::DvrClose
                            },
                        )
                        .unwrap()
                        .begin_cleanup_attempt(&mut runtime)
                        .unwrap()
                    };
                    let attempt = begin();
                    let (completion, report) = attempt.execute_cleanup_report_with_executor(
                        &mut RuntimeExecutor(&runtime),
                        &mut NoDomainCleanup,
                        &mut TestNotifierExecutor(
                            crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(
                                &context, None,
                            ),
                            |command: ObjectArtifactCleanupCommand| {
                                let mut held = None;
                                let result = finish_dvr_status_notifier_cleanup_with(
                                    &runtime,
                                    &command,
                                    (contention == 2)
                                        .then(|| Instant::now() + Duration::from_secs(1)),
                                    || {
                                        receipt
                                            .take()
                                            .unwrap()
                                            .finish(&mut runtime.lock().unwrap())
                                            .unwrap();
                                        if contention == 1 {
                                            held = Some(runtime.lock().unwrap());
                                            Ok(Some(
                                                WorkerRuntimeSupervisorStopDisposition::Complete,
                                            ))
                                        } else {
                                            Ok(None)
                                        }
                                    },
                                );
                                drop(held);
                                result.map_err(|error| {
                                    ObjectCloseCleanupFailure::new(command.step(), error)
                                })
                            },
                        ),
                    );
                    let result =
                        finish_object_close_use_case(&mut runtime.lock().unwrap(), completion);
                    assert!(context.dvr_callback_for_owner(dvr).unwrap().is_none());
                    if contention == 1 {
                        assert!(result.is_err());
                        assert!(matches!(
                            report.first_error().unwrap().into_error(),
                            HalError::WorkerCleanupFailed { kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Executing }
                        ));
                        let (completion, report) = begin().execute_cleanup_report_with_executor(
                            &mut RuntimeExecutor(&runtime),
                            &mut NoDomainCleanup,
                            &mut TestNotifierExecutor(
                                crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(
                                    &context, None,
                                ),
                                |command: ObjectArtifactCleanupCommand| {
                                    finish_dvr_status_notifier_cleanup_with(
                                        &runtime,
                                        &command,
                                        None,
                                        || panic!("受理済みの票を再照会しません"),
                                    )
                                    .map_err(|error| {
                                        ObjectCloseCleanupFailure::new(command.step(), error)
                                    })
                                },
                            ),
                        );
                        assert!(report.first_error().is_none());
                        assert!(finish_object_close_use_case(
                            &mut runtime.lock().unwrap(),
                            completion
                        )
                        .is_ok());
                    } else {
                        assert!(result.is_ok());
                        assert!(report.first_error().is_none());
                    }
                    assert!(
                        !runtime
                            .lock()
                            .unwrap()
                            .failure_state()
                            .snapshot()
                            .service_critical
                    );
                }
            }
        }
    }

    #[test]
    fn partial_notifier_join_keeps_quarantine_without_cleanup_failure_diagnostic() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let context = crate::service_context::AidlServiceContext::from_shared_runtime_for_test(
            runtime.clone(),
        );
        let entry = runtime
            .lock()
            .unwrap()
            .root_open_txn()
            .open_root_object(RootOpenRequest::Demux)
            .map(|(entry, _)| entry)
            .unwrap();
        let demux =
            AidlObjectHandle::new(AidlObjectKind::Demux, entry.object_id(), entry.generation());
        let (first, _) = open_dvr_for_test(&context, demux, DvrOpenKind::Playback);
        let (second, _) = open_dvr_for_test(&context, demux, DvrOpenKind::Record);
        for handle in [first, second] {
            assert!(context.dvr_callback_for_owner(handle).unwrap().is_some());
        }
        let spawn = |handle: AidlObjectHandle| {
            let registration = DvrNotifierStart::register(
                &mut runtime.lock().unwrap(),
                handle.object_id(),
                handle.generation(),
            )
            .unwrap();
            DvrStatusNotifierReaperJob::from_supervisor_transfer(
                DvrStatusNotifierKey::new(handle),
                DvrStatusNotifier {
                    worker: registration
                        .spawn("partial-notifier-join".to_string(), |_| Ok(()), || {})
                        .unwrap(),
                },
                DvrStatusNotifierTransferReason::Stop,
            )
        };
        let first_job = spawn(first);
        let second_job = spawn(second);
        let maleicacid_tuner_hal2_service_runtime::ObjectDropLeakQuarantineStart::Prepared(plan) =
            quarantine_object_drop_leak_use_case(
                &mut runtime.lock().unwrap(),
                demux.object_id(),
                demux.generation(),
            )
            .unwrap()
        else {
            panic!("quarantine plan was not prepared");
        };
        let report = plan.execute_terminalization_report_with_executor(
            &mut RuntimeExecutor(&runtime),
            &mut NoDomainCleanup,
            &mut TestNotifierExecutor(
                crate::object_runtime::AidlObjectArtifactCleanupExecutor::new(&context, None),
                |command: ObjectArtifactCleanupCommand| {
                    // 監督から取り出し済みの実join jobを試験側が保持している。
                    finish_dvr_status_notifier_cleanup_with(&runtime, &command, None, || {
                        Ok(Some(WorkerRuntimeSupervisorStopDisposition::Complete))
                    })
                    .map_err(|error| ObjectCloseCleanupFailure::new(command.step(), error))
                },
            ),
        );
        assert!(report.finish(&mut runtime.lock().unwrap()).0.unwrap());
        for handle in [first, second] {
            assert!(context.dvr_callback_for_owner(handle).unwrap().is_none());
        }

        let diagnostic_count = || {
            let snapshot = context.diagnostic_snapshot().dvr_post_commit.unwrap();
            assert_eq!(snapshot.dropped_count(), 0);
            assert_eq!(snapshot.record_failure_count(), 0);
            snapshot
                .records()
                .iter()
                .filter(|record| {
                    record.failure_kind == DvrPostCommitNotificationFailureKind::NotifierCleanup
                })
                .count()
        };
        let before = diagnostic_count();
        finish_reaped_dvr_status_notifier(Some(context.clone()), first_job);
        assert_eq!(
            context.cleanup_retry_disposition(second),
            Ok(AidlObjectCleanupDisposition::QuarantineSupervised)
        );
        assert_eq!(diagnostic_count(), before);

        finish_reaped_dvr_status_notifier(Some(context.clone()), second_job);
        assert_eq!(
            context.cleanup_retry_disposition(demux),
            Ok(AidlObjectCleanupDisposition::Closed)
        );
        assert_eq!(diagnostic_count(), before);
    }

    #[test]
    fn notifier_retry_after_quarantine_does_not_stop_service() {
        let (context, runtime, handle, _state) = build_started_playback_dvr_context();
        let failure_state = runtime.lock().unwrap().failure_state();
        // 隔離planの作成だけでは物理cleanupの証明にならない。
        let outcome = crate::object_runtime::quarantine_drop_leak_object(&context, handle)
            .expect("DVRの物理cleanupまで成功する");
        match outcome {
            crate::object_runtime::DropLeakQuarantineOutcome::Completed => {
                assert_eq!(
                    context.cleanup_retry_disposition(handle),
                    Ok(maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition::Closed)
                );
            }
            crate::object_runtime::DropLeakQuarantineOutcome::SupervisedPending => {
                use maleicacid_tuner_hal2_service_runtime::AidlObjectCleanupDisposition;
                assert!(matches!(
                    context.cleanup_retry_disposition(handle),
                    Ok(AidlObjectCleanupDisposition::QuarantineSupervised
                        | AidlObjectCleanupDisposition::Closed)
                ));
            }
            crate::object_runtime::DropLeakQuarantineOutcome::OwnedByExistingCleanup => {
                panic!("競合ownerのない隔離が既存cleanupへ委譲されました");
            }
        }
        assert!(dvr_notifier_owner_generation_is_fenced(&context, handle));
        enqueue_cleanup_retry_after_notifier_reap(&context, handle);
        // Quarantinedを物理cleanup完了とはみなさないが、fenceのある
        // owner固有の異常だけでサービス全体を停止しない。
        assert!(!failure_state.snapshot().service_critical);
    }

    #[test]
    fn old_dvr_worker_after_quarantine_cannot_consume_or_deliver_callback() {
        // 本番のPlayback消費・IDvrCallback配送入口を通す。
        // 通常の隔離前にはcallbackが配送可能であることも確認する。
        let (context, _runtime, handle, state) = build_started_playback_dvr_context();
        deliver_started_dvr_status(&context, handle).expect("隔離前の通知成功");
        assert_eq!(
            state.playback_statuses.lock().unwrap().as_slice(),
            &[PlaybackStatus::SPACE_EMPTY]
        );

        // ワーカーが世代を保持した後、実際のdata-path入口へ進む直前で停止する。
        // sleepやポーリングに依存せず、隔離確定後にだけ旧世代の実処理を再開する。
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(0);
        let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel::<()>(0);
        let worker_context = Arc::clone(&context);
        let old_worker = std::thread::spawn(move || {
            ready_tx.send(()).expect("旧世代ワーカー準備");
            resume_rx.recv().expect("旧世代ワーカー再開");
            (
                consume_playback_dvr_once(&worker_context, handle),
                deliver_started_dvr_status(&worker_context, handle),
            )
        });
        ready_rx.recv().expect("旧世代ワーカーが待機中");
        let outcome = crate::object_runtime::quarantine_drop_leak_object(&context, handle)
            .expect("対象DVRを物理cleanup付きで隔離");
        assert!(matches!(
            outcome,
            crate::object_runtime::DropLeakQuarantineOutcome::Completed
                | crate::object_runtime::DropLeakQuarantineOutcome::SupervisedPending
        ));
        assert!(dvr_notifier_owner_generation_is_fenced(&context, handle));

        resume_tx.send(()).expect("旧世代ワーカー実行");
        let (playback_result, delivery_result) = old_worker.join().expect("ワーカー回収");
        assert!(playback_result.is_err(), "隔離後の旧世代Playback消費は禁止");
        assert!(delivery_result.is_err(), "隔離後の旧世代callback配送は禁止");
        assert_eq!(
            state.playback_statuses.lock().unwrap().as_slice(),
            &[PlaybackStatus::SPACE_EMPTY],
            "隔離前の配送結果は保持され、隔離後の配送は追加されない"
        );
    }

    #[test]
    fn deliver_started_dvr_status_emits_current_playback_status() {
        let (context, runtime, handle, state) = build_started_playback_dvr_context();

        deliver_started_dvr_status(&context, handle).unwrap();

        assert_eq!(
            *state.playback_statuses.lock().unwrap(),
            vec![PlaybackStatus::SPACE_EMPTY]
        );
        let guard = runtime.lock().unwrap();
        let snapshot = guard
            .dvr_status_poll_snapshot_for_aidl_object(handle.object_id(), handle.generation())
            .unwrap();
        assert!(snapshot.started);
        assert!(!snapshot.callback_unhealthy);
        let diagnostics = guard.dvr_post_commit_notification_diagnostics().unwrap();
        assert!(diagnostics.records().is_empty());
        assert_eq!(diagnostics.dropped_count(), 0);
        assert_eq!(diagnostics.record_failure_count(), 0);
    }

    #[test]
    fn deliver_started_dvr_status_distinguishes_binder_failure_from_missing_artifact() {
        for missing_artifact in [false, true] {
            let (context, runtime, handle, state) = build_started_playback_dvr_context();
            assert!(context.dvr_callback_for_owner(handle).unwrap().is_some());
            let expected_kind = if missing_artifact {
                // 欠損を明示注入する対照。runtime登録は残し、配送失敗との区別を検査する。
                context.clear_owner_callbacks_for_test(handle).unwrap();
                DvrPostCommitNotificationFailureKind::CallbackArtifactLookup
            } else {
                state.fail_delivery.store(true, Ordering::Relaxed);
                DvrPostCommitNotificationFailureKind::BinderDelivery
            };

            // 確定済みstartの公開結果は成功のまま、配送失敗は局所診断へ記録する。
            deliver_started_dvr_status(&context, handle).unwrap();

            let guard = runtime.lock().unwrap();
            let snapshot = guard
                .dvr_status_poll_snapshot_for_aidl_object(handle.object_id(), handle.generation())
                .unwrap();
            assert!(snapshot.started);
            assert_eq!(snapshot.callback_unhealthy, !missing_artifact);
            assert!(state.playback_statuses.lock().unwrap().is_empty());
            let diagnostics = guard.dvr_post_commit_notification_diagnostics().unwrap();
            assert_eq!(diagnostics.dropped_count(), 0);
            assert_eq!(diagnostics.record_failure_count(), 0);
            assert_eq!(diagnostics.records().len(), 1);
            let record = &diagnostics.records()[0];
            assert_eq!(record.object_id, handle.object_id());
            assert_eq!(record.generation, handle.generation());
            assert_eq!(
                record.phase,
                DvrPostCommitNotificationPhase::InitialStatusDelivery
            );
            assert_eq!(record.failure_kind, expected_kind);
            assert!(matches!(&record.error, HalError::CallbackFailed { .. }));
        }
    }
}

#[cfg(test)]
mod playback_filter_delivery_tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn playback_filter_delivery_attempts_wake_and_dispatch_and_preserves_both_errors() {
        let consume_error = HalError::internal(
            HalInternalKind::InvariantViolation,
            "Playback consume failed after Filter commit",
        );
        let wake_error =
            HalError::internal(HalInternalKind::InvariantViolation, "Filter wake failed");
        let delivery_error = HalError::internal(
            HalInternalKind::InvariantViolation,
            "Filter配送側で診断済みの失敗",
        );
        for consume_failed in [false, true] {
            for wake_failed in [false, true] {
                for dispatch_failed in [false, true] {
                    let calls = RefCell::new(Vec::new());
                    let result = wake_and_dispatch_playback_filter_events(
                        if consume_failed {
                            Err(consume_error.clone())
                        } else {
                            Ok(())
                        },
                        || {
                            calls.borrow_mut().push("wake");
                            if wake_failed {
                                Err(wake_error.clone())
                            } else {
                                Ok(())
                            }
                        },
                        || {
                            calls.borrow_mut().push("dispatch");
                            if dispatch_failed {
                                Err(delivery_error.clone())
                            } else {
                                Ok(())
                            }
                        },
                    );
                    assert_eq!(*calls.borrow(), ["wake", "dispatch"]);
                    match (consume_failed, wake_failed) {
                        (true, true) => {
                            let error = result.unwrap_err();
                            assert_eq!(error.primary_error(), &consume_error);
                            assert_eq!(error.cleanup_error(), Some(&wake_error));
                        }
                        (true, false) => assert_eq!(result, Err(consume_error.clone())),
                        (false, true) => assert_eq!(result, Err(wake_error.clone())),
                        (false, false) => assert_eq!(result, Ok(())),
                    }
                }
            }
        }
    }
}
