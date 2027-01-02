use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::IFrontendCallback::IFrontendCallback;
use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::ILnbCallback::ILnbCallback;
use binder::{Result as BinderResult, Strong};
use maleicacid_tuner_hal2_binder_adapter::{AidlFailureSource, AidlStatusMapper, TunerStatusCode};
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, HalError, HalInternalKind, HalInvalidArgumentKind,
};
use maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor;
use maleicacid_tuner_hal2_device::FrontendWorkerCancelReason;
#[cfg(test)]
use maleicacid_tuner_hal2_domain_request::AidlApi;
use maleicacid_tuner_hal2_domain_request::AidlMethodCall;
use maleicacid_tuner_hal2_resource_ledger::CleanupStep;
#[cfg(test)]
use maleicacid_tuner_hal2_service_runtime::CallbackRegistrationArtifactOutcome;
use maleicacid_tuner_hal2_service_runtime::{
    close_lnb_explicit_after_object_close_begin_use_case, close_object_use_case,
    finish_object_close_use_case, record_lnb_drop_leak_after_domain_cleanup_command,
    CallbackArtifactCleanupResult, CallbackArtifactRuntimeSplitDiagnosticRecord,
    CallbackArtifactRuntimeSplitOutcome, CallbackArtifactRuntimeSplitPhase,
    CloseCleanupAttemptCompletion, FrontendWorkerTerminationUseCase, ObjectArtifactCleanupCommand,
    ObjectArtifactCleanupExecutor, ObjectCleanupDiagnosticRecord, ObjectCleanupExecutionReport,
    ObjectCloseCleanupAttempt, ObjectCloseCleanupFailure, ObjectCloseRuntimeExecutor,
    ObjectCloseTxn, ObjectDomainCleanupCommand, ObjectDomainCleanupExecutor,
    ObjectMethodExecutionToken, ObjectMethodUseCase, ObjectMethodUseCaseBuildError,
    ObjectQueryRequest, ObjectQueryResponse, ObjectRuntimeCleanupCommand,
    OwnerCallbackCleanupArtifactCommand, OwnerCallbackCleanupUseCaseOutcome, TunerServiceRuntime,
};
use std::time::{Duration, Instant};

use crate::callback_store::PreparedCallbackArtifactToken;
use crate::dvr_callback_delivery::finish_dvr_status_notifier_cleanup;
#[cfg(test)]
use crate::error_bridge::status_unknown_error;
use crate::error_bridge::{status_from_hal_error, status_from_tuner_status};
use crate::object_handle::AidlObjectHandle;
use crate::service_context::{SharedAidlServiceContext, SharedTunerRuntime};

fn lock_runtime<'a>(
    runtime: &'a SharedTunerRuntime,
) -> Result<std::sync::MutexGuard<'a, TunerServiceRuntime>, HalError> {
    TunerServiceRuntime::lock_shared(runtime, "object runtime処理")
}

fn abort_prepared_callback_artifact_bridge(
    context: &SharedAidlServiceContext,
    command: &OwnerCallbackCleanupArtifactCommand,
    token: PreparedCallbackArtifactToken,
) -> Result<CallbackArtifactCleanupResult, HalError> {
    let registration_api = command.registration_api().ok_or_else(|| {
        HalError::internal(
            HalInternalKind::InvariantViolation,
            "prepared callback artifact cleanup is missing its registration API",
        )
    })?;
    let handle = AidlObjectHandle::new(
        command.owner_kind(),
        command.owner_id(),
        command.owner_generation(),
    );
    context
        .abort_prepared_callback(handle, registration_api, token)
        .map(|()| CallbackArtifactCleanupResult::Cleared)
        .map_err(|error| error.into_hal_error(command.cleanup_failure_message()))
}

#[cfg(test)]
fn commit_prepared_callback_artifact_bridge(
    context: &SharedAidlServiceContext,
    outcome: &CallbackRegistrationArtifactOutcome,
    token: PreparedCallbackArtifactToken,
) -> Result<(), HalError> {
    let (owner_kind, owner_id, owner_generation, registration_api) = outcome.artifact_key();
    let handle = AidlObjectHandle::new(owner_kind, owner_id, owner_generation);
    context
        .commit_prepared_callback(handle, registration_api, token)
        .map_err(|error| error.into_hal_error("prepared callback artifact commit failed"))
}

fn callback_artifact_runtime_finish_lock_failure_error(
    context: &SharedAidlServiceContext,
    phase: CallbackArtifactRuntimeSplitPhase,
    command: OwnerCallbackCleanupArtifactCommand,
    artifact_result: &Result<CallbackArtifactCleanupResult, HalError>,
    runtime_error: HalError,
) -> HalError {
    let artifact_error = artifact_result.as_ref().err().cloned();
    let mut runtime_or_record_error = runtime_error.clone();
    if let Some(outcome) = CallbackArtifactRuntimeSplitOutcome::from_results(
        artifact_error.clone(),
        Some(runtime_error),
    ) {
        if let Err(record_error) = context
            .record_callback_artifact_runtime_split_finish_lock_failure(
                CallbackArtifactRuntimeSplitDiagnosticRecord::owner(
                    phase,
                    command.owner_kind(),
                    command.owner_id(),
                    command.owner_generation(),
                    outcome,
                ),
            )
        {
            runtime_or_record_error = compose_primary_cleanup_failure(
                "callback artifact/runtime split diagnostic record failed after runtime finish lock failure",
                runtime_or_record_error,
                record_error,
            );
        }
    }
    match artifact_error {
        Some(artifact_error) => compose_primary_cleanup_failure(
            command.cleanup_failure_message(),
            artifact_error,
            runtime_or_record_error,
        ),
        None => runtime_or_record_error,
    }
}

fn callback_artifact_registration_runtime_lock_failure_error(
    context: &SharedAidlServiceContext,
    command: OwnerCallbackCleanupArtifactCommand,
    artifact_result: Result<PreparedCallbackArtifactToken, HalError>,
    runtime_error: HalError,
) -> HalError {
    let artifact_error = artifact_result.as_ref().err().cloned();
    let mut runtime_or_record_error = runtime_error.clone();
    let mut rollback_cleanup_error = None;
    if let Ok(token) = artifact_result {
        if let Err(cleanup_error) =
            abort_prepared_callback_artifact_bridge(context, &command, token)
        {
            runtime_or_record_error = compose_primary_cleanup_failure(
                command.cleanup_failure_message(),
                runtime_or_record_error,
                cleanup_error.clone(),
            );
            rollback_cleanup_error = Some(cleanup_error);
        }
    }
    let split_outcome = match rollback_cleanup_error.clone() {
        Some(cleanup_error) => Some(
            CallbackArtifactRuntimeSplitOutcome::runtime_finish_and_artifact_cleanup_failure(
                runtime_error.clone(),
                cleanup_error,
            ),
        ),
        None => CallbackArtifactRuntimeSplitOutcome::from_results(
            artifact_error.clone(),
            Some(runtime_error.clone()),
        ),
    };
    if let Some(outcome) = split_outcome {
        if let Err(record_error) = context
            .record_callback_artifact_runtime_split_finish_lock_failure(
                CallbackArtifactRuntimeSplitDiagnosticRecord::owner(
                    CallbackArtifactRuntimeSplitPhase::RegistrationRollbackFinish,
                    command.owner_kind(),
                    command.owner_id(),
                    command.owner_generation(),
                    outcome,
                ),
            )
        {
            runtime_or_record_error = compose_primary_cleanup_failure(
                "callback artifact/runtime split diagnostic record failed after registration finish lock failure",
                runtime_or_record_error,
                record_error,
            );
        }
    }
    match artifact_error {
        Some(artifact_error) => compose_primary_cleanup_failure(
            "callback artifact retain failed before runtime registration finish lock failed",
            artifact_error,
            runtime_or_record_error,
        ),
        None => runtime_or_record_error,
    }
}

#[cfg(test)]
fn callback_registration_finish_runtime_lock_failure_error(
    context: &SharedAidlServiceContext,
    command: OwnerCallbackCleanupArtifactCommand,
    primary_error: Option<HalError>,
    runtime_error: HalError,
) -> HalError {
    let mut runtime_or_record_error = runtime_error.clone();
    if let Some(outcome) = CallbackArtifactRuntimeSplitOutcome::from_results(
        primary_error.clone(),
        Some(runtime_error),
    ) {
        if let Err(record_error) = context
            .record_callback_artifact_runtime_split_finish_lock_failure(
                CallbackArtifactRuntimeSplitDiagnosticRecord::owner(
                    CallbackArtifactRuntimeSplitPhase::RegistrationRollbackFinish,
                    command.owner_kind(),
                    command.owner_id(),
                    command.owner_generation(),
                    outcome,
                ),
            )
        {
            runtime_or_record_error = compose_primary_cleanup_failure(
                "callback artifact/runtime split diagnostic record failed after registration finish lock failure",
                runtime_or_record_error,
                record_error,
            );
        }
    }
    match primary_error {
        Some(primary_error) => compose_primary_cleanup_failure(
            "callback artifact registration finish failed after artifact failure",
            primary_error,
            runtime_or_record_error,
        ),
        None => runtime_or_record_error,
    }
}

pub(crate) fn finish_owner_callback_cleanup_outcome<T>(
    context: &SharedAidlServiceContext,
    outcome: OwnerCallbackCleanupUseCaseOutcome<T>,
) -> Result<T, HalError> {
    let command = *outcome.command();
    let artifact_cleanup_result = context.clear_owner_callback_artifacts_bridge(&command);
    let runtime = context.runtime();
    let mut guard = match lock_runtime(&runtime) {
        Ok(guard) => guard,
        Err(runtime_error) => {
            return Err(callback_artifact_runtime_finish_lock_failure_error(
                context,
                CallbackArtifactRuntimeSplitPhase::OwnerCleanupFinish,
                command,
                &artifact_cleanup_result,
                runtime_error,
            ));
        }
    };
    guard.finish_owner_callback_cleanup_outcome(outcome, artifact_cleanup_result)
}

#[cfg(test)]
fn finish_callback_registration_artifact_outcome(
    context: &SharedAidlServiceContext,
    outcome: CallbackRegistrationArtifactOutcome,
    prepared_token: Option<PreparedCallbackArtifactToken>,
) -> Result<(), HalError> {
    if !outcome.requires_runtime_finish() {
        if outcome.uses_prepared_artifact() {
            let token = prepared_token.ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "successful callback registration omitted its prepared artifact token",
                )
            })?;
            commit_prepared_callback_artifact_bridge(context, &outcome, token)?;
        }
        return outcome.into_primary_result();
    }

    let uses_prepared_artifact = outcome.uses_prepared_artifact();
    let finish_lock_failure_command = outcome.finish_lock_failure_command();
    let primary_error = outcome.primary_error().cloned();
    let rollback_command = outcome.rollback_command().copied();
    let rollback_result = rollback_command.as_ref().map(|command| {
        if uses_prepared_artifact {
            match prepared_token {
                Some(token) => abort_prepared_callback_artifact_bridge(context, command, token),
                None => Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "callback registration rollback omitted its prepared artifact token",
                )),
            }
        } else {
            context.clear_owner_callback_artifacts_bridge(command)
        }
    });
    let runtime = context.runtime();
    let mut guard = match lock_runtime(&runtime) {
        Ok(guard) => guard,
        Err(runtime_error) => {
            if let (Some(command), Some(ref artifact_result)) =
                (rollback_command, rollback_result.as_ref())
            {
                return Err(callback_artifact_runtime_finish_lock_failure_error(
                    context,
                    CallbackArtifactRuntimeSplitPhase::RegistrationRollbackFinish,
                    command,
                    artifact_result,
                    runtime_error,
                ));
            }
            return Err(callback_registration_finish_runtime_lock_failure_error(
                context,
                finish_lock_failure_command,
                primary_error,
                runtime_error,
            ));
        }
    };
    guard.finish_callback_registration_after_artifact_result_use_case(outcome, rollback_result)
}

#[cfg(test)]
fn finish_callback_artifact_registration_after_owner_ready_hal(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    api: AidlApi,
    artifact_retain_result: Result<(), HalError>,
) -> Result<(), HalError> {
    let outcome = {
        let runtime = context.runtime();
        let mut guard = lock_runtime(&runtime)?;
        guard.record_callback_artifact_after_owner_ready_use_case(
            handle.object_kind(),
            handle.object_id(),
            handle.generation(),
            api,
            artifact_retain_result,
        )
    };
    finish_callback_registration_artifact_outcome(context, outcome, None)
}

pub(crate) fn execute_filter_av_handle_release_use_case<F>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    av_data_id: i64,
    classify_handle: F,
) -> BinderResult<()>
where
    F: FnOnce() -> Result<AvHandleReleaseDescriptor, HalError>,
{
    if av_data_id < 0 {
        return Err(status_from_hal_error(HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "AV data id must not be negative",
        )));
    }
    {
        let guard = lock_runtime(runtime).map_err(status_from_hal_error)?;
        guard
            .preflight_filter_av_handle_release_for_any_lifecycle(
                handle.object_id(),
                handle.generation(),
            )
            .map_err(status_from_hal_error)?;
    }
    let descriptor = classify_handle().map_err(status_from_hal_error)?;
    let mut guard = lock_runtime(runtime).map_err(status_from_hal_error)?;
    guard
        .release_filter_av_handle_for_any_lifecycle(
            handle.object_id(),
            handle.generation(),
            descriptor,
            av_data_id,
        )
        .map_err(status_from_hal_error)
}

pub(crate) fn execute_object_runtime_use_case<T, F>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
    execute: F,
) -> BinderResult<T>
where
    F: FnOnce(
        &mut TunerServiceRuntime,
        AidlObjectHandle,
        ObjectMethodExecutionToken,
    ) -> Result<T, HalError>,
{
    ObjectMethodUseCase::execute_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || Ok((method, ())),
        |runtime, token, ()| execute(runtime, handle, token),
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

pub(crate) fn execute_shared_object_runtime_use_case<T, F>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
    execute: F,
) -> BinderResult<T>
where
    F: FnOnce(
        SharedTunerRuntime,
        AidlObjectHandle,
        ObjectMethodExecutionToken,
    ) -> Result<T, HalError>,
{
    ObjectMethodUseCase::execute_shared_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || Ok((method, ())),
        |runtime, token, ()| execute(runtime, handle, token),
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

pub(crate) fn execute_object_query_use_case(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    request: ObjectQueryRequest,
) -> BinderResult<ObjectQueryResponse> {
    ObjectMethodUseCase::execute_query_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        request,
    )
    .map_err(status_from_hal_error)
}

pub(crate) fn execute_object_query_use_case_with_aidl_input_conversion<Build>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
    build: Build,
) -> BinderResult<ObjectQueryResponse>
where
    Build: FnOnce() -> BinderResult<ObjectQueryRequest>,
{
    ObjectMethodUseCase::execute_query_after_live_with_aidl_input_conversion(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        method,
        build,
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

pub(crate) fn execute_object_runtime_use_case_with_request_builder<T, B, Build, Execute>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    build: Build,
    execute: Execute,
) -> BinderResult<T>
where
    Build: FnOnce() -> BinderResult<(AidlMethodCall, B)>,
    Execute: FnOnce(
        &mut TunerServiceRuntime,
        AidlObjectHandle,
        ObjectMethodExecutionToken,
        B,
    ) -> Result<T, HalError>,
{
    ObjectMethodUseCase::execute_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || build(),
        |runtime, token, built_request| execute(runtime, handle, token, built_request),
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

pub(crate) fn execute_shared_object_runtime_use_case_with_request_builder<T, B, Build, Execute>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    build: Build,
    execute: Execute,
) -> BinderResult<T>
where
    Build: FnOnce() -> BinderResult<(AidlMethodCall, B)>,
    Execute: FnOnce(
        SharedTunerRuntime,
        AidlObjectHandle,
        ObjectMethodExecutionToken,
        B,
    ) -> Result<T, HalError>,
{
    ObjectMethodUseCase::execute_shared_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || build(),
        |runtime, token, built_request| execute(runtime, handle, token, built_request),
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

pub(crate) fn plan_unavailable_object_method_use_case<Build>(
    runtime: &SharedTunerRuntime,
    handle: AidlObjectHandle,
    build: Build,
    message: &'static str,
) -> BinderResult<()>
where
    Build: FnOnce() -> BinderResult<AidlMethodCall>,
{
    let api = ObjectMethodUseCase::preflight_after_live(
        runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || build(),
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })?;
    let failure = AidlFailureSource::RuntimeDispatch(HalError::Unsupported(message));
    let failures = [failure];
    let status = AidlStatusMapper::resolve_failure_by_precedence(api, &failures, false)
        .unwrap_or(TunerStatusCode::UnknownError);
    Err(status_from_tuner_status(status, message))
}

pub fn execute_callback_unregistration_runtime_use_case(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
) -> BinderResult<()> {
    let runtime = context.runtime();
    let api = method.api();
    let outcome = ObjectMethodUseCase::execute_after_live(
        &runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || Ok((method, ())),
        |runtime, token, ()| {
            Ok(runtime.execute_callback_unregistration_for_object_use_case(
                handle.object_kind(),
                handle.object_id(),
                handle.generation(),
                api,
                token,
            ))
        },
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })?;
    finish_owner_callback_cleanup_outcome(context, outcome).map_err(status_from_hal_error)
}

enum CallbackArtifactRetainBridge<'a> {
    Frontend(&'a Strong<dyn IFrontendCallback>),
    Lnb(&'a Strong<dyn ILnbCallback>),
}

impl<'a> CallbackArtifactRetainBridge<'a> {
    fn prepare(
        self,
        context: &SharedAidlServiceContext,
        handle: AidlObjectHandle,
    ) -> Result<PreparedCallbackArtifactToken, HalError> {
        match self {
            Self::Frontend(callback) => context.prepare_frontend_callback(handle, callback),
            Self::Lnb(callback) => context
                .callback_store_lock()
                .map_err(|error| error.into_hal_error("LNB callback準備のstore lock"))?
                .prepare_lnb_callback(handle, callback)
                .map_err(|error| error.into_hal_error("LNB callback artifact prepare failed")),
        }
    }
}

fn execute_callback_registration_after_artifact_bridge(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
    artifact_retain_bridge: CallbackArtifactRetainBridge<'_>,
) -> BinderResult<()> {
    let runtime = context.runtime();
    let api = method.api();
    let registration_finish_lock_failure_command = {
        let guard = lock_runtime(&runtime).map_err(status_from_hal_error)?;
        guard.plan_callback_registration_runtime_finish_lock_failure_cleanup_command(
            handle.object_kind(),
            handle.object_id(),
            handle.generation(),
            api,
        )
    };
    ObjectMethodUseCase::execute_shared_after_live(
        &runtime,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
        || {
            Ok((
                method.clone(),
                (
                    artifact_retain_bridge,
                    registration_finish_lock_failure_command,
                ),
            ))
        },
        |runtime, token, (artifact_retain_bridge, registration_finish_lock_failure_command)| {
            let result = (|| {
                let artifact_retain_result = artifact_retain_bridge.prepare(context, handle);
                let mut guard = match lock_runtime(&runtime) {
                    Ok(guard) => guard,
                    Err(runtime_error) => {
                        return Err(callback_artifact_registration_runtime_lock_failure_error(
                            context,
                            registration_finish_lock_failure_command,
                            artifact_retain_result,
                            runtime_error,
                        ));
                    }
                };
                let mut callback_store = context.callback_store_lock().map_err(|error| {
                    error.into_hal_error("callback artifact store lock failed during registration")
                })?;
                let prepared_registration =
                    artifact_retain_result.as_ref().ok().and_then(|prepared| {
                        callback_store.prepared_frontend_registration(handle, prepared)
                    });
                let death_guard_result = prepared_registration
                    .as_ref()
                    .map(|registration| registration.lock_death_gate())
                    .transpose();
                let validation_error = match &death_guard_result {
                    Err(error) => Some(error.clone().into_hal_error("callback死亡と登録の直列化")),
                    Ok(_)
                        if prepared_registration
                            .as_ref()
                            .is_some_and(|registration| registration.is_dead()) =>
                    {
                        Some(HalError::callback_failed(
                            "linkToDeath",
                            "準備中にcallbackが死亡しました",
                        ))
                    }
                    Ok(_) => None,
                };
                // guardをruntimeとartifactの両commitまで保持する。失敗は通常の取消経路へ渡す。
                let _death_guard = death_guard_result.ok();
                let artifact_retain_result = match (artifact_retain_result, validation_error) {
                    (Ok(prepared), Some(primary)) => {
                        match callback_store.abort_prepared_callback(handle, api, prepared) {
                            Ok(()) => Err(primary),
                            Err(cleanup) => Err(
                                maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                                    "死亡callback準備の取消し",
                                    primary,
                                    cleanup.into_hal_error("callback準備取消し"),
                                ),
                            ),
                        }
                    }
                    (other, _) => other,
                };
                let (artifact_result_for_runtime, prepared_token) = match artifact_retain_result {
                    Ok(prepared_token) => (Ok(()), Some(prepared_token)),
                    Err(error) => (Err(error), None),
                };
                let outcome = guard
                    .execute_callback_registration_after_artifact_result_for_object_use_case(
                        handle.object_kind(),
                        handle.object_id(),
                        handle.generation(),
                        api,
                        artifact_result_for_runtime,
                        token,
                    );

                if !outcome.requires_runtime_finish() {
                    let prepared_token = prepared_token.ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "successful callback registration omitted its prepared artifact token",
                        )
                    })?;
                    let (owner_kind, owner_id, owner_generation, registration_api) =
                        outcome.artifact_key();
                    let artifact_handle =
                        AidlObjectHandle::new(owner_kind, owner_id, owner_generation);
                    callback_store
                        .commit_prepared_callback(artifact_handle, registration_api, prepared_token)
                        .map_err(|error| {
                            error.into_hal_error(
                                "prepared callback artifact commit failed during composite commit",
                            )
                        })?;
                    return outcome.into_primary_result();
                }

                let rollback_result = outcome.rollback_command().map(|command| {
                    let Some(prepared_token) = prepared_token else {
                        return Err(HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "callback registration rollback omitted its prepared artifact token",
                        ));
                    };
                    let registration_api = command.registration_api().ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "prepared callback artifact rollback is missing its registration API",
                        )
                    })?;
                    let artifact_handle = AidlObjectHandle::new(
                        command.owner_kind(),
                        command.owner_id(),
                        command.owner_generation(),
                    );
                    callback_store
                        .abort_prepared_callback(artifact_handle, registration_api, prepared_token)
                        .map(|()| CallbackArtifactCleanupResult::Cleared)
                        .map_err(|error| {
                            error.into_hal_error(
                            "prepared callback artifact abort failed during registration rollback",
                        )
                        })
                });
                guard.finish_callback_registration_after_artifact_result_use_case(
                    outcome,
                    rollback_result,
                )
            })();
            let cleanup = context
                .release_retired_callbacks()
                .map_err(|error| error.into_hal_error("旧callbackの解放"));
            callback_registration_result_after_cleanup(result, cleanup)
        },
    )
    .map_err(|error| match error {
        ObjectMethodUseCaseBuildError::Runtime(error) => status_from_hal_error(error),
        ObjectMethodUseCaseBuildError::Builder(status) => status,
    })
}

fn callback_registration_result_after_cleanup(
    registration: Result<(), HalError>,
    cleanup: Result<(), HalError>,
) -> Result<(), HalError> {
    match (registration, cleanup) {
        (Err(primary), Err(cleanup)) => Err(
            maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                "callback登録後の解放",
                primary,
                cleanup,
            ),
        ),
        (Err(error), _) => Err(error),
        (Ok(()), Err(cleanup)) => {
            // 新登録はcommit済み。失敗batchはstoreに保持され、次回解放時に再試行する。
            log::error!("callback登録成功後の旧callback解放が保留中です: {cleanup:?}");
            Ok(())
        }
        (Ok(()), Ok(())) => Ok(()),
    }
}

pub fn execute_frontend_callback_registration_runtime_use_case(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    callback: &Strong<dyn IFrontendCallback>,
) -> BinderResult<()> {
    execute_callback_registration_after_artifact_bridge(
        context,
        handle,
        AidlMethodCall::FrontendSetCallback,
        CallbackArtifactRetainBridge::Frontend(callback),
    )
}

pub fn execute_lnb_callback_registration_runtime_use_case(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    callback: &Strong<dyn ILnbCallback>,
) -> BinderResult<()> {
    execute_callback_registration_after_artifact_bridge(
        context,
        handle,
        AidlMethodCall::LnbSetCallback,
        CallbackArtifactRetainBridge::Lnb(callback),
    )
}

struct AidlObjectCloseRuntimeExecutor<'a> {
    context: &'a SharedAidlServiceContext,
}

impl<'a> AidlObjectCloseRuntimeExecutor<'a> {
    fn new(context: &'a SharedAidlServiceContext) -> Self {
        Self { context }
    }
}

impl<'a> ObjectCloseRuntimeExecutor for AidlObjectCloseRuntimeExecutor<'a> {
    fn execute_runtime_cleanup(
        &mut self,
        command: ObjectRuntimeCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        let runtime = self.context.runtime();
        let mut guard = lock_runtime(&runtime).map_err(|error| {
            ObjectCloseCleanupFailure::new(CleanupStep::UnregisterRuntime, error)
        })?;
        command.execute(&mut guard)
    }
}

struct AidlObjectArtifactCleanupExecutor<'a> {
    context: &'a SharedAidlServiceContext,
    dvr_wait_deadline: Option<Instant>,
}

impl<'a> AidlObjectArtifactCleanupExecutor<'a> {
    fn new(context: &'a SharedAidlServiceContext, dvr_wait_deadline: Option<Instant>) -> Self {
        Self {
            context,
            dvr_wait_deadline,
        }
    }
}

struct AidlObjectDomainCleanupExecutor<'a> {
    context: &'a SharedAidlServiceContext,
}

impl<'a> AidlObjectDomainCleanupExecutor<'a> {
    fn new(context: &'a SharedAidlServiceContext) -> Self {
        Self { context }
    }

    fn cleanup_frontend(&self, command: ObjectDomainCleanupCommand) -> Result<(), HalError> {
        FrontendWorkerTerminationUseCase::cleanup_after_close_begin(
            self.context.runtime(),
            command,
            FrontendWorkerCancelReason::FrontendClosing,
        )?
        .cleanup_result
    }
}

impl<'a> ObjectDomainCleanupExecutor for AidlObjectDomainCleanupExecutor<'a> {
    fn execute_frontend_cleanup(
        &mut self,
        command: ObjectDomainCleanupCommand,
    ) -> Result<(), HalError> {
        self.cleanup_frontend(command)
    }

    fn execute_lnb_cleanup(&mut self, command: ObjectDomainCleanupCommand) -> Result<(), HalError> {
        close_lnb_explicit_after_object_close_begin_use_case(self.context.runtime(), command)
    }

    fn execute_lnb_drop_leak_record(
        &mut self,
        command: ObjectDomainCleanupCommand,
    ) -> Result<(), HalError> {
        record_lnb_drop_leak_after_domain_cleanup_command(self.context.runtime(), command)
    }
}

fn handle_from_artifact_cleanup_command(
    command: &ObjectArtifactCleanupCommand,
) -> AidlObjectHandle {
    AidlObjectHandle::new(
        command.object_kind(),
        command.object_id(),
        command.generation(),
    )
}

impl<'a> ObjectArtifactCleanupExecutor for AidlObjectArtifactCleanupExecutor<'a> {
    fn execute_callback_cleanup(
        &mut self,
        command: ObjectArtifactCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        let step = command.step();
        let runtime = self.context.runtime();
        let owner_command = {
            let guard = lock_runtime(&runtime)
                .map_err(|error| ObjectCloseCleanupFailure::new(step, error))?;
            command.owner_callback_cleanup_command(&guard)?
        };
        let artifact_result = self
            .context
            .clear_owner_callback_artifacts_bridge(&owner_command);
        let mut guard = match lock_runtime(&runtime) {
            Ok(guard) => guard,
            Err(runtime_error) => {
                let error = callback_artifact_runtime_finish_lock_failure_error(
                    self.context,
                    CallbackArtifactRuntimeSplitPhase::ObjectCloseCleanupFinish,
                    owner_command,
                    &artifact_result,
                    runtime_error,
                );
                return Err(ObjectCloseCleanupFailure::new(step, error));
            }
        };
        guard
            .finish_object_close_callback_cleanup_outcome(command, artifact_result)
            .map(|_| ())
            .map_err(|error| ObjectCloseCleanupFailure::new(step, error))
    }

    fn execute_dvr_status_notifier_cleanup(
        &mut self,
        command: ObjectArtifactCleanupCommand,
    ) -> Result<(), ObjectCloseCleanupFailure> {
        let step = command.step();
        {
            let runtime = self.context.runtime();
            let guard = match self.dvr_wait_deadline {
                Some(deadline) => TunerServiceRuntime::lock_shared_by(
                    &runtime,
                    deadline,
                    "DVR通知worker停止前の実行照合",
                    "DVR状態通知ワーカーの後片付け",
                ),
                None => lock_runtime(&runtime),
            }
            .map_err(|error| ObjectCloseCleanupFailure::new(step, error))?;
            command.validate_execution(&guard)?;
        }
        let handle = handle_from_artifact_cleanup_command(&command);
        finish_dvr_status_notifier_cleanup(self.context, handle, &command, self.dvr_wait_deadline)
            .map_err(|error| ObjectCloseCleanupFailure::new(step, error))
    }
}

fn execute_close_cleanup_plan_with_executor(
    context: &SharedAidlServiceContext,
    attempt: ObjectCloseCleanupAttempt,
    dvr_wait_deadline: Option<Instant>,
) -> (CloseCleanupAttemptCompletion, ObjectCleanupExecutionReport) {
    let mut runtime_executor = AidlObjectCloseRuntimeExecutor::new(context);
    let mut domain_executor = AidlObjectDomainCleanupExecutor::new(context);
    let mut artifact_executor = AidlObjectArtifactCleanupExecutor::new(context, dvr_wait_deadline);
    attempt.execute_cleanup_report_with_executor(
        &mut runtime_executor,
        &mut domain_executor,
        &mut artifact_executor,
    )
}

fn status_from_close_hal_error(
    handle: AidlObjectHandle,
    phase: &'static str,
    error: HalError,
) -> binder::Status {
    status_from_hal_error(log_close_hal_error(handle, phase, error))
}

fn log_close_hal_error(handle: AidlObjectHandle, phase: &'static str, error: HalError) -> HalError {
    log::error!(
        "object close failed: phase={phase} kind={:?} object_id={:?} generation={:?} error={error:?}",
        handle.object_kind(),
        handle.object_id(),
        handle.generation(),
    );
    error
}

fn finish_object_close_plan(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    completion: CloseCleanupAttemptCompletion,
    cleanup_report: ObjectCleanupExecutionReport,
) -> Result<(), HalError> {
    let public_error = cleanup_report
        .first_error()
        .map(ObjectCloseCleanupFailure::into_error);
    let record_result =
        context.record_object_cleanup_diagnostic_fallback(ObjectCleanupDiagnosticRecord::close(
            handle.object_id(),
            handle.generation(),
            cleanup_report,
            public_error,
        ));
    let runtime = context.runtime();
    let finish_result = match lock_runtime(&runtime) {
        Ok(mut guard) => finish_object_close_use_case(&mut guard, completion).map_err(|error| {
            use maleicacid_tuner_hal2_service_runtime::ObjectCleanupFinishError;
            match error {
                ObjectCleanupFinishError::WrongOwner { error, .. } => {
                    guard.mark_service_critical();
                    error
                }
                ObjectCleanupFinishError::Failed(error) => error,
            }
        }),
        Err(error) => Err(error),
    };
    if let Err(error) = record_result {
        log::error!("object closeの診断記録に失敗しました: handle={handle:?} error={error:?}");
    }
    finish_result.map_err(|error| log_close_hal_error(handle, "finish", error))
}

mod drop_leak;
pub(crate) use drop_leak::{
    drop_leak_object, drop_leak_object_from_drop, quarantine_drop_leak_object,
    DropLeakQuarantineOutcome,
};

pub fn close_object_after_close_preflight(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
) -> BinderResult<()> {
    if object_close_is_idempotent_complete(context, handle)? {
        return Ok(());
    }
    let result = execute_close_after_preflight_once(context, handle, method, true)
        .map_err(status_from_hal_error);
    if result.is_err() && object_close_is_idempotent_complete(context, handle)? {
        return Ok(());
    }
    if result.is_err() {
        if context
            .cleanup_is_terminal_for_handle(handle)
            .map_err(|error| status_from_close_hal_error(handle, "terminal-check", error))?
        {
            return result;
        }
        if let Err(error) = context.enqueue_cleanup_retry(handle) {
            return Err(status_from_close_hal_error(handle, "enqueue-retry", error));
        }
    }
    result
}

fn object_close_is_idempotent_complete(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> BinderResult<bool> {
    let runtime = context.runtime();
    let guard = lock_runtime(&runtime).map_err(status_from_hal_error)?;
    ObjectCloseTxn::is_idempotent_complete(
        &guard,
        handle.object_id(),
        handle.generation(),
        handle.object_kind(),
    )
    .map_err(|error| status_from_close_hal_error(handle, "idempotent-check", error))
}

fn execute_close_after_preflight_once(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
    wait_for_dvr: bool,
) -> Result<(), HalError> {
    let (close_plan, dvr_wait_deadline) = {
        let runtime = context.runtime();
        let mut guard = lock_runtime(&runtime)?;
        let deadline = if wait_for_dvr {
            Some(
                Instant::now()
                    .checked_add(Duration::from_millis(
                        guard.capability_snapshot().worker_reaper_deadline_ms,
                    ))
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "DVR通知worker回収期限が上限を超えました",
                        )
                    })?,
            )
        } else {
            None
        };
        let plan = close_object_use_case(
            &mut guard,
            handle.object_id(),
            handle.generation(),
            handle.object_kind(),
            method,
        )
        .map_err(|error| log_close_hal_error(handle, "begin-close", error))?;
        (plan, deadline)
    };
    let cleanup_attempt = {
        let runtime = context.runtime();
        let mut guard = lock_runtime(&runtime)?;
        close_plan
            .begin_cleanup_attempt(&mut guard)
            .map_err(|error| log_close_hal_error(handle, "begin-cleanup", error))?
    };
    let (completion, cleanup_report) =
        execute_close_cleanup_plan_with_executor(context, cleanup_attempt, dvr_wait_deadline);
    finish_object_close_plan(context, handle, completion, cleanup_report)
}

pub(crate) fn retry_cleanup_from_reaper(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
    method: AidlMethodCall,
) -> Result<(), HalError> {
    execute_close_after_preflight_once(context, handle, method, false)
}

#[cfg(test)]
mod tests {
    use maleicacid_tuner_hal2_service_runtime::RootOpenRequest;
    use std::sync::{Arc, Mutex};

    use super::drop_leak::drop_leak_object;
    use super::*;
    use crate::service_context::AidlServiceContext;
    use maleicacid_tuner_hal2_domain_request::{
        AidlApi, AidlMethodCall, AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        RuntimeExecutableRequest,
    };
    use maleicacid_tuner_hal2_service_runtime::RuntimeOwnerRelation;

    #[test]
    fn poisoned_close_preflight_records_service_failure() {
        let context = Arc::new(AidlServiceContext::new(TunerServiceRuntime::new()));
        let runtime = context.runtime();
        let failure_state = runtime.lock().unwrap().failure_state();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = runtime.lock().unwrap();
            panic!("close事前確認を汚染");
        }))
        .is_err());
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Frontend,
            AidlObjectId(1),
            AidlObjectGeneration(1),
        );
        assert!(object_close_is_idempotent_complete(&context, handle).is_err());
        let snapshot = failure_state.snapshot();
        assert!(snapshot.service_critical);
        assert_eq!(snapshot.runtime_lock_poison_count, 1);
    }

    #[test]
    fn callback_cleanup_failure_does_not_reverse_committed_success() {
        let cleanup = HalError::callback_failed("unlinkToDeath", "injected failure");
        assert!(callback_registration_result_after_cleanup(Ok(()), Err(cleanup)).is_ok());
        let primary = HalError::callback_failed("linkToDeath", "injected failure");
        assert!(callback_registration_result_after_cleanup(Err(primary), Ok(())).is_err());
    }

    fn shared_runtime_with_live_object(
        kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        public_runtime_id: i64,
    ) -> SharedTunerRuntime {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let ledger_id = match kind {
            AidlObjectKind::Demux => {
                let mut guard = runtime.lock().unwrap();
                let entry = guard
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::Demux)
                    .map(|(entry, _)| entry)
                    .unwrap();
                guard
                    .unregister_aidl_object_after_registration_failure_for_test(
                        entry.object_id(),
                        entry.generation(),
                    )
                    .unwrap();
                entry.public_runtime_id().0
            }
            AidlObjectKind::Filter => {
                let owner = {
                    let mut guard = runtime.lock().unwrap();
                    guard
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .map(|(entry, _)| entry)
                        .unwrap()
                };
                let runtime_open = ObjectMethodUseCase::execute_after_live(
                    &runtime,
                    owner.object_id(),
                    owner.generation(),
                    AidlObjectKind::Demux,
                    || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                        let request = maleicacid_tuner_hal2_demux::OpenFilterRequest {
                            open_type: maleicacid_tuner_hal2_demux::FilterOpenType::TsRaw,
                            buffer_size: 4096,
                            callback_present: true,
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
                                owner.object_id(),
                                owner.generation(),
                                &request,
                                dispatch,
                            )
                    },
                )
                .unwrap();
                let mut guard = runtime.lock().unwrap();
                guard
                    .commit_prepared_child_object(
                        runtime_open.runtime_entry.object_id(),
                        runtime_open.runtime_entry.generation(),
                    )
                    .unwrap();
                guard
                    .unregister_aidl_object_after_registration_failure_for_test(
                        runtime_open.runtime_entry.object_id(),
                        runtime_open.runtime_entry.generation(),
                    )
                    .unwrap();
                guard
                    .register_aidl_object_for_runtime_for_test(
                        kind,
                        object_id,
                        generation,
                        i64::from(runtime_open.filter_id),
                        RuntimeOwnerRelation::Demux {
                            demux: owner.object_id(),
                            generation: owner.generation(),
                        },
                    )
                    .unwrap();
                drop(guard);
                return runtime;
            }
            AidlObjectKind::Dvr => {
                let owner = {
                    let mut guard = runtime.lock().unwrap();
                    guard
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::Demux)
                        .map(|(entry, _)| entry)
                        .unwrap()
                };
                let runtime_open = ObjectMethodUseCase::execute_after_live(
                    &runtime,
                    owner.object_id(),
                    owner.generation(),
                    AidlObjectKind::Demux,
                    || -> Result<_, maleicacid_tuner_hal2_common::HalError> {
                        let request = maleicacid_tuner_hal2_domain_request::OpenDvrRequest {
                            kind: maleicacid_tuner_hal2_domain_request::DvrOpenKind::Record,
                            buffer_size: 4096,
                        };
                        Ok((AidlMethodCall::DemuxOpenDvr(request.clone()), request))
                    },
                    |runtime, dispatch, request| {
                        runtime
                            .child_open_txn()
                            .open_dvr_child_runtime_for_demux_object(
                                owner.object_id(),
                                owner.generation(),
                                request,
                                dispatch,
                            )
                    },
                )
                .unwrap();
                let mut guard = runtime.lock().unwrap();
                guard
                    .commit_prepared_child_object(
                        runtime_open.runtime_entry.object_id(),
                        runtime_open.runtime_entry.generation(),
                    )
                    .unwrap();
                guard
                    .unregister_aidl_object_after_registration_failure_for_test(
                        runtime_open.runtime_entry.object_id(),
                        runtime_open.runtime_entry.generation(),
                    )
                    .unwrap();
                guard
                    .register_aidl_object_for_runtime_for_test(
                        kind,
                        object_id,
                        generation,
                        i64::from(runtime_open.dvr_id),
                        RuntimeOwnerRelation::Demux {
                            demux: owner.object_id(),
                            generation: owner.generation(),
                        },
                    )
                    .unwrap();
                drop(guard);
                return runtime;
            }
            AidlObjectKind::Descrambler => {
                let mut guard = runtime.lock().unwrap();
                let entry = guard
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::Descrambler)
                    .map(|(entry, _)| entry)
                    .unwrap();
                guard
                    .unregister_aidl_object_after_registration_failure_for_test(
                        entry.object_id(),
                        entry.generation(),
                    )
                    .unwrap();
                entry.public_runtime_id().0
            }
            AidlObjectKind::Frontend | AidlObjectKind::Lnb | AidlObjectKind::Tuner => {
                public_runtime_id
            }
        };
        let mut guard = runtime.lock().unwrap();
        guard
            .register_aidl_object_for_runtime_for_test(
                kind,
                object_id,
                generation,
                ledger_id,
                RuntimeOwnerRelation::Root,
            )
            .unwrap();
        drop(guard);
        runtime
    }

    #[test]
    fn shared_runtime_with_live_object_remaps_published_child() {
        use maleicacid_tuner_hal2_service_runtime::RuntimeObjectLifecycleSnapshot;

        for kind in [AidlObjectKind::Filter, AidlObjectKind::Dvr] {
            let object_id = AidlObjectId(91_080);
            let generation = AidlObjectGeneration(2);
            let runtime = shared_runtime_with_live_object(kind, object_id, generation, 91_080);
            let snapshots = runtime
                .lock()
                .unwrap()
                .runtime_object_diagnostic_snapshots();
            assert_eq!(snapshots.len(), 2);
            let child = snapshots
                .iter()
                .find(|snapshot| snapshot.object_kind() == kind)
                .unwrap();
            assert_eq!(child.object_id(), object_id);
            assert_eq!(child.generation(), generation);
            assert_eq!(child.lifecycle(), RuntimeObjectLifecycleSnapshot::Live);
            assert_ne!(child.public_runtime_id().0, 91_080);
            assert!(snapshots.iter().any(|snapshot| {
                snapshot.object_kind() == AidlObjectKind::Demux
                    && snapshot.lifecycle() == RuntimeObjectLifecycleSnapshot::Live
            }));
        }
    }

    fn shared_runtime_with_object_table_only(
        kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        public_runtime_id: i64,
    ) -> SharedTunerRuntime {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        runtime
            .lock()
            .unwrap()
            .register_aidl_object_for_runtime_for_test(
                kind,
                object_id,
                generation,
                public_runtime_id,
                RuntimeOwnerRelation::Root,
            )
            .unwrap();
        runtime
    }

    fn context_for_runtime(runtime: &SharedTunerRuntime) -> SharedAidlServiceContext {
        AidlServiceContext::from_shared_runtime_for_test(runtime.clone())
    }

    fn retain_test_callback_marker_as_hal(
        context: &SharedAidlServiceContext,
        handle: AidlObjectHandle,
        api: AidlApi,
    ) -> Result<(), HalError> {
        context
            .retain_test_callback_marker(handle, api)
            .map_err(|error| error.into_hal_error("test callback marker retain failed"))
    }

    fn record_callback_registration_for_test(
        runtime: &SharedTunerRuntime,
        handle: AidlObjectHandle,
        api: AidlApi,
    ) {
        let mut guard = runtime.lock().unwrap();
        let outcome = guard.record_callback_artifact_after_owner_ready_use_case(
            handle.object_kind(),
            handle.object_id(),
            handle.generation(),
            api,
            Ok(()),
        );
        guard
            .finish_callback_registration_after_artifact_result_use_case(outcome, None)
            .unwrap();
    }

    #[test]
    fn query_use_case_rejects_missing_object_before_execute() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_010),
            AidlObjectGeneration(1),
        );
        let result =
            execute_object_query_use_case(&runtime, handle, ObjectQueryRequest::FilterGetId);
        assert!(result.is_err());
    }

    #[test]
    fn drop_leak_registry_missing_is_reported_after_quarantine() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_object_table_only(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
            91_011,
        );

        let result = drop_leak_object(&context_for_runtime(&runtime), handle);

        assert!(result.is_err());
    }

    #[test]
    fn drop_leak_from_drop_records_returned_error() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_012),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_object_table_only(
            AidlObjectKind::Filter,
            AidlObjectId(91_012),
            AidlObjectGeneration(1),
            91_012,
        );
        let context = context_for_runtime(&runtime);
        let before = context.drop_leak_error_record_count();

        drop_leak_object_from_drop(&context, handle);

        assert_eq!(context.drop_leak_error_record_count(), before + 1);
    }

    #[test]
    fn drop_leak_diagnostic_records_are_bounded_and_dropped_count_is_observable() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_013),
            AidlObjectGeneration(1),
        );
        let context = AidlServiceContext::shared(TunerServiceRuntime::new());
        let status = status_unknown_error("drop leak diagnostic bounded store test");

        for _ in 0..70 {
            context.record_drop_leak_error(handle, &status);
        }

        assert_eq!(context.drop_leak_error_record_count(), 64);
        assert!(context.drop_leak_error_records_dropped_count() > 0);
        assert_eq!(context.drop_leak_error_record_failure_count(), 0);
    }

    #[test]
    fn drop_leak_clears_runtime_callback_registration_and_quarantines_object() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_001),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Filter,
            AidlObjectId(91_001),
            AidlObjectGeneration(1),
            91_001,
        );
        let context = context_for_runtime(&runtime);
        context.clear_owner_callbacks_for_test(handle).unwrap();
        context
            .retain_test_callback_marker(handle, AidlApi::DemuxOpenFilter)
            .unwrap();
        record_callback_registration_for_test(&runtime, handle, AidlApi::DemuxOpenFilter);

        drop_leak_object(&context, handle).unwrap();

        assert!(!context
            .has_callback_for_owner(handle, AidlApi::DemuxOpenFilter)
            .unwrap());
    }

    #[test]
    fn drop_leak_demux_clears_descendant_filter_callback_and_quarantines_descendant() {
        let demux_handle = AidlObjectHandle::new(
            AidlObjectKind::Demux,
            AidlObjectId(91_020),
            AidlObjectGeneration(1),
        );
        let filter_handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_021),
            AidlObjectGeneration(1),
        );
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        {
            let mut guard = runtime.lock().unwrap();
            guard
                .register_aidl_object_for_runtime_for_test(
                    AidlObjectKind::Demux,
                    demux_handle.object_id(),
                    demux_handle.generation(),
                    91_020,
                    RuntimeOwnerRelation::Root,
                )
                .unwrap();
            guard
                .register_aidl_object_for_runtime_for_test(
                    AidlObjectKind::Filter,
                    filter_handle.object_id(),
                    filter_handle.generation(),
                    91_021,
                    RuntimeOwnerRelation::Demux {
                        demux: demux_handle.object_id(),
                        generation: demux_handle.generation(),
                    },
                )
                .unwrap();
        }
        let context = context_for_runtime(&runtime);
        context
            .retain_test_callback_marker(filter_handle, AidlApi::DemuxOpenFilter)
            .unwrap();
        record_callback_registration_for_test(&runtime, filter_handle, AidlApi::DemuxOpenFilter);

        let result = drop_leak_object(&context, demux_handle);

        assert!(result.is_err());
        assert!(!context
            .has_callback_for_owner(filter_handle, AidlApi::DemuxOpenFilter)
            .unwrap());
    }

    #[test]
    fn drop_leak_returns_error_without_marking_callback_unhealthy_when_domain_drop_record_fails() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Lnb,
            AidlObjectId(91_002),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Lnb,
            AidlObjectId(91_002),
            AidlObjectGeneration(1),
            91_002,
        );
        let context = context_for_runtime(&runtime);
        context.clear_owner_callbacks_for_test(handle).unwrap();
        context
            .retain_test_callback_marker(handle, AidlApi::LnbSetCallback)
            .unwrap();
        record_callback_registration_for_test(&runtime, handle, AidlApi::LnbSetCallback);

        assert!(drop_leak_object(&context, handle).is_err());

        assert!(!context
            .has_callback_for_owner(handle, AidlApi::LnbSetCallback)
            .unwrap());
    }

    #[test]
    fn close_object_after_close_preflight_closes_live_object_and_commits_closed() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Demux,
            AidlObjectId(91_003),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Demux,
            AidlObjectId(91_003),
            AidlObjectGeneration(1),
            91_003,
        );

        close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::DemuxClose,
        )
        .expect("close succeeds");
    }

    #[test]
    fn execute_runtime_request_builder_runs_under_lifecycle_lock() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_010),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Filter,
            AidlObjectId(91_010),
            AidlObjectGeneration(1),
            91_010,
        );
        let runtime_for_builder = runtime.clone();
        let builder_saw_lock = Arc::new(Mutex::new(false));
        let builder_saw_lock_for_builder = builder_saw_lock.clone();

        execute_object_runtime_use_case_with_request_builder(
            &runtime,
            handle,
            || {
                assert!(runtime_for_builder.try_lock().is_err());
                *builder_saw_lock_for_builder.lock().unwrap() = true;
                Ok((AidlMethodCall::FilterGetId, ()))
            },
            |_runtime, _handle, _dispatch_proof, ()| Ok(()),
        )
        .expect("request-builder method succeeds");

        assert!(*builder_saw_lock.lock().unwrap());
    }

    #[test]
    fn execute_runtime_request_builder_checks_lifecycle_before_builder() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_object_table_only(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
            91_011,
        );
        {
            let mut guard = runtime.lock().unwrap();
            let _close_plan = close_object_use_case(
                &mut guard,
                handle.object_id(),
                handle.generation(),
                handle.object_kind(),
                AidlMethodCall::FilterClose,
            )
            .expect("public close use-case begins close");
        }
        let builder_called = Arc::new(Mutex::new(false));
        let builder_called_for_builder = builder_called.clone();

        let result: BinderResult<()> = execute_object_runtime_use_case_with_request_builder(
            &runtime,
            handle,
            || {
                *builder_called_for_builder.lock().unwrap() = true;
                Ok((AidlMethodCall::FilterGetId, ()))
            },
            |_runtime, _handle, _dispatch_proof, ()| Ok(()),
        );

        assert!(result.is_err());
        assert!(!*builder_called.lock().unwrap());
    }

    #[test]
    fn close_object_after_preflight_marks_cleanup_failed_when_domain_cleanup_fails() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Lnb,
            AidlObjectId(91_004),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Lnb,
            AidlObjectId(91_004),
            AidlObjectGeneration(1),
            91_004,
        );

        let result = close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::LnbClose,
        );

        assert!(result.is_err());
    }

    #[test]
    fn reaper_retry_preserves_domain_error_and_cleanup_diagnostic() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Lnb,
            AidlObjectId(91_064),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            handle.object_kind(),
            handle.object_id(),
            handle.generation(),
            91_064,
        );
        let context = context_for_runtime(&runtime);

        for _ in 0..2 {
            let error =
                retry_cleanup_from_reaper(&context, handle, AidlMethodCall::LnbClose).unwrap_err();
            assert!(matches!(
                &error,
                HalError::InvalidArgument {
                    kind: HalInvalidArgumentKind::NumericRange,
                    ..
                }
            ));
            let snapshot = runtime
                .lock()
                .unwrap()
                .object_cleanup_diagnostics()
                .unwrap();
            let record = snapshot.records().last().unwrap();
            assert_eq!(record.object_id(), handle.object_id());
            assert_eq!(record.generation(), handle.generation());
            assert_eq!(record.public_error(), Some(&error));
            let failure = record.report().clone().into_result().unwrap_err();
            assert_eq!(failure.step(), CleanupStep::ReleaseBackend);
            assert_eq!(failure.error(), &error);
        }
    }

    #[test]
    fn callback_artifact_registration_core_rolls_back_store_when_registry_record_fails() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_007),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Filter,
            AidlObjectId(91_007),
            AidlObjectGeneration(1),
            91_007,
        );
        let context = context_for_runtime(&runtime);
        context.clear_owner_callbacks_for_test(handle).unwrap();
        let retain_result =
            retain_test_callback_marker_as_hal(&context, handle, AidlApi::DemuxOpenFilter);
        {
            let mut guard = runtime.lock().unwrap();
            let _close_plan = close_object_use_case(
                &mut guard,
                handle.object_id(),
                handle.generation(),
                handle.object_kind(),
                AidlMethodCall::FilterClose,
            )
            .expect("public close use-case begins close");
        }
        let result = finish_callback_artifact_registration_after_owner_ready_hal(
            &context,
            handle,
            AidlApi::DemuxOpenFilter,
            retain_result,
        );

        assert!(result.is_err());
        assert!(!context
            .has_callback_for_owner(handle, AidlApi::DemuxOpenFilter)
            .unwrap());
    }

    #[test]
    fn callback_artifact_registration_failure_rolls_back_store_without_registry_cleanup_error() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Lnb,
            AidlObjectId(91_016),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Lnb,
            AidlObjectId(91_016),
            AidlObjectGeneration(1),
            91_016,
        );
        let context = context_for_runtime(&runtime);
        context.clear_owner_callbacks_for_test(handle).unwrap();
        {
            let mut guard = runtime.lock().unwrap();
            let _close_plan = close_object_use_case(
                &mut guard,
                handle.object_id(),
                handle.generation(),
                handle.object_kind(),
                AidlMethodCall::LnbClose,
            )
            .expect("public close use-case begins close");
        }
        let retain_result =
            retain_test_callback_marker_as_hal(&context, handle, AidlApi::LnbSetCallback);
        let result = finish_callback_artifact_registration_after_owner_ready_hal(
            &context,
            handle,
            AidlApi::LnbSetCallback,
            retain_result,
        );

        assert!(result.is_err());
        assert!(!context
            .has_callback_for_owner(handle, AidlApi::LnbSetCallback)
            .unwrap());
    }

    #[test]
    fn callback_artifact_bridge_clears_store_without_owning_runtime_registry_policy() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_060),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Filter,
            AidlObjectId(91_060),
            AidlObjectGeneration(1),
            91_060,
        );
        let context = context_for_runtime(&runtime);
        context
            .retain_test_callback_marker(handle, AidlApi::DemuxOpenFilter)
            .unwrap();
        record_callback_registration_for_test(&runtime, handle, AidlApi::DemuxOpenFilter);
        assert!(context
            .has_callback_for_owner(handle, AidlApi::DemuxOpenFilter)
            .unwrap());

        let command = {
            let mut guard = runtime.lock().unwrap();
            *guard
                .begin_filter_child_open_object_failure_cleanup_use_case(
                    handle.object_id(),
                    handle.generation(),
                    91_060,
                )
                .command()
        };

        context
            .clear_owner_callback_artifacts_bridge(&command)
            .expect("bridge should clear callback artifact");

        assert!(!context
            .has_callback_for_owner(handle, AidlApi::DemuxOpenFilter)
            .unwrap());
    }

    #[test]
    fn callback_unregistration_success_clears_runtime_and_artifact() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Frontend,
            AidlObjectId(91_020),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Frontend,
            AidlObjectId(91_020),
            AidlObjectGeneration(1),
            91_020,
        );
        let context = context_for_runtime(&runtime);
        let retain_result =
            retain_test_callback_marker_as_hal(&context, handle, AidlApi::FrontendSetCallback);
        finish_callback_artifact_registration_after_owner_ready_hal(
            &context,
            handle,
            AidlApi::FrontendSetCallback,
            retain_result,
        )
        .expect("callback registration succeeds");

        let result: BinderResult<()> = execute_callback_unregistration_runtime_use_case(
            &context,
            handle,
            AidlMethodCall::FrontendSetCallback,
        );

        assert!(result.is_ok());
        assert!(!context
            .has_callback_for_owner(handle, AidlApi::FrontendSetCallback)
            .unwrap());
    }

    #[test]
    fn close_object_after_close_preflight_retries_cleanup_failed_object() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Demux,
            AidlObjectId(91_006),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_object_table_only(
            AidlObjectKind::Demux,
            AidlObjectId(91_006),
            AidlObjectGeneration(1),
            1,
        );

        let first = close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::DemuxClose,
        );
        assert!(first.is_err());

        let second = close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::DemuxClose,
        );

        assert!(second.is_err());
    }

    #[test]
    fn close_object_after_close_preflight_rejects_closed_object() {
        let handle = AidlObjectHandle::new(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
        );
        let runtime = shared_runtime_with_live_object(
            AidlObjectKind::Filter,
            AidlObjectId(91_011),
            AidlObjectGeneration(1),
            91_011,
        );

        close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::FilterClose,
        )
        .expect("first close succeeds");

        assert!(close_object_after_close_preflight(
            &context_for_runtime(&runtime),
            handle,
            AidlMethodCall::FilterClose,
        )
        .is_err());
    }
}
