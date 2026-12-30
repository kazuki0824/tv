use super::{
    live_reader_descriptor_for_frontend_entry, FrontendLivePumpProgress, FrontendLivePumpReport,
    FrontendSignalState, FrontendTuneRequest, FrontendWorkerCancelReason, FrontendWorkerContext,
    FrontendWorkerKind, FrontendWorkerStartError, HalError, HalInternalKind, HalInvalidStateKind,
    PipelineBoundaryReason, TunerServiceRuntime,
};
#[cfg(test)]
use super::{DemuxRuntimeId, FrontendWorkerStopOutcome};
#[cfg(test)]
use crate::frontend_ops::FrontendWorkerTerminalEvent;
#[cfg(test)]
use crate::frontend_worker_termination_use_case::FrontendWorkerTerminationUseCase;
#[cfg(test)]
use crate::frontend_worker_txn::take_registry_completed_fixture;
use maleicacid_tuner_hal2_common::{FrontendRuntimeId, FrontendScanRequest};
#[cfg(test)]
use maleicacid_tuner_hal2_common::{fail_after_cleanup, FirstErrorCollector};
#[cfg(test)]
use maleicacid_tuner_hal2_demux::{DemuxRuntimeRollbackCommitRequest, DemuxRuntimeRollbackRestoreRequest, DemuxRuntimeRollbackToken};
use maleicacid_tuner_hal2_device::FrontendWorkerTerminal;
use maleicacid_tuner_hal2_device::{
    BackendTuneRollbackFailure, BackendTuneStep, FrontendBackendSubmitFailure,
    FrontendWorkerPreparedSubmitTicket, FrontendWorkerStopTicket,
};

impl FrontendTxn<'_> {
    pub(crate) fn record_completed_frontend_backend_submit_failure(
        &mut self,
        frontend_id: FrontendRuntimeId,
        failure: FrontendBackendSubmitFailure,
    ) -> Result<(), HalError> {
        self.runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        failure: FrontendBackendSubmitFailure,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        step: Option<BackendTuneStep>,
        primary_error: HalError,
        rollback_failure: Option<BackendTuneRollbackFailure>,
    ) -> Result<(), HalError> {
        let backend = self
            .runtime
            .registry
            .frontend(frontend_id)
            .map(|entry| entry.backend)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "backend失敗診断の記録中にfrontend registry entryがありません",
                )
            })?;
        self.runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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

#[cfg(test)]
#[derive(Clone, Copy)]
enum DemuxRollbackCompletion {
    Restore,
    Commit,
}

pub(crate) struct FrontendTxn<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub(crate) fn has_frontend_cleanup_obligations(
        &self,
        frontend_id: FrontendRuntimeId,
        proven_generation: Option<u64>,
    ) -> bool {
        self.frontend_workers
            .has_frontend_cleanup_obligations(frontend_id, proven_generation)
    }

    pub(crate) fn frontend_txn(&mut self) -> FrontendTxn<'_> {
        FrontendTxn { runtime: self }
    }
}

impl<'a> FrontendTxn<'a> {
    fn advertised_frontend_runtime_mut(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<&mut maleicacid_tuner_hal2_device::FrontendRuntime, HalError> {
        self.runtime
            .registry
            .frontend_runtime_mut(frontend_id)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for advertised frontend",
                )
            })
    }

    pub(crate) fn stable_locked_tune_reentry_generation(
        &mut self,
        frontend_id: FrontendRuntimeId,
        request: &FrontendTuneRequest,
    ) -> Result<Option<u64>, HalError> {
        let Some(generation) = self
            .runtime
            .query()
            .frontend_runtime(frontend_id)?
            .stable_locked_tune_generation(request)
        else {
            return Ok(None);
        };
        if self
            .runtime
            .frontend_workers
            .running_generation(frontend_id, FrontendWorkerKind::Tune)
            != Some(generation)
        {
            return Ok(None);
        }
        Ok(self
            .runtime
            .registry
            .iter_frontend_bound_demux_ids(frontend_id)
            .all(|demux_id| {
                self.runtime
                    .registry
                    .demux_runtime(demux_id)
                    .is_some_and(|demux| {
                        demux.state() == maleicacid_tuner_hal2_demux::DemuxRuntimeState::Open
                    })
            })
            .then_some(generation))
    }

    #[cfg(test)]
    pub(crate) fn restore_bound_demux_runtime_rollback_tokens(
        &mut self,
        tokens: Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
    ) -> Result<(), HalError> {
        self.complete_bound_demux_runtime_rollback_tokens(tokens, DemuxRollbackCompletion::Restore)
    }

    #[cfg(test)]
    pub(crate) fn commit_bound_demux_runtime_rollback_tokens(
        &mut self,
        tokens: Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
    ) -> Result<(), HalError> {
        self.complete_bound_demux_runtime_rollback_tokens(tokens, DemuxRollbackCompletion::Commit)
    }

    #[cfg(test)]
    fn complete_bound_demux_runtime_rollback_tokens(
        &mut self,
        tokens: Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>,
        completion: DemuxRollbackCompletion,
    ) -> Result<(), HalError> {
        let mut failures = FirstErrorCollector::new();
        for (demux_id, token) in tokens {
            let issuer = DemuxRuntimeId(token.demux_id());
            let result = if issuer == demux_id {
                self.complete_demux_rollback_token(issuer, token, completion)
            } else {
                // 不一致票を別Demuxで復元せず、同じ登録簿の実発行元で保管分を破棄する。
                // 確定要求自身もissuer identityを照合する。
                fail_after_cleanup(
                    "bound demux rollback issuer mismatch cleanup",
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux rollback token issuer does not match the runtime ID",
                    ),
                    self.complete_demux_rollback_token(
                        issuer,
                        token,
                        DemuxRollbackCompletion::Commit,
                    ),
                )
            };
            failures.push_result(result);
        }
        failures.into_result()
    }

    #[cfg(test)]
    fn complete_demux_rollback_token(
        &mut self,
        issuer: DemuxRuntimeId,
        token: DemuxRuntimeRollbackToken,
        completion: DemuxRollbackCompletion,
    ) -> Result<(), HalError> {
        // 票は同じserviceのregistryから発行したもの。発行元runtimeが既に解放された
        // 場合はsnapshotも破棄済みなので別runtimeで復元・確定しない。
        let demux = self
            .runtime
            .registry
            .demux_runtime_mut(issuer)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    match completion {
                        DemuxRollbackCompletion::Restore => {
                            "bound demux runtime is missing while restoring tune rollback snapshot"
                        }
                        DemuxRollbackCompletion::Commit => {
                            "bound demux runtime is missing while committing tune boundary"
                        }
                    },
                )
            })?;
        match completion {
            DemuxRollbackCompletion::Restore => {
                demux.restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
            }
            DemuxRollbackCompletion::Commit => {
                demux.commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(token))
            }
        }
        .map_err(|failure| super::demux_runtime_error_to_hal(failure.into_issuer_failure()))
    }

    pub(crate) fn record_frontend_signal_state(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        signal_state: FrontendSignalState,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.record_signal_state(generation, signal_state)
    }

    pub(crate) fn record_frontend_stream_id_list(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        stream_ids: Vec<i32>,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.record_stream_id_list(generation, stream_ids)
    }

    pub(crate) fn record_frontend_tune_lock_qualified(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.record_tune_lock_qualified(generation)
    }

    pub(crate) fn record_live_pump_progress(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        progress: std::sync::Arc<FrontendLivePumpProgress>,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend runtime is missing for active pump progress",
                )
            })?;
        runtime.record_live_pump_progress(generation, progress)
    }

    pub(crate) fn record_live_pump_report(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        report: FrontendLivePumpReport,
        cancel_reason: Option<FrontendWorkerCancelReason>,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.record_live_pump_report(generation, report, cancel_reason)
    }

    #[cfg(test)]
    pub(crate) fn prepare_frontend_worker_generation(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
    ) -> Result<u64, HalError> {
        // 試験用の単一ワーカー準備では稼働中の置換を許可しない。
        if self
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
        if let Some(outcome @ FrontendWorkerStopOutcome::Completed { result: Err(_), .. }) =
            take_registry_completed_fixture(&mut self.runtime.frontend_workers, frontend_id, kind)
        {
            // 終端受理済み・旧世代の操作結果は現行状態に再適用しない。
            // 物理回収の未完義務は引き続きworker registryが所有する。
            if let Some(event) = FrontendWorkerTerminalEvent::from_stop_outcome(&outcome) {
                FrontendWorkerTerminationUseCase::accept_worker_terminal(self.runtime, event)?;
            }
        }
        self.prepare_frontend_worker_replacement_generation(frontend_id)
    }

    #[cfg(test)]
    pub(crate) fn is_frontend_worker_running_for_generation(
        &mut self,
        frontend_id: FrontendRuntimeId,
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
        frontend_id: FrontendRuntimeId,
    ) -> Result<u64, HalError> {
        // 置換前の回収は既存停止票へ移し、共通ロック内では世代だけを計算する。
        self.runtime
            .query()
            .frontend_runtime(frontend_id)?
            .checked_next_generation()
    }

    pub(crate) fn fence_frontend_worker_replacement_generation(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        request: FrontendTuneRequest,
    ) -> Result<(), HalError> {
        let entry = self.runtime.registry.frontend(frontend_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend registry entry is missing at tune commit",
            )
        })?;
        let reader = live_reader_descriptor_for_frontend_entry(entry)?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let entry = self.runtime.registry.frontend(frontend_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend registry entry is missing at scan commit",
            )
        })?;
        let reader = live_reader_descriptor_for_frontend_entry(entry)?;
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        error: HalError,
        backend_stopped: bool,
        step: Option<BackendTuneStep>,
        diagnostic_primary_error: HalError,
        rollback_failure: Option<BackendTuneRollbackFailure>,
    ) -> Result<(), HalError> {
        let backend = self
            .runtime
            .registry
            .frontend(frontend_id)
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
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.clear_live_reader_and_mark_idle();
        Ok(())
    }

    pub(crate) fn mark_frontend_boundary_failed(
        &mut self,
        frontend_id: FrontendRuntimeId,
        kind: FrontendWorkerKind,
        error: HalError,
    ) -> Result<(), HalError> {
        self.advertised_frontend_runtime_mut(frontend_id)?
            .mark_stop_boundary_failed(kind, error);
        Ok(())
    }

    pub(crate) fn stop_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.clear_live_reader_and_mark_idle();
        let result = self.runtime.reset_and_unbind_bound_demuxes_for_frontend(
            frontend_id,
            PipelineBoundaryReason::FrontendUnbind,
        );
        if let Err(error) = &result {
            self.mark_frontend_boundary_failed(
                frontend_id,
                FrontendWorkerKind::Tune,
                error.clone(),
            )?;
        }
        result
    }

    pub(crate) fn close_frontend_live_data_and_unbind(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.clear_live_reader_and_mark_closing();
        self.runtime.reset_and_unbind_bound_demuxes_for_frontend(
            frontend_id,
            PipelineBoundaryReason::FrontendClose,
        )
    }

    pub(crate) fn cancel_frontend_scan_session(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        reason: FrontendWorkerCancelReason,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.cancel_scan_session(generation, reason)
    }

    pub(crate) fn advance_frontend_scan_session_after_candidate(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<Option<FrontendTuneRequest>, HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        if generation < runtime.generation() {
            return Ok(None);
        }
        runtime.advance_scan_session_after_candidate(generation)
    }

    pub(crate) fn mark_frontend_scan_session_locked_reported(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        if generation < runtime.generation() {
            return Ok(());
        }
        runtime.mark_scan_session_locked_reported(generation)
    }

    pub(crate) fn complete_locked_frontend_scan_continuation_after_fence(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        scan_request: FrontendScanRequest,
        candidates: Vec<FrontendTuneRequest>,
    ) -> Result<(), HalError> {
        let runtime = self
            .runtime
            .registry
            .frontend_runtime_mut(frontend_id)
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
        frontend_id: FrontendRuntimeId,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        {
            let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
            runtime.mark_tune_worker_failed(generation, error)?;
        }
        self.runtime
            .registry
            .quarantine_bound_demuxes_for_frontend(frontend_id);
        Ok(())
    }

    pub(crate) fn mark_frontend_tune_no_signal(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        if generation < runtime.generation() {
            return Ok(());
        }
        runtime.mark_tune_no_signal(generation)
    }

    pub(crate) fn mark_frontend_scan_session_backend_failed(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        {
            let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
            runtime.mark_scan_session_backend_failed(generation)?;
        }
        self.runtime
            .registry
            .quarantine_bound_demuxes_for_frontend(frontend_id);
        Ok(())
    }

    pub(crate) fn mark_frontend_scan_submit_rejected_after_boundary(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
        error: HalError,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.mark_scan_submit_rejected_after_boundary(generation, error)
    }

    pub(crate) fn mark_frontend_scan_session_callback_failed(
        &mut self,
        frontend_id: FrontendRuntimeId,
        generation: u64,
    ) -> Result<(), HalError> {
        let runtime = self.advertised_frontend_runtime_mut(frontend_id)?;
        runtime.mark_scan_session_callback_failed(generation)
    }

    pub(crate) fn start_worker_with_prepared_submit<F, R, G>(
        &mut self,
        ticket: FrontendWorkerPreparedSubmitTicket,
        job: F,
        finish: G,
    ) -> Result<(), FrontendWorkerStartError>
    where
        F: FnOnce(FrontendWorkerContext, FrontendWorkerPreparedSubmitTicket) -> R + Send + 'static,
        R: Into<maleicacid_tuner_hal2_device::FrontendWorkerCompletion>,
        G: FnOnce(&mut FrontendWorkerTerminal<'_>) + Send + 'static,
    {
        self.runtime
            .frontend_workers
            .start_with_prepared_submit(ticket, job, finish)
    }

    pub(crate) fn has_uncollected_frontend_cleanup(
        &self,
        frontend_id: FrontendRuntimeId,
        kind: Option<FrontendWorkerKind>,
    ) -> bool {
        self.runtime
            .frontend_workers
            .has_uncollected_frontend_cleanup(frontend_id, kind)
    }

    pub(crate) fn owns_frontend_worker_context(&self, context: &FrontendWorkerContext) -> bool {
        self.runtime
            .frontend_workers
            .owns_frontend_worker_context(context)
    }

    pub(crate) fn request_worker_stop_for_join(
        &mut self,
        frontend_id: FrontendRuntimeId,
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
    ) -> Result<FrontendWorkerPreparedSubmitTicket, HalError> {
        let control_fd = self
            .runtime
            .registry
            .frontend_runtime(plan.frontend_id())
            .map(maleicacid_tuner_hal2_device::FrontendRuntime::frontend_control_fd)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "backend選局準備中にfrontend runtimeがありません",
                )
            })?;
        self.runtime.frontend_workers.prepare_backend_submit(
            kind,
            plan.with_frontend_control_fd(control_fd),
            None,
        )
    }
}

#[cfg(test)]
mod backend_submit_control_fd_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{
        FrontendBackendKind, FrontendDevicePath, FrontendIsdbtPartialReceptionRequirement,
        FrontendSystem,
    };
    use maleicacid_tuner_hal2_device::FrontendBackendTunePlan;

    #[test]
    fn backend_submit_preparation_rejects_missing_frontend_before_worker_reservation() {
        let mut runtime = TunerServiceRuntime::new();
        for backend in [
            FrontendBackendKind::Px4CharDevice,
            FrontendBackendKind::LinuxDvb,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                let plan = FrontendBackendTunePlan::new(
                    FrontendRuntimeId(123),
                    1,
                    backend,
                    FrontendDevicePath::new("/dev/null"),
                    FrontendTuneRequest {
                        system: FrontendSystem::IsdbT,
                        frequency: 473_142_857,
                        end_frequency: None,
                        stream_id: None,
                        stream_id_kind: None,
                        bandwidth_hz: Some(6_000_000),
                        symbol_rate: None,
                        isdbt_layer_settings: Vec::new(),
                        partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
                    },
                );
                assert_eq!(
                    runtime
                        .frontend_txn()
                        .prepare_backend_submit(kind, plan)
                        .unwrap_err(),
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "backend選局準備中にfrontend runtimeがありません"
                    )
                );
                assert_eq!(
                    runtime
                        .frontend_txn()
                        .request_worker_stop_for_join(
                            FrontendRuntimeId(123),
                            kind,
                            FrontendWorkerCancelReason::StopRequested,
                        )
                        .complete(),
                    FrontendWorkerStopOutcome::NotRunning,
                );
            }
        }
    }
}
