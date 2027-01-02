use crate::boot::TunerServiceRuntime;
use crate::object_method_use_case::ObjectMethodExecutionToken;
use crate::registry::{DemuxRuntimeId, DvrRuntimeId, FilterRuntimeId, FrontendRuntimeId};
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, HalError, HalInternalKind, HalInvalidStateKind,
};
use maleicacid_tuner_hal2_device::FrontendRuntimeState;
use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};
use maleicacid_tuner_hal2_resource_ledger::LedgerId;
use std::collections::BTreeSet;

#[cfg(all(test, feature = "test-playback-fmq"))]
thread_local! {
    // パケット間で実際のconfigure/startを割り込ませる試験用。サービスlock解放後だけ実行する。
    pub(super) static PLAYBACK_AFTER_PACKET_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

use crate::object_table::{RuntimeObjectDiagnosticSnapshot, RuntimeObjectLifecycleSnapshot};

use crate::queue_cleanup_use_case::QueueCleanupUseCase;
#[cfg(test)]
use maleicacid_tuner_hal2_demux::OpenFilterRequest;
use maleicacid_tuner_hal2_demux::{
    DemuxRuntime, DemuxRuntimeError, DemuxStreamBoundaryRequest, DemuxStreamGeneration,
    PipelineBoundaryReason, PipelineResetReport, StreamBoundaryError, StreamBoundaryReport,
};
use maleicacid_tuner_hal2_demux::{FilterConfig, FilterOpenType, FilterRuntimeState};
#[cfg(test)]
use maleicacid_tuner_hal2_domain_request::OpenDvrRequest;
use maleicacid_tuner_hal2_domain_request::{
    DvrConfigureRequest, FilterAvStreamTypeRequest, FilterDelayHintRequest,
};

// 接続元を扱うこの境界では、失敗時点の接続元と接続先の状態をともに観測できる。
// 共通のDemuxRuntimeErrorが保持するのは、失敗種別と任意の対象IDだけである。
#[derive(Debug)]
pub(crate) struct DemuxFrontendSourceFailureDiagnostic {
    phase: &'static str,
    frontend_id: i32,
    frontend_state: Option<FrontendRuntimeState>,
    frontend_generation: Option<u64>,
    frontend_object_id: Option<AidlObjectId>,
    frontend_object_generation: Option<AidlObjectGeneration>,
    frontend_object_lifecycle: Option<RuntimeObjectLifecycleSnapshot>,
    demux_id: i32,
    demux_object_id: Option<AidlObjectId>,
    demux_object_generation: Option<AidlObjectGeneration>,
    demux_object_lifecycle: Option<RuntimeObjectLifecycleSnapshot>,
    demux_state: Option<maleicacid_tuner_hal2_demux::DemuxRuntimeState>,
    demux_generation: Option<u64>,
    error_kind: maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind,
    error_id: Option<i32>,
}

impl DemuxFrontendSourceFailureDiagnostic {
    pub(crate) fn capture(
        runtime: &TunerServiceRuntime,
        demux_id: DemuxRuntimeId,
        frontend_id: FrontendRuntimeId,
        phase: &'static str,
        error: &DemuxRuntimeError,
    ) -> Self {
        let frontend = runtime
            .registry
            .frontend_runtime(frontend_id)
            .map(|frontend| (frontend.state(), frontend.generation()));
        // 隔離済みのAIDLラッパーも記録が残っていれば観測対象に含める。
        // Noneは、失敗時点で接続元に対応する記録が存在しなかったことを示す。
        let frontend_object = runtime
            .object_table()
            .active_entry_for_runtime(AidlObjectKind::Frontend, LedgerId(i64::from(frontend_id.0)))
            .map(RuntimeObjectDiagnosticSnapshot::from);
        let demux_object = runtime
            .object_table()
            .active_entry_for_runtime(AidlObjectKind::Demux, LedgerId(i64::from(demux_id.0)))
            .map(RuntimeObjectDiagnosticSnapshot::from);
        let demux = runtime
            .registry
            .demux_runtime(demux_id)
            .map(|demux| (demux.state(), demux.generation()));
        Self {
            phase,
            frontend_id: frontend_id.0,
            frontend_state: frontend.as_ref().map(|(state, _)| *state),
            frontend_generation: frontend.map(|(_, generation)| generation),
            frontend_object_id: frontend_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::object_id),
            frontend_object_generation: frontend_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::generation),
            frontend_object_lifecycle: frontend_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::lifecycle),
            demux_id: demux_id.0,
            demux_object_id: demux_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::object_id),
            demux_object_generation: demux_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::generation),
            demux_object_lifecycle: demux_object
                .as_ref()
                .map(RuntimeObjectDiagnosticSnapshot::lifecycle),
            demux_state: demux.map(|(state, _)| state),
            demux_generation: demux.map(|(_, generation)| generation),
            error_kind: error.kind,
            error_id: error.id,
        }
    }

    fn as_log_fields(&self) -> String {
        format!(
            "phase={} frontend_id={} frontend_state={:?} frontend_generation={:?} \
             frontend_object_id={:?} frontend_object_generation={:?} \
             frontend_object_lifecycle={:?} demux_id={} demux_object_id={:?} \
             demux_object_generation={:?} demux_object_lifecycle={:?} demux_state={:?} \
             demux_generation={:?} error_kind={:?} error_id={:?}",
            self.phase,
            self.frontend_id,
            self.frontend_state,
            self.frontend_generation,
            self.frontend_object_id,
            self.frontend_object_generation,
            self.frontend_object_lifecycle,
            self.demux_id,
            self.demux_object_id,
            self.demux_object_generation,
            self.demux_object_lifecycle,
            self.demux_state,
            self.demux_generation,
            self.error_kind,
            self.error_id,
        )
    }
}

fn map_demux_frontend_source_failure(
    runtime: &TunerServiceRuntime,
    demux_id: DemuxRuntimeId,
    frontend_id: FrontendRuntimeId,
    phase: &'static str,
    error: DemuxRuntimeError,
) -> HalError {
    let diagnostic = DemuxFrontendSourceFailureDiagnostic::capture(
        runtime,
        demux_id,
        frontend_id,
        phase,
        &error,
    );
    let fields = diagnostic.as_log_fields();
    #[cfg(target_os = "android")]
    log::error!("HAL_DEMUX_FRONTEND_SOURCE_FAILURE {fields}");
    #[cfg(not(target_os = "android"))]
    eprintln!("HAL_DEMUX_FRONTEND_SOURCE_FAILURE {fields}");
    super::demux_runtime_error_to_hal(&error)
}

pub(crate) struct DemuxFrontendSourceTxn {
    demux_id: DemuxRuntimeId,
    mutation: DemuxFrontendSourceMutation,
}
enum DemuxFrontendSourceMutation {
    Bind(FrontendRuntimeId),
    Unbind {
        expected_frontend_id: FrontendRuntimeId,
        reason: PipelineBoundaryReason,
    },
}

impl DemuxFrontendSourceTxn {
    pub(crate) const fn new(demux_id: i32, frontend_id: i32) -> Self {
        Self {
            demux_id: DemuxRuntimeId(demux_id),
            mutation: DemuxFrontendSourceMutation::Bind(FrontendRuntimeId(frontend_id)),
        }
    }

    pub(crate) const fn unbind(
        demux_id: DemuxRuntimeId,
        expected_frontend_id: FrontendRuntimeId,
        reason: PipelineBoundaryReason,
    ) -> Self {
        Self {
            demux_id,
            mutation: DemuxFrontendSourceMutation::Unbind {
                expected_frontend_id,
                reason,
            },
        }
    }

    pub(crate) fn execute(
        self,
        runtime: &mut TunerServiceRuntime,
    ) -> Result<StreamBoundaryReport, HalError> {
        let related_frontend_id = match &self.mutation {
            DemuxFrontendSourceMutation::Bind(frontend_id) => *frontend_id,
            DemuxFrontendSourceMutation::Unbind {
                expected_frontend_id,
                ..
            } => *expected_frontend_id,
        };
        let (next_frontend_id, reason) = match self.mutation {
            DemuxFrontendSourceMutation::Bind(next_frontend_id) => {
                let Some(frontend_runtime) = runtime.registry.frontend_runtime(next_frontend_id)
                else {
                    return Err(HalError::Unsupported(
                        "frontend id is not available for demux source binding",
                    ));
                };
                match frontend_runtime.state() {
                    FrontendRuntimeState::Closing | FrontendRuntimeState::Failed => {
                        return Err(HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            "frontend runtime is closing or failed",
                        ));
                    }
                    FrontendRuntimeState::Idle
                    | FrontendRuntimeState::Tuning { .. }
                    | FrontendRuntimeState::Scanning { .. } => {}
                }
                if runtime
                    .registry
                    .demux_runtime(self.demux_id)
                    .is_some_and(DemuxRuntime::has_started_playback_dvr)
                {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "demux cannot bind a frontend while its Playback DVR is started",
                    ));
                }
                if runtime.registry.frontend_bound_to_demux(self.demux_id) == Some(next_frontend_id)
                {
                    #[cfg(target_os = "android")]
                    log::debug!(
                        "HAL_DEMUX_FRONTEND_BIND_UNCHANGED demux={} frontend={}",
                        self.demux_id.0,
                        next_frontend_id.0,
                    );
                    let generation = runtime
                        .registry
                        .demux_runtime(self.demux_id)
                        .map(|demux| demux.generation())
                        .ok_or_else(|| {
                            HalError::invalid_state(
                                HalInvalidStateKind::InvalidLifecycle,
                                "demux runtime is missing",
                            )
                        })?;
                    return Ok(StreamBoundaryReport {
                        reason: PipelineBoundaryReason::TuneStart,
                        reset: PipelineResetReport::default(),
                        next_generation: DemuxStreamGeneration(generation),
                    });
                }
                (Some(next_frontend_id), PipelineBoundaryReason::TuneStart)
            }
            DemuxFrontendSourceMutation::Unbind {
                expected_frontend_id,
                reason,
            } => {
                if runtime.registry.frontend_bound_to_demux(self.demux_id)
                    != Some(expected_frontend_id)
                {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "demux/frontend relation changed before unbind",
                    ));
                }
                (None, reason)
            }
        };

        #[cfg(target_os = "android")]
        let previous_frontend = runtime.registry.frontend_bound_to_demux(self.demux_id);
        let prepared_binding_change = runtime
            .registry
            .prepare_demux_frontend_binding_change(self.demux_id, next_frontend_id)?;

        let boundary_result = runtime
            .registry
            .demux_runtime_mut(self.demux_id)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "demux runtime is missing",
                )
            })?
            .apply_stream_boundary_from_typed_request(DemuxStreamBoundaryRequest::new(reason));
        let report = boundary_result.map_err(|error| {
            let (phase, error) = match error {
                StreamBoundaryError::Prepare(error) => ("prepare", error),
                StreamBoundaryError::Commit(error) => ("commit", error),
            };
            map_demux_frontend_source_failure(
                runtime,
                self.demux_id,
                related_frontend_id,
                phase,
                error,
            )
        })?;
        runtime
            .registry
            .commit_prepared_demux_frontend_binding_change(prepared_binding_change)?;
        #[cfg(target_os = "android")]
        log::info!(
            "HAL_DEMUX_FRONTEND_BIND demux={} previous_frontend={:?} next_frontend={:?} demux_generation={:?}",
            self.demux_id.0,
            previous_frontend.map(|frontend| frontend.0),
            next_frontend_id.map(|frontend| frontend.0),
            report.next_generation,
        );
        Ok(report)
    }
}

impl TunerServiceRuntime {
    #[cfg(test)]
    pub(crate) fn register_demux_filter_runtime(
        &mut self,
        owner_demux_id: i32,
        filter_id: i32,
        request: &OpenFilterRequest,
    ) -> Result<(), HalError> {
        self.reserve_filter_capacity_for_test(filter_id, request.open_type, request.buffer_size)?;
        if let Err(error) =
            self.transact_register_demux_filter_runtime(owner_demux_id, filter_id, request)
        {
            return match self.release_filter_capacity_for_test(filter_id) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(compose_primary_cleanup_failure(
                    "test filter registration capacity rollback failed",
                    error,
                    cleanup,
                )),
            };
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn register_demux_dvr_runtime(
        &mut self,
        owner_demux_id: i32,
        dvr_id: i32,
        request: &OpenDvrRequest,
        callback_present: bool,
    ) -> Result<(), HalError> {
        self.reserve_dvr_capacity_for_test(dvr_id, request.buffer_size)?;
        if let Err(error) = self.transact_register_demux_dvr_runtime(
            owner_demux_id,
            dvr_id,
            request,
            callback_present,
        ) {
            return match self.release_dvr_capacity_for_test(dvr_id) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(compose_primary_cleanup_failure(
                    "test DVR registration capacity rollback failed",
                    error,
                    cleanup,
                )),
            };
        }
        Ok(())
    }
}

/// child objectのallocation、registration、rollbackを所有するcall-local owner。
pub struct ChildOpenTxn<'a> {
    pub(crate) runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub fn child_open_txn(&mut self) -> ChildOpenTxn<'_> {
        ChildOpenTxn { runtime: self }
    }
}

impl TunerServiceRuntime {
    pub fn set_demux_frontend_data_source_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        frontend_id: i32,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let demux_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
            )?
            .public_id();
        self.set_demux_frontend_data_source(demux_id, frontend_id)
            .map(|_| ())
    }

    pub fn configure_filter_runtime_for_object_with_current_open_type<F>(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
        build_config: F,
    ) -> Result<(), HalError>
    where
        F: FnOnce(FilterOpenType) -> Result<FilterConfig, HalError>,
    {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        let open_type = self.query().filter_open_type(filter_id).ok_or_else(|| {
            HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "filter runtime is missing",
            )
        })?;
        if self.query().filter_runtime_state(filter_id) == Some(FilterRuntimeState::Started) {
            return Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "filter cannot be configured while started",
            ));
        }
        let config = build_config(open_type)?;
        self.transact_configure_filter_runtime_request(filter_id, config)
    }

    pub fn configure_filter_av_stream_type_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        request: FilterAvStreamTypeRequest,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_configure_filter_av_stream_type_request(filter_id, request)
    }

    pub fn plan_filter_runtime_noop_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        dispatch.consume_for_object(
            self,
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        Ok(())
    }

    pub fn start_filter_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_start_filter_runtime(filter_id)
    }

    pub fn stop_filter_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_stop_filter_runtime(filter_id)
    }

    pub fn flush_filter_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        QueueCleanupUseCase::filter(self, filter_id).execute()
    }

    pub fn export_filter_av_shared_handle_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<maleicacid_tuner_hal2_demux::AvSharedHandleExport, HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_export_filter_av_shared_handle(filter_id)
    }

    pub fn release_filter_av_handle_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        descriptor: maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor,
        av_data_id: i64,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_release_filter_av_handle(filter_id, descriptor, av_data_id)
    }

    pub fn disconnect_filter_data_source_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let sink_entry = dispatch.consume_for_object(
            self,
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        let (demux_object_id, demux_generation) = match sink_entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                    "filter owner demux is not live",
                ))
            }
        };
        let demux_id = self.query().public_runtime_id_for_object_method(
            demux_object_id,
            demux_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
        )?;
        self.transact_disconnect_filter_data_source(demux_id, sink_entry.public_id())
    }

    pub fn configure_dvr_runtime_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        request: DvrConfigureRequest,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let dvr_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            )?
            .public_id();
        self.transact_configure_dvr_runtime_request(dvr_id, request)
    }

    pub fn start_dvr_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let dvr_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            )?
            .public_id();
        self.transact_start_dvr_runtime(dvr_id)
    }

    fn playback_ids_for_object(
        &self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<(i32, i32), HalError> {
        let entry = self.query().public_entry_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
        )?;
        let (demux_object_id, demux_generation) = match entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR owner demux is not live",
                ))
            }
        };
        let demux_id = self.query().public_runtime_id_for_object_method(
            demux_object_id,
            demux_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
        )?;
        let dvr_id = self.query().public_runtime_id_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
        )?;
        Ok((demux_id, dvr_id))
    }

    fn with_playback_consume_for_object<T>(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        operation: impl FnOnce(
            &mut crate::playback_consume_txn::PlaybackConsumeTxn,
            &mut DemuxRuntime,
        )
            -> Result<T, crate::playback_consume_txn::PlaybackConsumeTxnError>,
    ) -> Result<T, HalError> {
        let (demux_id, dvr_id) = self.playback_ids_for_object(object_id, generation)?;
        let mut consume_txn = self.playback_consume_txns.remove(&dvr_id).ok_or_else(|| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "playback consume transaction is not configured",
            )
        })?;
        let result = match self.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)) {
            Some(demux) => match operation(&mut consume_txn, demux) {
                Ok(report) => Ok(report),
                Err(error) => {
                    let (primary, cleanup) = error.into_parts();
                    let mut primary = super::demux_runtime_error_to_hal(&primary);
                    if let Some(cleanup) = cleanup {
                        primary = compose_primary_cleanup_failure(
                            "playback queue read abort failed",
                            primary,
                            super::demux_runtime_error_to_hal(&cleanup),
                        );
                    }
                    let dropped_bytes = consume_txn.discard_for_boundary();
                    if dropped_bytes > 0 {
                        if let Err(cleanup) =
                            demux.note_playback_consume_boundary_discard(dvr_id, dropped_bytes)
                        {
                            primary = compose_primary_cleanup_failure(
                                "playback consume boundary discard accounting failed",
                                primary,
                                super::demux_runtime_error_to_hal(&cleanup),
                            );
                        }
                        eprintln!(
                            "maleicacid-tuner-hal2-dvr-playback-diagnostic: dvr_id={} boundary=fatal dropped_bytes={}",
                            dvr_id, dropped_bytes,
                        );
                    }
                    Err(primary)
                }
            },
            None => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "owner demux runtime is missing for playback DVR consume",
            )),
        };
        self.playback_consume_txns.insert(dvr_id, consume_txn);
        result
    }

    pub fn consume_playback_dvr_for_object(
        runtime: &std::sync::Arc<std::sync::Mutex<Self>>,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<super::FilterCallbackBatch, super::FilterCallbackBatchFailure> {
        let mut events = Vec::new();
        let result = Self::consume_playback_dvr_into(runtime, object_id, generation, &mut events);
        // DVRの成否と、既に確定したFilterの通知の寿命は別。失敗時も同じowner順で返す。
        super::FilterEventDeliverySnapshot::order_delivery_batch(&mut events);
        match result {
            Ok(()) => Ok(super::FilterCallbackBatch {
                snapshots: events,
                next_deadline: None,
            }),
            Err(error) => Err(super::FilterCallbackBatchFailure {
                error,
                snapshots: events,
            }),
        }
    }

    fn consume_playback_dvr_into(
        runtime: &std::sync::Arc<std::sync::Mutex<Self>>,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        events: &mut Vec<super::FilterEventDeliverySnapshot>,
    ) -> Result<(), HalError> {
        let lock = || {
            TunerServiceRuntime::lock_shared(
                runtime.as_ref(),
                "playback DVRデータ消費中にservice runtimeのロックが汚染されました",
            )
        };
        {
            let mut runtime = lock()?;
            runtime.with_playback_consume_for_object(object_id, generation, |txn, demux| {
                txn.begin_consume(demux)
            })?;
        }
        // 1回の配送で複数TSを消費する。予約は確定せず、同じ公開世代とstartIdの
        // 投影済み通知だけをこの配送単位内で再挿入しない。
        let mut start_id_snapshot_emitted = BTreeSet::new();
        loop {
            let (packet, demux_id, demux_generation, requests) = {
                let mut runtime = lock()?;
                let Some(packet) = runtime.with_playback_consume_for_object(
                    object_id,
                    generation,
                    |txn, demux| txn.pending_packet(demux).map_err(Into::into),
                )?
                else {
                    break;
                };
                let (demux_id, _) = runtime.playback_ids_for_object(object_id, generation)?;
                let demux_generation = runtime
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .ok_or_else(|| {
                        HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            "playback demux is missing",
                        )
                    })?
                    .generation();
                let requests = runtime
                    .registry
                    .descrambler_key_refresh_requests_for_demuxes(
                        &[(DemuxRuntimeId(demux_id), demux_generation)]
                            .into_iter()
                            .collect(),
                    );
                (packet, demux_id, demux_generation, requests)
            };
            let mut runtime = lock()?;
            if !runtime.with_playback_consume_for_object(object_id, generation, |txn, demux| {
                txn.is_current_packet(demux, &packet).map_err(Into::into)
            })? {
                break;
            }
            let packet_keys = runtime.registry.snapshot_descrambler_packet_keys(requests);
            let decision = runtime.decide_descrambled_packet(
                demux_id,
                demux_generation,
                packet.bytes(),
                &packet_keys,
            );
            let output = match decision.flow {
                _ if decision.validated_input.is_none() => None,
                super::DescramblePacketFlow::Drop | super::DescramblePacketFlow::DiagnoseOnly => {
                    None
                }
                _ => Some(
                    maleicacid_tuner_hal2_demux::ValidatedTsPacket::validate(&decision.packet)
                        .map_err(|_| {
                            HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "descrambler produced an invalid playback TS packet",
                            )
                        })?,
                ),
            };
            let diagnostics = decision.diagnostics;
            let mut consumed =
                runtime.with_playback_consume_for_object(object_id, generation, |txn, demux| {
                    txn.consume(demux, packet, output.as_ref())
                })?;
            if let Some(report) = consumed.packet_reports.first_mut() {
                report.extend_diagnostics(diagnostics);
                runtime.record_packet_pipeline_diagnostics(
                    demux_id,
                    demux_generation,
                    report,
                    None,
                );
            }
            match runtime.filter_event_delivery_snapshots(
                &mut consumed.packet_reports,
                &mut start_id_snapshot_emitted,
            ) {
                Ok(mut projected) => events.append(&mut projected),
                Err(super::FilterCallbackBatchFailure {
                    error,
                    mut snapshots,
                }) => {
                    events.append(&mut snapshots);
                    return Err(error);
                }
            }
            drop(runtime);
            #[cfg(all(test, feature = "test-playback-fmq"))]
            PLAYBACK_AFTER_PACKET_TEST_HOOK.with(|slot| {
                if let Some(hook) = slot.borrow_mut().take() {
                    hook();
                }
            });
        }
        Ok(())
    }

    fn dvr_filter_ids_for_object(
        &self,
        dvr_object_id: AidlObjectId,
        dvr_generation: AidlObjectGeneration,
        filter_object_id: AidlObjectId,
        filter_generation: AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(DvrRuntimeId, FilterRuntimeId), HalError> {
        let dvr_entry = dispatch.consume_for_object(
            self,
            dvr_object_id,
            dvr_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
        )?;
        let filter_entry = self.query().public_entry_for_object_method(
            filter_object_id,
            filter_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        let (dvr_demux_object_id, dvr_demux_generation) = match dvr_entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                    "DVR owner demux is not live",
                ))
            }
        };
        self.query().public_runtime_id_for_object_method(
            dvr_demux_object_id,
            dvr_demux_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
        )?;
        let (filter_demux_object_id, filter_demux_generation) = match filter_entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                    "filter owner demux is not live",
                ))
            }
        };
        if dvr_demux_object_id != filter_demux_object_id
            || dvr_demux_generation != filter_demux_generation
        {
            self.query().public_runtime_id_for_object_method(
                filter_demux_object_id,
                filter_demux_generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
            )?;
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "filter owner demux does not match DVR owner demux",
            ));
        }
        Ok((
            DvrRuntimeId(dvr_entry.public_id()),
            FilterRuntimeId(filter_entry.public_id()),
        ))
    }

    pub fn attach_dvr_filter_for_object(
        &mut self,
        dvr_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        dvr_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        filter_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        filter_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let (dvr_id, filter_id) = self.dvr_filter_ids_for_object(
            dvr_object_id,
            dvr_generation,
            filter_object_id,
            filter_generation,
            dispatch,
        )?;
        self.transact_attach_dvr_filter(dvr_id, filter_id)
    }

    pub fn detach_dvr_filter_for_object(
        &mut self,
        dvr_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        dvr_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        filter_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        filter_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let (dvr_id, filter_id) = self.dvr_filter_ids_for_object(
            dvr_object_id,
            dvr_generation,
            filter_object_id,
            filter_generation,
            dispatch,
        )?;
        self.transact_detach_dvr_filter(dvr_id, filter_id)
    }

    pub fn stop_dvr_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let dvr_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            )?
            .public_id();
        self.transact_stop_dvr_runtime(dvr_id)
    }

    pub fn flush_dvr_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let dvr_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            )?
            .public_id();
        QueueCleanupUseCase::dvr(self, dvr_id).execute()
    }

    pub fn set_dvr_status_check_interval_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        interval_ms: u64,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let dvr_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            )?
            .public_id();
        self.transact_set_dvr_status_check_interval(dvr_id, interval_ms)
    }

    pub(crate) fn mark_dvr_callback_unhealthy_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<(), HalError> {
        let dvr_id = self.query().public_runtime_id_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
        )?;
        self.transact_mark_dvr_callback_unhealthy(dvr_id)
    }

    pub(crate) fn mark_filter_callback_unhealthy_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<(), HalError> {
        let filter_id = self.query().public_runtime_id_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        self.transact_mark_filter_callback_unhealthy(filter_id)
    }

    pub fn set_filter_delay_hint_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        request: FilterDelayHintRequest,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        let filter_id = dispatch
            .consume_for_object(
                self,
                object_id,
                generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            )?
            .public_id();
        self.transact_set_filter_delay_hint_request(filter_id, request)
    }
}

impl TunerServiceRuntime {
    pub fn set_filter_data_source_for_object(
        &mut self,
        sink_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        sink_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        source_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        source_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<PipelineResetReport, HalError> {
        let sink_entry = dispatch.consume_for_object(
            self,
            sink_object_id,
            sink_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        let source_entry = self.query().public_entry_for_object_method(
            source_object_id,
            source_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
        )?;
        let (sink_demux_object_id, sink_demux_generation) = match sink_entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                    "sink filter owner demux is not live",
                ))
            }
        };
        let demux_id = self.query().public_runtime_id_for_object_method(
            sink_demux_object_id,
            sink_demux_generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
        )?;
        let (source_demux_object_id, source_demux_generation) = match source_entry.owner() {
            crate::RuntimeOwnerRelation::Demux { demux, generation } => (demux, generation),
            _ => {
                return Err(HalError::invalid_state(
                    maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                    "source filter owner demux is not live",
                ))
            }
        };
        if sink_demux_object_id != source_demux_object_id
            || sink_demux_generation != source_demux_generation
        {
            self.query().public_runtime_id_for_object_method(
                source_demux_object_id,
                source_demux_generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
            )?;
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "source filter owner demux does not match sink filter owner demux",
            ));
        }
        if sink_object_id == source_object_id && sink_generation == source_generation {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "filter cannot use itself as source",
            ));
        }
        self.transact_set_filter_data_source_non_null(
            demux_id,
            sink_entry.public_id(),
            source_entry.public_id(),
        )
    }
}

#[cfg(test)]
mod demux_frontend_source_diagnostic_tests {
    use super::{
        DemuxFrontendSourceFailureDiagnostic, DemuxFrontendSourceTxn, DemuxRuntimeId,
        FrontendRuntimeId,
    };
    use crate::boot::{FrontendProbeOutcome, TunerServiceRuntime};
    use crate::object_table::{
        RuntimeObjectEntry, RuntimeObjectLifecycle, RuntimeObjectLifecycleSnapshot,
        RuntimeOwnerRelation,
    };
    use crate::registry::{
        FrontendCapabilitySnapshot, FrontendScalarCapability, IsdbtSegmentCapability,
        SatellitePowerTopology,
    };
    use maleicacid_tuner_hal2_common::{
        FrontendBackendKind, FrontendSystem, HalError, HalInvalidStateKind,
    };
    use maleicacid_tuner_hal2_demux::{
        DemuxRuntimeError, DemuxRuntimeErrorKind, DemuxRuntimeQuarantineRequest, DemuxRuntimeState,
        DemuxStreamBoundaryRequest, PipelineBoundaryReason,
    };
    use maleicacid_tuner_hal2_domain_request::{
        AidlObjectGeneration, AidlObjectId, AidlObjectKind,
    };
    use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};
    use std::path::PathBuf;

    fn runtime_with_bound_frontend() -> (TunerServiceRuntime, DemuxRuntimeId) {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
            id: FrontendRuntimeId(1_000_000),
            backend: FrontendBackendKind::Px4CharDevice,
            system: FrontendSystem::IsdbT,
            path: PathBuf::from("/dev/px4video0"),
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
        }]);
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Frontend,
                object_id: AidlObjectId(1126),
                generation: AidlObjectGeneration(7),
                ledger_id: LedgerId(1_000_000),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("frontend object registered for diagnostics");
        let demux = runtime
            .transact_allocate_demux_runtime()
            .expect("demux allocation");
        runtime
            .object_table_mut()
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(2200),
                generation: AidlObjectGeneration(9),
                ledger_id: LedgerId(i64::from(demux.id.0)),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("demux object registered for diagnostics");
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .expect("frontend bind");
        (runtime, demux.id)
    }

    #[test]
    fn frontend_worker_terminal_keeps_actual_bound_demux_recovery_failure() {
        use crate::diagnostics::DemuxTransactionDiagnosticRecord;
        use crate::frontend_ops::{
            FrontendWorkerTerminalEvent, FrontendWorkerTerminalEventAcceptance,
        };
        use crate::FrontendWorkerTerminationUseCase;
        use maleicacid_tuner_hal2_demux::{
            AvHandleReleaseDescriptor, AvSettings, FilterConfig, FilterConfigKind, FilterOpenType,
            OpenFilterRequest,
        };
        use maleicacid_tuner_hal2_device::FrontendWorkerKind;

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for missing in [false, true] {
                let (mut runtime, demux_id) = runtime_with_bound_frontend();
                use maleicacid_tuner_hal2_common::{
                    FrontendIsdbtPartialReceptionRequirement, FrontendTuneRequest,
                };
                let request = FrontendTuneRequest {
                    system: FrontendSystem::IsdbT,
                    frequency: 473_142_857,
                    end_frequency: None,
                    stream_id: None,
                    stream_id_kind: None,
                    bandwidth_hz: None,
                    symbol_rate: None,
                    isdbt_layer_settings: vec![],
                    partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
                };
                let generation = match kind {
                    FrontendWorkerKind::Tune => {
                        crate::tests::commit_tune_for_test(&mut runtime, 1_000_000, request)
                    }
                    FrontendWorkerKind::Scan => {
                        crate::tests::commit_single_candidate_auto_scan_for_test(
                            &mut runtime,
                            1_000_000,
                            &request,
                        )
                    }
                };
                let filter = runtime
                    .transact_allocate_filter_runtime(demux_id.0)
                    .unwrap()
                    .id
                    .0;
                runtime
                    .register_demux_filter_runtime(
                        demux_id.0,
                        filter,
                        &OpenFilterRequest {
                            open_type: FilterOpenType::TsAudio,
                            buffer_size: 4096,
                            callback_present: true,
                        },
                    )
                    .unwrap();
                runtime
                    .transact_configure_filter_runtime_request(
                        filter,
                        FilterConfig {
                            open_type: FilterOpenType::TsAudio,
                            tpid: 0x100,
                            kind: FilterConfigKind::TsAv(AvSettings {
                                is_passthrough: false,
                                is_secure_memory: false,
                            }),
                        },
                    )
                    .unwrap();
                runtime.transact_start_filter_runtime(filter).unwrap();
                let object = AidlObjectId(2201);
                let object_generation = AidlObjectGeneration(10);
                runtime
                    .object_table_mut()
                    .insert(RuntimeObjectEntry {
                        last_reference_ended: false,
                        object_kind: AidlObjectKind::Filter,
                        object_id: object,
                        generation: object_generation,
                        ledger_id: LedgerId(i64::from(filter)),
                        ledger_generation: LedgerGeneration(1),
                        owner: RuntimeOwnerRelation::Demux {
                            demux: AidlObjectId(2200),
                            generation: AidlObjectGeneration(9),
                        },
                        lifecycle: RuntimeObjectLifecycle::Live,
                    })
                    .unwrap();
                let packet = super::super::packet_with_payload(
                    0x100,
                    true,
                    &super::super::callback_test_audio_pes(),
                );
                let (_, snapshots) =
                    super::super::push_and_project(&mut runtime, demux_id.0, &packet);
                let mut media = snapshots
                    .into_iter()
                    .filter(|snapshot| {
                        matches!(snapshot.event(), crate::FilterEventDelivery::Media(_))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(media.len(), 4);
                if missing {
                    let crate::FilterEventDelivery::Media(event) = media[2].event() else {
                        panic!("実AV配送票であること");
                    };
                    runtime
                        .release_filter_av_handle_for_any_lifecycle(
                            object,
                            object_generation,
                            AvHandleReleaseDescriptor::Empty,
                            event.data_id.0,
                        )
                        .unwrap();
                }
                for snapshot in media.drain(..) {
                    assert!(runtime.defer_filter_callback_snapshot(snapshot).unwrap());
                }
                let primary = HalError::cleanup_failed("test frontend", "backend worker failure");
                let acceptance = FrontendWorkerTerminationUseCase::accept_worker_terminal(
                    &mut runtime,
                    FrontendWorkerTerminalEvent::new(
                        FrontendRuntimeId(1_000_000),
                        generation,
                        kind,
                        crate::WorkerTerminalResult::RuntimeFailure(primary),
                        true,
                    ),
                )
                .unwrap();
                assert_eq!(acceptance, FrontendWorkerTerminalEventAcceptance::Accepted);
                let snapshot = runtime.registry.demux_runtime(demux_id).unwrap();
                assert_eq!(snapshot.state(), DemuxRuntimeState::Quarantined);
                assert_eq!(
                    snapshot
                        .av_flow_diagnostic_snapshot(filter)
                        .unwrap()
                        .active_event_local,
                    0
                );
                let diagnostics = runtime.demux_transaction_diagnostics();
                if missing {
                    let [DemuxTransactionDiagnosticRecord::Quarantine {
                        frontend_id,
                        demux_id: found,
                        operation_generation,
                        runtime_error,
                        ..
                    }] = diagnostics.records()
                    else {
                        panic!("実隔離失敗を既存診断に一度だけ記録すること");
                    };
                    assert_eq!(
                        (*frontend_id, *found, *operation_generation),
                        (1_000_000, demux_id.0, generation)
                    );
                    assert_eq!(
                        runtime_error,
                        &DemuxRuntimeError::av_backing_failure(filter)
                    );
                } else {
                    assert!(diagnostics.records().is_empty());
                }
            }
        }
    }

    #[test]
    fn quarantined_demux_unbind_preserves_failure_context_and_public_error() {
        let (mut runtime, demux_id) = runtime_with_bound_frontend();
        let frontend_generation = runtime
            .registry
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap()
            .generation();
        let demux_generation = runtime
            .registry
            .demux_runtime(demux_id)
            .unwrap()
            .generation();
        runtime
            .registry
            .demux_runtime_mut(demux_id)
            .unwrap()
            .quarantine_runtime_from_typed_request(DemuxRuntimeQuarantineRequest::new())
            .unwrap();
        let error = runtime
            .registry
            .demux_runtime_mut(demux_id)
            .unwrap()
            .apply_stream_boundary_from_typed_request(DemuxStreamBoundaryRequest::new(
                PipelineBoundaryReason::FrontendClose,
            ))
            .expect_err("quarantined demux cannot prepare boundary");
        let maleicacid_tuner_hal2_demux::StreamBoundaryError::Prepare(error) = error else {
            panic!("quarantined demux must fail during prepare");
        };
        let diag = DemuxFrontendSourceFailureDiagnostic::capture(
            &runtime,
            demux_id,
            FrontendRuntimeId(1_000_000),
            "prepare",
            &error,
        );
        assert_eq!(diag.phase, "prepare");
        assert_eq!(diag.frontend_id, 1_000_000);
        assert_eq!(diag.frontend_generation, Some(frontend_generation));
        assert_eq!(diag.frontend_object_id, Some(AidlObjectId(1126)));
        assert_eq!(
            diag.frontend_object_generation,
            Some(AidlObjectGeneration(7))
        );
        assert_eq!(
            diag.frontend_object_lifecycle,
            Some(RuntimeObjectLifecycleSnapshot::Live)
        );
        assert_eq!(diag.demux_id, demux_id.0);
        assert_eq!(diag.demux_object_id, Some(AidlObjectId(2200)));
        assert_eq!(diag.demux_object_generation, Some(AidlObjectGeneration(9)));
        assert_eq!(
            diag.demux_object_lifecycle,
            Some(RuntimeObjectLifecycleSnapshot::Live)
        );
        assert_eq!(diag.demux_generation, Some(demux_generation));
        assert_eq!(diag.demux_state, Some(DemuxRuntimeState::Quarantined));
        assert_eq!(diag.error_kind, DemuxRuntimeErrorKind::InvalidState);
        assert_eq!(diag.error_id, Some(demux_id.0));
        let rendered = diag.as_log_fields();
        assert!(rendered.contains("demux_state=Some(Quarantined)"));
        assert!(rendered.contains("frontend_object_id=Some(AidlObjectId(1126))"));
        assert!(rendered.contains("frontend_object_generation=Some(AidlObjectGeneration(7))"));
        assert!(rendered.contains("demux_object_id=Some(AidlObjectId(2200))"));
        assert!(rendered.contains("demux_object_generation=Some(AidlObjectGeneration(9))"));
        assert!(rendered.contains("error_kind=InvalidState"));
        assert!(matches!(
            DemuxFrontendSourceTxn::unbind(
                demux_id,
                FrontendRuntimeId(1_000_000),
                PipelineBoundaryReason::FrontendClose,
            )
            .execute(&mut runtime),
            Err(HalError::InvalidState { .. })
        ));
        assert_eq!(
            super::super::demux_runtime_error_to_hal(&error),
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "demux runtimeのライフサイクルが不正です"
            ),
        );
    }

    #[test]
    fn missing_state_is_reported_as_unavailable_not_fabricated() {
        let runtime = TunerServiceRuntime::new();
        let diagnostic = DemuxFrontendSourceFailureDiagnostic::capture(
            &runtime,
            DemuxRuntimeId(77),
            FrontendRuntimeId(88),
            "prepare",
            &DemuxRuntimeError::invalid_state(77),
        );
        assert_eq!(diagnostic.frontend_state, None);
        assert_eq!(diagnostic.frontend_generation, None);
        assert_eq!(diagnostic.frontend_object_id, None);
        assert_eq!(diagnostic.frontend_object_generation, None);
        assert_eq!(diagnostic.frontend_object_lifecycle, None);
        assert_eq!(diagnostic.demux_object_id, None);
        assert_eq!(diagnostic.demux_object_generation, None);
        assert_eq!(diagnostic.demux_object_lifecycle, None);
        assert_eq!(diagnostic.demux_state, None);
        assert_eq!(diagnostic.demux_generation, None);
        assert_eq!(diagnostic.error_id, Some(77));
    }
}
