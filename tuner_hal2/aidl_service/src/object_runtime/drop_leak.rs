use super::{
    execute_close_after_preflight_once, status_from_hal_error, AidlObjectArtifactCleanupExecutor,
    AidlObjectCloseRuntimeExecutor, AidlObjectDomainCleanupExecutor, AidlObjectHandle,
    BinderResult,
};
use crate::service_context::SharedAidlServiceContext;
use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, AidlObjectKind};
use maleicacid_tuner_hal2_service_runtime::{
    aidl_object_cleanup_disposition, quarantine_object_drop_leak_use_case,
    AidlObjectCleanupDisposition, ObjectCleanupDiagnosticRecord, ObjectDropLeakQuarantineStart,
    TunerServiceRuntime,
};

pub(crate) fn drop_leak_object(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> BinderResult<()> {
    if context
        .cleanup_is_terminal_for_handle(handle)
        .map_err(status_from_hal_error)?
    {
        return Ok(());
    }
    let method = close_method_for_drop(handle.object_kind()).map_err(status_from_hal_error)?;
    let result = execute_close_after_preflight_once(context, handle, method, false)
        .map_err(status_from_hal_error);
    if result.is_err() {
        context
            .enqueue_cleanup_retry(handle)
            .map_err(status_from_hal_error)?;
    }
    result
}

fn close_method_for_drop(
    kind: AidlObjectKind,
) -> Result<AidlMethodCall, maleicacid_tuner_hal2_common::HalError> {
    match kind {
        AidlObjectKind::Frontend => Ok(AidlMethodCall::FrontendClose),
        AidlObjectKind::Demux => Ok(AidlMethodCall::DemuxClose),
        AidlObjectKind::Filter => Ok(AidlMethodCall::FilterClose),
        AidlObjectKind::Dvr => Ok(AidlMethodCall::DvrClose),
        AidlObjectKind::Descrambler => Ok(AidlMethodCall::DescramblerClose),
        AidlObjectKind::Lnb => Ok(AidlMethodCall::LnbClose),
        AidlObjectKind::Tuner => Err(maleicacid_tuner_hal2_common::HalError::internal(
            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
            "root tuner object reached object Drop cleanup",
        )),
    }
}

/// 対象objectの隔離結果。Supervisor移管は物理cleanupの完了とは異なる。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DropLeakQuarantineOutcome {
    Completed,
    SupervisedPending,
    OwnedByExistingCleanup,
}

pub(crate) fn quarantine_drop_leak_object(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) -> BinderResult<DropLeakQuarantineOutcome> {
    let runtime_handle = context.runtime();
    let plan = {
        let mut runtime = TunerServiceRuntime::lock_shared(&runtime_handle, "Drop漏れ隔離")
            .map_err(status_from_hal_error)?;
        match aidl_object_cleanup_disposition(
            &runtime,
            handle.object_id(),
            handle.generation(),
            handle.object_kind(),
        )
        .map_err(status_from_hal_error)?
        {
            AidlObjectCleanupDisposition::Stale | AidlObjectCleanupDisposition::Closed => {
                return Ok(DropLeakQuarantineOutcome::Completed);
            }
            AidlObjectCleanupDisposition::QuarantineSupervised => {
                return Ok(DropLeakQuarantineOutcome::SupervisedPending);
            }
            AidlObjectCleanupDisposition::QuarantineAwaitingReport
            | AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation => {
                return Ok(DropLeakQuarantineOutcome::OwnedByExistingCleanup);
            }
            _ => {}
        }
        quarantine_object_drop_leak_use_case(&mut runtime, handle.object_id(), handle.generation())
            .map_err(status_from_hal_error)?
    };
    let ObjectDropLeakQuarantineStart::Prepared(plan) = plan else {
        return Ok(DropLeakQuarantineOutcome::OwnedByExistingCleanup);
    };
    let report = plan.execute_terminalization_report_with_executor(
        &mut AidlObjectCloseRuntimeExecutor::new(context),
        &mut AidlObjectDomainCleanupExecutor::new(context),
        &mut AidlObjectArtifactCleanupExecutor::new(context, None),
    );
    let (result, diagnostic) =
        match TunerServiceRuntime::lock_shared(&runtime_handle, "Drop漏れ後片付け完了確定")
        {
            Ok(mut runtime) => {
                let (result, report) = report.finish(&mut runtime);
                let result = result.map_err(|error| {
                    use maleicacid_tuner_hal2_service_runtime::ObjectCleanupFinishError;
                    match error {
                        ObjectCleanupFinishError::WrongOwner { error, .. } => {
                            runtime.mark_service_critical();
                            error
                        }
                        ObjectCleanupFinishError::Failed(error) => error,
                    }
                });
                (result, report)
            }
            Err(error) => (Err(error), report.report().clone()),
        };
    let result = result.and_then(|pending| {
        if !pending {
            return Ok(DropLeakQuarantineOutcome::Completed);
        }
        match context.cleanup_retry_disposition(handle)? {
            AidlObjectCleanupDisposition::QuarantineAwaitingStopConfirmation => {
                match context.enqueue_cleanup_retry(handle) {
                    Ok(()) => Ok(DropLeakQuarantineOutcome::OwnedByExistingCleanup),
                    Err(
                        error @ maleicacid_tuner_hal2_common::HalError::InvalidState {
                            kind:
                                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                            ..
                        },
                    ) => {
                        // 受付前に同世代の実回収票が到着した競合だけを完了にする。
                        // 共有回収基盤の異常や汚染診断はこの分岐で抑止しない。
                        match context.cleanup_retry_disposition(handle)? {
                            AidlObjectCleanupDisposition::Closed
                            | AidlObjectCleanupDisposition::Stale => {
                                Ok(DropLeakQuarantineOutcome::Completed)
                            }
                            AidlObjectCleanupDisposition::QuarantineSupervised => {
                                Ok(DropLeakQuarantineOutcome::SupervisedPending)
                            }
                            _ => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                }
            }
            AidlObjectCleanupDisposition::QuarantineSupervised => {
                Ok(DropLeakQuarantineOutcome::SupervisedPending)
            }
            disposition if disposition.recovery_settled() => {
                Ok(DropLeakQuarantineOutcome::Completed)
            }
            _ => Err(maleicacid_tuner_hal2_common::HalError::cleanup_failed(
                "Drop漏れ後片付け完了確定",
                "未完DVR回収義務を確定できませんでした",
            )),
        }
    });
    let public_error = result.as_ref().err().cloned();
    if let Err(error) = context.record_object_cleanup_diagnostic_fallback(
        ObjectCleanupDiagnosticRecord::drop_leak_terminalization(
            handle.object_id(),
            handle.generation(),
            diagnostic,
            public_error,
        ),
    ) {
        log::error!("drop-leak cleanupの診断記録に失敗しました: handle={handle:?} error={error:?}");
    }
    result.map_err(status_from_hal_error)
}

pub(crate) fn drop_leak_object_from_drop(
    context: &SharedAidlServiceContext,
    handle: AidlObjectHandle,
) {
    if handle.object_kind() == AidlObjectKind::Filter {
        let runtime_handle = context.runtime();
        let result = TunerServiceRuntime::lock_shared(&runtime_handle, "最終AV参照終了")
            .map_err(status_from_hal_error)
            .and_then(|mut runtime| {
                runtime
                    .finalize_filter_av_release_state_after_last_reference(
                        handle.object_id(),
                        handle.generation(),
                    )
                    .map_err(status_from_hal_error)
            });
        if let Err(status) = result {
            context.record_drop_leak_error(handle, &status);
        }
    }
    if let Err(status) = drop_leak_object(context, handle) {
        context.record_drop_leak_error(handle, &status);
    }
}
