#![cfg(all(test, issuer_probe))]

// 本体の兄弟モジュールからの操作を検査するため、同じクレートでコンパイルする。
include!("../../../service_runtime/src/lib.rs");

mod construction {
    use crate::boot::lnb_txn::lnb_control_txn::{CompletedLnbControlTxn, PreparedLnbControlTxn};
    use crate::boot::lnb_txn::{ExecutedLnbLifecycleClose, PreparedLnbLifecycleClose};
    use crate::frontend_ops::{
        CommittedScanContinuation, FixedPowerReleaseAction, FixedPowerReleaseUpdate,
        LockedScanReplacement, ReservedFixedPowerBegin,
    };
    use crate::object_close_txn::ObjectCleanupExecutionFence;
    use crate::object_close_txn::{
        CloseCleanupAttemptCompletion, CloseCleanupAuthority, ObjectArtifactCleanupCommand,
        ObjectCloseCleanupAttempt, ObjectCloseUseCasePlan, ObjectDropLeakQuarantinePlan,
        ObjectRuntimeCleanupCommand, QuarantineCleanupReport,
    };
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use crate::registry::FrontendRuntimeId;
    use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;

    fn forbidden_lnb_preparation(prepared: PreparedLnbControlTxn) {
        let _ = PreparedLnbControlTxn {
            reuse_confirmed_voltage: true,
            ..prepared
        };
    }

    fn forbidden_lnb_completion(completed: CompletedLnbControlTxn) {
        let _ = CompletedLnbControlTxn { ..completed };
    }

    fn forbidden_close_preparation(prepared: PreparedLnbLifecycleClose) {
        let _ = PreparedLnbLifecycleClose { ..prepared };
    }

    fn forbidden_close_completion(completed: ExecutedLnbLifecycleClose) {
        let _ = ExecutedLnbLifecycleClose { ..completed };
    }

    fn forbidden_update(id: FrontendRuntimeId, lease: FixedPowerLeaseIdentity) {
        let update = FixedPowerReleaseUpdate {
            id,
            lease,
            generation: 1,
            action: FixedPowerReleaseAction::Terminal,
        };
        // 受取側のモジュールは正規の票を消費できる。
        let _ = update.into_parts();
    }

    fn forbidden_continuation(prepared: CommittedScanContinuation) {
        let _ = CommittedScanContinuation { ..prepared };
    }

    fn forbidden_scan_origin(prepared: LockedScanReplacement<'_>) {
        let _ = LockedScanReplacement { ..prepared };
    }

    fn forbidden_fixed_power_begin(prepared: ReservedFixedPowerBegin) {
        let _ = ReservedFixedPowerBegin { ..prepared };
    }

    fn forbidden_domain_command(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectDomainCleanupCommand {
            fence,
            cleanup_kind: ObjectDomainCleanupKind::Lnb,
        };
    }

    fn forbidden_artifact_cleanup_command_construction(value: ObjectArtifactCleanupCommand) {
        let _ = ObjectArtifactCleanupCommand { ..value };
    }

    fn forbidden_runtime_cleanup_command_construction(value: ObjectRuntimeCleanupCommand) {
        let _ = ObjectRuntimeCleanupCommand { ..value };
    }

    fn forbidden_close_cleanup_authority_construction(value: CloseCleanupAuthority) {
        let _ = CloseCleanupAuthority { ..value };
    }

    fn forbidden_close_use_case_plan_construction(value: ObjectCloseUseCasePlan) {
        let _ = ObjectCloseUseCasePlan { ..value };
    }

    fn forbidden_close_cleanup_attempt_construction(value: ObjectCloseCleanupAttempt) {
        let _ = ObjectCloseCleanupAttempt { ..value };
    }

    fn forbidden_drop_leak_quarantine_plan_construction(value: ObjectDropLeakQuarantinePlan) {
        let _ = ObjectDropLeakQuarantinePlan { ..value };
    }

    fn forbidden_close_attempt_completion_construction(value: CloseCleanupAttemptCompletion) {
        let _ = CloseCleanupAttemptCompletion { ..value };
    }

    fn forbidden_quarantine_cleanup_report_construction(value: QuarantineCleanupReport) {
        let _ = QuarantineCleanupReport { ..value };
    }
}

mod retention {
    #[deny(unused_must_use)]
    fn forbidden_fixed_power_retention_discard(registry: &mut crate::registry::RuntimeRegistry) {
        registry
            .retain_frontend_fixed_power_lease(
                crate::registry::FrontendRuntimeId(1),
                crate::registry::LnbRuntimeId(2),
            )
            .unwrap();
    }
}

mod callback_delivery {
    use crate::{FilterCallbackDeliveryPermit, FilterEventDeliverySnapshot};
    use maleicacid_tuner_hal2_demux::FilterCallbackPermit;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId};

    fn forbidden_callback(
        gate: FilterCallbackPermit,
        origin: crate::registry::CallbackSnapshotOrigin,
    ) {
        let _ = FilterCallbackDeliveryPermit {
            origin,
            gate,
            object_id: AidlObjectId(1),
            object_generation: AidlObjectGeneration(1),
            filter_id: 1,
        };
    }

    fn forbidden_snapshot() {
        let _ = FilterEventDeliverySnapshot {
            origin: None,
            object_id: AidlObjectId(1),
            generation: AidlObjectGeneration(1),
            filter_id: 1,
            delivery_generation: 1,
            // コンパイル による型検査専用で、関数は実行されない。
            delivery: unreachable!(),
        };
    }
}
