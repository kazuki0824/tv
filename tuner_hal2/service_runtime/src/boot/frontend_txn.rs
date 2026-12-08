use super::FrontendRuntimeSnapshot;
use super::{
    live_reader_descriptor_for_frontend_entry, DemuxRuntimeId, DemuxRuntimeRollbackToken,
    FrontendLivePumpProgress, FrontendLivePumpReport, FrontendSignalState, FrontendTuneRequest,
    FrontendWorkerCancelReason, FrontendWorkerContext, FrontendWorkerKind,
    FrontendWorkerStartError, FrontendWorkerStopOutcome, HalError, HalInternalKind,
    HalInvalidStateKind, PipelineBoundaryReason, StreamBoundaryReport, TunerServiceRuntime,
};
use crate::frontend_ops::{FrontendWorkerTerminalEvent, FrontendWorkerTerminalEventAcceptance};
use crate::frontend_worker_termination_use_case::FrontendWorkerTerminationUseCase;
use crate::frontend_worker_txn::record_reaped_frontend_operation_failure;
use maleicacid_tuner_hal2_common::{fail_after_cleanup, FirstErrorCollector, FrontendScanRequest};
use maleicacid_tuner_hal2_demux::{
    DemuxRuntimeRollbackCommitRequest, DemuxRuntimeRollbackRestoreRequest,
    DemuxRuntimeRollbackTokenPrepareRequest,
};
use maleicacid_tuner_hal2_device::{
    BackendTuneRollbackFailure, BackendTuneStep, FrontendBackendSubmitFailure,
    FrontendWorkerStopTicket,
};

impl TunerServiceRuntime {
    pub(crate) fn mark_frontend_scan_session_callback_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        self.frontend_txn()
            .mark_frontend_scan_session_callback_failed(frontend_id, generation)
    }

    fn transact_record_live_pump_progress(
        &mut self,
        frontend_id: i32,
        generation: u64,
        progress: std::sync::Arc<FrontendLivePumpProgress>,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for active pump progress",
                )
            })?;
        runtime.record_live_pump_progress(generation, progress)
    }

    fn transact_record_live_pump_report(
        &mut self,
        frontend_id: i32,
        generation: u64,
        report: FrontendLivePumpReport,
        cancel_reason: Option<FrontendWorkerCancelReason>,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.record_live_pump_report(generation, report, cancel_reason)
    }

    fn transact_stop_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: i32,
    ) -> Result<Vec<StreamBoundaryReport>, HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.clear_live_reader_and_mark_idle();
        self.reset_and_unbind_bound_demuxes_for_frontend(
            frontend_id,
            PipelineBoundaryReason::FrontendUnbind,
        )
    }

    fn transact_close_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: i32,
    ) -> Result<Vec<StreamBoundaryReport>, HalError> {
        let frontend_key = crate::registry::FrontendRuntimeId(frontend_id);
        let runtime = self
            .registry
            .frontend_runtime_mut(frontend_key)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.clear_live_reader_and_mark_closing();
        self.reset_and_unbind_bound_demuxes_for_frontend(
            frontend_id,
            PipelineBoundaryReason::FrontendClose,
        )
    }

    #[cfg(test)]
    fn transact_begin_frontend_scan_session(
        &mut self,
        frontend_id: i32,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.begin_scan_session(generation, scan_request, candidates)
    }

    fn transact_cancel_frontend_scan_session(
        &mut self,
        frontend_id: i32,
        generation: u64,
        reason: FrontendWorkerCancelReason,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.cancel_scan_session(generation, reason)
    }

    fn transact_advance_frontend_scan_session_after_candidate(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<bool, HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        if generation < runtime.generation() {
            return Ok(false);
        }
        runtime.advance_scan_session_after_candidate(generation)
    }

    fn transact_mark_frontend_scan_session_locked_reported(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        if generation < runtime.generation() {
            return Ok(());
        }
        runtime.mark_scan_session_locked_reported(generation)
    }

    fn transact_mark_frontend_tune_worker_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        {
            let runtime = self
                .registry
                .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontend runtime is missing for advertised frontend",
                    )
                })?;
            runtime.mark_tune_worker_failed(generation, error)?;
        }
        self.registry
            .quarantine_bound_demuxes_for_frontend(crate::registry::FrontendRuntimeId(frontend_id));
        Ok(())
    }

    fn transact_mark_frontend_tune_no_signal(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        if generation < runtime.generation() {
            return Ok(());
        }
        runtime.mark_tune_no_signal(generation)
    }

    fn transact_mark_frontend_scan_session_backend_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        {
            let runtime = self
                .registry
                .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontend runtime is missing for advertised frontend",
                    )
                })?;
            runtime.mark_scan_session_backend_failed(generation)?;
        }
        self.registry
            .quarantine_bound_demuxes_for_frontend(crate::registry::FrontendRuntimeId(frontend_id));
        Ok(())
    }

    fn transact_mark_frontend_scan_submit_rejected_after_boundary(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        let runtime = self
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.mark_scan_submit_rejected_after_boundary(generation, error)
    }
}

impl FrontendTxn<'_> {
    pub(crate) fn record_completed_frontend_backend_submit_failure(
        &mut self,
        frontend_id: i32,
        failure: FrontendBackendSubmitFailure,
    ) -> Result<(), HalError> {
        self.runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "遅延backend失敗の記録中にfrontend runtimeがありません",
                )
            })?
            .record_completed_backend_submit_failure(failure)
    }

    pub(crate) fn record_completed_frontend_scan_submit_failure(
        &mut self,
        frontend_id: i32,
        failure: FrontendBackendSubmitFailure,
    ) -> Result<(), HalError> {
        let frontend_key = crate::registry::FrontendRuntimeId(frontend_id);
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_key)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "遅延scan backend失敗の記録中にfrontend runtimeがありません",
                )
            })?;
        let generation = failure.generation;
        let primary_error = failure.error.clone();
        runtime.record_completed_backend_submit_failure(failure)?;
        if generation < runtime.generation() {
            return Ok(());
        }
        runtime.mark_scan_submit_rejected_after_boundary(generation, primary_error)
    }

    pub(crate) fn record_frontend_backend_failure_diagnostic(
        &mut self,
        frontend_id: i32,
        generation: u64,
        step: Option<BackendTuneStep>,
        primary_error: HalError,
        rollback_failure: Option<BackendTuneRollbackFailure>,
    ) -> Result<(), HalError> {
        let frontend_key = crate::registry::FrontendRuntimeId(frontend_id);
        let backend = self
            .runtime
            .registry
            .frontend(frontend_key)
            .map(|entry| entry.backend)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "backend失敗診断の記録中にfrontend registry entryがありません",
                )
            })?;
        self.runtime
            .registry
            .frontend_runtime_mut(frontend_key)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "backend失敗診断の記録中にfrontend runtimeがありません",
                )
            })?
            .record_backend_failure_diagnostic_context(
                generation,
                backend,
                step,
                primary_error,
                rollback_failure,
            )
    }
}

pub(crate) struct FrontendTxn<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub(crate) fn frontend_txn(&mut self) -> FrontendTxn<'_> {
        FrontendTxn { runtime: self }
    }
}

impl<'a> FrontendTxn<'a> {
    pub(crate) fn is_stable_locked_tune_reentry(
        &mut self,
        frontend_id: i32,
        request: &FrontendTuneRequest,
    ) -> Result<bool, HalError> {
        let frontend_key = crate::registry::FrontendRuntimeId(frontend_id);
        let snapshot = self
            .runtime
            .registry
            .frontend_runtime(frontend_key)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?
            .snapshot();
        let generation = match snapshot.state {
            maleicacid_tuner_hal2_device::FrontendRuntimeState::Tuning { generation }
                if snapshot.signal_state == FrontendSignalState::Locked
                    && snapshot.tune_lock_qualified
                    && snapshot.active_tune_request.as_ref() == Some(request) =>
            {
                generation
            }
            _ => return Ok(false),
        };
        if self
            .runtime
            .frontend_workers
            .running_generation(frontend_id, FrontendWorkerKind::Tune)
            != Some(generation)
        {
            return Ok(false);
        }
        Ok(self
            .runtime
            .registry
            .frontend_bound_demux_ids(frontend_key)
            .into_iter()
            .all(|demux_id| {
                self.runtime
                    .registry
                    .demux_runtime(demux_id)
                    .is_some_and(|demux| {
                        demux.state() == maleicacid_tuner_hal2_demux::DemuxRuntimeState::Open
                    })
            }))
    }

    #[cfg(test)]
    pub(crate) fn restore_frontend_runtime_snapshot(
        &mut self,
        frontend_id: i32,
        snapshot: FrontendRuntimeSnapshot,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.restore_from_rollback_snapshot(snapshot);
        Ok(())
    }

    pub(crate) fn prepare_replacement_with_bound_demuxes(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
    ) -> Result<
        (
            u64,
            FrontendRuntimeSnapshot,
            Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
        ),
        HalError,
    > {
        // 終了済みworkerの回収はDemuxを隔離し得る。その確定結果を巻き戻さない。
        let generation = self.prepare_frontend_worker_replacement_generation(frontend_id, kind)?;
        let frontend_snapshot = self
            .runtime
            .query()
            .frontend_runtime_snapshot(frontend_id)?;
        let tokens = self.prepare_bound_demux_runtime_rollback_tokens(frontend_id)?;
        Ok((generation, frontend_snapshot, tokens))
    }

    pub(crate) fn prepare_bound_demux_runtime_rollback_tokens(
        &mut self,
        frontend_id: i32,
    ) -> Result<Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>, HalError> {
        let ids = self
            .runtime
            .registry
            .frontend_bound_demux_ids(crate::registry::FrontendRuntimeId(frontend_id));
        let mut tokens = Vec::with_capacity(ids.len());
        for id in ids {
            let result = self
                .runtime
                .registry
                .demux_runtime_mut(id)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing while preparing tune rollback token",
                    )
                })
                .and_then(|demux| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(id.0),
                        )
                        .map_err(super::demux_runtime_error_to_hal)
                });
            match result {
                Ok(token) => tokens.push((id, token)),
                Err(primary) => {
                    return fail_after_cleanup(
                        "frontend demux snapshot preparation and release failed",
                        primary,
                        self.commit_bound_demux_runtime_rollback_tokens(tokens),
                    )
                }
            }
        }
        Ok(tokens)
    }

    pub(crate) fn restore_bound_demux_runtime_rollback_tokens(
        &mut self,
        tokens: Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        for (demux_id, token) in tokens {
            let result = self
                .runtime
                .registry
                .demux_runtime_mut(demux_id)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing while restoring tune rollback snapshot",
                    )
                })
                .and_then(|demux| {
                    demux
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            token,
                        ))
                        .map_err(super::demux_runtime_error_to_hal)
                });
            failures.push_result(result);
        }
        failures.into_result()
    }

    pub(crate) fn commit_bound_demux_runtime_rollback_tokens(
        &mut self,
        tokens: Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        for (demux_id, token) in tokens {
            let result = self
                .runtime
                .registry
                .demux_runtime_mut(demux_id)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing while committing tune boundary",
                    )
                })
                .and_then(|demux| {
                    demux
                        .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(token))
                        .map_err(super::demux_runtime_error_to_hal)
                });
            failures.push_result(result);
        }
        failures.into_result()
    }

    #[cfg(test)]
    pub(crate) fn commit_frontend_active_tune_request(
        &mut self,
        frontend_id: i32,
        generation: u64,
        request: FrontendTuneRequest,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.commit_active_tune_request(generation, request)
    }

    pub(crate) fn record_frontend_signal_state(
        &mut self,
        frontend_id: i32,
        generation: u64,
        signal_state: FrontendSignalState,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.record_signal_state(generation, signal_state)
    }

    pub(crate) fn record_frontend_stream_id_list(
        &mut self,
        frontend_id: i32,
        generation: u64,
        stream_ids: Vec<i32>,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.record_stream_id_list(generation, stream_ids)
    }

    pub(crate) fn record_frontend_tune_lock_qualified(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.record_tune_lock_qualified(generation)
    }

    pub(crate) fn record_live_pump_progress(
        &mut self,
        frontend_id: i32,
        generation: u64,
        progress: std::sync::Arc<FrontendLivePumpProgress>,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_record_live_pump_progress(frontend_id, generation, progress)
    }

    pub(crate) fn record_live_pump_report(
        &mut self,
        frontend_id: i32,
        generation: u64,
        report: FrontendLivePumpReport,
        cancel_reason: Option<FrontendWorkerCancelReason>,
    ) -> Result<(), HalError> {
        self.runtime.transact_record_live_pump_report(
            frontend_id,
            generation,
            report,
            cancel_reason,
        )
    }

    fn prepare_frontend_worker_generation_with_running_policy(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
        allow_running_replacement: bool,
    ) -> Result<u64, HalError> {
        // 稼働確認で終端結果を取得する場合があるため、取得済みの結果はその後で回収する。
        if !allow_running_replacement
            && self
                .runtime
                .frontend_workers
                .running_generation(frontend_id, kind)
                .is_some()
        {
            return Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "frontend worker is already running",
            ));
        }
        if let Some(outcome @ FrontendWorkerStopOutcome::Completed { result: Err(_), .. }) = self
            .runtime
            .frontend_workers
            .take_completed(frontend_id, kind)
        {
            // 終端受理済み・旧世代の操作結果は現行状態に再適用しない。
            // 物理回収の未完義務は引き続きworker registryが所有する。
            if let Some(event) = FrontendWorkerTerminalEvent::from_stop_outcome(&outcome) {
                let acceptance =
                    FrontendWorkerTerminationUseCase::accept_worker_terminal(self.runtime, event)?;
                if acceptance == FrontendWorkerTerminalEventAcceptance::DiscardedStale {
                    let _diagnostic_result =
                        record_reaped_frontend_operation_failure(self.runtime, &outcome);
                }
            }
        }
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.checked_next_generation()
    }

    #[cfg(test)]
    pub(crate) fn prepare_frontend_worker_generation(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
    ) -> Result<u64, HalError> {
        self.prepare_frontend_worker_generation_with_running_policy(frontend_id, kind, false)
    }

    pub(crate) fn is_frontend_worker_running_for_generation(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
        generation: u64,
    ) -> bool {
        self.runtime
            .frontend_workers
            .running_generation(frontend_id, kind)
            == Some(generation)
    }

    pub(crate) fn prepare_frontend_worker_replacement_generation(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
    ) -> Result<u64, HalError> {
        self.prepare_frontend_worker_generation_with_running_policy(frontend_id, kind, true)
    }

    #[cfg(test)]
    pub(crate) fn install_frontend_live_reader_descriptor_for_generation(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
        generation: u64,
    ) -> Result<(), HalError> {
        let entry = self
            .runtime
            .registry
            .frontend(crate::registry::FrontendRuntimeId(frontend_id))
            .cloned()
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend registry entry is missing for advertised frontend",
                )
            })?;
        let reader = live_reader_descriptor_for_frontend_entry(&entry)?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.install_live_reader_for_worker_generation(generation, reader, kind)
    }

    pub(crate) fn fence_frontend_worker_replacement_generation(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing while fencing a worker generation",
                )
            })?;
        runtime.fence_for_worker_replacement(generation)
    }

    pub(crate) fn mark_frontend_worker_stop_pending_failure(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing while recording pending worker stop",
                )
            })?;
        runtime.mark_worker_stop_pending_failure(generation, error)
    }

    pub(crate) fn commit_frontend_tune_after_fence(
        &mut self,
        frontend_id: i32,
        generation: u64,
        request: FrontendTuneRequest,
    ) -> Result<(), HalError> {
        let entry = self
            .runtime
            .registry
            .frontend(crate::registry::FrontendRuntimeId(frontend_id))
            .cloned()
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend registry entry is missing at tune commit",
                )
            })?;
        let reader = live_reader_descriptor_for_frontend_entry(&entry)?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing at tune commit",
                )
            })?;
        runtime.commit_tune_after_fence(generation, reader, request)
    }

    pub(crate) fn commit_frontend_scan_after_fence(
        &mut self,
        frontend_id: i32,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let entry = self
            .runtime
            .registry
            .frontend(crate::registry::FrontendRuntimeId(frontend_id))
            .cloned()
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend registry entry is missing at scan commit",
                )
            })?;
        let reader = live_reader_descriptor_for_frontend_entry(&entry)?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing at scan commit",
                )
            })?;
        runtime.commit_scan_after_fence(generation, reader, scan_request, candidates)
    }

    pub(crate) fn record_frontend_backend_activation_failure_after_commit(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
        backend_stopped: bool,
    ) -> Result<(), HalError> {
        self.record_frontend_backend_activation_failure_after_commit_context(
            frontend_id,
            generation,
            error.clone(),
            backend_stopped,
            None,
            error,
            None,
        )
    }

    pub(crate) fn record_frontend_backend_activation_failure_after_commit_context(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
        backend_stopped: bool,
        step: Option<BackendTuneStep>,
        diagnostic_primary_error: HalError,
        rollback_failure: Option<BackendTuneRollbackFailure>,
    ) -> Result<(), HalError> {
        let frontend_key = crate::registry::FrontendRuntimeId(frontend_id);
        let backend = self
            .runtime
            .registry
            .frontend(frontend_key)
            .map(|entry| entry.backend)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend registry entry is missing while recording backend activation failure",
                )
            })?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_key)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing while recording backend activation failure",
                )
            })?;
        if generation < runtime.generation() {
            // 旧試行の失敗は既存の遅延診断入口へ渡し、現世代の状態を変更しない。
            return runtime.record_completed_backend_submit_failure(FrontendBackendSubmitFailure {
                generation,
                error: diagnostic_primary_error,
                rollback_succeeded: backend_stopped,
                step,
                rollback_failure,
            });
        }
        let diagnostic_result = runtime.record_backend_failure_diagnostic_context(
            generation,
            backend,
            step,
            diagnostic_primary_error,
            rollback_failure,
        );
        let state_result = runtime.record_backend_activation_failure_after_commit(
            generation,
            error,
            backend_stopped,
        );
        match (state_result, diagnostic_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(state_error), Ok(())) => Err(state_error),
            (Ok(()), Err(diagnostic_error)) => Err(diagnostic_error),
            (Err(state_error), Err(diagnostic_error)) => {
                Err(super::compose_primary_cleanup_failure(
                    "frontend backend activation failure state and diagnostic record both failed",
                    state_error,
                    diagnostic_error,
                ))
            }
        }
    }

    pub(crate) fn clear_frontend_live_reader_descriptor_and_idle(
        &mut self,
        frontend_id: i32,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.clear_live_reader_and_mark_idle();
        Ok(())
    }

    pub(crate) fn stop_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: i32,
    ) -> Result<Vec<StreamBoundaryReport>, HalError> {
        self.runtime
            .transact_stop_frontend_live_data_and_unbind(frontend_id)
    }

    pub(crate) fn close_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: i32,
    ) -> Result<Vec<StreamBoundaryReport>, HalError> {
        self.runtime
            .transact_close_frontend_live_data_and_unbind(frontend_id)
    }

    #[cfg(test)]
    pub(crate) fn begin_frontend_scan_session(
        &mut self,
        frontend_id: i32,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        self.runtime.transact_begin_frontend_scan_session(
            frontend_id,
            generation,
            scan_request,
            candidates,
        )
    }

    pub(crate) fn cancel_frontend_scan_session(
        &mut self,
        frontend_id: i32,
        generation: u64,
        reason: FrontendWorkerCancelReason,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_cancel_frontend_scan_session(frontend_id, generation, reason)
    }

    pub(crate) fn advance_frontend_scan_session_after_candidate(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<bool, HalError> {
        self.runtime
            .transact_advance_frontend_scan_session_after_candidate(frontend_id, generation)
    }

    pub(crate) fn mark_frontend_scan_session_locked_reported(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_mark_frontend_scan_session_locked_reported(frontend_id, generation)
    }

    pub(crate) fn complete_locked_frontend_scan_continuation_after_fence(
        &mut self,
        frontend_id: i32,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for fenced scan continuation",
                )
            })?;
        runtime.complete_locked_scan_continuation_after_fence(generation, scan_request, candidates)
    }

    pub(crate) fn mark_frontend_tune_worker_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_mark_frontend_tune_worker_failed(frontend_id, generation, error)
    }

    pub(crate) fn mark_frontend_tune_no_signal(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_mark_frontend_tune_no_signal(frontend_id, generation)
    }

    pub(crate) fn mark_frontend_scan_session_backend_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_mark_frontend_scan_session_backend_failed(frontend_id, generation)
    }

    pub(crate) fn mark_frontend_scan_submit_rejected_after_boundary(
        &mut self,
        frontend_id: i32,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        self.runtime
            .transact_mark_frontend_scan_submit_rejected_after_boundary(
                frontend_id,
                generation,
                error,
            )
    }

    pub(crate) fn mark_frontend_scan_session_callback_failed(
        &mut self,
        frontend_id: i32,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(crate::registry::FrontendRuntimeId(frontend_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })?;
        runtime.mark_scan_session_callback_failed(generation)
    }

    pub(crate) fn start_worker_with_prepared_submit<F, R>(
        &mut self,
        ticket: FrontendWorkerStopTicket,
        job: F,
    ) -> Result<(), FrontendWorkerStartError>
    where
        F: FnOnce(FrontendWorkerContext, FrontendWorkerStopTicket) -> R + Send + 'static,
        R: Into<maleicacid_tuner_hal2_device::FrontendWorkerCompletion>,
    {
        self.runtime
            .frontend_workers
            .start_with_prepared_submit(ticket, job)
    }

    pub(crate) fn request_worker_stop_for_join(
        &mut self,
        frontend_id: i32,
        kind: FrontendWorkerKind,
        reason: FrontendWorkerCancelReason,
    ) -> FrontendWorkerStopTicket {
        self.runtime
            .frontend_workers
            .request_stop_for_join(frontend_id, kind, reason)
    }

    pub(crate) fn prepare_backend_submit(
        &mut self,
        kind: FrontendWorkerKind,
        plan: maleicacid_tuner_hal2_device::FrontendBackendTunePlan,
        previous_request: Option<maleicacid_tuner_hal2_common::FrontendTuneRequest>,
    ) -> Result<FrontendWorkerStopTicket, HalError> {
        self.runtime
            .frontend_workers
            .prepare_backend_submit(kind, plan, previous_request)
    }
}
