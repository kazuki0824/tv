use crate::boot::{
    attach_diagnostic_detail_to_public_error, format_dvr_queue_cleanup_report,
    format_filter_runtime_operation_report, TunerServiceRuntime,
};
use crate::diagnostics::DemuxTransactionDiagnosticRecord;
use crate::registry::{DemuxRuntimeId, DvrRuntimeId, FilterRuntimeId};
use maleicacid_tuner_hal2_common::{HalError, HalInternalKind, HalInvalidStateKind};
use maleicacid_tuner_hal2_demux::{
    DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind, DvrKind, DvrQueueCleanupOutcome,
    DvrQueueCleanupReport, DvrQueueCleanupSkipReason, DvrQueueCleanupStep,
    DvrRuntimeOperationRequest, FilterRuntimeOperationRequest,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QueueCleanupTarget {
    Filter { filter_id: i32 },
    Dvr { dvr_id: i32 },
}

type DvrQueueCleanupFailure = (DvrQueueCleanupStep, DemuxRuntimeError);
type DvrDemuxCleanupResult = Result<(DvrKind, Option<DvrQueueCleanupFailure>), DemuxRuntimeError>;

pub(crate) struct QueueCleanupUseCase<'a> {
    runtime: &'a mut TunerServiceRuntime,
    target: QueueCleanupTarget,
}

impl<'a> QueueCleanupUseCase<'a> {
    pub(crate) fn filter(runtime: &'a mut TunerServiceRuntime, filter_id: i32) -> Self {
        Self {
            runtime,
            target: QueueCleanupTarget::Filter { filter_id },
        }
    }

    pub(crate) fn dvr(runtime: &'a mut TunerServiceRuntime, dvr_id: i32) -> Self {
        Self {
            runtime,
            target: QueueCleanupTarget::Dvr { dvr_id },
        }
    }

    pub(crate) fn execute(self) -> Result<(), HalError> {
        match self.target {
            QueueCleanupTarget::Filter { filter_id } => self.execute_filter(filter_id),
            QueueCleanupTarget::Dvr { dvr_id } => self.execute_dvr(dvr_id),
        }
    }

    fn execute_filter(self, filter_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self
            .runtime
            .registry()
            .filter(FilterRuntimeId(filter_id))
            .map(|entry| entry.owner_demux_id)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "filter registry entry is missing",
                )
            })?;
        let (report, result) = self
            .runtime
            .registry_mut()
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtime is missing",
                )
            })?
            .execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(filter_id));
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                let primary = TunerServiceRuntime::map_filter_runtime_error(&error);
                let diagnostic_id = self.runtime.allocate_demux_transaction_diagnostic_id();
                let detail = format_filter_runtime_operation_report(diagnostic_id, &report);
                self.runtime.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::filter_runtime_operation(
                        diagnostic_id,
                        owner_demux_id,
                        filter_id,
                        report,
                        primary.clone(),
                    ),
                );
                Err(attach_diagnostic_detail_to_public_error(primary, detail))
            }
        }
    }

    fn execute_dvr(self, dvr_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self
            .runtime
            .registry()
            .dvr(DvrRuntimeId(dvr_id))
            .map(|entry| entry.owner_demux_id)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR registry entry is missing",
                )
            })?;
        let (mut report, demux_result) = execute_dvr_demux_cleanup_protocol(
            self.runtime
                .registry_mut()
                .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "owner demux runtime is missing",
                    )
                })?,
            dvr_id,
        );
        let (kind, demux_failure) = match demux_result {
            Ok(committed) => committed,
            Err(error) => {
                let primary = TunerServiceRuntime::map_dvr_runtime_error(&error);
                return Err(record_dvr_queue_cleanup_failure(
                    self.runtime,
                    owner_demux_id,
                    dvr_id,
                    report,
                    primary,
                ));
            }
        };
        let mut primary_failure = demux_failure
            .map(|(step, error)| (step, TunerServiceRuntime::map_dvr_runtime_error(&error)));

        if kind == DvrKind::Record {
            report.skipped(
                DvrQueueCleanupStep::PlaybackResidualDiscard,
                DvrQueueCleanupSkipReason::PlaybackOnly,
            );
            report.skipped(
                DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit,
                DvrQueueCleanupSkipReason::PlaybackOnly,
            );
            return finish_dvr_queue_cleanup(
                self.runtime,
                owner_demux_id,
                dvr_id,
                report,
                primary_failure,
            );
        }

        let dropped_bytes = self
            .runtime
            .discard_playback_consume_for_queue_cleanup(dvr_id);
        report.succeeded(DvrQueueCleanupStep::PlaybackResidualDiscard);
        if dropped_bytes == 0 {
            report.skipped(
                DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit,
                DvrQueueCleanupSkipReason::NoRetainedPlaybackBytes,
            );
            return finish_dvr_queue_cleanup(
                self.runtime,
                owner_demux_id,
                dvr_id,
                report,
                primary_failure,
            );
        }

        let diagnostic_result = self
            .runtime
            .registry_mut()
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                (
                    DemuxRuntimeErrorKind::DvrMissing,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "owner demux runtime disappeared after playback flush",
                    ),
                )
            })
            .and_then(|demux| {
                demux
                    .note_playback_consume_boundary_discard(dvr_id, dropped_bytes)
                    .map_err(|error| {
                        (
                            error.kind,
                            TunerServiceRuntime::map_dvr_runtime_error(&error),
                        )
                    })
            });
        match diagnostic_result {
            Ok(()) => {
                report.succeeded(DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit);
            }
            Err((error_kind, primary)) => {
                report.failed(
                    DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit,
                    error_kind,
                );
                if primary_failure.is_none() {
                    primary_failure = Some((
                        DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit,
                        primary,
                    ));
                }
            }
        }
        finish_dvr_queue_cleanup(
            self.runtime,
            owner_demux_id,
            dvr_id,
            report,
            primary_failure,
        )
    }
}

fn execute_dvr_demux_cleanup_protocol(
    demux: &mut DemuxRuntime,
    dvr_id: i32,
) -> (DvrQueueCleanupReport, DvrDemuxCleanupResult) {
    let mut report = DvrQueueCleanupReport::new(dvr_id);
    let outcome = match demux.execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(dvr_id)) {
        Ok(outcome) => {
            report.succeeded(DvrQueueCleanupStep::Prepare);
            report.succeeded(DvrQueueCleanupStep::QueueClear);
            report.succeeded(DvrQueueCleanupStep::QueueEpochCommit);
            outcome
        }
        Err(error) => {
            let failed_step = error.failed_step();
            let outcome = error.outcome();
            let rollback = error.rollback_result();
            let error = error.error();
            if failed_step != DvrQueueCleanupStep::Prepare {
                report.succeeded(DvrQueueCleanupStep::Prepare);
            }
            record_dvr_queue_boundary_failure(&mut report, failed_step, error.kind, rollback);
            report.finish(outcome);
            return (report, Err(error));
        }
    };

    let first_failure = record_dvr_post_commit_demux_results(
        &mut report,
        outcome.runtime_state_result,
        outcome.playback_pipeline_reset,
        outcome.playback_pcr_invalidated,
        outcome.record_index_reset,
    );

    (report, Ok((outcome.kind, first_failure)))
}

fn record_dvr_queue_boundary_failure(
    report: &mut DvrQueueCleanupReport,
    failed_step: DvrQueueCleanupStep,
    error_kind: DemuxRuntimeErrorKind,
    rollback: Option<Result<(), DemuxRuntimeErrorKind>>,
) {
    if failed_step == DvrQueueCleanupStep::QueueEpochCommit {
        skip_dvr_queue_cleanup_steps(report, &[DvrQueueCleanupStep::QueueClear]);
    }
    report.failed(failed_step, error_kind);
    if failed_step == DvrQueueCleanupStep::Prepare {
        skip_dvr_queue_cleanup_steps(report, &[DvrQueueCleanupStep::QueueClear]);
    }
    if matches!(
        failed_step,
        DvrQueueCleanupStep::Prepare | DvrQueueCleanupStep::QueueClear
    ) {
        skip_dvr_queue_cleanup_steps(report, &[DvrQueueCleanupStep::QueueEpochCommit]);
    }
    match rollback {
        Some(Ok(())) => report.succeeded(DvrQueueCleanupStep::QueueRollback),
        Some(Err(error)) => report.failed(DvrQueueCleanupStep::QueueRollback, error),
        None => report.skipped(
            DvrQueueCleanupStep::QueueRollback,
            DvrQueueCleanupSkipReason::PrerequisiteFailed,
        ),
    }
    skip_dvr_queue_cleanup_steps(
        report,
        &[
            DvrQueueCleanupStep::RuntimeStateCommit,
            DvrQueueCleanupStep::PlaybackPipelineReset,
            DvrQueueCleanupStep::PcrAnchorInvalidate,
            DvrQueueCleanupStep::RecordIndexReset,
            DvrQueueCleanupStep::PlaybackResidualDiscard,
            DvrQueueCleanupStep::PlaybackDiscardDiagnosticCommit,
        ],
    );
}

fn skip_dvr_queue_cleanup_steps(report: &mut DvrQueueCleanupReport, steps: &[DvrQueueCleanupStep]) {
    for step in steps {
        report.skipped(*step, DvrQueueCleanupSkipReason::PrerequisiteFailed);
    }
}

fn record_dvr_post_commit_demux_results(
    report: &mut DvrQueueCleanupReport,
    runtime_state_result: Result<(), DemuxRuntimeError>,
    playback_pipeline_reset: bool,
    playback_pcr_invalidated: bool,
    record_index_reset: Result<bool, DemuxRuntimeError>,
) -> Option<DvrQueueCleanupFailure> {
    let mut first_failure = match runtime_state_result {
        Ok(()) => {
            report.succeeded(DvrQueueCleanupStep::RuntimeStateCommit);
            None
        }
        Err(error) => {
            report.failed(DvrQueueCleanupStep::RuntimeStateCommit, error.kind);
            Some((DvrQueueCleanupStep::RuntimeStateCommit, error))
        }
    };

    if playback_pipeline_reset {
        report.succeeded(DvrQueueCleanupStep::PlaybackPipelineReset);
    } else {
        report.skipped(
            DvrQueueCleanupStep::PlaybackPipelineReset,
            DvrQueueCleanupSkipReason::PlaybackOnly,
        );
    }
    if playback_pcr_invalidated {
        report.succeeded(DvrQueueCleanupStep::PcrAnchorInvalidate);
    } else {
        report.skipped(
            DvrQueueCleanupStep::PcrAnchorInvalidate,
            DvrQueueCleanupSkipReason::PlaybackOnly,
        );
    }
    match record_index_reset {
        Ok(true) => report.succeeded(DvrQueueCleanupStep::RecordIndexReset),
        Ok(false) => report.skipped(
            DvrQueueCleanupStep::RecordIndexReset,
            DvrQueueCleanupSkipReason::RecordOnly,
        ),
        Err(error) => {
            report.failed(DvrQueueCleanupStep::RecordIndexReset, error.kind);
            if first_failure.is_none() {
                first_failure = Some((DvrQueueCleanupStep::RecordIndexReset, error));
            }
        }
    }

    first_failure
}

fn finish_dvr_queue_cleanup(
    runtime: &mut TunerServiceRuntime,
    owner_demux_id: i32,
    dvr_id: i32,
    mut report: DvrQueueCleanupReport,
    primary_failure: Option<(DvrQueueCleanupStep, HalError)>,
) -> Result<(), HalError> {
    match primary_failure {
        Some((failed_step, primary)) => {
            report.finish(DvrQueueCleanupOutcome::Isolated { failed_step });
            Err(record_dvr_queue_cleanup_failure(
                runtime,
                owner_demux_id,
                dvr_id,
                report,
                primary,
            ))
        }
        None => {
            report.finish(DvrQueueCleanupOutcome::Committed);
            Ok(())
        }
    }
}

fn record_dvr_queue_cleanup_failure(
    runtime: &mut TunerServiceRuntime,
    owner_demux_id: i32,
    dvr_id: i32,
    report: DvrQueueCleanupReport,
    primary: HalError,
) -> HalError {
    let diagnostic_id = runtime.allocate_demux_transaction_diagnostic_id();
    let detail = format_dvr_queue_cleanup_report(diagnostic_id, &report);
    runtime.record_demux_transaction_diagnostic(
        DemuxTransactionDiagnosticRecord::dvr_queue_cleanup(
            diagnostic_id,
            owner_demux_id,
            dvr_id,
            report,
            primary.clone(),
        ),
    );
    attach_diagnostic_detail_to_public_error(primary, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_demux::DvrQueueCleanupStepOutcome;

    #[test]
    fn actual_dvr_flush_reports_isolation_and_rollback_only_when_performed() {
        use maleicacid_tuner_hal2_demux::{DemuxRuntimeState, DvrRuntimeState};
        use maleicacid_tuner_hal2_domain_request::{
            DvrConfigureKind, DvrConfigureRequest, DvrDataFormat, DvrOpenKind, OpenDvrRequest,
        };

        for (kind, configure_kind) in [
            (DvrOpenKind::Record, DvrConfigureKind::Record),
            (DvrOpenKind::Playback, DvrConfigureKind::Playback),
        ] {
            // 未設定拒否、通常成功、一回clear失敗、epoch汚染を正規use-caseで実行する。
            #[cfg(all(not(target_os = "android"), feature = "test-playback-fmq"))]
            let faults = [0, 1, 2, 3];
            #[cfg(not(all(not(target_os = "android"), feature = "test-playback-fmq")))]
            let faults = [0, 1];
            for fault in faults {
                let mut runtime = TunerServiceRuntime::new();
                let demux_id = runtime.transact_allocate_demux_runtime().unwrap().id;
                let dvr_id = runtime
                    .transact_allocate_dvr_runtime(demux_id.0)
                    .unwrap()
                    .id
                    .0;
                runtime
                    .register_demux_dvr_runtime(
                        demux_id.0,
                        dvr_id,
                        &OpenDvrRequest {
                            kind,
                            buffer_size: 8192,
                        },
                        true,
                    )
                    .unwrap();
                if fault != 0 {
                    runtime
                        .transact_configure_dvr_runtime_request(
                            dvr_id,
                            DvrConfigureRequest {
                                kind: configure_kind,
                                status_mask: 0,
                                low_threshold_bytes: 0,
                                high_threshold_bytes: 188,
                                data_format: DvrDataFormat::Ts,
                                packet_size: 188,
                            },
                        )
                        .unwrap();
                }
                #[cfg(all(not(target_os = "android"), feature = "test-playback-fmq"))]
                {
                    let demux = runtime.registry().demux_runtime(demux_id).unwrap();
                    match fault {
                        2 => demux.fail_next_dvr_clear_for_test(dvr_id),
                        3 => demux.poison_dvr_epoch_for_test(dvr_id),
                        _ => {}
                    }
                }
                let result = QueueCleanupUseCase::dvr(&mut runtime, dvr_id).execute();
                let diagnostics = runtime.demux_transaction_diagnostics();
                let demux = runtime.registry().demux_runtime(demux_id).unwrap();
                if fault == 1 {
                    result.unwrap();
                    assert!(diagnostics.records().is_empty());
                    assert_eq!(
                        demux.dvr_snapshot(dvr_id).unwrap().state,
                        DvrRuntimeState::Configured
                    );
                    continue;
                }
                let error = result.unwrap_err();
                let [DemuxTransactionDiagnosticRecord::DvrQueueCleanup {
                    diagnostic_id,
                    report,
                    error: saved_error,
                    ..
                }] = diagnostics.records()
                else {
                    panic!("失敗した実DVR flush診断は一件だけ");
                };
                let failed_step = if fault == 2 {
                    DvrQueueCleanupStep::QueueClear
                } else {
                    DvrQueueCleanupStep::Prepare
                };
                let outcome = if fault == 3 {
                    DvrQueueCleanupOutcome::Isolated { failed_step }
                } else {
                    DvrQueueCleanupOutcome::Failed { failed_step }
                };
                assert_eq!(report.outcome(), Some(outcome));
                assert!(report.steps().iter().any(|step| matches!(step, DvrQueueCleanupStepOutcome::Failed { step, .. } if *step == failed_step)));
                let rollback = if fault == 2 {
                    DvrQueueCleanupStepOutcome::Succeeded(DvrQueueCleanupStep::QueueRollback)
                } else {
                    DvrQueueCleanupStepOutcome::Skipped {
                        step: DvrQueueCleanupStep::QueueRollback,
                        reason: DvrQueueCleanupSkipReason::PrerequisiteFailed,
                    }
                };
                assert!(report.steps().contains(&rollback));
                assert_eq!(
                    report
                        .steps()
                        .iter()
                        .filter(|step| matches!(
                            step,
                            DvrQueueCleanupStepOutcome::Succeeded(
                                DvrQueueCleanupStep::QueueRollback
                            ) | DvrQueueCleanupStepOutcome::Skipped {
                                step: DvrQueueCleanupStep::QueueRollback,
                                ..
                            } | DvrQueueCleanupStepOutcome::Failed {
                                step: DvrQueueCleanupStep::QueueRollback,
                                ..
                            }
                        ))
                        .count(),
                    1
                );
                assert_eq!(
                    error,
                    attach_diagnostic_detail_to_public_error(
                        saved_error.clone(),
                        format_dvr_queue_cleanup_report(*diagnostic_id, report),
                    )
                );
                if fault == 3 {
                    assert!(
                        matches!(error.primary_error(), HalError::QueueEpochLockPoisoned { dvr_id: Some(id), .. } if *id == dvr_id)
                    );
                    assert!(
                        matches!(error.cleanup_error(), Some(HalError::QueueEpochLockPoisoned { dvr_id: Some(id), .. }) if *id == dvr_id)
                    );
                }
                assert_eq!(error.cleanup_error().is_some(), fault == 3);
                let state = match fault {
                    0 => DvrRuntimeState::Open,
                    2 => DvrRuntimeState::Configured,
                    3 => DvrRuntimeState::Failed,
                    // 外側のfault列挙のうち正常成功はここに到達しない。
                    _ => unreachable!(),
                };
                assert_eq!(demux.dvr_snapshot(dvr_id).unwrap().state, state);
                assert_eq!(
                    demux.state(),
                    if fault == 3 {
                        DemuxRuntimeState::Quarantined
                    } else {
                        DemuxRuntimeState::Open
                    }
                );
                let retry = QueueCleanupUseCase::dvr(&mut runtime, dvr_id).execute();
                assert_eq!(retry.is_ok(), fault == 2);
                assert_eq!(
                    runtime.demux_transaction_diagnostics().records().len(),
                    if fault == 2 { 1 } else { 2 }
                );
            }
        }
    }

    #[test]
    fn record_notification_cleanup_failure_is_reported_after_dvr_queue_commit() {
        let mut report = DvrQueueCleanupReport::new(71);
        let record_error = DemuxRuntimeError::filter_missing(72);
        let first_failure = record_dvr_post_commit_demux_results(
            &mut report,
            Ok(()),
            false,
            false,
            Err(record_error.clone()),
        );
        assert_eq!(
            first_failure,
            Some((DvrQueueCleanupStep::RecordIndexReset, record_error.clone()))
        );
        assert!(report
            .steps()
            .contains(&DvrQueueCleanupStepOutcome::Failed {
                step: DvrQueueCleanupStep::RecordIndexReset,
                error: record_error.kind,
            }));
    }

    #[test]
    fn post_commit_failure_still_aggregates_every_later_demux_phase() {
        let mut report = DvrQueueCleanupReport::new(71);
        let runtime_error = DemuxRuntimeError::dvr_missing(71);

        let first_failure = record_dvr_post_commit_demux_results(
            &mut report,
            Err(runtime_error.clone()),
            true,
            true,
            Ok(false),
        );

        assert_eq!(
            first_failure,
            Some((DvrQueueCleanupStep::RuntimeStateCommit, runtime_error))
        );
        assert_eq!(
            report.steps(),
            &[
                DvrQueueCleanupStepOutcome::Failed {
                    step: DvrQueueCleanupStep::RuntimeStateCommit,
                    error: DemuxRuntimeErrorKind::DvrMissing,
                },
                DvrQueueCleanupStepOutcome::Succeeded(DvrQueueCleanupStep::PlaybackPipelineReset,),
                DvrQueueCleanupStepOutcome::Succeeded(DvrQueueCleanupStep::PcrAnchorInvalidate,),
                DvrQueueCleanupStepOutcome::Skipped {
                    step: DvrQueueCleanupStep::RecordIndexReset,
                    reason: DvrQueueCleanupSkipReason::RecordOnly,
                },
            ]
        );
    }
}
