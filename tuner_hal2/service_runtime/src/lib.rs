mod boot;
mod callback_registry;
mod capability_profile;
mod capability_snapshot;
mod cleanup_execution;
mod command_dispatch;
mod descrambler_key_table;
mod descrambler_ops;
mod descrambler_session;
mod diagnostics;
mod dispatch;
mod error_mapping;
mod frontend_ops;
mod frontend_request_txn;
mod frontend_worker_termination_use_case;
mod frontend_worker_txn;
mod lnb_ops;
mod method_dispatch;
mod method_validation;
mod object_close_txn;
mod object_domain_cleanup;
mod object_lifecycle;
mod object_method_use_case;
mod object_table;
mod open_rollback;
mod playback_consume_txn;
mod post_commit_callback_failure_txn;
mod queue_cleanup_use_case;
mod registry;
mod root_method_txn;
mod root_object_ops;
mod transaction_registry;
mod worker_failure_classifier;
mod worker_runtime;

pub use boot::notify_filter_delivery_change;
pub use boot::{
    start_frontend_demux_live_pump_from_reader, CallbackArtifactCleanupResult,
    CallbackArtifactResetCommand, CallbackDeliveryFailurePhase, CallbackDeliveryFailureReport,
    CallbackRegistrationArtifactOutcome, ChildOpenTxn, DvrChildRuntimeOpen, DvrStatusPollSnapshot,
    FilterChildRuntimeOpen, FilterEventDelivery, FilterEventDeliverySnapshot,
    FilterEventDispatcher, FrontendDemuxPacketSink, FrontendProbeOutcome,
    OwnerCallbackCleanupArtifactCommand, OwnerCallbackCleanupUseCaseOutcome, ServiceBootOutcome,
    ServiceFailureSnapshot, ServiceFailureState, TunerServiceRuntime,
};
pub use capability_profile::{
    configure_ip_cid_result, configure_monitor_event_result, failure_domain,
    hal_generates_japanese_scan_plan, open_failed, scan_candidate_owner, transport_declared,
    RuntimeFailureDomain, ScanCandidateOwner, TransportCapability,
};
pub use capability_snapshot::{CapabilitySnapshot, PublicDemuxCapability};
pub use cleanup_execution::{
    CleanupExecutionDiagnosticSnapshot, CleanupExecutionReport, CleanupExecutionStepOutcome,
    SharedCleanupDiagnostics,
};
pub use command_dispatch::{
    RuntimeCommandDispatchError, RuntimeCommandDispatchPlan, RuntimeCommandDispatcher,
};
pub use diagnostics::{
    BoundedDiagnosticStore, CallbackArtifactRuntimeSplitDiagnosticRecord,
    CallbackArtifactRuntimeSplitDiagnosticSnapshot, CallbackArtifactRuntimeSplitOutcome,
    CallbackArtifactRuntimeSplitPhase, CallbackArtifactRuntimeSplitTarget,
    CapabilitySuppressionReason, ChildOpenRollbackDiagnosticRecord,
    ChildOpenRollbackDiagnosticSnapshot, ChildOpenRollbackKind, ChildOpenRollbackOutcome,
    ChildOpenRollbackPhase, ClassifiedWorkerTerminalResult, DemuxTransactionDiagnosticId,
    DemuxTransactionDiagnosticKind, DemuxTransactionDiagnosticRecord,
    DemuxTransactionDiagnosticSnapshot, DescramblerDiagnosticKind, DescramblerDiagnosticPhase,
    DescramblerDiagnosticRecord, DescramblerDiagnosticSnapshot, DiagnosticSnapshot,
    DvrPostCommitNotificationDiagnosticRecord, DvrPostCommitNotificationDiagnosticSnapshot,
    DvrPostCommitNotificationFailureKind, DvrPostCommitNotificationPhase,
    DvrStatusNotifierCleanupDiagnosticRecord, DvrStatusNotifierCleanupDiagnosticSnapshot,
    FilterCallbackDeliveryDiagnosticPhase, FilterCallbackDeliveryDiagnosticRecord,
    FilterCallbackDeliveryDiagnosticSnapshot, FrontendBackendDiagnosticSnapshot,
    FrontendCallbackDeliveryDiagnosticPhase, FrontendCallbackDeliveryDiagnosticRecord,
    FrontendCallbackDeliveryDiagnosticSnapshot, FrontendDiagnosticSnapshot, FrontendPacketHeader,
    LnbBackendFailureClass, LnbBackendFailureDiagnosticRecord, PacketDeliveryFailureTotals,
    PacketPipelineDiagnosticRecord, QueueDescriptorQueryDiagnosticRecord,
    QueueDescriptorQueryDiagnosticSnapshot, SharedCallbackArtifactRuntimeSplitDiagnostics,
    SharedDvrPostCommitNotificationDiagnostics, SharedDvrStatusNotifierCleanupDiagnostics,
    StartupDiagnosticKind, StartupDiagnosticPhase, StartupDiagnosticRecord,
    StartupDiagnosticSnapshot, WorkerFailureCategory,
};
pub use dispatch::{dispatch_target_for, ServiceRuntimeDispatchTarget};
pub use frontend_ops::{
    set_frontend_lnb_object_use_case, FrontendTuneScanTxn, SharedFrontendRuntime,
};
pub use frontend_worker_termination_use_case::FrontendWorkerTerminationUseCase;
pub use frontend_worker_txn::{
    FrontendCloseCleanupReport, FrontendScanNotification, FrontendScanNotifier,
    FrontendTuneNotification, FrontendTuneNotifier, FrontendWorkerCleanupDiagnosticKind,
    FrontendWorkerCleanupDiagnosticRecord, FrontendWorkerCleanupDiagnosticSnapshot,
    FrontendWorkerCleanupExecutionReport, FrontendWorkerCleanupStep,
    FrontendWorkerCleanupStepOutcome, FrontendWorkerCleanupTarget,
    FrontendWorkerCleanupWorkerGeneration, SharedFrontendWorkerCleanupDiagnostics,
};
pub use lnb_ops::{
    apply_lnb_satellite_position_object_use_case, apply_lnb_tone_object_use_case,
    apply_lnb_voltage_object_use_case, close_lnb_explicit_after_object_close_begin_use_case,
    record_lnb_drop_leak_after_domain_cleanup_command, send_lnb_diseqc_object_use_case,
    SharedLnbRuntime,
};
pub use object_close_txn::{
    close_object_use_case, drop_leak_cleanup_supervised_targets, finish_object_close_use_case,
    quarantine_object_drop_leak_use_case, related_cleanup_recovery_owners_use_case,
    CloseCleanupAttemptCompletion, CloseCleanupAuthority, DvrNotifierJoinCompletion,
    DvrNotifierStart, DvrNotifierWorker, ObjectArtifactCleanupCommand,
    ObjectArtifactCleanupExecutor, ObjectArtifactCleanupKind, ObjectCleanupDiagnosticKind,
    ObjectCleanupDiagnosticRecord, ObjectCleanupDiagnosticSnapshot, ObjectCleanupExecutionKind,
    ObjectCleanupExecutionReport, ObjectCleanupFinishError, ObjectCleanupObjectTarget,
    ObjectCleanupStepOutcome, ObjectCloseCleanupAttempt, ObjectCloseCleanupFailure,
    ObjectCloseRuntimeExecutor, ObjectCloseTxn, ObjectCloseUseCasePlan,
    ObjectDropLeakQuarantineStart, ObjectRuntimeCleanupCommand, ObjectRuntimeCleanupKind,
    SharedObjectCleanupDiagnostics,
};
pub use object_domain_cleanup::{
    ObjectDomainCleanupCommand, ObjectDomainCleanupExecutor, ObjectDomainCleanupKind,
};
pub use object_lifecycle::{
    aidl_cleanup_recovery_requests, aidl_object_cleanup_dependency,
    aidl_object_cleanup_disposition, aidl_object_cleanup_is_terminal,
    finish_aidl_cleanup_recovery_admission, request_aidl_cleanup_recovery,
    AidlObjectCleanupDisposition, CleanupRecoveryRequest,
};
pub use object_method_use_case::{
    lnb_profile_supports_voltage_status, ObjectFrontendStatusReadinessValue,
    ObjectFrontendStatusType, ObjectFrontendStatusValue, ObjectMethodExecutionToken,
    ObjectMethodUseCase, ObjectMethodUseCaseBuildError, ObjectQueryRequest, ObjectQueryResponse,
};
pub(crate) use object_table::RuntimeObjectLifecycle;
pub use object_table::{
    RuntimeObjectDiagnosticSnapshot, RuntimeObjectEntry, RuntimeObjectLifecycleSnapshot,
    RuntimeObjectTableError, RuntimeOwnerRelation,
};
pub use registry::{
    FrontendCapabilitySnapshot, FrontendRuntimeId, FrontendScalarCapability,
    IsdbtSegmentCapability, LnbRegistry, LnbRegistryProfile, SatellitePowerTopology,
};
pub use root_method_txn::{
    RootCommandRequest, RootDemuxCapabilitiesSnapshot, RootDemuxInfoSnapshot,
    RootFrontendInfoSnapshot, RootQueryRequest, RootQueryResponse,
};
pub use root_object_ops::{RootOpenRequest, RootOpenTxn};
pub use worker_failure_classifier::WorkerFailureClassifier;
pub use worker_runtime::{
    join_worker_classified, WorkerContext, WorkerHandle, WorkerRuntime, WorkerRuntimeReaperPending,
    WorkerRuntimeReaperQueue, WorkerRuntimeSupervisor, WorkerRuntimeSupervisorAction,
    WorkerRuntimeSupervisorActiveEntry, WorkerRuntimeSupervisorReapingEntry,
    WorkerRuntimeSupervisorStartDisposition, WorkerRuntimeSupervisorStartOperation,
    WorkerRuntimeSupervisorStopDisposition, WorkerRuntimeWakeHandle, WorkerTerminalResult,
    CLEANUP_RETRY_SCHEDULE_MS, CLEANUP_TERMINAL_DEADLINE_MS, WORKER_IO_DEADLINE_MS,
    WORKER_REAPER_DEADLINE_MS,
};
#[cfg(test)]
mod failure_injection_tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceState {
    Booting,
    Ready,
    Degraded,
    Closing,
    Failed,
    ServiceCritical,
}

#[cfg(all(test, feature = "test-px4-session"))]
mod dvb_test_adapter {
    pub(crate) use maleicacid_tuner_hal2_device::dvb::DvbTestAdapter;
}
#[cfg(all(test, not(feature = "test-px4-session")))]
#[path = "../../device/src/dvb/test_adapter.rs"]
mod dvb_test_adapter;

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{
        FrontendBackendKind, FrontendDevicePath, FrontendSystem, HalError,
    };
    use maleicacid_tuner_hal2_demux::{
        FilterConfig, FilterConfigKind, FilterOpenType, OpenFilterRequest, PacketPid, PesSettings,
        PipelineAssemblySuppressionReason, PipelineDeliveryAction, PipelineDiagnostic,
        QueueRuntimeError, QueueRuntimeErrorKind,
    };
    use maleicacid_tuner_hal2_descrambler::{
        multi2_encrypt_payload, CasKeyReference, CasKeyResolveError, DescramblerKeySlot,
        DescramblerKeyToken, DescramblerPid, DescramblerPidClaim, Multi2KeyMaterial,
    };
    use maleicacid_tuner_hal2_domain_request::{
        AidlMethodCall, AidlObjectGeneration, AidlObjectId, AidlObjectKind, DvrConfigureKind,
        DvrConfigureRequest, DvrDataFormat, DvrOpenKind, FilterDelayHintKind,
        FilterDelayHintRequest, OpenDvrRequest, RuntimeExecutableRequest, RuntimeTransactionName,
        AIDL_TRANSACTION_TABLE,
    };
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    pub(crate) fn start_frontend_worker_fixture<F, R>(
        runtime: &mut TunerServiceRuntime,
        frontend_id: i32,
        kind: maleicacid_tuner_hal2_device::FrontendWorkerKind,
        generation: u64,
        job: F,
    ) -> Result<(), maleicacid_tuner_hal2_device::FrontendWorkerStartError>
    where
        F: FnOnce(maleicacid_tuner_hal2_device::FrontendWorkerContext) -> R + Send + 'static,
        R: Into<maleicacid_tuner_hal2_device::FrontendWorkerCompletion>,
    {
        start_frontend_worker_terminal_fixture(runtime, frontend_id, kind, generation, job, |_| {})
    }

    pub(crate) fn start_frontend_worker_terminal_fixture<F, R, G>(
        runtime: &mut TunerServiceRuntime,
        frontend_id: i32,
        kind: maleicacid_tuner_hal2_device::FrontendWorkerKind,
        generation: u64,
        job: F,
        finish: G,
    ) -> Result<(), maleicacid_tuner_hal2_device::FrontendWorkerStartError>
    where
        F: FnOnce(maleicacid_tuner_hal2_device::FrontendWorkerContext) -> R + Send + 'static,
        R: Into<maleicacid_tuner_hal2_device::FrontendWorkerCompletion>,
        G: FnOnce(&mut maleicacid_tuner_hal2_device::FrontendWorkerTerminal<'_>) + Send + 'static,
    {
        let entry = runtime
            .registry()
            .frontend(FrontendRuntimeId(frontend_id))
            .unwrap();
        let plan = maleicacid_tuner_hal2_device::FrontendBackendTunePlan::new(
            FrontendRuntimeId(frontend_id),
            generation,
            entry.backend,
            FrontendDevicePath::new(entry.device_path.clone()),
            isdbt_request(473_142_857),
        );
        let ticket = runtime
            .frontend_txn()
            .prepare_backend_submit(kind, plan)
            .unwrap();
        runtime.frontend_txn().start_worker_with_prepared_submit(
            ticket,
            move |ctx, ticket| {
                // 機器要求は送らず準備済み権限を回収し、汎用ワーカーの寿命だけを検査する。
                assert_eq!(
                    ticket.complete(),
                    maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::NotRunning
                );
                job(ctx)
            },
            finish,
        )
    }

    pub(crate) fn open_lnb(runtime: &mut TunerServiceRuntime, id: i32) -> RuntimeObjectEntry {
        runtime
            .root_open_txn()
            .open_lnb_root_object_for_id(id)
            .unwrap()
    }

    // close／隔離試験が必要とする公開済みの子object。通常の公開入口と確定を通す。
    pub(crate) fn open_committed_test_dvr(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        parent: &RuntimeObjectEntry,
        kind: DvrOpenKind,
    ) -> RuntimeObjectEntry {
        let request = OpenDvrRequest {
            kind,
            buffer_size: 188,
        };
        let entry = ObjectMethodUseCase::execute_after_live(
            runtime,
            parent.object_id(),
            parent.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> { Ok((AidlMethodCall::DemuxOpenDvr(request), request)) },
            |runtime, dispatch, request| {
                runtime
                    .child_open_txn()
                    .open_dvr_child_runtime_for_demux_object(
                        parent.object_id(),
                        parent.generation(),
                        request,
                        dispatch,
                    )
            },
        )
        .unwrap()
        .runtime_entry;
        runtime
            .lock()
            .unwrap()
            .commit_prepared_child_object(entry.object_id(), entry.generation())
            .unwrap()
    }

    pub(crate) fn open_committed_test_filter(
        runtime: &Arc<Mutex<TunerServiceRuntime>>,
        parent: &RuntimeObjectEntry,
        open_type: FilterOpenType,
        callback_present: bool,
    ) -> RuntimeObjectEntry {
        let request = OpenFilterRequest {
            open_type,
            buffer_size: 4096,
            callback_present,
        };
        let entry = ObjectMethodUseCase::execute_after_live(
            runtime,
            parent.object_id(),
            parent.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> {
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
                        parent.object_id(),
                        parent.generation(),
                        &request,
                        dispatch,
                    )
            },
        )
        .unwrap()
        .runtime_entry;
        runtime
            .lock()
            .unwrap()
            .commit_prepared_child_object(entry.object_id(), entry.generation())
            .unwrap()
    }

    pub(crate) fn commit_tune_for_test(
        service: &mut TunerServiceRuntime,
        frontend_id: i32,
        request: maleicacid_tuner_hal2_common::FrontendTuneRequest,
    ) -> u64 {
        let generation = service
            .frontend_txn()
            .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
            .unwrap();
        commit_frontend_worker_fixture(
            service,
            frontend_id,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            request,
        )
        .unwrap();
        generation
    }

    pub(crate) fn commit_single_candidate_auto_scan_for_test(
        service: &mut TunerServiceRuntime,
        frontend_id: i32,
        request: &maleicacid_tuner_hal2_common::FrontendTuneRequest,
    ) -> u64 {
        let generation = service
            .frontend_txn()
            .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(frontend_id))
            .unwrap();
        commit_frontend_worker_fixture(
            service,
            frontend_id,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
            request.clone(),
        )
        .unwrap();
        generation
    }

    // 実I/Oを行わず公開電圧の確定需要を用意する試験専用手順。
    pub(crate) fn apply_public_voltage_for_test(
        service: &mut TunerServiceRuntime,
        lnb_id: i32,
        voltage: maleicacid_tuner_hal2_domain_request::LnbVoltageRequest,
    ) {
        let prepared = service
            .lnb_control_txn()
            .prepare_voltage(lnb_id, voltage)
            .unwrap();
        service
            .lnb_control_txn()
            .finish(
                prepared
                    .complete_for_test(maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Applied),
            )
            .unwrap();
    }

    fn test_descrambler_pid(pid: u16) -> DescramblerPid {
        DescramblerPidClaim::from_demux_input(pid)
            .expect("test PID must be valid")
            .pid()
    }

    fn test_packet_pid(pid: u16) -> PacketPid {
        PacketPid::from_descrambler_pid_for_service_runtime_boundary(test_descrambler_pid(pid))
    }

    #[test]
    fn queue_descriptor_query_diagnostic_store_records_typed_runtime_error() {
        let mut runtime = TunerServiceRuntime::default();
        let error = QueueRuntimeError {
            kind: QueueRuntimeErrorKind::ExportTransient,
            detail: "test queue descriptor export failure",
        };
        runtime.record_queue_descriptor_query_diagnostic(
            QueueDescriptorQueryDiagnosticRecord::new(
                AidlObjectKind::Filter,
                AidlObjectId(101),
                AidlObjectGeneration(7),
                25,
                error,
            ),
        );

        assert_eq!(
            runtime.queue_descriptor_query_diagnostics(),
            &[QueueDescriptorQueryDiagnosticRecord::new(
                AidlObjectKind::Filter,
                AidlObjectId(101),
                AidlObjectGeneration(7),
                25,
                error,
            )]
        );
    }

    fn descrambler_set_key_diagnostic_matches(
        record: &DescramblerDiagnosticRecord,
        expected_id: i32,
        expected_kind: DescramblerDiagnosticKind,
    ) -> bool {
        matches!(
            record,
            DescramblerDiagnosticRecord::SetKeyTokenFailure {
                descrambler_id,
                kind,
                ..
            } if *descrambler_id == expected_id && *kind == expected_kind
        )
    }

    fn descrambler_pid_claim_with_demux_matches(
        record: &DescramblerDiagnosticRecord,
        expected_phase: DescramblerDiagnosticPhase,
        expected_descrambler_id: i32,
        expected_demux_id: i32,
        expected_pid: u16,
        expected_filter_id: i32,
    ) -> bool {
        matches!(
            record,
            DescramblerDiagnosticRecord::PidClaimRejected {
                phase,
                descrambler_id,
                demux_id,
                pid,
                filter_id,
                ..
            } if *phase == expected_phase
                && *descrambler_id == expected_descrambler_id
                && *demux_id == expected_demux_id
                && *pid == test_descrambler_pid(expected_pid)
                && *filter_id == expected_filter_id
        )
    }

    fn descrambler_packet_policy_matches(
        record: &DescramblerDiagnosticRecord,
        expected_demux_id: i32,
        expected_pid: u16,
        expected_kind: DescramblerDiagnosticKind,
    ) -> bool {
        matches!(
            record,
            DescramblerDiagnosticRecord::PacketPolicy {
                demux_id,
                pid,
                kind,
            } if *demux_id == expected_demux_id
                && *pid == test_packet_pid(expected_pid)
                && *kind == expected_kind
        )
    }

    fn descrambler_source_filter_validation_matches(
        record: &DescramblerDiagnosticRecord,
        expected_demux_id: i32,
        expected_pid: u16,
        expected_filter_id: i32,
        expected_kind: DescramblerDiagnosticKind,
    ) -> bool {
        matches!(
            record,
            DescramblerDiagnosticRecord::PacketSourceFilterValidation {
                demux_id,
                pid,
                filter_id,
                kind,
                ..
            } if *demux_id == expected_demux_id
                && *pid == test_packet_pid(expected_pid)
                && *filter_id == expected_filter_id
                && *kind == expected_kind
        )
    }

    pub(super) struct NoopFilterEventDispatcher;

    impl FilterEventDispatcher for NoopFilterEventDispatcher {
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

    #[derive(Debug)]
    struct SharedTestKeyReference(Mutex<Option<DescramblerKeySlot>>);

    impl CasKeyReference for SharedTestKeyReference {
        fn snapshot(&self) -> Result<DescramblerKeySlot, CasKeyResolveError> {
            self.0
                .lock()
                .unwrap()
                .clone()
                .ok_or(CasKeyResolveError::UnknownToken)
        }
    }

    fn path(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    pub(super) fn available(
        id: i32,
        backend: FrontendBackendKind,
        system: FrontendSystem,
        path_name: &str,
        lnb_profile: Option<LnbRegistryProfile>,
    ) -> FrontendProbeOutcome {
        let exclusive_group_id = match backend {
            FrontendBackendKind::Px4CharDevice => {
                let relative = id.saturating_sub(1_000_000);
                let family = relative.div_euclid(10_000) & 0x03ff;
                let unit = relative.rem_euclid(10_000).div_euclid(10) & 0x3fff;
                0x1000_0000 | (family << 14) | unit
            }
            FrontendBackendKind::LinuxDvb => 0x2000_0000,
        };
        let capability = match system {
            FrontendSystem::IsdbT => crate::registry::FrontendCapabilitySnapshot {
                scalar: crate::registry::FrontendScalarCapability {
                    min_frequency_hz: 110_642_857,
                    max_frequency_hz: 767_642_857,
                    min_symbol_rate: 0,
                    max_symbol_rate: 0,
                    acquire_range_hz: 0,
                },
                exclusive_group_id,
                isdbt_segment: Some(crate::registry::IsdbtSegmentCapability {
                    is_segment_auto: true,
                    is_full_segment: true,
                }),
            },
            FrontendSystem::IsdbS => crate::registry::FrontendCapabilitySnapshot {
                scalar: crate::registry::FrontendScalarCapability {
                    min_frequency_hz: 1_049_480_000,
                    max_frequency_hz: 2_053_000_000,
                    min_symbol_rate: 28_860_000,
                    max_symbol_rate: 28_860_000,
                    acquire_range_hz: 0,
                },
                exclusive_group_id,
                isdbt_segment: None,
            },
            FrontendSystem::IsdbS3 | FrontendSystem::DvbS => unreachable!(),
        };
        FrontendProbeOutcome::Available {
            id: FrontendRuntimeId(id),
            backend,
            system,
            path: path(path_name),
            lnb_physical_key: matches!(
                lnb_profile,
                Some(LnbRegistryProfile::Px4Device15VOnly | LnbRegistryProfile::EarthPt1FixedLnb)
            )
            .then(|| {
                maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(backend, path_name.into())
                    .unwrap()
            }),
            lnb_profile,
            satellite_power_topology: match (system, lnb_profile) {
                (
                    FrontendSystem::IsdbS,
                    Some(
                        LnbRegistryProfile::Px4Device15VOnly | LnbRegistryProfile::EarthPt1FixedLnb,
                    ),
                ) => crate::registry::SatellitePowerTopology::InternalFixed15V,
                (FrontendSystem::IsdbS, Some(LnbRegistryProfile::NoPower)) => {
                    crate::registry::SatellitePowerTopology::ExternalOrShared
                }
                _ => crate::registry::SatellitePowerTopology::UnknownOrDisabled,
            },
            capability,
        }
    }

    pub(crate) fn isdbt_request(
        frequency: u64,
    ) -> maleicacid_tuner_hal2_common::FrontendTuneRequest {
        maleicacid_tuner_hal2_common::FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        }
    }

    pub(crate) fn commit_frontend_worker_fixture(
        service: &mut TunerServiceRuntime,
        frontend_id: i32,
        generation: u64,
        kind: maleicacid_tuner_hal2_device::FrontendWorkerKind,
        request: maleicacid_tuner_hal2_common::FrontendTuneRequest,
    ) -> Result<(), HalError> {
        let mut txn = service.frontend_txn();
        txn.fence_frontend_worker_replacement_generation(
            FrontendRuntimeId(frontend_id),
            generation,
        )?;
        match kind {
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune => txn
                .commit_frontend_tune_after_fence(
                    FrontendRuntimeId(frontend_id),
                    generation,
                    request,
                ),
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan => txn
                .commit_frontend_scan_after_fence(
                    FrontendRuntimeId(frontend_id),
                    generation,
                    (
                        maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                        request.clone(),
                    ),
                    vec![request],
                ),
        }
    }

    #[test]
    fn missing_frontend_is_not_advertised() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([FrontendProbeOutcome::DeviceMissing {
            backend: FrontendBackendKind::Px4CharDevice,
            path: path("/dev/px4video0"),
        }]);

        assert_eq!(outcome, ServiceBootOutcome::Degraded);
        assert_eq!(runtime.state(), ServiceState::Degraded);
        assert_eq!(runtime.registry().frontend_count(), 0);
        assert_eq!(
            runtime.diagnostics()[0].kind(),
            StartupDiagnosticKind::DeviceMissing
        );
    }

    #[test]
    fn available_frontend_is_advertised() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);

        assert_eq!(outcome, ServiceBootOutcome::Ready);
        assert_eq!(runtime.state(), ServiceState::Ready);
        assert_eq!(
            runtime.registry().frontend_ids(),
            vec![FrontendRuntimeId(1_000_000)]
        );
        assert!(runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .is_some());
        assert!(matches!(
            runtime
                .execute_root_query(RootQueryRequest::FrontendInfo {
                    frontend_id: 1_000_000,
                })
                .unwrap(),
            RootQueryResponse::FrontendInfo(snapshot)
                if snapshot.capability.scalar.min_frequency_hz == 110_642_857
                    && snapshot.capability.scalar.max_frequency_hz == 767_642_857
                    && snapshot.capability.scalar.acquire_range_hz == 0
                    && snapshot.capability.isdbt_segment.is_some_and(|segment| {
                        segment.is_segment_auto && segment.is_full_segment
                    })
        ));
        assert!(runtime.diagnostics().is_empty());
    }

    #[test]
    fn explicit_isdbt_partial_reception_requires_px4_tmcc_readback() {
        let mut request = isdbt_request(473_142_857);
        request.partial_reception =
            maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Required(true);

        let mut px4 = TunerServiceRuntime::new();
        px4.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        assert!(px4
            .validate_frontend_request_for_id(FrontendRuntimeId(1_000_000), &request)
            .is_ok());

        let mut earth_pt1 = TunerServiceRuntime::new();
        earth_pt1.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::LinuxDvb,
            FrontendSystem::IsdbT,
            "/dev/dvb/adapter0/frontend0",
            None,
        )]);
        assert!(matches!(
            earth_pt1.validate_frontend_request_for_id(FrontendRuntimeId(1_000_000), &request),
            Err(HalError::UnsupportedDetail {
                feature: "isdbt.partialReceptionFlag",
                ..
            })
        ));
    }

    #[test]
    fn rejected_earth_pt1_symbol_rate_preserves_active_frontend_state() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            2_000_001,
            FrontendBackendKind::LinuxDvb,
            FrontendSystem::IsdbS,
            "/dev/dvb/adapter0/frontend0",
            Some(LnbRegistryProfile::EarthPt1FixedLnb),
        )]);
        let accepted = maleicacid_tuner_hal2_common::FrontendTuneRequest {
            system: FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id: Some(0x4010),
            stream_id_kind: Some(
                maleicacid_tuner_hal2_common::FrontendStreamIdKind::AbsoluteStreamId,
            ),
            bandwidth_hz: None,
            symbol_rate: Some(28_860_000),
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(2_000_001),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            )
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            2_000_001,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            accepted.clone(),
        )
        .unwrap();
        let before = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(2_000_001))
            .unwrap()
            .snapshot();

        let mut rejected = accepted;
        rejected.symbol_rate = Some(28_859_999);
        let error = runtime
            .validate_frontend_request_for_id(FrontendRuntimeId(2_000_001), &rejected)
            .unwrap_err();
        assert_eq!(
            error.invalid_argument_kind(),
            Some(maleicacid_tuner_hal2_common::HalInvalidArgumentKind::UnsupportedSymbolRate)
        );
        assert_eq!(
            runtime
                .registry()
                .frontend_runtime(FrontendRuntimeId(2_000_001))
                .unwrap()
                .snapshot(),
            before,
            "symbol-rate rejection must not replace the old request, generation, or backend descriptor",
        );
    }

    #[test]
    fn frontend_limit_query_and_open_share_current_lease_limit() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([
            available(
                1_000_000,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            ),
            available(
                1_000_010,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video1",
                None,
            ),
        ]);
        runtime
            .execute_root_command(RootCommandRequest::SetMaxNumberOfFrontends {
                frontend_system: FrontendSystem::IsdbT,
                max_number: 1,
            })
            .unwrap();
        assert_eq!(
            runtime
                .execute_root_query(RootQueryRequest::MaxNumberOfFrontends {
                    frontend_system: FrontendSystem::IsdbT,
                })
                .unwrap(),
            RootQueryResponse::MaxNumberOfFrontends(1)
        );
        runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(1_000_000))
            .map(|(entry, _)| entry)
            .unwrap();
        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1_000_010))
                .map(|(entry, _)| entry),
            Err(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn frontend_variants_in_same_physical_group_are_not_leased_concurrently() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([
            available(
                1_000_000,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            ),
            available(
                1_000_001,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbS,
                "/dev/px4video0",
                Some(LnbRegistryProfile::Px4Device15VOnly),
            ),
        ]);
        runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::FrontendById(1_000_000))
            .map(|(entry, _)| entry)
            .unwrap();

        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::FrontendById(1_000_001))
                .map(|(entry, _)| entry),
            Err(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn demux_inventory_queries_and_open_use_same_fixed_ids() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        assert_eq!(
            runtime
                .execute_root_query(RootQueryRequest::DemuxIds)
                .unwrap(),
            RootQueryResponse::DemuxIds(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        let opened = runtime
            .root_open_txn()
            .open_root_object(crate::RootOpenRequest::Demux)
            .map(|(entry, _)| entry)
            .unwrap();
        assert_eq!(opened.public_runtime_id().0, 1);
        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::DemuxById(1))
                .map(|(entry, _)| entry),
            Err(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn frontend_worker_prepare_checks_runtime_without_committing_generation() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);

        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            )
            .expect("prepare must observe advertised runtime");
        assert_eq!(generation, 1);
        assert_eq!(
            runtime
                .registry()
                .frontend_runtime(FrontendRuntimeId(1_000_000))
                .unwrap()
                .generation(),
            0,
            "prepare must not fake-commit a tune state",
        );
    }

    #[test]
    fn frontend_worker_prepare_reaps_completed_failure_before_replacement() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);

        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            )
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            1_000_000,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            isdbt_request(473_142_857),
        )
        .unwrap();
        start_frontend_worker_fixture(
            &mut runtime,
            1_000_000,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            generation,
            |_ctx| {
                Err(HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "test frontend worker failure",
                ))
            },
        )
        .unwrap();

        let mut next_generation = None;
        for _ in 0..100 {
            match runtime.frontend_txn().prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            ) {
                Ok(value) => {
                    next_generation = Some(value);
                    break;
                }
                Err(HalError::InvalidState { .. }) => std::thread::sleep(Duration::from_millis(1)),
                Err(other) => panic!("unexpected prepare error after worker completion: {other:?}"),
            }
        }

        assert_eq!(next_generation, Some(generation + 1));
        let frontend = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap();
        assert_eq!(
            frontend.snapshot().state,
            maleicacid_tuner_hal2_device::FrontendRuntimeState::Failed
        );
        assert!(matches!(
            frontend.last_error(),
            Some(HalError::Internal { .. })
        ));
    }

    #[test]
    fn frontend_worker_prepare_reaps_accepted_or_stale_operation_failure() {
        use crate::frontend_ops::{FrontendTuneScanTxn, FrontendWorkerTerminalEventAcceptance};
        use maleicacid_tuner_hal2_device::{
            FrontendRuntimeState, FrontendWorkerCancelReason, FrontendWorkerCompletion,
            FrontendWorkerKind, FrontendWorkerStopOutcome,
        };

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for (stale, fence_after_accept, cleanup_fail) in [
                (false, false, false),
                (false, false, true),
                (true, false, false),
                (true, false, true),
                (false, true, false),
                (false, true, true),
            ] {
                let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                let worker_runtime = Arc::clone(&runtime);
                let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
                let generation = {
                    let mut guard = runtime.lock().unwrap();
                    guard.boot_from_probe_results([available(
                        1_000_000,
                        FrontendBackendKind::Px4CharDevice,
                        FrontendSystem::IsdbT,
                        "/dev/px4video0",
                        None,
                    )]);
                    let generation = guard
                        .frontend_txn()
                        .prepare_frontend_worker_generation(FrontendRuntimeId(1_000_000), kind)
                        .unwrap();
                    commit_frontend_worker_fixture(
                        &mut guard,
                        1_000_000,
                        generation,
                        kind,
                        isdbt_request(473_142_857),
                    )
                    .unwrap();
                    start_frontend_worker_terminal_fixture(
                        &mut guard,
                        1_000_000,
                        kind,
                        generation,
                        move |_| {
                            FrontendWorkerCompletion::new(
                                Err(HalError::Unsupported("worker operation failure")),
                                if cleanup_fail {
                                    Err(HalError::Unsupported("worker cleanup failure"))
                                } else {
                                    Ok(())
                                },
                            )
                        },
                        move |terminal| {
                            let acceptance =
                                FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                    &worker_runtime,
                                    terminal,
                                )
                                .unwrap();
                            accepted_tx.send(acceptance).unwrap();
                        },
                    )
                    .unwrap();
                    if stale {
                        guard
                            .frontend_txn()
                            .fence_frontend_worker_replacement_generation(
                                FrontendRuntimeId(1_000_000),
                                generation + 1,
                            )
                            .unwrap();
                    }
                    generation
                };
                assert_eq!(
                    accepted_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
                    if stale {
                        FrontendWorkerTerminalEventAcceptance::DiscardedStale
                    } else {
                        FrontendWorkerTerminalEventAcceptance::Accepted
                    }
                );
                let snapshot = {
                    let mut guard = runtime.lock().unwrap();
                    if !stale {
                        assert_eq!(
                            guard
                                .query()
                                .frontend_runtime_snapshot(1_000_000)
                                .unwrap()
                                .state,
                            FrontendRuntimeState::Failed
                        );
                    }
                    if fence_after_accept {
                        guard
                            .frontend_txn()
                            .fence_frontend_worker_replacement_generation(
                                FrontendRuntimeId(1_000_000),
                                generation + 1,
                            )
                            .unwrap();
                    }
                    guard.query().frontend_runtime_snapshot(1_000_000).unwrap()
                };
                let mut next = None;
                for _ in 0..100 {
                    match runtime
                        .lock()
                        .unwrap()
                        .frontend_txn()
                        .prepare_frontend_worker_generation(FrontendRuntimeId(1_000_000), kind)
                    {
                        Ok(value) => {
                            next = Some(value);
                            break;
                        }
                        Err(HalError::InvalidState { .. }) => {
                            std::thread::sleep(Duration::from_millis(1))
                        }
                        Err(error) => panic!("unexpected prepare result: {error:?}"),
                    }
                }
                assert_eq!(next, Some(snapshot.generation + 1));
                let ticket = {
                    let mut guard = runtime.lock().unwrap();
                    let after = guard.query().frontend_runtime_snapshot(1_000_000).unwrap();
                    assert_eq!(after.generation, snapshot.generation);
                    assert_eq!(after.state, snapshot.state);
                    assert_eq!(
                        guard.frontend_worker_cleanup_diagnostics().unwrap().records().iter()
                            .filter(|record| {
                                record.kind() == crate::frontend_worker_txn::FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
                                    && record.public_error() == Some(&HalError::Unsupported("worker operation failure"))
                            }).count(), 1
                    );
                    guard.frontend_txn().request_worker_stop_for_join(
                        FrontendRuntimeId(1_000_000),
                        kind,
                        FrontendWorkerCancelReason::FrontendClosing,
                    )
                };
                let outcome = ticket.complete();
                if cleanup_fail {
                    // 最初の回収票で失敗が確定したため、再発行時は同じ隔離義務を返す。
                    assert!(
                        matches!(outcome, FrontendWorkerStopOutcome::StopRequestFailed {
                        generation: owner_generation,
                        error: HalError::WorkerCleanupFailed {
                            kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined,
                        }, ..
                    } if owner_generation == generation)
                    );
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.frontend_worker_cleanup_diagnostics().unwrap().records().iter()
                            .filter(|record| {
                                record.kind() == crate::frontend_worker_txn::FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
                                    && record.public_error() == Some(&HalError::Unsupported("worker operation failure"))
                            }).count(), 1
                    );
                } else {
                    assert_eq!(outcome, FrontendWorkerStopOutcome::NotRunning);
                }
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    #[test]
    fn frontend_worker_post_acceptance_cancel_poison_keeps_cleanup_and_records_once() {
        use crate::frontend_ops::{FrontendTuneScanTxn, FrontendWorkerTerminalEventAcceptance};
        use crate::frontend_worker_txn::FrontendWorkerCleanupDiagnosticKind;
        use maleicacid_tuner_hal2_common::RuntimeLockKind;
        use maleicacid_tuner_hal2_control_core::{WorkerExit, WorkerFailureDomain};
        use maleicacid_tuner_hal2_device::{
            FrontendWorkerCancelReason, FrontendWorkerKind, FrontendWorkerStopOutcome,
        };
        const ID: i32 = 1_000_000;

        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for accepted in [false, true] {
                for poison in [false, true] {
                    let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
                    let worker_runtime = Arc::clone(&runtime);
                    let (finish_tx, finish_rx) = std::sync::mpsc::channel();
                    let generation = {
                        let mut guard = runtime.lock().unwrap();
                        guard.boot_from_probe_results([available(
                            ID,
                            FrontendBackendKind::Px4CharDevice,
                            FrontendSystem::IsdbT,
                            "/dev/px4video0",
                            None,
                        )]);
                        let generation = guard
                            .frontend_txn()
                            .prepare_frontend_worker_generation(FrontendRuntimeId(ID), kind)
                            .unwrap();
                        commit_frontend_worker_fixture(
                            &mut guard,
                            ID,
                            generation,
                            kind,
                            isdbt_request(473_142_857),
                        )
                        .unwrap();
                        start_frontend_worker_terminal_fixture(
                            &mut guard,
                            ID,
                            kind,
                            generation,
                            |_| Ok(()),
                            move |terminal| {
                                if accepted {
                                    assert_eq!(
                                        FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                            &worker_runtime,
                                            terminal
                                        )
                                        .unwrap(),
                                        FrontendWorkerTerminalEventAcceptance::Accepted,
                                    );
                                }
                                if poison {
                                    terminal.poison_cancel_reason_for_test();
                                }
                                finish_tx.send(()).unwrap();
                            },
                        )
                        .unwrap();
                        generation
                    };
                    finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    let ticket = loop {
                        let mut guard = runtime.lock().unwrap();
                        if !guard
                            .frontend_txn()
                            .is_frontend_worker_running_for_generation(
                                FrontendRuntimeId(ID),
                                kind,
                                generation,
                            )
                        {
                            break guard.frontend_txn().request_worker_stop_for_join(
                                FrontendRuntimeId(ID),
                                kind,
                                FrontendWorkerCancelReason::FrontendClosing,
                            );
                        }
                        drop(guard);
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::yield_now();
                    };
                    let outcome = ticket.complete();
                    match &outcome {
                        FrontendWorkerStopOutcome::Completed {
                            result,
                            cleanup_result,
                            exit,
                            ..
                        } => {
                            if poison {
                                assert!(
                                    matches!(result, Err(HalError::LockPoisoned(p)) if p.lock == RuntimeLockKind::FrontendCancelReason)
                                );
                                assert_eq!(
                                    *exit,
                                    WorkerExit::RuntimeFailure(
                                        WorkerFailureDomain::Signal.runtime_failure_kind()
                                    )
                                );
                                if !accepted {
                                    assert!(
                                        matches!(cleanup_result, Err(HalError::LockPoisoned(p)) if p.lock == RuntimeLockKind::FrontendCancelReason)
                                    );
                                }
                            } else {
                                assert_eq!(*result, Ok(()));
                                assert_eq!(*exit, WorkerExit::Normal);
                            }
                            assert_eq!(cleanup_result.is_ok(), accepted || !poison);
                        }
                        other => panic!("実ワーカー回収結果がありません: {other:?}"),
                    }
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.has_frontend_cleanup_obligations(FrontendRuntimeId(ID), None),
                        poison && !accepted
                    );
                    let diagnostics = guard.frontend_worker_cleanup_diagnostics().unwrap();
                    let terminal_diagnostics = diagnostics
                        .records()
                        .iter()
                        .filter(|record| {
                            record.kind() == FrontendWorkerCleanupDiagnosticKind::WorkerTerminal
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(terminal_diagnostics.len(), usize::from(poison));
                    if poison {
                        assert!(
                            matches!(terminal_diagnostics[0].public_error(), Some(HalError::LockPoisoned(p)) if p.lock == RuntimeLockKind::FrontendCancelReason)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tune_replacement_reserves_new_generation_before_stopping_old_worker() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let request = isdbt_request(473_142_857);
        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            )
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            1_000_000,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            request.clone(),
        )
        .unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        start_frontend_worker_fixture(&mut runtime,
                1_000_000,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                generation,
                move |ctx| {
                    started_tx.send(()).expect("previous worker entered its body");
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    assert_eq!(
                        ctx.cancel_reason()?,
                        Some(
                            maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::SupersededByNewRequest
                        )
                    );
                    Ok(())
                },
            )
            .unwrap();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("previous worker must start before replacement request");

        let reserved_generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_replacement_generation(FrontendRuntimeId(1_000_000))
            .unwrap();
        assert_eq!(reserved_generation, generation + 1);
        assert_eq!(
            runtime
                .registry()
                .frontend_runtime(FrontendRuntimeId(1_000_000))
                .unwrap()
                .generation(),
            generation,
            "replacement generation reservation must not commit before old worker stop",
        );

        let outcome = crate::frontend_worker_txn::request_tune_worker_replacement_stop(
            &mut runtime,
            FrontendRuntimeId(1_000_000),
        )
        .complete();

        assert!(matches!(
            outcome,
            maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::Completed {
                result: Ok(()),
                ..
            }
        ));
        assert_eq!(
            runtime
                .registry()
                .frontend_runtime(FrontendRuntimeId(1_000_000))
                .unwrap()
                .snapshot()
                .active_tune_request,
            Some(request)
        );
    }

    #[test]
    fn frontend_live_reader_descriptor_install_commits_generation_and_stop_clears_reader() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);

        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            )
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            1_000_000,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
            isdbt_request(473_142_857),
        )
        .unwrap();
        let frontend = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap();
        assert_eq!(frontend.generation(), generation);
        assert_eq!(
            frontend.snapshot().state,
            maleicacid_tuner_hal2_device::FrontendRuntimeState::Tuning { generation }
        );
        assert!(frontend.live_reader_descriptor().is_some());

        runtime
            .frontend_txn()
            .clear_frontend_live_reader_descriptor_and_idle(FrontendRuntimeId(1_000_000))
            .unwrap();
        let frontend = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap();
        assert_eq!(
            frontend.snapshot().state,
            maleicacid_tuner_hal2_device::FrontendRuntimeState::Idle
        );
        assert!(frontend.live_reader_descriptor().is_none());
    }

    #[test]
    fn scan_cancel_records_terminal_event_and_idles() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);

        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
            )
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            1_000_000,
            generation,
            maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
            isdbt_request(473_142_857),
        )
        .unwrap();
        runtime
            .frontend_txn()
            .cancel_frontend_scan_session(
                FrontendRuntimeId(1_000_000),
                generation,
                maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::StopRequested,
            )
            .unwrap();
        let events = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap()
            .terminal_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].generation, generation);
        assert_eq!(
            events[0].kind,
            maleicacid_tuner_hal2_device::FrontendTerminalEventKind::ScanCancelled,
        );

        let frontend = runtime
            .registry()
            .frontend_runtime(FrontendRuntimeId(1_000_000))
            .unwrap();
        assert_eq!(
            frontend.snapshot().state,
            maleicacid_tuner_hal2_device::FrontendRuntimeState::Idle
        );
        assert!(frontend.live_reader_descriptor().is_none());
        assert_eq!(
            frontend.active_scan_session().unwrap().phase(),
            maleicacid_tuner_hal2_device::FrontendScanPhase::Cancelled,
        );
    }

    #[test]
    fn close_frontend_workers_requests_tune_and_scan_worker_stop() {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let (reason_tx, reason_rx) = std::sync::mpsc::channel();
        {
            let mut guard = runtime.lock().unwrap();
            guard.boot_from_probe_results([available(
                1_000_000,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            )]);
            guard
                .install_filter_event_dispatcher(Arc::new(NoopFilterEventDispatcher))
                .unwrap();

            let tune_generation = guard
                .frontend_txn()
                .prepare_frontend_worker_generation(
                    FrontendRuntimeId(1_000_000),
                    maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                )
                .unwrap();
            commit_frontend_worker_fixture(
                &mut guard,
                1_000_000,
                tune_generation,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                isdbt_request(473_142_857),
            )
            .unwrap();
            let tune_tx = reason_tx.clone();
            start_frontend_worker_fixture(
                &mut guard,
                1_000_000,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                tune_generation,
                move |ctx| {
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    tune_tx
                        .send((ctx.kind(), ctx.cancel_reason().unwrap()))
                        .unwrap();
                    Ok(())
                },
            )
            .unwrap();

            let scan_generation = guard
                .frontend_txn()
                .prepare_frontend_worker_generation(
                    FrontendRuntimeId(1_000_000),
                    maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
                )
                .unwrap();
            guard
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(
                    FrontendRuntimeId(1_000_000),
                    scan_generation,
                )
                .unwrap();
            guard
                .frontend_txn()
                .commit_frontend_scan_after_fence(
                    FrontendRuntimeId(1_000_000),
                    scan_generation,
                    (
                        maleicacid_tuner_hal2_common::FrontendScanMode::Auto,
                        isdbt_request(473_142_857),
                    ),
                    vec![isdbt_request(473_142_857)],
                )
                .unwrap();
            start_frontend_worker_fixture(
                &mut guard,
                1_000_000,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
                scan_generation,
                move |ctx| {
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    reason_tx
                        .send((ctx.kind(), ctx.cancel_reason().unwrap()))
                        .unwrap();
                    Ok(())
                },
            )
            .unwrap();
        }

        crate::frontend_worker_txn::close_frontend_workers_and_live_data(
            Arc::clone(&runtime),
            FrontendRuntimeId(1_000_000),
            maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
        )
        .unwrap();

        let snapshot = runtime
            .lock()
            .unwrap()
            .query()
            .frontend_runtime_snapshot(1_000_000)
            .unwrap();
        assert_eq!(
            snapshot.scan_session.unwrap().phase(),
            maleicacid_tuner_hal2_device::FrontendScanPhase::Cancelled
        );

        let first = reason_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let second = reason_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut reasons = vec![first, second];
        reasons.sort_by_key(|(kind, _)| *kind);
        assert_eq!(
            reasons,
            vec![
                (
                    maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                    Some(maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,),
                ),
                (
                    maleicacid_tuner_hal2_device::FrontendWorkerKind::Scan,
                    Some(maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,),
                ),
            ]
        );
    }

    #[test]
    fn frontend_close_keeps_demux_relation_until_worker_terminal_completion() {
        frontend_close_after_worker_terminal(false, false);
    }

    #[test]
    fn frontend_close_releases_after_operation_failure_with_confirmed_cleanup() {
        frontend_close_after_worker_terminal(true, false);
    }

    #[test]
    fn frontend_close_keeps_operation_diagnostic_when_cleanup_fails() {
        frontend_close_after_worker_terminal(true, true);
    }

    fn frontend_close_after_worker_terminal(fail: bool, cleanup_fail: bool) {
        let mut capability = CapabilitySnapshot::product_default();
        capability.worker_reaper_deadline_ms = 20;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(capability),
        ));
        let (cancel_seen_tx, cancel_seen_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let demux_id = {
            let mut guard = runtime.lock().unwrap();
            guard.boot_from_probe_results([available(
                1_000_000,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            )]);
            guard
                .install_filter_event_dispatcher(Arc::new(NoopFilterEventDispatcher))
                .unwrap();
            let demux = guard.transact_allocate_demux_runtime().unwrap();
            guard
                .set_demux_frontend_data_source(demux.id.0, 1_000_000)
                .unwrap();
            let generation = guard
                .frontend_txn()
                .prepare_frontend_worker_generation(
                    FrontendRuntimeId(1_000_000),
                    maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                )
                .unwrap();
            commit_frontend_worker_fixture(
                &mut guard,
                1_000_000,
                generation,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                isdbt_request(473_142_857),
            )
            .unwrap();
            start_frontend_worker_fixture(
                &mut guard,
                1_000_000,
                maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune,
                generation,
                move |ctx| {
                    while !ctx.cancel_requested() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    cancel_seen_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    maleicacid_tuner_hal2_device::FrontendWorkerCompletion::new(
                        if fail {
                            Err(HalError::Unsupported("worker operation failure"))
                        } else {
                            Ok(())
                        },
                        if cleanup_fail {
                            Err(HalError::Unsupported("worker cleanup failure"))
                        } else {
                            Ok(())
                        },
                    )
                },
            )
            .unwrap();
            demux.id
        };

        let close_runtime = Arc::clone(&runtime);
        let close = std::thread::spawn(move || {
            crate::frontend_worker_txn::close_frontend_workers_and_live_data(
                close_runtime,
                FrontendRuntimeId(1_000_000),
                maleicacid_tuner_hal2_device::FrontendWorkerCancelReason::FrontendClosing,
            )
        });
        cancel_seen_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_bound_to_demux(demux_id),
            Some(FrontendRuntimeId(1_000_000)),
        );

        assert!(!close.is_finished(), "回収前にcloseを返してはならない");
        release_tx.send(()).unwrap();
        let result = close.join().unwrap();
        if cleanup_fail {
            assert_eq!(result, Err(HalError::Unsupported("worker cleanup failure")));
        } else {
            result.expect("実回収後にcloseが成功する");
        }
        if fail {
            let guard = runtime.lock().unwrap();
            assert!(guard
                .frontend_worker_cleanup_diagnostics()
                .unwrap()
                .records()
                .iter()
                .any(|record| {
                    record.public_error()
                        == Some(&HalError::Unsupported("worker operation failure"))
                }));
        }
        if cleanup_fail {
            return;
        }
        for _ in 0..100 {
            if runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_bound_to_demux(demux_id)
                .is_none()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("worker terminal completion後にDemux-Frontend relationが解除されませんでした");
    }

    #[test]
    fn dvb_frontend_live_reader_descriptor_uses_adapter_dvr_path() {
        const ID: i32 = 2_000_000;
        let kind = maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune;
        for (node, expected) in [
            (
                "/dev/dvb/adapter3/frontend0",
                Some("/dev/dvb/adapter3/dvr0"),
            ),
            (
                "/dev/dvb/adapter3/frontend1",
                Some("/dev/dvb/adapter3/dvr1"),
            ),
            (
                "/dev/dvb/adapter4/frontend10",
                Some("/dev/dvb/adapter4/dvr10"),
            ),
            ("/dev/dvb/adapter3/frontendx", None),
        ] {
            let mut runtime = TunerServiceRuntime::new();
            let outcome = runtime.boot_from_probe_results([available(
                ID,
                FrontendBackendKind::LinuxDvb,
                FrontendSystem::IsdbT,
                node,
                None,
            )]);
            let Some(expected) = expected else {
                assert_eq!(outcome, ServiceBootOutcome::Degraded);
                assert!(runtime.query().frontend_ids().is_empty());
                continue;
            };
            assert_eq!(outcome, ServiceBootOutcome::Ready);
            let generation = runtime
                .frontend_txn()
                .prepare_frontend_worker_generation(FrontendRuntimeId(ID), kind)
                .unwrap();
            let result = commit_frontend_worker_fixture(
                &mut runtime,
                ID,
                generation,
                kind,
                isdbt_request(473_142_857),
            );
            result.unwrap();
            let reader = runtime
                .registry()
                .frontend_runtime(FrontendRuntimeId(ID))
                .unwrap()
                .live_reader_descriptor()
                .unwrap();
            match &reader.kind {
                maleicacid_tuner_hal2_device::FrontendLiveReaderDescriptorKind::DvbDvrDevice {
                    dvr_path,
                } => {
                    assert_eq!(dvr_path.display(), expected);
                }
                other => panic!("unexpected reader kind: {other:?}"),
            }
        }
    }

    #[test]
    fn isdbs_frontend_registers_default_lnb_from_probe() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([available(
            1_010_001,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbS,
            "/dev/px4video0",
            Some(LnbRegistryProfile::Px4Device15VOnly),
        )]);

        assert_eq!(outcome, ServiceBootOutcome::Ready);
        assert_eq!(runtime.query().lnb_ids(), vec![0]);
        assert_eq!(
            runtime
                .registry()
                .lnb(crate::registry::LnbRuntimeId(0))
                .unwrap()
                .owner_frontend_id,
            FrontendRuntimeId(1_010_001)
        );
    }

    #[test]
    fn externally_powered_isdbs_frontend_does_not_publish_an_lnb_endpoint() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([available(
            1_020_001,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbS,
            "/dev/pxmlt5video0",
            Some(LnbRegistryProfile::NoPower),
        )]);

        assert_eq!(outcome, ServiceBootOutcome::Ready);
        assert_eq!(runtime.query().frontend_ids(), vec![1_020_001]);
        assert!(runtime.query().lnb_ids().is_empty());
    }

    #[test]
    fn linux_dvb_isdbs_probe_keeps_fixed_lnb_profile_in_registry() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([available(
            2_000_001,
            FrontendBackendKind::LinuxDvb,
            FrontendSystem::IsdbS,
            "/dev/dvb/adapter0/frontend0",
            Some(LnbRegistryProfile::EarthPt1FixedLnb),
        )]);

        assert_eq!(outcome, ServiceBootOutcome::Ready);
        let frontend = runtime
            .query()
            .frontend_entry(FrontendRuntimeId(2_000_001))
            .unwrap();
        assert_eq!(
            frontend.lnb_profile,
            Some(LnbRegistryProfile::EarthPt1FixedLnb)
        );
        let lnb = runtime
            .query()
            .lnb_for_frontend_id(FrontendRuntimeId(2_000_001))
            .unwrap();
        assert_eq!(lnb.profile, LnbRegistryProfile::EarthPt1FixedLnb);
    }

    fn probe_with_rail_key(
        mut probe: FrontendProbeOutcome,
        key: impl Into<std::path::PathBuf>,
    ) -> FrontendProbeOutcome {
        let FrontendProbeOutcome::Available {
            lnb_physical_key,
            backend,
            ..
        } = &mut probe
        else {
            panic!("available probe required");
        };
        *lnb_physical_key =
            maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(*backend, key.into());
        probe
    }

    pub(crate) fn acquire_probe_fixed_15v(
        service: &mut TunerServiceRuntime,
        frontend: FrontendRuntimeId,
        lnb: crate::registry::LnbRuntimeId,
    ) {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};
        let acquisition = service
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend, lnb)
            .unwrap();
        let fixed = service
            .lnb_control_txn()
            .prepare_internal_fixed_15v(lnb)
            .unwrap();
        service
            .lnb_control_txn()
            .finish(fixed.complete_for_test(LnbBackendApplyOutcome::Applied))
            .unwrap();
        drop(acquisition);
        assert_eq!(
            service.registry().lnb_committed_rail_voltage(lnb),
            Some(LnbVoltage::Voltage15V)
        );
    }

    #[test]
    fn board_rail_from_probe_is_independent_of_endpoint_id_and_order() {
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        for (backend, profile, ids, paths) in [
            (
                FrontendBackendKind::LinuxDvb,
                LnbRegistryProfile::EarthPt1FixedLnb,
                [2_000_001, 2_000_002],
                ["/dev/dvb/adapter0/frontend0", "/dev/dvb/adapter2/frontend0"],
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                LnbRegistryProfile::Px4Device15VOnly,
                [1_010_001, 1_010_011],
                ["/dev/px4video0", "/dev/px4video1"],
            ),
        ] {
            for same_board in [true, false] {
                for reverse in [false, true] {
                    let [a, b] = if reverse { [1, 0] } else { [0, 1] };
                    let mut probes = [a, b].map(|i| {
                        probe_with_rail_key(
                            available(
                                ids[i],
                                backend,
                                FrontendSystem::IsdbS,
                                paths[i],
                                Some(profile),
                            ),
                            if i == 0 || same_board {
                                "board-a"
                            } else {
                                "board-b"
                            },
                        )
                    });
                    let mut service = TunerServiceRuntime::new();
                    assert_eq!(
                        service.boot_from_probe_results(probes.iter().cloned()),
                        ServiceBootOutcome::Ready
                    );
                    let lnb = ids.map(|id| {
                        service
                            .query()
                            .lnb_for_frontend_id(FrontendRuntimeId(id))
                            .unwrap()
                            .id
                    });
                    assert_ne!(lnb[0], lnb[1]);
                    for i in [a, b] {
                        let route = service.registry().lnb_control_frontend(lnb[i]).unwrap();
                        assert_eq!(route.id.0, ids[if same_board { a } else { i }]);
                    }
                    let frontends = ids.map(FrontendRuntimeId);
                    let control_fd = |i: usize| {
                        service
                            .registry()
                            .frontend_runtime(frontends[i])
                            .unwrap()
                            .frontend_control_fd()
                    };
                    assert_ne!(control_fd(0), control_fd(1));

                    if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                        // 異なる電圧要求を受理してから固定給電、および逆順を比較する。
                        crate::tests::apply_public_voltage_for_test(
                            &mut service,
                            lnb[a].0,
                            LnbVoltageRequest::Voltage11V,
                        );
                        let fixed = service
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(frontends[b], lnb[b]);
                        assert_eq!(fixed.is_err(), same_board);
                        if let Ok(maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention::New(
                            acquisition,
                        )) = fixed
                        {
                            service
                                .registry_mut_for_test()
                                .rollback_frontend_fixed_power_acquisition(acquisition)
                                .unwrap();
                        }
                        service = TunerServiceRuntime::new();
                        assert_eq!(
                            service.boot_from_probe_results(probes.iter().cloned()),
                            ServiceBootOutcome::Ready
                        );
                        acquire_probe_fixed_15v(&mut service, frontends[b], lnb[b]);
                        let voltage = service
                            .lnb_control_txn()
                            .prepare_voltage(lnb[a].0, LnbVoltageRequest::Voltage11V);
                        assert_eq!(voltage.is_err(), same_board);
                        if let Ok(voltage) = voltage {
                            service
                                .lnb_control_txn()
                                .finish(voltage.complete_for_test(LnbBackendApplyOutcome::Applied))
                                .unwrap();
                        }
                        service = TunerServiceRuntime::new();
                        assert_eq!(
                            service.boot_from_probe_results(probes.iter().cloned()),
                            ServiceBootOutcome::Ready
                        );
                    }

                    // 同じ電圧を両端子が要求しても、物理制御先は常に同じになる。
                    for i in [a, b] {
                        crate::tests::apply_public_voltage_for_test(
                            &mut service,
                            lnb[i].0,
                            LnbVoltageRequest::Voltage15V,
                        );
                    }
                    let off = service
                        .lnb_control_txn()
                        .prepare_voltage(lnb[a].0, LnbVoltageRequest::None);
                    assert_eq!(off.is_err(), same_board);
                    if let Ok(off) = off {
                        service
                            .lnb_control_txn()
                            .finish(off.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                        assert_eq!(
                            service.registry().lnb_committed_rail_voltage(lnb[b]),
                            Some(LnbVoltage::Voltage15V)
                        );
                        crate::tests::apply_public_voltage_for_test(
                            &mut service,
                            lnb[a].0,
                            LnbVoltageRequest::Voltage15V,
                        );
                    } else {
                        for i in [a, b] {
                            assert_eq!(
                                service.registry().lnb_committed_rail_voltage(lnb[i]),
                                Some(LnbVoltage::Voltage15V)
                            );
                        }
                    }
                    for i in [a, b] {
                        let close = service
                            .registry_mut_for_test()
                            .prepare_lnb_close(lnb[i], LnbLifecycleReason::PublicClose)
                            .unwrap();
                        assert_eq!(close.requires_backend_io(), !same_board || i == b);
                        assert_eq!(
                            service
                                .registry()
                                .lnb_control_frontend(lnb[i])
                                .unwrap()
                                .id
                                .0,
                            ids[if same_board { a } else { i }]
                        );
                        service
                            .registry_mut_for_test()
                            .finish_lnb_close(lnb[i], close, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                        assert_eq!(
                            service.registry().lnb_committed_rail_voltage(lnb[i]),
                            Some(if same_board && i == a {
                                LnbVoltage::Voltage15V
                            } else {
                                LnbVoltage::None
                            })
                        );
                    }
                    // 給電トポロジが未確認なら、satellite frontendを公開しない。
                    // 空またはNULを含むパスから識別子は生成できない。いずれも同じ識別子なしの経路で拒否する。
                    let missing = maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(
                        backend,
                        PathBuf::new(),
                    );
                    assert!(missing.is_none());
                    assert!(maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(
                        backend,
                        "/sys/invalid\0board".into()
                    )
                    .is_none());
                    let valid_probes = probes.clone();
                    for probe in &mut probes {
                        if let FrontendProbeOutcome::Available {
                            lnb_physical_key, ..
                        } = probe
                        {
                            *lnb_physical_key = missing.clone();
                        }
                    }
                    service = TunerServiceRuntime::new();
                    assert_eq!(
                        service.boot_from_probe_results(probes.clone()),
                        ServiceBootOutcome::Degraded
                    );
                    assert!(service.query().frontend_ids().is_empty());
                    assert!(service.query().lnb_ids().is_empty());
                    assert_eq!(service.diagnostics().len(), 2);
                    // 不適合候補は採番を消費せず、正しい再登録で欠番を作らない。
                    service = TunerServiceRuntime::new();
                    assert_eq!(
                        service.boot_from_probe_results(probes.into_iter().chain(valid_probes)),
                        ServiceBootOutcome::Degraded
                    );
                    assert_eq!(service.query().lnb_ids(), [0, 1]);
                }
            }
        }
    }

    #[test]
    fn probe_rejects_invalid_control_paths_without_affecting_valid_rail_endpoints() {
        use crate::diagnostics::StartupDiagnosticRecord;
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        for (backend, powered_profile, first_id) in [
            (
                FrontendBackendKind::LinuxDvb,
                LnbRegistryProfile::EarthPt1FixedLnb,
                2_000_001,
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                LnbRegistryProfile::Px4Device15VOnly,
                1_010_001,
            ),
        ] {
            let second_id = first_id + 10;
            for (system, profile) in [
                (FrontendSystem::IsdbS, Some(powered_profile)),
                (FrontendSystem::IsdbS, Some(LnbRegistryProfile::NoPower)),
                (FrontendSystem::IsdbT, None),
            ] {
                let probes = [first_id, second_id].map(|id| {
                    let probe = available(id, backend, system, "/dev/null", profile);
                    if profile == Some(powered_profile) {
                        probe_with_rail_key(probe, "/sys/devices/shared")
                    } else {
                        probe
                    }
                });
                let mut bad_paths = vec![PathBuf::new(), PathBuf::from("/dev/invalid\0node")];
                let non_utf8 = PathBuf::from(OsString::from_vec(b"/dev/\xff".to_vec()));
                let valid_paths = if backend == FrontendBackendKind::LinuxDvb {
                    bad_paths.extend(
                        [
                            "/dev/dvb/adapter0/frontend",
                            "/dev/dvb/adapter0/frontend4294967296",
                        ]
                        .map(PathBuf::from),
                    );
                    [
                        PathBuf::from("/dev/dvb/adapter1/frontend0"),
                        non_utf8.join("frontend0"),
                    ]
                } else {
                    // PX4のnode名にはDVBの命名条件を課さない。
                    [PathBuf::from("/dev/null"), non_utf8]
                };
                // 非UTF-8の親パスもprobeで得た事実を失わず登録する。
                for valid_path in &valid_paths {
                    let mut invalid_paths = bad_paths.clone();
                    invalid_paths.extend(["/", "//", "/.", "/.//.", "/.."].map(|suffix| {
                        // Path::joinではなく生の文字列へ追記し、末尾表現を保持する。
                        let mut raw = valid_path.as_os_str().to_owned();
                        raw.push(suffix);
                        PathBuf::from(raw)
                    }));
                    for bad_path in invalid_paths {
                        let mut probes = probes.clone();
                        let mut first_group = None;
                        for (i, (probe, path)) in
                            probes.iter_mut().zip([&bad_path, valid_path]).enumerate()
                        {
                            let FrontendProbeOutcome::Available {
                                path: device_path,
                                capability,
                                ..
                            } = probe
                            else {
                                panic!("availableで構築した試験候補がありません");
                            };
                            *device_path = path.clone();
                            if i == 0 {
                                first_group = Some(capability.exclusive_group_id);
                            } else if bad_path == *valid_path {
                                // 正規化で同じnodeに見えても不適合側の登録・FD共有を許さない。
                                capability.exclusive_group_id = first_group.unwrap();
                            } else if backend == FrontendBackendKind::LinuxDvb {
                                capability.exclusive_group_id += 1;
                            }
                        }
                        for (same_rail, reverse) in
                            [(true, false), (true, true), (false, false), (false, true)]
                        {
                            if profile != Some(powered_profile) && !same_rail {
                                continue;
                            }
                            let mut probes = probes.clone();
                            if !same_rail {
                                probes[1] =
                                    probe_with_rail_key(probes[1].clone(), "/sys/devices/other");
                            }
                            if reverse {
                                probes.reverse();
                            }
                            let mut service = TunerServiceRuntime::new();
                            assert_eq!(
                                service.boot_from_probe_results(probes),
                                ServiceBootOutcome::Degraded
                            );
                            assert_eq!(service.query().frontend_ids(), [second_id]);
                            assert_eq!(
                                service
                                    .query()
                                    .frontend_entry(FrontendRuntimeId(second_id))
                                    .unwrap()
                                    .device_path
                                    .as_os_str(),
                                valid_path.as_os_str()
                            );
                            assert!(service
                                .query()
                                .lnb_for_frontend_id(FrontendRuntimeId(first_id))
                                .is_none());
                            assert_eq!(
                                service.diagnostics(),
                                [StartupDiagnosticRecord::capability_suppressed(
                                    backend,
                                    bad_path.clone(),
                                    CapabilitySuppressionReason::InvalidCapabilityProfile
                                )]
                            );
                            let [StartupDiagnosticRecord::CapabilitySuppressed { path, .. }] =
                                service.diagnostics()
                            else {
                                panic!("不適合nodeの診断がありません");
                            };
                            assert_eq!(path.as_os_str(), bad_path.as_os_str());
                            if profile == Some(powered_profile) {
                                assert_eq!(service.query().lnb_ids(), [0]);
                                let lnb = service
                                    .query()
                                    .lnb_for_frontend_id(FrontendRuntimeId(second_id))
                                    .unwrap()
                                    .id;
                                let control = service.registry().lnb_control_frontend(lnb).unwrap();
                                assert_eq!(control.id, FrontendRuntimeId(second_id));
                                assert_eq!(control.device_path.as_os_str(), valid_path.as_os_str());
                                // 機器I/Oを発生させず、実際に給電要求を準備・確定できることを確認する。
                                acquire_probe_fixed_15v(
                                    &mut service,
                                    FrontendRuntimeId(second_id),
                                    lnb,
                                );
                            } else {
                                assert!(service.query().lnb_ids().is_empty());
                            }
                            if backend == FrontendBackendKind::LinuxDvb {
                                // 正常端子の選局時に、非UTF-8の親パスを含めDVRの対応を維持する。
                                let kind = maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune;
                                let generation = service
                                    .frontend_txn()
                                    .prepare_frontend_worker_generation(
                                        FrontendRuntimeId(second_id),
                                        kind,
                                    )
                                    .unwrap();
                                commit_frontend_worker_fixture(&mut service, second_id, generation, kind, if system == FrontendSystem::IsdbS {
                    maleicacid_tuner_hal2_common::FrontendTuneRequest {
                        system, frequency: 1_049_480_000, end_frequency: None,
                        stream_id: Some(0x4010),
                        stream_id_kind: Some(maleicacid_tuner_hal2_common::FrontendStreamIdKind::AbsoluteStreamId),
                        bandwidth_hz: None, symbol_rate: Some(28_860_000),
                        isdbt_layer_settings: Vec::new(),
                        partial_reception: maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
                    }
                } else { isdbt_request(473_142_857) })
                                    .unwrap();
                                let reader = service
                                    .registry()
                                    .frontend_runtime(FrontendRuntimeId(second_id))
                                    .unwrap()
                                    .live_reader_descriptor()
                                    .unwrap();
                                assert_eq!(reader.frontend_id, second_id);
                                assert_eq!(
                                    reader.kind,
                                    maleicacid_tuner_hal2_device::FrontendLiveReaderDescriptorKind::DvbDvrDevice {
                                        dvr_path: FrontendDevicePath::new(valid_path.with_file_name("dvr0")),
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn probe_shared_control_node_requires_matching_rail_keys() {
        use crate::diagnostics::StartupDiagnosticRecord;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        for (backend, profile, ids, device_path) in [
            (
                FrontendBackendKind::LinuxDvb,
                LnbRegistryProfile::EarthPt1FixedLnb,
                [2_000_001, 2_000_002, 2_000_003],
                "/dev/dvb/adapter0/frontend0",
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                LnbRegistryProfile::Px4Device15VOnly,
                [1_010_001, 1_010_002, 1_010_003],
                "/dev/px4video0",
            ),
        ] {
            for reverse in [false, true] {
                let [a, b] = if reverse { [1, 0] } else { [0, 1] };
                for same_key in [false, true] {
                    let [first, second] = [a, b].map(|i| {
                        probe_with_rail_key(
                            available(
                                ids[i],
                                backend,
                                FrontendSystem::IsdbS,
                                device_path,
                                Some(profile),
                            ),
                            if i == 0 || same_key {
                                "rail-a"
                            } else {
                                "rail-b"
                            },
                        )
                    });
                    // レールを持たない同一nodeの地上波variantが間にあっても、
                    // 先に確定した給電endpointの識別子を忘れない。
                    let terrestrial =
                        available(ids[2], backend, FrontendSystem::IsdbT, device_path, None);
                    let mut service = TunerServiceRuntime::new();
                    let outcome = service.boot_from_probe_results([first, terrestrial, second]);
                    if same_key {
                        assert_eq!(outcome, ServiceBootOutcome::Ready);
                        assert_eq!(service.query().frontend_ids(), ids);
                        assert_eq!(service.query().lnb_ids().len(), 2);
                        assert!(service.diagnostics().is_empty());
                    } else {
                        assert_eq!(outcome, ServiceBootOutcome::Degraded);
                        assert_eq!(service.query().frontend_ids(), [ids[a], ids[2]]);
                        assert_eq!(service.query().lnb_ids().len(), 1);
                        assert!(service
                            .query()
                            .lnb_for_frontend_id(FrontendRuntimeId(ids[b]))
                            .is_none());
                        assert_eq!(
                            service.diagnostics(),
                            [StartupDiagnosticRecord::capability_suppressed(
                                backend,
                                device_path,
                                CapabilitySuppressionReason::InvalidCapabilityProfile,
                            )]
                        );
                    }
                    let lnb = service
                        .query()
                        .lnb_for_frontend_id(FrontendRuntimeId(ids[a]))
                        .unwrap()
                        .id;
                    assert_eq!(
                        service.registry().lnb_control_frontend(lnb).unwrap().id.0,
                        ids[a]
                    );
                    let control_fd = |i: usize| {
                        service
                            .registry()
                            .frontend_runtime(FrontendRuntimeId(ids[i]))
                            .unwrap()
                            .frontend_control_fd()
                    };
                    assert_eq!(control_fd(a), control_fd(2));
                    if same_key {
                        assert_eq!(control_fd(a), control_fd(b));
                        let peer = service
                            .query()
                            .lnb_for_frontend_id(FrontendRuntimeId(ids[b]))
                            .unwrap()
                            .id;
                        assert_eq!(
                            service.registry().lnb_control_frontend(peer).unwrap().id.0,
                            ids[a]
                        );
                        if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                            crate::tests::apply_public_voltage_for_test(
                                &mut service,
                                lnb.0,
                                LnbVoltageRequest::Voltage11V,
                            );
                            assert!(service
                                .registry_mut_for_test()
                                .retain_frontend_fixed_power_lease(FrontendRuntimeId(ids[b]), peer)
                                .is_err());
                        }
                    } else {
                        acquire_probe_fixed_15v(&mut service, FrontendRuntimeId(ids[a]), lnb);
                    }
                }
            }
        }
    }

    #[test]
    fn probe_keeps_rail_identity_typed_and_non_lossy() {
        use crate::diagnostics::StartupDiagnosticRecord;
        use maleicacid_tuner_hal2_common::LnbPhysicalRailKey;
        use maleicacid_tuner_hal2_lnb::LnbVoltage;
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let ids = [2_000_001, 1_010_001];
        let profiles = [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ];
        let paths = ["/dev/dvb/adapter0/frontend0", "/dev/px4video0"];
        let backends = [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ];
        // 表示文字列が一致してもバイト列が異なる物理パスは独立する。
        let physical_paths =
            [0x80, 0x81].map(|byte| std::path::PathBuf::from(OsString::from_vec(vec![b'/', byte])));
        assert_eq!(
            physical_paths[0].display().to_string(),
            physical_paths[1].display().to_string()
        );
        for reverse in [false, true] {
            let [a, b] = if reverse { [1, 0] } else { [0, 1] };
            for (same_backend, same_path) in
                [(true, true), (true, false), (false, true), (false, false)]
            {
                let ixs = if same_backend { [a, a] } else { [a, b] };
                let first_id = ids[a];
                let second_id = if same_backend { first_id + 10 } else { ids[b] };
                let second_path = if same_backend {
                    match backends[a] {
                        FrontendBackendKind::LinuxDvb => "/dev/dvb/adapter2/frontend0",
                        FrontendBackendKind::Px4CharDevice => "/dev/px4video1",
                    }
                } else {
                    paths[b]
                };
                let mut probes = [
                    probe_with_rail_key(
                        available(
                            first_id,
                            backends[a],
                            FrontendSystem::IsdbS,
                            paths[a],
                            Some(profiles[a]),
                        ),
                        physical_paths[0].clone(),
                    ),
                    probe_with_rail_key(
                        available(
                            second_id,
                            backends[ixs[1]],
                            FrontendSystem::IsdbS,
                            second_path,
                            Some(profiles[ixs[1]]),
                        ),
                        physical_paths[usize::from(!same_path)].clone(),
                    ),
                ];
                if same_backend && backends[a] == FrontendBackendKind::LinuxDvb {
                    let FrontendProbeOutcome::Available { capability, .. } = &mut probes[1] else {
                        // probes[1]はavailableで生成し、キー設定はvariantを変更しない。
                        unreachable!()
                    };
                    capability.exclusive_group_id += 1;
                }
                let mut service = TunerServiceRuntime::new();
                assert_eq!(
                    service.boot_from_probe_results(probes.clone()),
                    ServiceBootOutcome::Ready
                );
                let first = service
                    .query()
                    .lnb_for_frontend_id(FrontendRuntimeId(first_id))
                    .unwrap()
                    .id;
                let second = service
                    .query()
                    .lnb_for_frontend_id(FrontendRuntimeId(second_id))
                    .unwrap()
                    .id;
                let shared = same_backend && same_path;
                let first_io = service.registry().lnb_physical_io_authority(first).unwrap();
                let second_io = service
                    .registry()
                    .lnb_physical_io_authority(second)
                    .unwrap();
                first_io
                    .execute(|permit| {
                        assert_eq!(second_io.matches_permit(&permit), shared);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(
                    service.registry().lnb_physical_key(first)
                        == service.registry().lnb_physical_key(second),
                    shared
                );
                assert_eq!(
                    service
                        .registry()
                        .lnb_control_frontend(second)
                        .unwrap()
                        .id
                        .0,
                    if shared { first_id } else { second_id }
                );
                acquire_probe_fixed_15v(&mut service, FrontendRuntimeId(first_id), first);
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(second),
                    Some(if shared {
                        LnbVoltage::Voltage15V
                    } else {
                        LnbVoltage::None
                    })
                );
                // 既存レールとは独立して、別backendを称する不正な票を拒否する。
                let compatible = probes[1].clone();
                let FrontendProbeOutcome::Available {
                    lnb_physical_key, ..
                } = &mut probes[1]
                else {
                    // probes[1]はavailableで生成し、キー設定とcapability変更はvariantを変更しない。
                    unreachable!()
                };
                let wrong_backend = backends[1 - ixs[1]];
                *lnb_physical_key =
                    LnbPhysicalRailKey::new(wrong_backend, physical_paths[0].clone());
                let mut service = TunerServiceRuntime::new();
                assert_eq!(
                    service.boot_from_probe_results(probes.clone()),
                    ServiceBootOutcome::Degraded
                );
                assert_eq!(service.query().frontend_ids(), [first_id]);
                assert!(service
                    .query()
                    .lnb_for_frontend_id(FrontendRuntimeId(second_id))
                    .is_none());
                assert_eq!(
                    service.diagnostics(),
                    [StartupDiagnosticRecord::capability_suppressed(
                        backends[ixs[1]],
                        second_path,
                        CapabilitySuppressionReason::InvalidCapabilityProfile
                    )]
                );
                // 不適合候補を拒否しても、正しい再登録時のIDに欠番を作らない。
                let mut service = TunerServiceRuntime::new();
                assert_eq!(
                    service.boot_from_probe_results(probes.into_iter().chain([compatible])),
                    ServiceBootOutcome::Degraded
                );
                assert_eq!(service.query().lnb_ids(), [0, 1]);
            }
        }
    }

    #[test]
    fn probe_powered_endpoint_must_match_backend_system_and_topology() {
        use crate::diagnostics::StartupDiagnosticRecord;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        for (backend, profile, id, path_name) in [
            (
                FrontendBackendKind::LinuxDvb,
                LnbRegistryProfile::EarthPt1FixedLnb,
                2_000_001,
                "/dev/dvb/adapter0/frontend0",
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                LnbRegistryProfile::Px4Device15VOnly,
                1_010_001,
                "/dev/px4video0",
            ),
        ] {
            let (bad_backend, bad_id, bad_path) = match backend {
                FrontendBackendKind::LinuxDvb => (
                    FrontendBackendKind::Px4CharDevice,
                    1_010_011,
                    "/dev/px4video1",
                ),
                FrontendBackendKind::Px4CharDevice => (
                    FrontendBackendKind::LinuxDvb,
                    2_000_011,
                    "/dev/dvb/adapter1/frontend0",
                ),
            };
            let good = probe_with_rail_key(
                available(id, backend, FrontendSystem::IsdbS, path_name, Some(profile)),
                "rail",
            );
            for (
                candidate_backend,
                system,
                topology,
                candidate_profile,
                candidate_id,
                candidate_path,
            ) in [
                (
                    bad_backend,
                    FrontendSystem::IsdbS,
                    SatellitePowerTopology::InternalFixed15V,
                    profile,
                    bad_id,
                    bad_path,
                ),
                (
                    backend,
                    FrontendSystem::IsdbT,
                    SatellitePowerTopology::UnknownOrDisabled,
                    profile,
                    id + 10,
                    path_name,
                ),
                (
                    backend,
                    FrontendSystem::IsdbS,
                    SatellitePowerTopology::ExternalOrShared,
                    profile,
                    id + 10,
                    path_name,
                ),
                (
                    backend,
                    FrontendSystem::IsdbS,
                    SatellitePowerTopology::UnknownOrDisabled,
                    profile,
                    id + 10,
                    path_name,
                ),
                (
                    backend,
                    FrontendSystem::IsdbT,
                    SatellitePowerTopology::UnknownOrDisabled,
                    LnbRegistryProfile::NoPower,
                    id + 10,
                    path_name,
                ),
                (
                    backend,
                    FrontendSystem::IsdbS,
                    SatellitePowerTopology::ExternalOrShared,
                    LnbRegistryProfile::NoPower,
                    id + 10,
                    path_name,
                ),
            ] {
                for key in ["rail", "other"] {
                    let mut bad = probe_with_rail_key(
                        available(
                            candidate_id,
                            candidate_backend,
                            system,
                            candidate_path,
                            Some(candidate_profile),
                        ),
                        key,
                    );
                    if let FrontendProbeOutcome::Available {
                        satellite_power_topology,
                        ..
                    } = &mut bad
                    {
                        *satellite_power_topology = topology;
                    }
                    for reverse in [false, true] {
                        let mut service = TunerServiceRuntime::new();
                        let probes = if reverse {
                            [good.clone(), bad.clone()]
                        } else {
                            [bad.clone(), good.clone()]
                        };
                        assert_eq!(
                            service.boot_from_probe_results(probes),
                            ServiceBootOutcome::Degraded
                        );
                        assert_eq!(service.query().frontend_ids(), [id]);
                        assert_eq!(service.query().lnb_ids().len(), 1);
                        assert_eq!(
                            service.diagnostics(),
                            [StartupDiagnosticRecord::capability_suppressed(
                                candidate_backend,
                                candidate_path,
                                CapabilitySuppressionReason::InvalidCapabilityProfile
                            )]
                        );
                        let lnb = service
                            .query()
                            .lnb_for_frontend_id(FrontendRuntimeId(id))
                            .unwrap()
                            .id;
                        assert_eq!(
                            service.registry().lnb_control_frontend(lnb).unwrap().id,
                            FrontendRuntimeId(id)
                        );
                        if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                            crate::tests::apply_public_voltage_for_test(
                                &mut service,
                                lnb.0,
                                LnbVoltageRequest::Voltage11V,
                            );
                            crate::tests::apply_public_voltage_for_test(
                                &mut service,
                                lnb.0,
                                LnbVoltageRequest::Voltage15V,
                            );
                        }
                        acquire_probe_fixed_15v(&mut service, FrontendRuntimeId(id), lnb);
                    }
                }
            }
        }
    }

    // 同一候補を直接登録と通常起動の双方で検証し、選抜後のID・診断まで比較する。
    fn assert_probe_registration(
        probes: [FrontendProbeOutcome; 2],
        accepted: [bool; 2],
    ) -> crate::registry::RuntimeRegistry {
        use crate::diagnostics::StartupDiagnosticRecord;
        use crate::registry::{
            FrontendRegistryEntry, LnbRuntimeId, RegistryCommitError, RuntimeRegistry,
        };
        let mut registry = RuntimeRegistry::default();
        let mut retained = Vec::new();
        let mut lnbs = Vec::new();
        let mut diagnostics = Vec::new();
        for (probe, accept) in probes.iter().cloned().zip(accepted) {
            let FrontendProbeOutcome::Available {
                id,
                backend,
                system,
                path,
                lnb_physical_key,
                lnb_profile,
                satellite_power_topology,
                capability,
            } = probe
            else {
                panic!("試験用の有効候補がありません");
            };
            let entry = FrontendRegistryEntry {
                id,
                backend,
                system,
                device_path: path.clone(),
                lnb_profile,
                satellite_power_topology,
                capability,
            };
            let powered = lnb_physical_key.is_some();
            let result = registry.register_probe_candidate(entry, lnb_physical_key);
            if accept {
                result.unwrap();
                retained.push(id.0);
                retained.sort_unstable();
                if powered {
                    lnbs.push(lnbs.len() as i32);
                }
            } else {
                assert_eq!(
                    result,
                    Err(RegistryCommitError::InvalidFrontendCapability { id })
                );
                diagnostics.push(StartupDiagnosticRecord::capability_suppressed(
                    backend,
                    path,
                    CapabilitySuppressionReason::InvalidCapabilityProfile,
                ));
            }
            assert_eq!(
                registry.frontend_ids(),
                retained
                    .iter()
                    .copied()
                    .map(FrontendRuntimeId)
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                registry.lnb_ids(),
                lnbs.iter().copied().map(LnbRuntimeId).collect::<Vec<_>>()
            );
        }
        let selected = registry
            .selected_probe_registry(
                &retained
                    .iter()
                    .copied()
                    .map(FrontendRuntimeId)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        assert_eq!(selected.frontend_ids(), registry.frontend_ids());
        assert_eq!(selected.lnb_ids(), registry.lnb_ids());
        let mut service = TunerServiceRuntime::new();
        assert_eq!(
            service.boot_from_probe_results(probes),
            if diagnostics.is_empty() {
                ServiceBootOutcome::Ready
            } else {
                ServiceBootOutcome::Degraded
            }
        );
        assert_eq!(service.query().frontend_ids(), retained);
        assert_eq!(service.query().lnb_ids(), lnbs);
        assert_eq!(service.diagnostics(), diagnostics);
        selected
    }

    #[test]
    fn probe_registration_protects_physical_exclusivity_before_lnb_allocation() {
        let dvb = FrontendBackendKind::LinuxDvb;
        let px4 = FrontendBackendKind::Px4CharDevice;
        let modes = |backend| {
            [
                (
                    FrontendSystem::IsdbS,
                    Some(if backend == dvb {
                        LnbRegistryProfile::EarthPt1FixedLnb
                    } else {
                        LnbRegistryProfile::Px4Device15VOnly
                    }),
                ),
                (FrontendSystem::IsdbS, Some(LnbRegistryProfile::NoPower)),
                (FrontendSystem::IsdbT, None),
            ]
        };
        for backends in [[dvb, dvb], [px4, px4], [dvb, px4]] {
            for same_node in [false, true] {
                for same_group in [false, true] {
                    // backend namespaceが異なるgroupは個別に有効な同一値を持たない。
                    if same_group && backends[0] != backends[1] {
                        continue;
                    }
                    for reverse in [false, true] {
                        let [a, b] = if reverse { [1, 0] } else { [0, 1] };
                        // ISDB-S内部給電、外部給電、ISDB-Tを個別・相互に検証する。
                        for first_mode in modes(backends[0]) {
                            for second_mode in modes(backends[1]) {
                                let modes = [first_mode, second_mode];
                                let probes = [a, b].map(|i| {
                                    let backend = backends[i];
                                    let (system, profile) = modes[i];
                                    let name = if same_node || i == 0 {
                                        "/dev/node-a/frontend0"
                                    } else {
                                        "/dev/node-b/frontend0"
                                    };
                                    let mut probe =
                                        available(i as i32, backend, system, name, profile);
                                    let FrontendProbeOutcome::Available {
                                        lnb_physical_key,
                                        capability,
                                        ..
                                    } = &mut probe
                                    else {
                                        panic!("試験用の有効候補がありません");
                                    };
                                    capability.exclusive_group_id =
                                        if backend == dvb {
                                            0x2000_0000
                                        } else {
                                            0x1000_0000
                                        } + if same_group || i == 0 { 1 } else { 2 };
                                    if lnb_physical_key.is_some() {
                                        // 同一backend内ではレールを共有させ、groupの条件だけを比較する。
                                        *lnb_physical_key =
                                            maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(
                                                backend,
                                                "rail".into(),
                                            );
                                    }
                                    probe
                                });
                                let reject = if same_node {
                                    !same_group || backends[0] != backends[1]
                                } else {
                                    same_group && backends == [px4, px4]
                                };
                                let selected = assert_probe_registration(probes, [true, !reject]);
                                if !reject {
                                    let fd = |id| {
                                        selected
                                            .frontend_runtime(FrontendRuntimeId(id))
                                            .unwrap()
                                            .frontend_control_fd()
                                    };
                                    assert_eq!(fd(a as i32) == fd(b as i32), same_node);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn probe_registration_checks_capability_values_at_the_same_entry_as_boot() {
        use crate::registry::FrontendCapabilitySnapshot;
        type Change = fn(&mut FrontendSystem, &mut FrontendCapabilitySnapshot);
        // 公開するcapabilityの既存条件を個別に崩す。正常対照は同じprobeを使う。
        let general: [Change; 8] = [
            |_, c| c.exclusive_group_id = -1,
            |_, c| c.exclusive_group_id ^= 0x3000_0000,
            |_, c| c.scalar.min_frequency_hz = 0,
            |_, c| c.scalar.max_frequency_hz = c.scalar.min_frequency_hz - 1,
            |_, c| c.scalar.min_symbol_rate = -1,
            |_, c| c.scalar.max_symbol_rate = c.scalar.min_symbol_rate - 1,
            |_, c| c.scalar.acquire_range_hz = -1,
            |s, _| *s = FrontendSystem::DvbS,
        ];
        let terrestrial: [Change; 3] = [
            |_, c| c.isdbt_segment = None,
            |_, c| {
                if let Some(segment) = &mut c.isdbt_segment {
                    segment.is_segment_auto = false;
                }
            },
            |s, _| *s = FrontendSystem::IsdbS3,
        ];
        let satellite: [Change; 3] = [
            |_, c| {
                c.isdbt_segment = Some(crate::registry::IsdbtSegmentCapability {
                    is_segment_auto: true,
                    is_full_segment: true,
                });
            },
            |_, c| {
                c.scalar.min_symbol_rate = 0;
                c.scalar.max_symbol_rate = 0;
            },
            |s, _| *s = FrontendSystem::IsdbS3,
        ];
        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            for system in [FrontendSystem::IsdbT, FrontendSystem::IsdbS] {
                let profile = if system == FrontendSystem::IsdbS {
                    Some(if backend == FrontendBackendKind::LinuxDvb {
                        LnbRegistryProfile::EarthPt1FixedLnb
                    } else {
                        LnbRegistryProfile::Px4Device15VOnly
                    })
                } else {
                    None
                };
                let good = available(1, backend, system, "/dev/node/frontend0", profile);
                for change in general
                    .into_iter()
                    .chain(if system == FrontendSystem::IsdbT {
                        terrestrial
                    } else {
                        satellite
                    })
                {
                    let mut bad = good.clone();
                    let FrontendProbeOutcome::Available {
                        system, capability, ..
                    } = &mut bad
                    else {
                        panic!("試験用の有効候補がありません");
                    };
                    change(system, capability);
                    assert_probe_registration([bad, good.clone()], [false, true]);
                }
            }
        }
    }

    #[test]
    fn probe_registration_derives_lnb_owner_and_allocates_only_valid_candidates() {
        use crate::registry::{LnbRuntimeId, RegistryCommitError, RuntimeRegistry};
        for (backend, first_id, first_path, second_path, profile) in [
            (
                FrontendBackendKind::LinuxDvb,
                2_000_001,
                "/dev/dvb/adapter0/frontend0",
                "/dev/dvb/adapter1/frontend0",
                LnbRegistryProfile::EarthPt1FixedLnb,
            ),
            (
                FrontendBackendKind::Px4CharDevice,
                1_010_001,
                "/dev/px4video0",
                "/dev/px4video1",
                LnbRegistryProfile::Px4Device15VOnly,
            ),
        ] {
            let key = |path: &str| {
                maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(backend, path.into()).unwrap()
            };
            let mut service = TunerServiceRuntime::new();
            assert_eq!(
                service.boot_from_probe_results([available(
                    first_id,
                    backend,
                    FrontendSystem::IsdbS,
                    first_path,
                    Some(profile),
                )]),
                ServiceBootOutcome::Ready
            );
            let first = service
                .query()
                .frontend_entry(FrontendRuntimeId(first_id))
                .unwrap()
                .clone();
            let mut registry = RuntimeRegistry::default();
            registry
                .register_probe_candidate(first.clone(), Some(key("rail")))
                .unwrap();
            assert_eq!(
                registry.register_probe_candidate(first.clone(), Some(key("rail"))),
                Err(RegistryCommitError::DuplicateFrontendId { id: first.id })
            );
            let mut entry = first.clone();
            entry.id = FrontendRuntimeId(first_id + 1);
            // 同一nodeの異なるレールと、給電endpointのない候補は採番前に拒否する。
            for key in [None, Some(key("new-rail"))] {
                assert_eq!(
                    registry.register_probe_candidate(entry.clone(), key),
                    Err(RegistryCommitError::InvalidFrontendLnbProfile { id: entry.id })
                );
            }
            assert_eq!(registry.frontend_ids(), [first.id]);
            assert_eq!(registry.lnb_ids(), [LnbRuntimeId(0)]);
            // 正規の共有レールと別nodeの新規レールの双方を登録できる。
            registry
                .register_probe_candidate(entry.clone(), Some(key("rail")))
                .unwrap();
            let old = registry.lnb_for_frontend(first.id).unwrap();
            let shared = registry.lnb_for_frontend(entry.id).unwrap();
            assert_eq!(old.id, LnbRuntimeId(0));
            assert_eq!(shared.id, LnbRuntimeId(1));
            assert_eq!(shared.owner_frontend_id, entry.id);
            assert_eq!(shared.profile, profile);
            entry.id = FrontendRuntimeId(first_id + 2);
            entry.device_path = path(second_path);
            entry.capability.exclusive_group_id = first.capability.exclusive_group_id + 1;
            registry
                .register_probe_candidate(entry.clone(), Some(key("new-rail")))
                .unwrap();
            let new = registry.lnb_for_frontend(entry.id).unwrap();
            assert_eq!(new.id, LnbRuntimeId(2));
            assert_eq!(new.owner_frontend_id, entry.id);
            assert_eq!(new.profile, profile);

            // 選抜後の再構成でも元のID・キーを保ち、同一nodeだけが制御FDを共有する。
            for retained in [[first_id, first_id + 1], [first_id + 1, first_id + 2]] {
                let selected = registry
                    .selected_probe_registry(&retained.map(FrontendRuntimeId))
                    .unwrap();
                let lnbs =
                    retained.map(|id| selected.lnb_for_frontend(FrontendRuntimeId(id)).unwrap().id);
                assert_eq!(lnbs.map(|id| id.0), retained.map(|id| id - first_id));
                let fd = |id| {
                    selected
                        .frontend_runtime(FrontendRuntimeId(id))
                        .unwrap()
                        .frontend_control_fd()
                };
                let same_node = retained[0] == first_id;
                assert_eq!(fd(retained[0]) == fd(retained[1]), same_node);
                let group = |id| {
                    selected
                        .frontend(FrontendRuntimeId(id))
                        .unwrap()
                        .capability
                        .exclusive_group_id
                };
                assert_eq!(group(retained[0]) == group(retained[1]), same_node);
                assert_eq!(selected.lnb_physical_key(lnbs[0]), Some(&key("rail")));
                assert_eq!(
                    selected.lnb_physical_key(lnbs[1]),
                    Some(&key(if same_node { "rail" } else { "new-rail" }))
                );
            }

            // 他の登録簿や再構成後の登録簿へ採番状態を持ち込まず、欠番も詰めない。
            let mut independent = RuntimeRegistry::default();
            independent
                .register_probe_candidate(first.clone(), Some(key("rail")))
                .unwrap();
            assert_eq!(independent.lnb_ids(), [LnbRuntimeId(0)]);
            assert_eq!(
                registry.lnb_ids(),
                [LnbRuntimeId(0), LnbRuntimeId(1), LnbRuntimeId(2)]
            );
            let mut selected = registry
                .selected_probe_registry(&[first_id, first_id + 2].map(FrontendRuntimeId))
                .unwrap();
            let mut next = first.clone();
            next.id = FrontendRuntimeId(first_id + 3);
            selected
                .register_probe_candidate(next, Some(key("rail")))
                .unwrap();
            assert_eq!(
                selected.lnb_ids(),
                [LnbRuntimeId(0), LnbRuntimeId(2), LnbRuntimeId(3)]
            );
            selected.clear_frontends_and_lnbs();
            selected
                .register_probe_candidate(first.clone(), Some(key("rail")))
                .unwrap();
            assert_eq!(selected.lnb_ids(), [LnbRuntimeId(0)]);

            // 最大IDのみ選抜された登録簿でも、空きに見える低いIDへ戻らない。
            let max_id = maleicacid_tuner_hal2_common::ANDROID15_TRM_RESOURCE_ID_MAX;
            let mut max_registry = RuntimeRegistry::default();
            max_registry.register_frontend(first.clone()).unwrap();
            let mut max_lnb = registry.lnb_for_frontend(first.id).unwrap().clone();
            max_lnb.id = LnbRuntimeId(max_id);
            max_registry.register_lnb(max_lnb, "rail".into()).unwrap();
            let mut selected_max = max_registry
                .selected_probe_registry(&[FrontendRuntimeId(first_id)])
                .unwrap();
            let mut next = first.clone();
            next.id = FrontendRuntimeId(first_id + 1);
            assert_eq!(
                selected_max.register_probe_candidate(first.clone(), Some(key("rail"))),
                Err(RegistryCommitError::DuplicateFrontendId { id: first.id })
            );
            assert_eq!(
                selected_max.register_probe_candidate(next.clone(), Some(key("other-rail"))),
                Err(RegistryCommitError::InvalidFrontendLnbProfile { id: next.id })
            );
            assert_eq!(
                selected_max.register_probe_candidate(next, Some(key("rail"))),
                Err(RegistryCommitError::RuntimeIdExhausted {
                    kind: crate::registry::RuntimeRegistryKind::Lnb
                })
            );
            assert_eq!(selected_max.frontend_ids(), [first.id]);
            assert_eq!(selected_max.lnb_ids(), [LnbRuntimeId(max_id)]);
            let mut unpowered = entry.clone();
            unpowered.lnb_profile = None;
            unpowered.satellite_power_topology =
                crate::registry::SatellitePowerTopology::ExternalOrShared;
            selected_max
                .register_probe_candidate(unpowered, None)
                .unwrap();
            assert_eq!(selected_max.frontend_ids(), [first.id, entry.id]);
            assert_eq!(selected_max.lnb_ids(), [LnbRuntimeId(max_id)]);

            // fixtureの個別登録でも同一nodeを別キーへ分割しない。
            let mut alias = first.clone();
            alias.id = FrontendRuntimeId(first_id + 3);
            registry.register_frontend(alias.clone()).unwrap();
            let mut lnb = registry.lnb_for_frontend(first.id).unwrap().clone();
            lnb.owner_frontend_id = alias.id;
            lnb.id = LnbRuntimeId(3);
            assert_eq!(
                registry.register_lnb(lnb.clone(), "other-rail".into()),
                Err(RegistryCommitError::InvalidFrontendLnbProfile { id: alias.id })
            );
            assert!(registry.lnb_for_frontend(alias.id).is_none());
            registry.register_lnb(lnb, "rail".into()).unwrap();
            assert_eq!(
                registry.lnb_physical_key(LnbRuntimeId(3)),
                Some(&key("rail"))
            );
        }
    }

    #[test]
    fn probe_fixed_power_frontend_requires_a_registered_lnb() {
        use crate::diagnostics::StartupDiagnosticRecord;
        for (backend, id, device_path) in [
            (
                FrontendBackendKind::Px4CharDevice,
                1_020_001,
                "/dev/pxmlt5video0",
            ),
            (
                FrontendBackendKind::LinuxDvb,
                2_000_001,
                "/dev/dvb/adapter0/frontend0",
            ),
        ] {
            for profile in [None, Some(LnbRegistryProfile::NoPower)] {
                for system in [FrontendSystem::IsdbS, FrontendSystem::IsdbT] {
                    for topology in [
                        SatellitePowerTopology::InternalFixed15V,
                        SatellitePowerTopology::ExternalOrShared,
                        SatellitePowerTopology::UnknownOrDisabled,
                    ] {
                        let mut probe = available(id, backend, system, device_path, profile);
                        if let FrontendProbeOutcome::Available {
                            satellite_power_topology,
                            ..
                        } = &mut probe
                        {
                            *satellite_power_topology = topology;
                        }
                        let mut service = TunerServiceRuntime::new();
                        let outcome = service.boot_from_probe_results([probe]);
                        let valid = matches!(
                            (system, topology),
                            (
                                FrontendSystem::IsdbS,
                                SatellitePowerTopology::ExternalOrShared
                            ) | (
                                FrontendSystem::IsdbT,
                                SatellitePowerTopology::UnknownOrDisabled
                            )
                        );
                        if valid {
                            assert_eq!(outcome, ServiceBootOutcome::Ready);
                            assert_eq!(service.query().frontend_ids(), [id]);
                        } else {
                            assert_eq!(outcome, ServiceBootOutcome::Degraded);
                            assert!(service.query().frontend_ids().is_empty());
                            assert_eq!(
                                service.diagnostics(),
                                [StartupDiagnosticRecord::capability_suppressed(
                                    backend,
                                    device_path,
                                    CapabilitySuppressionReason::InvalidCapabilityProfile,
                                )]
                            );
                        }
                        assert!(service.query().lnb_ids().is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn probe_lnb_capacity_and_duplicate_candidates_do_not_publish_orphans() {
        use crate::diagnostics::StartupDiagnosticRecord;
        use maleicacid_tuner_hal2_common::ANDROID15_TRM_RESOURCE_ID_MAX;
        let backend = FrontendBackendKind::LinuxDvb;
        let profile = Some(LnbRegistryProfile::EarthPt1FixedLnb);
        let count = ANDROID15_TRM_RESOURCE_ID_MAX + 1;
        let path_name = |i| format!("/dev/dvb/adapter{i}/frontend0");
        let probe = |id, i| available(id, backend, FrontendSystem::IsdbS, &path_name(i), profile);
        let mut service = TunerServiceRuntime::new();
        assert_eq!(
            service.boot_from_probe_results([probe(10_000, 0), probe(10_000, 0), probe(10_001, 1)]),
            ServiceBootOutcome::Degraded
        );
        assert_eq!(service.query().lnb_ids(), [0, 1]);
        assert_eq!(
            service.diagnostics(),
            [StartupDiagnosticRecord::duplicate_frontend_id(
                backend,
                path_name(0)
            )]
        );
        // LNB IDが尽きてから小さなFrontend IDを受ける場合にも、
        // 選抜時にLNBを欠いた候補が残らない。
        let candidates = (0..count).map(|i| probe(10_000 + i, i));
        let probes = candidates.chain(std::iter::once(probe(1, count)));
        let mut service = TunerServiceRuntime::new();
        assert_eq!(
            service.boot_from_probe_results(probes),
            ServiceBootOutcome::Degraded
        );
        assert!(service
            .query()
            .lnb_for_frontend_id(FrontendRuntimeId(1))
            .is_none());
        assert!(service
            .query()
            .frontend_entry(FrontendRuntimeId(1))
            .is_none());
        let frontend_ids = service.query().frontend_ids();
        assert!(!frontend_ids.is_empty());
        assert_eq!(service.query().lnb_ids().len(), frontend_ids.len());
        for id in frontend_ids {
            assert!(service
                .query()
                .lnb_for_frontend_id(FrontendRuntimeId(id))
                .is_some());
        }
        // この件数では後続の選抜抑止診断で先行診断が押し出され得るため、
        // 全候補の診断保持は要求しない。
    }

    #[test]
    fn duplicate_frontend_id_is_diagnostic_not_second_entry() {
        let mut runtime = TunerServiceRuntime::new();
        let outcome = runtime.boot_from_probe_results([
            available(
                2_000_000,
                FrontendBackendKind::LinuxDvb,
                FrontendSystem::IsdbT,
                "/dev/dvb/adapter0/frontend0",
                None,
            ),
            available(
                2_000_000,
                FrontendBackendKind::LinuxDvb,
                FrontendSystem::IsdbT,
                "/dev/dvb/adapter1/frontend0",
                None,
            ),
        ]);

        assert_eq!(outcome, ServiceBootOutcome::Degraded);
        assert_eq!(runtime.registry().frontend_count(), 1);
        assert!(runtime
            .diagnostics()
            .iter()
            .any(|record| record.kind() == StartupDiagnosticKind::DuplicateFrontendId));
    }

    fn configured_playback_dvr(runtime: &mut TunerServiceRuntime, demux_id: i32) -> i32 {
        let dvr = runtime.transact_allocate_dvr_runtime(demux_id).unwrap();
        runtime
            .register_demux_dvr_runtime(
                demux_id,
                dvr.id.0,
                &OpenDvrRequest {
                    kind: DvrOpenKind::Playback,
                    buffer_size: 8192,
                },
                true,
            )
            .unwrap();
        runtime
            .transact_configure_dvr_runtime_request(
                dvr.id.0,
                DvrConfigureRequest {
                    kind: DvrConfigureKind::Playback,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: 0,
                    data_format: DvrDataFormat::Ts,
                    packet_size: 188,
                },
            )
            .unwrap();
        dvr.id.0
    }

    #[test]
    fn playback_dvr_start_is_rejected_while_frontend_is_the_demux_source() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let dvr_id = configured_playback_dvr(&mut runtime, demux.id.0);

        assert!(matches!(
            runtime.transact_start_dvr_runtime(dvr_id),
            Err(HalError::InvalidState { .. })
        ));
        assert!(!runtime
            .registry()
            .demux_runtime(demux.id)
            .unwrap()
            .has_started_playback_dvr());
    }

    #[test]
    fn frontend_bind_is_rejected_until_started_playback_dvr_stops() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let dvr_id = configured_playback_dvr(&mut runtime, demux.id.0);
        runtime.transact_start_dvr_runtime(dvr_id).unwrap();

        assert!(matches!(
            runtime.set_demux_frontend_data_source(demux.id.0, 1_000_000),
            Err(HalError::InvalidState { .. })
        ));
        assert_eq!(runtime.registry().frontend_bound_to_demux(demux.id), None);

        runtime.transact_stop_dvr_runtime(dvr_id).unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        assert_eq!(
            runtime.registry().frontend_bound_to_demux(demux.id),
            Some(FrontendRuntimeId(1_000_000))
        );
    }

    #[test]
    fn demux_frontend_data_source_binds_and_live_sink_reaches_demux_runtime() {
        use std::sync::{Arc, Mutex};

        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        {
            let mut guard = runtime.lock().unwrap();
            guard.boot_from_probe_results([available(
                1_000_000,
                FrontendBackendKind::Px4CharDevice,
                FrontendSystem::IsdbT,
                "/dev/px4video0",
                None,
            )]);
            guard
                .install_filter_event_dispatcher(Arc::new(NoopFilterEventDispatcher))
                .unwrap();
            let demux = guard.transact_allocate_demux_runtime().unwrap();
            let before = guard
                .registry()
                .demux_runtime(demux.id)
                .unwrap()
                .generation();
            guard
                .set_demux_frontend_data_source(demux.id.0, 1_000_000)
                .unwrap();
            let after = guard
                .registry()
                .demux_runtime(demux.id)
                .unwrap()
                .generation();
            assert_eq!(after, before + 1);
            guard
                .set_demux_frontend_data_source(demux.id.0, 1_000_000)
                .unwrap();
            assert_eq!(
                guard
                    .registry()
                    .demux_runtime(demux.id)
                    .unwrap()
                    .generation(),
                after
            );
        }

        let mut packet = [0xffu8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x40;
        packet[2] = 0x00;
        packet[3] = 0x10;
        let mut stream = Vec::new();
        stream.extend_from_slice(&packet);
        stream.extend_from_slice(&packet);
        stream.extend_from_slice(&packet);
        let reader = Box::new(std::io::Cursor::new(stream));
        let mut owner = crate::start_frontend_demux_live_pump_from_reader(
            Arc::clone(&runtime),
            FrontendRuntimeId(1_000_000),
            0,
            reader,
            maleicacid_tuner_hal2_device::FrontendLiveReaderDescriptor::dvb_dvr_device(
                1_000_000,
                FrontendDevicePath::new("/dev/dvb/adapter0/dvr0"),
            ),
        )
        .unwrap();
        let report = {
            let mut completed = None;
            for _ in 0..100 {
                match owner.collect_if_finished() {
                    maleicacid_tuner_hal2_device::FrontendLivePumpJoinOutcome::Running => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    maleicacid_tuner_hal2_device::FrontendLivePumpJoinOutcome::Completed(
                        result,
                    ) => {
                        completed = Some(result);
                        break;
                    }
                }
            }
            completed
                .unwrap_or_else(|| owner.join_after_stop())
                .unwrap()
                .unwrap()
        };
        assert_eq!(report.packets_delivered, 3);
    }

    #[test]
    fn every_binder_adapter_transaction_has_service_runtime_dispatch_target() {
        for plan in AIDL_TRANSACTION_TABLE {
            assert!(dispatch_target_for(plan.transaction()).is_some());
        }
    }

    #[test]
    fn dispatch_target_for_frontend_tune_is_frontend() {
        assert_eq!(
            dispatch_target_for(RuntimeTransactionName::FrontendTuneTxnApply),
            Some(ServiceRuntimeDispatchTarget::Frontend),
        );
    }

    #[test]
    fn command_plan_reaches_service_runtime_dispatch_target() {
        let command_plan = AIDL_TRANSACTION_TABLE
            .iter()
            .copied()
            .find(|plan| plan.transaction() == RuntimeTransactionName::FrontendTuneTxnApply)
            .expect("frontend tune transaction exists");
        let plan =
            RuntimeCommandDispatcher::plan(command_plan, None).expect("dispatch target exists");
        assert_eq!(
            plan.command_plan.transaction(),
            RuntimeTransactionName::FrontendTuneTxnApply
        );
        assert_eq!(plan.target, ServiceRuntimeDispatchTarget::Frontend);
    }

    #[test]
    fn every_runtime_contract_transaction_reaches_service_runtime_dispatch_target() {
        for command_plan in AIDL_TRANSACTION_TABLE {
            assert!(RuntimeCommandDispatcher::plan(*command_plan, None).is_ok());
        }
    }

    #[test]
    fn runtime_object_table_rejects_duplicate_object_id() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        let first = RuntimeObjectEntry {
            last_reference_ended: false,
            object_kind: AidlObjectKind::Frontend,
            object_id: AidlObjectId(10),
            generation: AidlObjectGeneration(1),
            ledger_id: LedgerId(10),
            ledger_generation: LedgerGeneration(1),
            owner: RuntimeOwnerRelation::Root,
            lifecycle: RuntimeObjectLifecycle::Live,
        };
        let second = RuntimeObjectEntry {
            last_reference_ended: false,
            object_kind: AidlObjectKind::Demux,
            ..first.clone()
        };
        table.insert(first).expect("first object insert succeeds");
        let err = table
            .insert(second)
            .expect_err("same object id cannot be reused for another kind");
        assert!(matches!(
            err,
            RuntimeObjectTableError::DuplicateObjectId {
                existing_kind: AidlObjectKind::Frontend,
                attempted_kind: AidlObjectKind::Demux,
                ..
            }
        ));
    }

    #[test]
    fn runtime_object_table_rejects_duplicate_live_runtime_binding() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(100),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(7),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("first wrapper insert succeeds");
        let err = table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(101),
                generation: AidlObjectGeneration(2),
                ledger_id: LedgerId(7),
                ledger_generation: LedgerGeneration(2),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect_err(
                "same runtime demux cannot have two live wrappers without refcount ownership",
            );
        assert!(matches!(
            err,
            RuntimeObjectTableError::DuplicateRuntimeBinding {
                object_kind: AidlObjectKind::Demux,
                runtime_id: LedgerId(7)
            }
        ));
    }

    #[test]
    fn runtime_object_table_reports_generation_mismatch() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(20),
                generation: AidlObjectGeneration(4),
                ledger_id: LedgerId(20),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");
        let err = table
            .entry_checked(AidlObjectId(20), AidlObjectGeneration(5))
            .expect_err("generation mismatch is typed");
        assert!(matches!(
            err,
            RuntimeObjectTableError::GenerationMismatch {
                expected: AidlObjectGeneration(4),
                actual: AidlObjectGeneration(5),
                ..
            }
        ));
    }

    #[test]
    fn closed_runtime_object_rejects_later_public_method_lookup() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{CleanupStep, LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(44),
                generation: AidlObjectGeneration(3),
                ledger_id: LedgerId(44),
                ledger_generation: LedgerGeneration(3),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");
        table
            .begin_close_cascade(
                AidlObjectId(44),
                AidlObjectGeneration(3),
                CleanupStep::StopWorker,
            )
            .expect("begin close succeeds");
        table
            .commit_close_cascade(AidlObjectId(44), AidlObjectGeneration(3))
            .expect("commit close succeeds");
        let err = table
            .entry_for_kind(
                AidlObjectId(44),
                AidlObjectGeneration(3),
                AidlObjectKind::Filter,
            )
            .expect_err("closed object is not live");
        assert!(matches!(
            err,
            RuntimeObjectTableError::InvalidLifecycle {
                lifecycle: RuntimeObjectLifecycle::Closed,
                ..
            }
        ));
    }

    #[test]
    fn runtime_object_table_rejects_child_when_owner_is_missing() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        let err = table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(70),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(70),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Demux {
                    demux: AidlObjectId(7),
                    generation: AidlObjectGeneration(1),
                },
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect_err("child object without live owner must be rejected");
        assert!(matches!(
            err,
            RuntimeObjectTableError::MissingOwner {
                object_id: AidlObjectId(70),
                owner_id: AidlObjectId(7),
                ..
            }
        ));
    }

    #[test]
    fn parent_close_cascades_to_child_object_table_entries() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{CleanupStep, LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Demux,
                object_id: AidlObjectId(80),
                generation: AidlObjectGeneration(1),
                ledger_id: LedgerId(80),
                ledger_generation: LedgerGeneration(1),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("parent insert succeeds");
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Filter,
                object_id: AidlObjectId(81),
                generation: AidlObjectGeneration(2),
                ledger_id: LedgerId(81),
                ledger_generation: LedgerGeneration(2),
                owner: RuntimeOwnerRelation::Demux {
                    demux: AidlObjectId(80),
                    generation: AidlObjectGeneration(1),
                },
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("child insert succeeds");

        table
            .begin_close_cascade(
                AidlObjectId(80),
                AidlObjectGeneration(1),
                CleanupStep::UnregisterRuntime,
            )
            .expect("cascade begin close succeeds");
        assert!(matches!(
            table
                .entry(AidlObjectId(81))
                .expect("child remains tracked")
                .lifecycle,
            RuntimeObjectLifecycle::Closing {
                step: CleanupStep::UnregisterRuntime
            }
        ));
        table
            .commit_close_cascade(AidlObjectId(80), AidlObjectGeneration(1))
            .expect("cascade commit close succeeds");
        let err = table
            .entry_for_kind(
                AidlObjectId(81),
                AidlObjectGeneration(2),
                AidlObjectKind::Filter,
            )
            .expect_err("closed child cannot be used by later public methods");
        assert!(matches!(
            err,
            RuntimeObjectTableError::InvalidLifecycle {
                object_id: AidlObjectId(81),
                lifecycle: RuntimeObjectLifecycle::Closed
            }
        ));
    }

    #[test]
    fn cleanup_failed_runtime_object_can_retry_close() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlObjectGeneration, AidlObjectId, AidlObjectKind,
        };
        use maleicacid_tuner_hal2_resource_ledger::{CleanupStep, LedgerGeneration, LedgerId};

        let mut table = crate::object_table::RuntimeObjectTable::default();
        table
            .insert(RuntimeObjectEntry {
                last_reference_ended: false,
                object_kind: AidlObjectKind::Lnb,
                object_id: AidlObjectId(55),
                generation: AidlObjectGeneration(7),
                ledger_id: LedgerId(55),
                ledger_generation: LedgerGeneration(7),
                owner: RuntimeOwnerRelation::Root,
                lifecycle: RuntimeObjectLifecycle::Live,
            })
            .expect("insert succeeds");
        table
            .begin_close_cascade(
                AidlObjectId(55),
                AidlObjectGeneration(7),
                CleanupStep::StopWorker,
            )
            .expect("begin close succeeds");
        table
            .mark_cleanup_failed_cascade(
                AidlObjectId(55),
                AidlObjectGeneration(7),
                CleanupStep::UnregisterRuntime,
            )
            .expect("mark failed succeeds");
        table
            .begin_close_cascade(
                AidlObjectId(55),
                AidlObjectGeneration(7),
                CleanupStep::UnregisterRuntime,
            )
            .expect("cleanup failed close can be retried");
        table
            .commit_close_cascade(AidlObjectId(55), AidlObjectGeneration(7))
            .expect("retry close commit succeeds");
    }

    fn configured_pes_filter_request() -> OpenFilterRequest {
        OpenFilterRequest {
            open_type: FilterOpenType::TsPes,
            buffer_size: 4096,
            callback_present: false,
        }
    }

    fn configured_pes_filter_config(pid: i32) -> FilterConfig {
        FilterConfig {
            open_type: FilterOpenType::TsPes,
            tpid: pid,
            kind: FilterConfigKind::TsPes(PesSettings {
                stream_id: 0xffff,
                raw: false,
            }),
        }
    }

    fn assert_product_profile_opens_filter_through_demux_use_case(open_type: FilterOpenType) {
        let runtime = Arc::new(Mutex::new(TunerServiceRuntime::new()));
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .unwrap()
        };

        ObjectMethodUseCase::execute_after_live(
            &runtime,
            demux_entry.object_id(),
            demux_entry.generation(),
            AidlObjectKind::Demux,
            || -> Result<_, HalError> {
                let request = OpenFilterRequest {
                    open_type,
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
        .expect("published filter capability must open through the public use-case path");
    }

    #[test]
    fn attach_dvr_filter_maps_non_record_filter_to_invalid_argument() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsRaw,
                    buffer_size: 4096,
                    callback_present: false,
                },
            )
            .unwrap();

        let dvr = runtime.transact_allocate_dvr_runtime(demux.id.0).unwrap();
        runtime
            .register_demux_dvr_runtime(
                demux.id.0,
                dvr.id.0,
                &OpenDvrRequest {
                    kind: DvrOpenKind::Record,
                    buffer_size: 8192,
                },
                true,
            )
            .unwrap();
        runtime
            .transact_configure_dvr_runtime_request(
                dvr.id.0,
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

        let error = runtime
            .transact_attach_dvr_filter(dvr.id, filter.id)
            .unwrap_err();
        assert!(matches!(error, HalError::InvalidArgument { .. }));
    }

    #[test]
    fn product_profile_opens_ts_audio_through_demux_open_filter_use_case() {
        assert_product_profile_opens_filter_through_demux_use_case(FilterOpenType::TsAudio);
    }

    #[test]
    fn product_profile_opens_ts_video_through_demux_open_filter_use_case() {
        assert_product_profile_opens_filter_through_demux_use_case(FilterOpenType::TsVideo);
    }

    #[test]
    fn record_filter_data_size_delay_hint_is_accepted() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsRecord,
                    buffer_size: 4096,
                    callback_present: false,
                },
            )
            .unwrap();

        runtime
            .transact_set_filter_delay_hint_request(
                filter.id.0,
                FilterDelayHintRequest {
                    kind: FilterDelayHintKind::DataSizeDelayBytes,
                    value: 188,
                },
            )
            .unwrap();
    }

    #[test]
    fn multiple_pes_filters_on_one_demux_share_published_capacity() {
        let mut snapshot = CapabilitySnapshot::product_default();
        snapshot.num_pes_filter = 2;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(snapshot),
        ));
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .unwrap()
        };
        let open_pes = || {
            ObjectMethodUseCase::execute_after_live(
                &runtime,
                demux_entry.object_id(),
                demux_entry.generation(),
                AidlObjectKind::Demux,
                || -> Result<_, HalError> {
                    let request = configured_pes_filter_request();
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
        };

        // 同じDemuxで字幕PESと文字スーパーPESを独立Filterとして所有できる。
        let subtitle = open_pes().unwrap();
        let superimpose = open_pes().unwrap();
        assert_ne!(subtitle.filter_id, superimpose.filter_id);
        {
            let mut guard = runtime.lock().unwrap();
            guard
                .transact_configure_filter_runtime_request(
                    subtitle.filter_id,
                    configured_pes_filter_config(304),
                )
                .unwrap();
            guard
                .transact_configure_filter_runtime_request(
                    superimpose.filter_id,
                    configured_pes_filter_config(312),
                )
                .unwrap();
            assert_eq!(
                guard
                    .registry()
                    .filter_open_type_count(FilterOpenType::TsPes)
                    .unwrap(),
                2
            );
        }

        // 同時利用上限を越す3個目は通常の資源拒否を維持する。
        let error = open_pes().unwrap_err();
        assert!(matches!(
            error,
            ObjectMethodUseCaseBuildError::Runtime(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn raw_and_record_filters_share_the_published_ts_filter_capacity() {
        let mut capability_snapshot = CapabilitySnapshot::product_default();
        capability_snapshot.num_ts_filter = 1;
        let runtime = Arc::new(Mutex::new(
            TunerServiceRuntime::from_capability_snapshot_for_test(capability_snapshot),
        ));
        let demux_entry = {
            let mut guard = runtime.lock().unwrap();
            guard
                .root_open_txn()
                .open_root_object(crate::RootOpenRequest::Demux)
                .map(|(entry, _)| entry)
                .unwrap()
        };
        let open_filter = |open_type| {
            ObjectMethodUseCase::execute_after_live(
                &runtime,
                demux_entry.object_id(),
                demux_entry.generation(),
                AidlObjectKind::Demux,
                || -> Result<_, HalError> {
                    let request = OpenFilterRequest {
                        open_type,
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
        };
        open_filter(FilterOpenType::TsRaw).unwrap();
        let error = open_filter(FilterOpenType::TsRecord).unwrap_err();
        assert!(matches!(
            error,
            ObjectMethodUseCaseBuildError::Runtime(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn playback_dvr_filter_link_is_typed_unavailable() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsRecord,
                    buffer_size: 4096,
                    callback_present: false,
                },
            )
            .unwrap();
        let dvr = runtime.transact_allocate_dvr_runtime(demux.id.0).unwrap();
        runtime
            .register_demux_dvr_runtime(
                demux.id.0,
                dvr.id.0,
                &OpenDvrRequest {
                    kind: DvrOpenKind::Playback,
                    buffer_size: 8192,
                },
                true,
            )
            .unwrap();
        runtime
            .transact_configure_dvr_runtime_request(
                dvr.id.0,
                DvrConfigureRequest {
                    kind: DvrConfigureKind::Playback,
                    status_mask: 0,
                    low_threshold_bytes: 0,
                    high_threshold_bytes: 0,
                    data_format: DvrDataFormat::Ts,
                    packet_size: 188,
                },
            )
            .unwrap();

        assert!(matches!(
            runtime.transact_attach_dvr_filter(dvr.id, filter.id),
            Err(HalError::Unsupported(_))
        ));
        assert!(matches!(
            runtime.transact_detach_dvr_filter(dvr.id, filter.id),
            Err(HalError::Unsupported(_))
        ));
    }

    fn scrambled_payload_packet(pid: u16) -> [u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE] {
        let mut packet = [0xffu8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x90;
        packet[4] = 0x00;
        packet
    }

    fn sample_multi2_key(byte: u8) -> Multi2KeyMaterial {
        let mut system_key = [0u8; 32];
        for (i, value) in system_key.iter_mut().enumerate() {
            *value = byte.wrapping_add(i as u8);
        }
        let mut iv = [0u8; 8];
        for (i, value) in iv.iter_mut().enumerate() {
            *value = 0xa0u8.wrapping_add(byte).wrapping_add(i as u8);
        }
        let mut data_key = [0u8; 8];
        for (i, value) in data_key.iter_mut().enumerate() {
            *value = 0x40u8.wrapping_add(byte).wrapping_add((i * 3) as u8);
        }
        Multi2KeyMaterial::new(system_key, iv, data_key)
    }

    fn encrypted_scrambled_payload_packet(
        pid: u16,
        key_slot: &DescramblerKeySlot,
    ) -> [u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE] {
        let mut packet = scrambled_payload_packet(pid);
        packet[3] = 0x10;
        packet[4..12].copy_from_slice(&[0x00, 0x00, 0x01, 0xe0, 0x00, 0x03, 0x80, 0x00]);
        let even_key = key_slot
            .key_for(maleicacid_tuner_hal2_descrambler::KeyParity::Even)
            .expect("test key slot must contain an even key");
        multi2_encrypt_payload(&mut packet[4..], even_key);
        packet[3] = 0x90;
        packet
    }

    #[test]
    fn descrambler_key_clear_without_key_keeps_bound_demux_and_pid_claims() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();

        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();

        runtime
            .set_descrambler_key_token(descrambler.id.0, &[0x00])
            .unwrap();
        let session = runtime
            .registry()
            .descrambler_runtime(descrambler.id)
            .unwrap();
        assert_eq!(session.demux_binding(), Some((demux.id.0, 1)));
        let claim_sets = runtime.registry().resolved_descrambler_claims_for_demux(
            demux.id.0,
            1,
            &crate::descrambler_key_table::DescramblerPacketKeys::default(),
        );
        assert_eq!(claim_sets.len(), 1);
        let (claims, key_slot) = claim_sets.into_iter().next().unwrap().into_parts();
        assert!(key_slot.is_none());
        assert_eq!(claims.len(), 1);
        assert!(!session.is_closed());
    }

    #[test]
    fn descrambler_failed_source_call_consumes_the_one_shot_binding_attempt() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();

        let first = runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, 99_999)
            .unwrap_err();
        assert!(matches!(first, HalError::InvalidArgument { .. }));
        let second = runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap_err();
        assert!(matches!(second, HalError::InvalidState { .. }));
        assert_eq!(
            runtime
                .registry()
                .descrambler_runtime(descrambler.id)
                .unwrap()
                .demux_binding(),
            None
        );
        assert_eq!(
            runtime
                .registry()
                .descrambler_runtime(descrambler.id)
                .unwrap()
                .source_call_failure(),
            Some(crate::descrambler_session::DescramblerSourceCallFailure::InvalidDemuxId)
        );
    }

    #[test]
    fn descrambler_non_void_key_requires_a_live_bound_demux() {
        let mut runtime = TunerServiceRuntime::new();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        let token_bytes = vec![0x40; 8];
        let token = DescramblerKeyToken::try_from_bytes(token_bytes.clone()).unwrap();
        runtime
            .register_descrambler_key_token(token.clone())
            .unwrap();

        let error = runtime
            .set_descrambler_key_token(descrambler.id.0, &token_bytes)
            .unwrap_err();
        assert!(matches!(error, HalError::InvalidState { .. }));
        assert_eq!(
            runtime
                .registry_mut_for_test()
                .descrambler_key_table_mut()
                .refcount_for_test(&token),
            Some(0)
        );
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::SessionClosed,
            )
        }));
    }

    #[test]
    fn descrambler_clear_key_token_release_failure_quarantines_and_fails_api() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        let token_bytes = vec![0x41; 8];
        let token = DescramblerKeyToken::try_from_bytes(token_bytes.clone()).unwrap();
        runtime
            .register_descrambler_key_token(token.clone())
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .set_descrambler_key_token(descrambler.id.0, &token_bytes)
            .unwrap();
        runtime
            .registry_mut_for_test()
            .descrambler_key_table_mut()
            .release(&token)
            .unwrap();

        let error = runtime
            .set_descrambler_key_token(descrambler.id.0, &[0x00])
            .unwrap_err();
        assert!(matches!(error, HalError::Internal { .. }));
        let session = runtime
            .registry()
            .descrambler_runtime(descrambler.id)
            .unwrap();
        assert!(!session.has_key());
        assert!(session.is_quarantined());
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::KeyTokenReleaseFailed,
            )
        }));
    }

    #[test]
    fn descrambler_replace_key_release_failure_quarantines_and_fails_api() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        let old_token_bytes = vec![0x42; 8];
        let old_token = DescramblerKeyToken::try_from_bytes(old_token_bytes.clone()).unwrap();
        let new_token_bytes = vec![0x43; 8];
        let new_token = DescramblerKeyToken::try_from_bytes(new_token_bytes.clone()).unwrap();
        runtime
            .register_descrambler_key_token(old_token.clone())
            .unwrap();
        runtime
            .register_descrambler_key_token(new_token.clone())
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .set_descrambler_key_token(descrambler.id.0, &old_token_bytes)
            .unwrap();
        runtime
            .registry_mut_for_test()
            .descrambler_key_table_mut()
            .release(&old_token)
            .unwrap();

        let error = runtime
            .set_descrambler_key_token(descrambler.id.0, &new_token_bytes)
            .unwrap_err();
        assert!(matches!(error, HalError::Internal { .. }));

        let session = runtime
            .registry()
            .descrambler_runtime(descrambler.id)
            .unwrap();
        assert_eq!(session.key_token(), Some(&new_token));
        assert!(session.is_quarantined());
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::KeyTokenReleaseFailed,
            )
        }));
    }

    #[test]
    fn descrambler_non_null_source_pid_input_range_preserves_diagnostic_phase_and_identity() {
        use maleicacid_tuner_hal2_common::{HalInvalidArgumentKind, HalInvalidStateKind};
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(0x1fff),
            )
            .unwrap();
        for bound in [false, true] {
            let descrambler = runtime
                .descrambler_mutation_context()
                .allocate_descrambler_runtime()
                .unwrap();
            if bound {
                runtime
                    .descrambler_mutation_context()
                    .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
                    .unwrap();
            }
            for (add, phase) in [
                (true, DescramblerDiagnosticPhase::AddPid),
                (false, DescramblerDiagnosticPhase::RemovePid),
            ] {
                for pid in [0x1fff, 0x2000, u16::MAX] {
                    let prior_count = runtime.descrambler_diagnostics().len();
                    let mut transaction = runtime.descrambler_pid_txn();
                    let result = if add {
                        transaction.add_non_null_source(descrambler.id, pid, filter.id)
                    } else {
                        transaction.remove_non_null_source(descrambler.id, pid, filter.id)
                    };
                    if pid == 0x1fff && bound {
                        result.unwrap();
                        assert_eq!(runtime.descrambler_diagnostics().len(), prior_count);
                        continue;
                    }
                    let error = result.unwrap_err();
                    let expected = if pid == 0x1fff {
                        assert!(matches!(
                            error,
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ));
                        DescramblerDiagnosticRecord::PidClaimRejectedWithoutDemux {
                            phase,
                            descrambler_id: descrambler.id.0,
                            pid: DescramblerPidClaim::from_demux_input(0x1fff).unwrap().pid(),
                            filter_id: filter.id.0,
                            error,
                        }
                    } else {
                        assert!(matches!(
                            error,
                            HalError::InvalidArgument {
                                kind: HalInvalidArgumentKind::NumericRange,
                                ..
                            }
                        ));
                        DescramblerDiagnosticRecord::PidClaimRejectedInvalidPidWithoutDemux {
                            phase,
                            descrambler_id: descrambler.id.0,
                            input_pid: pid,
                            filter_id: filter.id.0,
                            error,
                        }
                    };
                    assert_eq!(
                        &runtime.descrambler_diagnostics()[prior_count..],
                        &[expected]
                    );
                }
            }
        }
    }

    #[test]
    fn descrambler_add_pid_rejects_source_filter_from_other_demux() {
        let mut runtime = TunerServiceRuntime::new();
        let owner_demux = runtime.transact_allocate_demux_runtime().unwrap();
        let other_demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(other_demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                other_demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();

        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, owner_demux.id.0)
            .unwrap();
        let err = runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap_err();
        assert!(matches!(
            err,
            maleicacid_tuner_hal2_common::HalError::InvalidArgument { .. }
        ));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_pid_claim_with_demux_matches(
                record,
                DescramblerDiagnosticPhase::AddPid,
                descrambler.id.0,
                owner_demux.id.0,
                200,
                filter.id.0,
            )
        }));
    }

    #[test]
    fn descrambler_add_pid_rejects_pid_claimed_by_other_session() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();

        let first = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        let second = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(first.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(second.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(first.id, 200, filter.id)
            .unwrap();

        let err = runtime
            .descrambler_pid_txn()
            .add_non_null_source(second.id, 200, filter.id)
            .unwrap_err();
        assert!(matches!(
            err,
            maleicacid_tuner_hal2_common::HalError::InvalidState { .. }
        ));
    }

    #[test]
    fn descrambler_set_key_token_records_cas_unavailable_diagnostic() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();

        let err = runtime
            .set_descrambler_key_token(descrambler.id.0, &[1, 2, 3, 4, 5, 6, 7, 8])
            .unwrap_err();

        assert!(matches!(
            err,
            maleicacid_tuner_hal2_common::HalError::InvalidState { .. }
        ));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::CasTokenProducerUnavailable,
            )
        }));
    }

    #[test]
    fn descrambler_set_key_token_rejects_empty_and_invalid_length_tokens() {
        let mut runtime = TunerServiceRuntime::new();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();

        let empty_err = runtime
            .set_descrambler_key_token(descrambler.id.0, &[])
            .unwrap_err();
        assert!(matches!(
            empty_err,
            maleicacid_tuner_hal2_common::HalError::InvalidArgument { .. }
        ));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::KeyTokenEmpty,
            )
        }));

        let invalid_len_err = runtime
            .set_descrambler_key_token(
                descrambler.id.0,
                &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
            )
            .unwrap_err();
        assert!(matches!(
            invalid_len_err,
            maleicacid_tuner_hal2_common::HalError::InvalidArgument { .. }
        ));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::KeyTokenInvalidLength,
            )
        }));
    }

    #[test]
    fn descrambler_set_key_token_rejects_expired_tokens() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        let token_bytes = vec![9, 9, 9, 9, 9, 9, 9, 9];
        let token = DescramblerKeyToken::try_from_bytes(token_bytes.clone()).unwrap();
        runtime
            .register_descrambler_key_token(token.clone())
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .registry_mut_for_test()
            .descrambler_key_table_mut()
            .expire_test_key(&token);

        let err = runtime
            .set_descrambler_key_token(descrambler.id.0, &token_bytes)
            .unwrap_err();
        assert!(matches!(
            err,
            maleicacid_tuner_hal2_common::HalError::InvalidState { .. }
        ));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_set_key_diagnostic_matches(
                record,
                descrambler.id.0,
                DescramblerDiagnosticKind::KeyTokenExpired,
            )
        }));
    }

    #[test]
    fn descrambler_packet_policy_records_keyless_scrambled_diagnostics() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();

        runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &scrambled_payload_packet(200),
                &crate::descrambler_key_table::DescramblerPacketKeys::default(),
            )
            .unwrap();

        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_packet_policy_matches(
                record,
                demux.id.0,
                200,
                DescramblerDiagnosticKind::PacketScrambledWithoutKey,
            )
        }));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_packet_policy_matches(
                record,
                demux.id.0,
                200,
                DescramblerDiagnosticKind::PacketAssemblySuppressed,
            )
        }));
    }

    #[test]
    fn descrambler_packet_path_records_source_filter_generation_mismatch() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();
        // 同一設定はNoopなので、PIDを保ったままPES条件を変えて世代を進める。
        let before = runtime
            .registry()
            .demux_runtime(demux.id)
            .unwrap()
            .filter_snapshot(filter.id.0)
            .unwrap()
            .generation;
        let mut reconfigured = configured_pes_filter_config(200);
        reconfigured.kind = FilterConfigKind::TsPes(PesSettings {
            stream_id: 0xe0,
            raw: false,
        });
        runtime
            .transact_configure_filter_runtime_request(filter.id.0, reconfigured)
            .unwrap();
        assert!(
            runtime
                .registry()
                .demux_runtime(demux.id)
                .unwrap()
                .filter_snapshot(filter.id.0)
                .unwrap()
                .generation
                > before
        );

        runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &scrambled_payload_packet(200),
                &crate::descrambler_key_table::DescramblerPacketKeys::default(),
            )
            .unwrap();

        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_source_filter_validation_matches(
                record,
                demux.id.0,
                200,
                filter.id.0,
                DescramblerDiagnosticKind::PacketSourceFilterGenerationMismatch,
            )
        }));
    }

    #[test]
    fn frontend_drop_history_uses_the_original_validated_header() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let mut packet = scrambled_payload_packet(200);
        packet[1] |= 0x80;
        runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &packet,
                &crate::descrambler_key_table::DescramblerPacketKeys::default(),
            )
            .unwrap();
        let history = runtime.packet_pipeline_diagnostics();
        assert!(history
            .records()
            .iter()
            .any(|record| record.frontend_input.is_some_and(|header| {
                header.tei && header.tsc == packet[3] >> 6 && header.tsc != 0
            })));
    }

    #[test]
    fn descrambler_packet_path_records_source_filter_validation_failure() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(201),
            )
            .unwrap();

        runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &scrambled_payload_packet(200),
                &crate::descrambler_key_table::DescramblerPacketKeys::default(),
            )
            .unwrap();

        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_source_filter_validation_matches(
                record,
                demux.id.0,
                200,
                filter.id.0,
                DescramblerDiagnosticKind::PacketSourceFilterInvalid,
            )
        }));
    }

    #[test]
    fn descrambler_success_feeds_descrambled_packet_to_demux_pipeline() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        runtime.transact_start_filter_runtime(filter.id.0).unwrap();

        let key_slot = DescramblerKeySlot::empty()
            .try_with_even(sample_multi2_key(1))
            .unwrap();
        let token_bytes = vec![0x10; 8];
        let token = DescramblerKeyToken::try_from_bytes(token_bytes.clone()).unwrap();
        runtime
            .registry_mut_for_test()
            .publish_descrambler_key_resolution(
                token.clone(),
                Arc::new(SharedTestKeyReference(Mutex::new(Some(key_slot.clone())))),
            )
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();
        runtime
            .set_descrambler_key_token(descrambler.id.0, &token_bytes)
            .unwrap();

        let requests = runtime
            .registry_mut_for_test()
            .descrambler_key_refresh_requests_for_frontend(FrontendRuntimeId(1_000_000));
        assert_eq!(requests.len(), 1);
        let packet_keys = runtime
            .registry_mut_for_test()
            .snapshot_descrambler_packet_keys(requests);
        let reports = runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &encrypted_scrambled_payload_packet(200, &key_slot),
                &packet_keys,
            )
            .unwrap();
        let report = reports.first().expect("bound demux report exists");

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::PesPayload {
                filter_id: filter.id.0
            }));
        assert!(!report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler));
        assert!(runtime.descrambler_diagnostics().iter().any(|record| {
            descrambler_packet_policy_matches(
                record,
                demux.id.0,
                200,
                DescramblerDiagnosticKind::PacketDescrambled,
            )
        }));

        let mut packet = encrypted_scrambled_payload_packet(200, &key_slot);
        packet[3] = (packet[3] & 0xf0) | 2;
        runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &packet,
                &packet_keys,
            )
            .unwrap();
        let history = runtime.packet_pipeline_diagnostics();
        let record = history
            .records()
            .iter()
            .find(|record| {
                record.demux_id == demux.id.0
                    && matches!(
                        record.diagnostic,
                        PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset { .. }
                    )
            })
            .expect("復号して配送した入力の連続性診断");
        let input = record.frontend_input.expect("復号前の入力ヘッダー");
        assert_eq!(input.pid.to_i32_for_aidl_boundary(), 200);
        assert_eq!((input.cc, input.tei, input.tsc), (2, false, 2));

        // 実frontend入口の復号前後で異なる値を使い、観測の取り違えを検出する。
        use maleicacid_tuner_hal2_demux::{PesDropReason, PesHeaderError, PesPrefixObservation};
        let mut packet = scrambled_payload_packet(200);
        packet[1] |= 0x40;
        packet[3] = 0x13;
        packet[4..14].copy_from_slice(&[0, 0, 2, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
        multi2_encrypt_payload(
            &mut packet[4..],
            key_slot
                .key_for(maleicacid_tuner_hal2_descrambler::KeyParity::Even)
                .unwrap(),
        );
        packet[3] = 0x93;
        let reports = runtime
            .push_frontend_ts_packet_to_bound_demuxes(
                FrontendRuntimeId(1_000_000),
                &packet,
                &packet_keys,
            )
            .unwrap();
        let boundary = reports[0]
            .diagnostics
            .iter()
            .find_map(|diagnostic| match diagnostic {
                PipelineDiagnostic::PesAssemblerDrop {
                    reason: PesDropReason::MalformedPes(PesHeaderError::StartCodePrefix),
                    boundary,
                    ..
                } => *boundary,
                _ => None,
            })
            .expect("復号後のPES破棄境界診断");
        let history = runtime.packet_pipeline_diagnostics();
        let record = history.records().iter().find(|record| matches!(
            record.diagnostic,
            PipelineDiagnostic::PesAssemblerDrop { boundary: Some(observed), .. } if observed == boundary
        )).expect("同じ境界診断の履歴");
        let input = boundary.detected.input;
        let processed = boundary.detected.processed;
        let outer = record.frontend_input.unwrap();
        assert_eq!(boundary.start, Some(boundary.detected));
        assert!(boundary.next_start.is_none());
        assert_eq!(input.tsc, 2);
        assert_eq!(input.clear_start_prefix, PesPrefixObservation::NotExamined);
        assert_eq!(processed.tsc, 0);
        assert_eq!(processed.clear_start_prefix, PesPrefixObservation::Invalid);
        assert_eq!(input.payload_offset, Some(4));
        assert_eq!(processed.payload_offset, input.payload_offset);
        assert_eq!(
            (
                outer.pid,
                outer.cc,
                outer.tei,
                outer.pusi,
                outer.discontinuity,
                outer.tsc
            ),
            (
                input.pid,
                input.cc,
                input.tei,
                input.pusi,
                input.discontinuity,
                input.tsc
            ),
        );
        assert_eq!(input.cc, 3);
        assert_eq!(processed.cc, 3);
        assert_eq!(input.pid, processed.pid);
        assert!(input.pusi && processed.pusi);
    }

    #[test]
    fn live_reader_skips_detached_and_fenced_packets_but_delivers_after_rebind() {
        use std::io::{self, Read};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;

        struct DispatchCount(Arc<AtomicUsize>);
        impl FilterEventDispatcher for DispatchCount {
            fn wake(&self) -> Result<(), HalError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }

            fn dispatch(
                &self,
                _: &Arc<Mutex<TunerServiceRuntime>>,
                _: Vec<FilterEventDeliverySnapshot>,
            ) -> Result<(), HalError> {
                Ok(())
            }
        }

        struct GatedReader {
            entered: mpsc::Sender<()>,
            packets: mpsc::Receiver<io::Result<Vec<u8>>>,
        }
        impl Read for GatedReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.entered.send(()).map_err(io::Error::other)?;
                let bytes = self
                    .packets
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .map_err(io::Error::other)??;
                buffer[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
        }
        let frontend_id = 1_000_000;
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            frontend_id,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let wakes = Arc::new(AtomicUsize::new(0));
        runtime
            .install_filter_event_dispatcher(Arc::new(DispatchCount(Arc::clone(&wakes))))
            .unwrap();
        let initial_demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(initial_demux.id.0, frontend_id)
            .unwrap();
        let kind = maleicacid_tuner_hal2_device::FrontendWorkerKind::Tune;
        let generation = runtime
            .frontend_txn()
            .prepare_frontend_worker_generation(FrontendRuntimeId(frontend_id), kind)
            .unwrap();
        commit_frontend_worker_fixture(
            &mut runtime,
            frontend_id,
            generation,
            kind,
            isdbt_request(473_142_857),
        )
        .unwrap();
        let descriptor = runtime
            .query()
            .frontend_live_reader_descriptor_for_live_pump(FrontendRuntimeId(frontend_id))
            .unwrap()
            .unwrap();
        // descriptor取得後・pump生成前の最後のDemux切断。
        runtime
            .transact_unregister_demux_runtime(initial_demux.id.0)
            .unwrap();
        let runtime = Arc::new(Mutex::new(runtime));
        let (entered, waiting) = mpsc::channel();
        let (send, packets) = mpsc::channel();
        let mut owner = start_frontend_demux_live_pump_from_reader(
            Arc::clone(&runtime),
            FrontendRuntimeId(frontend_id),
            generation,
            Box::new(GatedReader { entered, packets }),
            descriptor.clone(),
        )
        .unwrap();
        let next_read = || {
            waiting
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
        };
        let packet = |counter: u8| {
            let mut packet = [0xff; maleicacid_tuner_hal2_common::TS_PACKET_SIZE];
            packet[0] = 0x47;
            packet[1] = 0;
            packet[2] = 200;
            packet[3] = 0x10 | counter;
            packet
        };
        let batch = (0..3).flat_map(packet).collect::<Vec<_>>();
        next_read();
        send.send(Ok(batch.clone())).unwrap();
        next_read();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);

        let demux = {
            let mut guard = runtime.lock().unwrap();
            let demux = guard.transact_allocate_demux_runtime().unwrap();
            guard
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();
            demux
        };
        send.send(Ok(batch.clone())).unwrap();
        next_read();
        assert_eq!(wakes.load(Ordering::Relaxed), 3);

        // readに入ったまま最後のDemuxを切断してもpumpは停止失敗にならない。
        runtime
            .lock()
            .unwrap()
            .transact_unregister_demux_runtime(demux.id.0)
            .unwrap();
        send.send(Ok(batch.clone())).unwrap();
        next_read();
        assert_eq!(wakes.load(Ordering::Relaxed), 3);

        {
            let mut guard = runtime.lock().unwrap();
            let demux = guard.transact_allocate_demux_runtime().unwrap();
            guard
                .set_demux_frontend_data_source(demux.id.0, frontend_id)
                .unwrap();
            guard
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                )
                .unwrap();
            guard
                .frontend_txn()
                .commit_frontend_tune_after_fence(
                    FrontendRuntimeId(frontend_id),
                    generation + 1,
                    isdbt_request(473_142_857),
                )
                .unwrap();
        }
        // 旧readの戻りは新しいDemux/世代へ流さない。
        send.send(Ok(batch.clone())).unwrap();
        next_read();
        assert_eq!(wakes.load(Ordering::Relaxed), 3);
        send.send(Ok(Vec::new())).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let report = loop {
            match owner.collect_if_finished() {
                maleicacid_tuner_hal2_device::FrontendLivePumpJoinOutcome::Running => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
                maleicacid_tuner_hal2_device::FrontendLivePumpJoinOutcome::Completed(result) => {
                    break result.unwrap().unwrap()
                }
            }
        };
        assert!(report.reached_eof);
        let mut current = FrontendDemuxPacketSink::new(
            Arc::clone(&runtime),
            FrontendRuntimeId(frontend_id),
            generation + 1,
            Arc::new(DispatchCount(Arc::clone(&wakes))),
        );
        maleicacid_tuner_hal2_device::FrontendLivePacketSink::deliver_ts_packet(
            &mut current,
            &packet(0),
        )
        .unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn frontend_sink_observes_shared_slot_invalidation_without_rebinding() {
        let mut runtime = TunerServiceRuntime::new();
        runtime.boot_from_probe_results([available(
            1_000_000,
            FrontendBackendKind::Px4CharDevice,
            FrontendSystem::IsdbT,
            "/dev/px4video0",
            None,
        )]);
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        runtime
            .set_demux_frontend_data_source(demux.id.0, 1_000_000)
            .unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        runtime.transact_start_filter_runtime(filter.id.0).unwrap();

        let current_key_slot = DescramblerKeySlot::empty()
            .try_with_even(sample_multi2_key(7))
            .unwrap();
        let token_bytes = vec![0x10; 16];
        let token = DescramblerKeyToken::try_from_bytes(token_bytes.clone()).unwrap();
        let reference = Arc::new(SharedTestKeyReference(Mutex::new(Some(
            current_key_slot.clone(),
        ))));
        runtime
            .registry_mut_for_test()
            .publish_descrambler_key_resolution(token, reference.clone())
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();
        runtime
            .set_descrambler_key_token(descrambler.id.0, &token_bytes)
            .unwrap();

        let encrypted = encrypted_scrambled_payload_packet(200, &current_key_slot);
        let runtime = Arc::new(Mutex::new(runtime));
        let mut sink = FrontendDemuxPacketSink::new(
            Arc::clone(&runtime),
            FrontendRuntimeId(1_000_000),
            0,
            Arc::new(NoopFilterEventDispatcher),
        );

        maleicacid_tuner_hal2_device::FrontendLivePacketSink::deliver_ts_packet(
            &mut sink, &encrypted,
        )
        .unwrap();
        let descrambled_count = runtime
            .lock()
            .unwrap()
            .descrambler_diagnostics()
            .iter()
            .filter(|record| {
                descrambler_packet_policy_matches(
                    record,
                    demux.id.0,
                    200,
                    DescramblerDiagnosticKind::PacketDescrambled,
                )
            })
            .count();
        assert_eq!(descrambled_count, 1);
        *reference.0.lock().unwrap() = None;

        maleicacid_tuner_hal2_device::FrontendLivePacketSink::deliver_ts_packet(
            &mut sink, &encrypted,
        )
        .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .descrambler_diagnostics()
            .iter()
            .any(|record| {
                descrambler_packet_policy_matches(
                    record,
                    demux.id.0,
                    200,
                    DescramblerDiagnosticKind::PacketScrambledWithoutKey,
                )
            }));
    }

    #[test]
    fn demux_owner_loss_cleans_bound_descrambler_session() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();
        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();

        assert!(runtime
            .transact_unregister_demux_runtime(demux.id.0)
            .unwrap()
            .is_some());

        let session = runtime
            .registry()
            .descrambler_runtime(descrambler.id)
            .unwrap();
        assert!(session.is_closed());
        assert_eq!(session.demux_binding(), None);
        assert!(!session.has_key());
    }

    #[test]
    fn descrambler_remove_pid_rejects_stale_source_filter_generation() {
        let mut runtime = TunerServiceRuntime::new();
        let demux = runtime.transact_allocate_demux_runtime().unwrap();
        let filter = runtime
            .transact_allocate_filter_runtime(demux.id.0)
            .unwrap();
        runtime
            .register_demux_filter_runtime(
                demux.id.0,
                filter.id.0,
                &configured_pes_filter_request(),
            )
            .unwrap();
        runtime
            .transact_configure_filter_runtime_request(
                filter.id.0,
                configured_pes_filter_config(200),
            )
            .unwrap();

        let descrambler = runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .unwrap();
        runtime
            .descrambler_mutation_context()
            .set_descrambler_demux_source(descrambler.id.0, demux.id.0)
            .unwrap();
        runtime
            .descrambler_pid_txn()
            .add_non_null_source(descrambler.id, 200, filter.id)
            .unwrap();
        // 同一設定はNoopなので、PIDを保ったままPES条件を変えて世代を進める。
        let before = runtime
            .registry()
            .demux_runtime(demux.id)
            .unwrap()
            .filter_snapshot(filter.id.0)
            .unwrap()
            .generation;
        let mut reconfigured = configured_pes_filter_config(200);
        reconfigured.kind = FilterConfigKind::TsPes(PesSettings {
            stream_id: 0xe0,
            raw: false,
        });
        runtime
            .transact_configure_filter_runtime_request(filter.id.0, reconfigured)
            .unwrap();
        assert!(
            runtime
                .registry()
                .demux_runtime(demux.id)
                .unwrap()
                .filter_snapshot(filter.id.0)
                .unwrap()
                .generation
                > before
        );

        let err = runtime
            .descrambler_pid_txn()
            .remove_non_null_source(descrambler.id, 200, filter.id)
            .unwrap_err();
        assert!(matches!(
            err,
            maleicacid_tuner_hal2_common::HalError::InvalidState { .. }
        ));
    }
}

// ホスト試験ではmemfdで割当て寿命を検証する。DMAヒープ・実機共有の証明にはしない。
// Androidの単体試験は実際のネイティブ実装をリンクする。
#[cfg(all(test, not(target_os = "android")))]
#[no_mangle]
extern "C" fn tuner_dmabuf_heap_alloc_system(len: usize) -> i32 {
    use std::os::fd::{FromRawFd, IntoRawFd};

    extern "C" {
        fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> i32;
    }
    // SAFETY: 固定名はNUL終端され、呼出し中は有効なポインタである。
    let fd = unsafe { memfd_create(b"tuner_service_runtime_av_test\0".as_ptr().cast(), 0) };
    if fd < 0 {
        return fd;
    }
    // SAFETY: fdは直前のmemfd_createが生成した未移譲の所有fdである。
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    if file.set_len(len as u64).is_err() {
        return -1;
    }
    file.into_raw_fd()
}
