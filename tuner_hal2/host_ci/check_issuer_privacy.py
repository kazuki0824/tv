"""実際の発行票の型を使い、同一crate内からの不正な構築が拒否されることを確認する。"""
from collections import Counter
import json
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
import sys

HOST_CI = Path(__file__).resolve().parent
SERVICE_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::frontend_ops::{
        CommittedScanContinuation, FixedPowerReleaseAction, FixedPowerReleaseUpdate,
        ReservedFixedPowerBegin, LockedScanReplacement,
    };
    use crate::registry::FrontendRuntimeId;
    use crate::boot::lnb_txn::{
        PreparedLnbLifecycleClose, ExecutedLnbLifecycleClose,
    };
    use crate::boot::lnb_txn::lnb_control_txn::{
        CompletedLnbControlTxn, PreparedLnbControlTxn,
    };
    use crate::object_close_txn::ObjectCleanupExecutionFence;
    use crate::object_close_txn::{
        ObjectArtifactCleanupCommand, ObjectRuntimeCleanupCommand, CloseCleanupAuthority,
        ObjectCloseUseCasePlan, ObjectCloseCleanupAttempt, ObjectDropLeakQuarantinePlan,
        CloseCleanupAttemptCompletion, QuarantineCleanupReport,
    };
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use maleicacid_tuner_hal2_domain_request::AidlObjectKind;
    use crate::{FilterCallbackDeliveryPermit, FilterEventDeliverySnapshot};
    use maleicacid_tuner_hal2_demux::FilterCallbackPermit;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
    use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;

    fn forbidden_lnb_preparation(prepared: PreparedLnbControlTxn) {
        let _ = PreparedLnbControlTxn { reuse_confirmed_voltage: true, ..prepared };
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
            id, lease, generation: 1, action: FixedPowerReleaseAction::Terminal,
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

    fn forbidden_callback(gate: FilterCallbackPermit, origin: crate::registry::CallbackSnapshotOrigin) {
        let _ = FilterCallbackDeliveryPermit {
            origin, gate, object_id: AidlObjectId(1), object_generation: AidlObjectGeneration(1), filter_id: 1,
        };
    }

    fn forbidden_snapshot() {
        let _ = FilterEventDeliverySnapshot {
            origin: None,
            object_id: AidlObjectId(1), generation: AidlObjectGeneration(1), filter_id: 1,
            delivery_generation: 1,
            // cargo check --tests による型検査専用で、関数は実行されない。
            delivery: unreachable!(),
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
"""


DEMUX_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::{DemuxRuntimeRollbackToken, FilterCallbackAdmission, FilterCallbackEvent, FilterCallbackOrder, FilterCallbackPermit, FilterCallbackStart, FilterStatusEvent};

    fn forbidden_rollback(token: DemuxRuntimeRollbackToken) {
        let _ = DemuxRuntimeRollbackToken { ..token };
    }

    fn forbidden_admission() {
        let _ = FilterCallbackAdmission {
            delivery_generation: 1, start_id: Some(1), order: 1, revision: 0, media_terminal: None,
            // cargo check --tests による型検査専用で、関数は実行されない。
            inner: unreachable!(),
        };
    }

    fn forbidden_order() {
        let _ = FilterCallbackOrder {
            filter_id: 1, event: FilterCallbackEvent::Status(FilterStatusEvent::DataReady),
            // cargo check --tests による型検査専用で、関数は実行されない。
            key: unreachable!(),
        };
    }

    fn forbidden_start() {
        let _ = FilterCallbackStart {
            generation: 1, sequence: 1, revision: 0, filter_id: 1, start_id: 1,
            // cargo check --tests による型検査専用で、関数は実行されない。
            gate: unreachable!(),
        };
    }

    fn forbidden_permit() {
        let _ = FilterCallbackPermit {
            delivery_generation: 1, start_id: Some(1), order: 1, revision: 0, media_terminal: None,
            // cargo check --tests による型検査専用で、関数は実行されない。
            kind: unreachable!(), started: true, committed: false,
            // cargo check --tests による型検査専用で、関数は実行されない。
            inner: unreachable!(),
        };
    }
}
"""


# runtime配下のpeer moduleでも関係の状態を直接構築できない。
RELATION_PROBE = r"""
#[cfg(test)]
mod record_relation_privacy_probe {
    use super::demux::{PreparedStreamBoundary, RecordDvrFilterRelationTxn};
    use super::source_boundary::PreparedSourceRelationMutation;

    fn forbidden_owner(owner: RecordDvrFilterRelationTxn) {
        let _ = RecordDvrFilterRelationTxn { ..owner };
    }

    fn forbidden_stream(prepared: PreparedStreamBoundary) {
        let _ = PreparedStreamBoundary { ..prepared };
    }

    fn forbidden_source(prepared: PreparedSourceRelationMutation) {
        let _ = PreparedSourceRelationMutation { ..prepared };
    }
}
"""


# Demuxのprivate型はpeer moduleへ公開しない。E0603の検査をE0451から分離する。
DEMUX_CLEANUP_PROBE = r"""
#[cfg(test)]
mod cleanup_authority_privacy_probe {
    use super::demux::{
        CommittedDvrQueueCleanup, CommittedFilterQueueCleanup, DvrQueueCleanupPlan,
        FilterQueueCleanupPlan, PreparedDvrFilterRelation,
    };

    fn forbidden_prepared_relation(prepared: PreparedDvrFilterRelation) {
        let _ = PreparedDvrFilterRelation { ..prepared };
    }

    fn forbidden_filter_plan(plan: FilterQueueCleanupPlan) {
        let _ = FilterQueueCleanupPlan { ..plan };
    }

    fn forbidden_filter_completion(committed: CommittedFilterQueueCleanup) {
        let _ = CommittedFilterQueueCleanup { ..committed };
    }

    fn forbidden_dvr_plan(plan: DvrQueueCleanupPlan) {
        let _ = DvrQueueCleanupPlan { ..plan };
    }

    fn forbidden_dvr_completion(committed: CommittedDvrQueueCleanup) {
        let _ = CommittedDvrQueueCleanup { ..committed };
    }
}
"""


# E0624を含むコンパイルでは後段のE0451が出ないため、構築入口の検査を分ける。
METHOD_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::object_close_txn::{
        ObjectCleanupExecutionFence, ObjectArtifactCleanupCommand, ObjectArtifactCleanupKind,
        ObjectRuntimeCleanupCommand,
    };
    use crate::RuntimeObjectEntry;
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use crate::object_table::RuntimeObjectTable;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};
    use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

    fn forbidden_fixed_power_reservation(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        reservation: maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation,
    ) {
        let _ = crate::frontend_ops::FrontendFixedPowerPreparation::reserved(runtime, reservation);
    }

    fn forbidden_root_rollback(runtime: &mut crate::TunerServiceRuntime, entry: RuntimeObjectEntry) {
        let _ = runtime.root_open_txn().rollback_prepared_entry(entry);
    }

    fn forbidden_root(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectDomainCleanupCommand::for_root(fence, AidlObjectKind::Lnb);
    }

    fn forbidden_fence(table: &RuntimeObjectTable) {
        let _ = ObjectCleanupExecutionFence::new(
            table, AidlObjectId(1), AidlObjectGeneration(1), None,
        );
    }

    fn forbidden_owner_loss_list(table: &mut RuntimeObjectTable) {
        let root = AidlObjectId(1);
        let generation = AidlObjectGeneration(1);
        let arbitrary_lnbs = [(AidlObjectId(2), generation)];
        let _ = table.begin_close_cascade_with_owned_lnbs(
            root, generation, CleanupStep::StopWorker, &arbitrary_lnbs,
        );
        let _ = table.begin_quarantine_cleanup_with_owned_lnbs(
            root, generation, &arbitrary_lnbs,
        );
    }

    fn forbidden_separate_terminal_result(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        terminal: &maleicacid_tuner_hal2_device::FrontendWorkerTerminal<'_>,
        event: crate::frontend_ops::FrontendWorkerTerminalEvent,
    ) {
        let _ = crate::frontend_ops::FrontendTuneScanTxn::accept_worker_terminal_from_worker(runtime, event, terminal);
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
            table, AidlObjectId(1), AidlObjectGeneration(1),
            ObjectDomainCleanupKind::LnbDropLeakRecord,
        );
    }

    fn forbidden_runtime_cleanup(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectRuntimeCleanupCommand::new(
            Vec::new(), fence,
        );
    }

    fn forbidden_artifact_cleanup(fence: ObjectCleanupExecutionFence) {
        // targetの値が存在してもpeer moduleには実行票の発行を許可しない。
        fn unavailable<T>() -> T { loop {} }
        let _ = ObjectArtifactCleanupCommand::new(unavailable(), fence);
    }

    fn forbidden_artifact_target(entry: &RuntimeObjectEntry) {
        let _ = crate::object_close_txn::ObjectArtifactCleanupTarget::new(
            ObjectArtifactCleanupKind::OwnerCallbackRegistration, entry,
        );
    }
}
"""


ACCESS_PROBE = r"""
#[cfg(test)]
mod issuer_access_privacy_probe {
    use crate::boot::lnb_txn::ExecutedLnbLifecycleClose;
    use crate::boot::lnb_txn::lnb_control_txn::{
        CompletedLnbControlTxn, PreparedLnbControlTxn,
    };
    use maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome;
    use maleicacid_tuner_hal2_domain_request::AidlObjectGeneration;
    use crate::object_close_txn::{
        ObjectArtifactCleanupCommand, ObjectRuntimeCleanupCommand, CloseCleanupAuthority,
        ObjectCloseUseCasePlan, ObjectCloseCleanupAttempt, ObjectDropLeakQuarantinePlan,
        CloseCleanupAttemptCompletion, QuarantineCleanupReport,
    };

    fn forbidden_frontend_replacement(prepared: crate::frontend_worker_txn::PreparedFrontendReplacement) {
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
        adapter.apply_lnb_state(
            id, maleicacid_tuner_hal2_lnb::LnbElectricalState::safe(),
        );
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
"""


FIXED_POWER_RETENTION_PROBE = r"""
#[cfg(test)]
mod fixed_power_retention_probe {
    #[deny(unused_must_use)]
    fn forbidden_fixed_power_retention_discard(registry: &mut crate::registry::RuntimeRegistry) {
        registry.retain_frontend_fixed_power_lease(crate::registry::FrontendRuntimeId(1), crate::registry::LnbRuntimeId(2)).unwrap();
    }
}
"""


def compile_probe(copied, target, crate, directory, probe, source_path="src/lib.rs"):
    source = copied / directory / source_path
    original = source.read_bytes()
    try:
        source.write_bytes(original + probe.encode())
        result = subprocess.run(
            [
                "cargo", "check", "-p", f"maleicacid-tuner-hal2-{crate}-host-ci",
                "--tests", "--locked", "--message-format=json",
                "--target-dir", str(target),
            ],
            cwd=copied / HOST_CI.name,
            capture_output=True,
            text=True,
            check=False,
        )
    finally:
        source.write_bytes(original)

    errors = []
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-message":
            diagnostic = message["message"]
            if diagnostic["level"] == "error" and diagnostic["spans"]:
                errors.append(diagnostic)
    return result, errors


def private_field_errors(errors):
    actual = {}
    for error in errors:
        code = error.get("code") or {}
        match = re.fullmatch(r"field `(\w+)` of struct `(?:[\w:]+::)?(\w+)` is private", error["message"])
        if code.get("code") == "E0451" and match:
            field, name = match.groups()
            actual.setdefault(name, set()).add(field)
    return actual


def main():
    # 他のジョブや元の作業ツリーから独立したコピーとtargetを検査内で使う。
    with tempfile.TemporaryDirectory(prefix="tuner-hal2-issuer-privacy-") as temporary:
        copied = Path(temporary) / HOST_CI.parent.name
        shutil.copytree(
            HOST_CI.parent, copied,
            ignore=shutil.ignore_patterns("target", "__pycache__"),
        )
        check_probes(copied, Path(temporary) / "target", sys.argv[1])


def check_probes(copied, target, crate):
    probes = {
        "service-runtime": (
            "service_runtime", SERVICE_PROBE, {
                "FixedPowerReleaseUpdate": {"id", "lease", "generation", "action"},
                "CommittedScanContinuation": {"runtime", "frontend_id", "generation", "lease", "inherited_release"},
                "LockedScanReplacement": {"runtime", "guard"},
                "ReservedFixedPowerBegin": {"runtime", "reservation"},
                "ObjectArtifactCleanupCommand": {"fence", "target"},
                "ObjectRuntimeCleanupCommand": {"fence", "entries"},
                "CloseCleanupAuthority": {"owner", "object_id", "generation", "key"},
                "ObjectCloseUseCasePlan": {"authority", "cascade_entries", "artifact_cleanup_commands"},
                "ObjectCloseCleanupAttempt": {"completion", "cascade_entries", "artifact_cleanup_commands", "domain_cleanup_command"},
                "ObjectDropLeakQuarantinePlan": {"owner", "object_id", "generation", "cascade_entries", "artifact_cleanup_commands", "domain_cleanup_command"},
                "CloseCleanupAttemptCompletion": {"identity", "cleanup_result"},
                "QuarantineCleanupReport": {"owner", "object_id", "generation", "report"},
                "ObjectDomainCleanupCommand": {"fence", "cleanup_kind"},
                "PreparedLnbControlTxn": {"runtime_apply", "backend", "reuse_confirmed_voltage"},
                "CompletedLnbControlTxn": {"runtime_apply", "backend_result", "failure_diagnostic"},
                "PreparedLnbLifecycleClose": {"runtime_close", "backend"},
                "ExecutedLnbLifecycleClose": {"runtime_close", "backend_result", "failure_diagnostic"},
                "FilterCallbackDeliveryPermit": {"origin", "gate", "object_id", "object_generation", "filter_id"},
                "FilterEventDeliverySnapshot": {"origin", "object_id", "generation", "filter_id", "delivery_generation", "delivery"},
            },
        ),
        "demux": (
            "demux", DEMUX_PROBE, {
                "DemuxRuntimeRollbackToken": {"identity", "demux_id", "token_id", "generation"},
                "FilterCallbackAdmission": {"inner", "delivery_generation", "start_id", "order", "revision", "media_terminal"},
                "FilterCallbackOrder": {"key", "filter_id", "event"},
                "FilterCallbackStart": {"gate", "generation", "sequence", "revision", "filter_id", "start_id"},
                "FilterCallbackPermit": {"inner", "delivery_generation", "start_id", "order", "revision", "kind", "started", "committed", "media_terminal"},
            },
        ),
    }
    directory, probe, expected = probes[crate]
    result, errors = compile_probe(copied, target, crate, directory, probe)

    actual = private_field_errors(errors)
    # 非公開型の診断は個別フィールドのE0451を代替しない。無関係な診断も許容しない。
    private_type_errors = Counter(
        match.group(1)
        for error in errors
        if (match := re.fullmatch(r"type `(\w+)` is private", error["message"]))
    )
    expected_type_errors = (
        Counter({"GateInner": 3, "CallbackOrderKey": 1, "CallbackKind": 1})
        if crate == "demux" else Counter({"FilterCallbackSnapshotDelivery": 1})
    )
    if (
        result.returncode == 0
        or private_type_errors != expected_type_errors
        or len(errors) != sum(map(len, expected.values())) + sum(expected_type_errors.values())
        or actual != expected
    ):
        raise SystemExit(
            f"Expected only the issuer privacy errors for {expected}; got {actual}\n"
            + "\n".join(error.get("rendered") or error["message"] for error in errors)
            + result.stderr
        )
    if crate == "demux":
        result, errors = compile_probe(copied, target, crate, directory, RELATION_PROBE, "src/runtime/mod.rs")
        expected_relation = {
            "RecordDvrFilterRelationTxn": {"filters", "generation", "state"},
            "PreparedStreamBoundary": {"reason", "expected_generation", "next_generation", "reset",
                                       "prepared_pipeline", "filter_queue_ids", "filter_drains", "pcr_invalidation"},
            "PreparedSourceRelationMutation": {"expected_generation", "next_generation"},
        }
        actual_relation = private_field_errors(errors)
        if (result.returncode == 0 or actual_relation != expected_relation
                or len(errors) != sum(map(len, expected_relation.values()))):
            raise SystemExit(
                f"Expected only the relation owner privacy errors for {expected_relation}; got {actual_relation}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
        result, errors = compile_probe(copied, target, crate, directory, DEMUX_CLEANUP_PROBE, "src/runtime/mod.rs")
        expected_cleanup = sorted([
            ("E0603", f"struct `{name}` is private")
            for name in ("CommittedDvrQueueCleanup", "CommittedFilterQueueCleanup",
                         "DvrQueueCleanupPlan", "FilterQueueCleanupPlan", "PreparedDvrFilterRelation")
        ])
        actual_cleanup = sorted(
            ((error.get("code") or {}).get("code"), error["message"])
            for error in errors
        )
        if result.returncode == 0 or actual_cleanup != expected_cleanup:
            raise SystemExit(
                f"Expected only cleanup authority privacy errors for {expected_cleanup}; got {actual_cleanup}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
    if crate == "service-runtime":
        result, errors = compile_probe(copied, target, crate, directory, METHOD_PROBE)
        expected_methods = ["begin_close_cascade_with_owned_lnbs", "begin_quarantine_cleanup_with_owned_lnbs", "for_root", "new", "new", "new", "new", "new", "register_verified_frontend", "register_verified_lnb", "reserved", "rollback_prepared_entry"]
        actual_methods = sorted(
            match.group(1) for error in errors
            if (error.get("code") or {}).get("code") == "E0624"
            and (match := re.fullmatch(r"(?:associated function|method) `(\w+)` is private", error["message"]))
        )
        # registry全体を上位処理から渡す旧入口は型検査で拒否される。
        expected_raw_assignment = ["commit", "release"]
        actual_raw_assignment = sorted(
            match.group(1) for error in errors
            if (error.get("code") or {}).get("code") == "E0308"
            for span in error["spans"] if span["is_primary"]
            for line in span["text"]
            if (match := re.search(r"FrontendLnbRelationTxn::(commit|release)\(registry,", line["text"]))
        )
        actual_terminal_mismatch = [
            error["message"] for error in errors
            if (error.get("code") or {}).get("code") == "E0061"
            and any("accept_worker_terminal_from_worker(runtime, event, terminal)" in line["text"]
                    for span in error["spans"] for line in span["text"])
        ]
        private_target = [
            error["message"] for error in errors
            if (error.get("code") or {}).get("code") == "E0603"
            and "ObjectArtifactCleanupTarget" in error["message"]
        ]
        if (result.returncode == 0
                or len(private_target) != 1
                or len(actual_terminal_mismatch) != 1
                or len(errors) != len(expected_methods) + len(expected_raw_assignment) + 2
                or actual_methods != expected_methods
                or actual_raw_assignment != expected_raw_assignment):
            raise SystemExit(
                f"Expected only private issuer methods {expected_methods} and raw assignment errors {expected_raw_assignment}; got {actual_methods}, {actual_raw_assignment}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
        result, errors = compile_probe(copied, target, crate, directory, ACCESS_PROBE)
        expected_private_access = [
            ("E0603", "struct `PreparedFrontendReplacement` is private"),
            ("E0603", "struct `PreparedFrontendReplacement` is private"),
            ("E0616", "field `target` of struct `object_close_txn::ObjectArtifactCleanupCommand` is private"),
            ("E0616", "field `entries` of struct `object_close_txn::ObjectRuntimeCleanupCommand` is private"),
            ("E0616", "field `generation` of struct `object_close_txn::CloseCleanupAuthority` is private"),
            ("E0616", "field `cascade_entries` of struct `object_close_txn::ObjectCloseUseCasePlan` is private"),
            ("E0616", "field `cascade_entries` of struct `object_close_txn::ObjectCloseCleanupAttempt` is private"),
            ("E0616", "field `cascade_entries` of struct `object_close_txn::ObjectDropLeakQuarantinePlan` is private"),
            ("E0616", "field `cleanup_result` of struct `object_close_txn::CloseCleanupAttemptCompletion` is private"),
            ("E0616", "field `report` of struct `object_close_txn::QuarantineCleanupReport` is private"),
            ("E0603", "module `lnb_backend_adapter` is private"),
            ("E0616", "field `backend_result` of struct `CompletedLnbControlTxn` is private"),
            ("E0616", "field `backend_result` of struct `ExecutedLnbLifecycleClose` is private"),
            ("E0616", "field `reuse_confirmed_voltage` of struct `PreparedLnbControlTxn` is private"),
        ]
        actual_private_access = sorted(
            ((error.get("code") or {}).get("code"), error["message"])
            for error in errors
        )
        if result.returncode == 0 or actual_private_access != sorted(expected_private_access):
            raise SystemExit(
                f"Expected only private issuer access errors {expected_private_access}; got {actual_private_access}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
        result, errors = compile_probe(copied, target, crate, directory, FIXED_POWER_RETENTION_PROBE)
        expected_retention = [("unused_must_use", "unused `FixedPowerLeaseRetention` that must be used")]
        actual_retention = [
            ((error.get("code") or {}).get("code"), error["message"])
            for error in errors
        ]
        if result.returncode == 0 or actual_retention != expected_retention:
            raise SystemExit(
                f"Expected service fixed-power retention discard error {expected_retention}; got {actual_retention}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
    print("Unauthorized same-crate issuer construction rejected as expected.")


if __name__ == "__main__":
    main()
