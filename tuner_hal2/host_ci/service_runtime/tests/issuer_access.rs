#![cfg(all(test, issuer_probe))]

// 本体の兄弟モジュールからの操作を検査するため、同じクレートでコンパイルする。
include!("../../../service_runtime/src/lib.rs");

mod methods {
    use crate::frontend_ops::FrontendTuneScanTxn;
    use crate::object_close_txn::{
        ObjectArtifactCleanupCommand, ObjectArtifactCleanupKind, ObjectCleanupExecutionFence,
        ObjectRuntimeCleanupCommand,
    };
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use crate::object_table::RuntimeObjectTable;
    use crate::RuntimeObjectEntry;
    use maleicacid_tuner_hal2_domain_request::{
        AidlObjectGeneration, AidlObjectId, AidlObjectKind,
    };
    use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

    fn forbidden_separate_terminal_result(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        terminal: &maleicacid_tuner_hal2_device::FrontendWorkerTerminal<'_>,
        event: crate::frontend_ops::FrontendWorkerTerminalEvent,
    ) {
        let _ = FrontendTuneScanTxn::accept_worker_terminal_from_worker(runtime, event, terminal);
    }

    fn forbidden_fixed_power_reservation(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        reservation: maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation,
    ) {
        let _ = crate::frontend_ops::FrontendFixedPowerPreparation::reserved(runtime, reservation);
    }

    fn forbidden_root_rollback(
        runtime: &mut crate::TunerServiceRuntime,
        entry: RuntimeObjectEntry,
    ) {
        let _ = runtime.root_open_txn().rollback_prepared_entry(entry);
    }

    fn forbidden_root(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectDomainCleanupCommand::for_root(fence, AidlObjectKind::Lnb);
    }

    fn forbidden_fence(table: &RuntimeObjectTable) {
        let _ =
            ObjectCleanupExecutionFence::new(table, AidlObjectId(1), AidlObjectGeneration(1), None);
    }

    fn forbidden_owner_loss_list(table: &mut RuntimeObjectTable) {
        let root = AidlObjectId(1);
        let generation = AidlObjectGeneration(1);
        let arbitrary_lnbs = [(AidlObjectId(2), generation)];
        let _ = table.begin_close_cascade_with_owned_lnbs(
            root,
            generation,
            CleanupStep::StopWorker,
            &arbitrary_lnbs,
        );
        let _ = table.begin_quarantine_cleanup_with_owned_lnbs(root, generation, &arbitrary_lnbs);
    }

    fn forbidden_verified_registration(
        registry: &mut crate::registry::RuntimeRegistry,
        frontend: crate::registry::FrontendRegistryEntry,
        lnb: crate::registry::LnbRegistryEntry,
        key: maleicacid_tuner_hal2_common::LnbPhysicalRailKey,
    ) {
        let _ = registry.register_verified_frontend(frontend, None);
        let _ = registry.register_verified_lnb(lnb, key);
    }

    fn forbidden_raw_assignment_registry(registry: &mut crate::registry::RuntimeRegistry) {
        use crate::registry::{FrontendLnbRelationTxn, FrontendRuntimeId, LnbRuntimeId};
        let _ = FrontendLnbRelationTxn::commit(registry, FrontendRuntimeId(1), LnbRuntimeId(10001));
        FrontendLnbRelationTxn::release(registry, FrontendRuntimeId(1));
    }

    fn forbidden_drop(table: &RuntimeObjectTable) {
        let _ = ObjectDomainCleanupCommand::new(
            table,
            AidlObjectId(1),
            AidlObjectGeneration(1),
            ObjectDomainCleanupKind::LnbDropLeakRecord,
        );
    }

    fn forbidden_runtime_cleanup(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectRuntimeCleanupCommand::new(Vec::new(), fence);
    }

    fn forbidden_artifact_cleanup(fence: ObjectCleanupExecutionFence) {
        // 対象を取得できても別モジュールから実行票を発行できないことを確認する。
        fn unavailable<T>() -> T {
            loop {}
        }
        let _ = ObjectArtifactCleanupCommand::new(unavailable(), fence);
    }

    fn forbidden_artifact_target(entry: &RuntimeObjectEntry) {
        let _ = crate::object_close_txn::ObjectArtifactCleanupTarget::new(
            ObjectArtifactCleanupKind::OwnerCallbackRegistration,
            entry,
        );
    }
}

mod access {
    use crate::boot::lnb_txn::lnb_control_txn::{CompletedLnbControlTxn, PreparedLnbControlTxn};
    use crate::boot::lnb_txn::ExecutedLnbLifecycleClose;
    use crate::object_close_txn::{
        CloseCleanupAttemptCompletion, CloseCleanupAuthority, ObjectArtifactCleanupCommand,
        ObjectCloseCleanupAttempt, ObjectCloseUseCasePlan, ObjectDropLeakQuarantinePlan,
        ObjectRuntimeCleanupCommand, QuarantineCleanupReport,
    };
    use maleicacid_tuner_hal2_domain_request::AidlObjectGeneration;
    use maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome;

    fn forbidden_frontend_replacement(
        prepared: crate::frontend_worker_txn::PreparedFrontendReplacement,
    ) {
        let _ = crate::frontend_worker_txn::PreparedFrontendReplacement { ..prepared };
    }

    fn forbidden_lnb_reuse_write(mut prepared: PreparedLnbControlTxn) {
        prepared.reuse_confirmed_voltage = true;
    }
    fn forbidden_lnb_result_write(mut completed: CompletedLnbControlTxn) {
        completed.backend_result = LnbBackendApplyOutcome::Applied;
    }
    fn forbidden_close_result_write(mut completed: ExecutedLnbLifecycleClose) {
        completed.backend_result = LnbBackendApplyOutcome::Applied;
    }
    fn forbidden_lnb_raw_adapter(
        registry: &crate::registry::RuntimeRegistry,
        permit: &crate::registry::LnbPhysicalIoPermit<'_>,
    ) {
        use crate::boot::lnb_txn::lnb_backend_adapter::{
            ServiceRuntimeLnbBackendSnapshot, ServiceRuntimeLnbProfileAdapter,
        };
        let id = crate::registry::LnbRuntimeId(10001);
        let snapshot = ServiceRuntimeLnbBackendSnapshot::new(registry, id).unwrap();
        let mut adapter = ServiceRuntimeLnbProfileAdapter::new(snapshot, permit).unwrap();
        adapter.apply_lnb_state(id, maleicacid_tuner_hal2_lnb::LnbElectricalState::safe());
    }

    fn forbidden_artifact_cleanup_command_write(mut command: ObjectArtifactCleanupCommand) {
        command.target.generation = AidlObjectGeneration(2);
    }

    fn forbidden_runtime_cleanup_command_write(mut command: ObjectRuntimeCleanupCommand) {
        command.entries.clear();
    }

    fn forbidden_close_cleanup_authority_write(mut command: CloseCleanupAuthority) {
        command.generation = AidlObjectGeneration(2);
    }

    fn forbidden_close_use_case_plan_write(mut command: ObjectCloseUseCasePlan) {
        command.cascade_entries.clear();
    }

    fn forbidden_close_cleanup_attempt_write(mut command: ObjectCloseCleanupAttempt) {
        command.cascade_entries.clear();
    }

    fn forbidden_drop_leak_quarantine_plan_write(mut command: ObjectDropLeakQuarantinePlan) {
        command.cascade_entries.clear();
    }

    fn forbidden_close_attempt_completion_write(mut command: CloseCleanupAttemptCompletion) {
        command.cleanup_result = Ok(());
    }

    fn forbidden_quarantine_cleanup_report_write(mut command: QuarantineCleanupReport) {
        command.report = crate::ObjectCleanupExecutionReport::new();
    }
}
