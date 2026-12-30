"""実際の発行票の型を使い、同一crate内からの不正な構築が拒否されることを確認する。"""
import json
import re
from pathlib import Path
import shutil
import subprocess
import tempfile

HOST_CI = Path(__file__).resolve().parents[1]
PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::frontend_ops::{
        CommittedScanContinuation, FixedPowerReleaseAction, FixedPowerReleaseUpdate,
        ReservedFixedPowerBegin, LockedScanReplacement,
    };
    use crate::registry::FrontendRuntimeId;
    use crate::boot::lnb_txn::{
        PreparedLnbLifecycleClose, ExecutedLnbLifecycleClose,
        PreparedLnbDiseqc, ExecutedLnbDiseqc,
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

    fn forbidden_diseqc_preparation(prepared: PreparedLnbDiseqc) {
        let _ = PreparedLnbDiseqc { ..prepared };
    }

    fn forbidden_diseqc_completion(completed: ExecutedLnbDiseqc) {
        let _ = ExecutedLnbDiseqc { ..completed };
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
            fence, object_kind: AidlObjectKind::Lnb,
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
"""

# E0624を含むコンパイルでは後段のE0451が出ないため、構築入口の検査を分ける。
METHOD_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::object_close_txn::{
        ObjectCleanupExecutionFence, ObjectArtifactCleanupCommand, ObjectArtifactCleanupKind,
        ObjectCloseArtifactCleanupCommand, ObjectRuntimeCleanupCommand, ObjectRuntimeCleanupKind,
    };
    use crate::RuntimeObjectEntry;
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use crate::object_table::RuntimeObjectTable;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};
    use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

    fn forbidden_separate_terminal_result(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        terminal: &maleicacid_tuner_hal2_device::FrontendWorkerTerminal<'_>,
        event: crate::frontend_ops::FrontendWorkerTerminalEvent,
    ) {
        let _ = crate::frontend_ops::FrontendTuneScanTxn::accept_worker_terminal_from_worker(runtime, event, terminal);
    }

    fn forbidden_fixed_power_reservation(
        runtime: &crate::frontend_ops::SharedFrontendRuntime,
        reservation: maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation,
    ) {
        let _ = crate::frontend_ops::FrontendFixedPowerPreparation::reserved(runtime, reservation);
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
            table, AidlObjectKind::Lnb, AidlObjectId(1), AidlObjectGeneration(1),
            ObjectDomainCleanupKind::LnbDropLeakRecord,
        );
    }

    fn forbidden_runtime_cleanup(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectRuntimeCleanupCommand::new(
            ObjectRuntimeCleanupKind::ClosePublicRuntimeUnregister, Vec::new(), fence,
        );
    }

    fn forbidden_artifact_cleanup(fence: ObjectCleanupExecutionFence, entry: &RuntimeObjectEntry) {
        let _ = ObjectArtifactCleanupCommand::new(
            ObjectArtifactCleanupKind::OwnerCallbackRegistration, entry, CleanupStep::StopWorker, fence,
        );
    }

    fn forbidden_close_artifact_cleanup(
        fence: ObjectCleanupExecutionFence, command: ObjectCloseArtifactCleanupCommand,
    ) {
        let _ = ObjectArtifactCleanupCommand::from_close(command, fence);
    }
}
"""


ACCESS_PROBE = r"""
#[cfg(test)]
mod issuer_access_privacy_probe {
    use crate::boot::lnb_txn::{ExecutedLnbLifecycleClose, ExecutedLnbDiseqc};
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

    fn forbidden_lnb_reuse_write(mut prepared: PreparedLnbControlTxn) {
        prepared.reuse_confirmed_voltage = true;
    }
    fn forbidden_lnb_result_write(mut completed: CompletedLnbControlTxn) {
        completed.backend_result = LnbBackendApplyOutcome::Applied;
    }
    fn forbidden_close_result_write(mut completed: ExecutedLnbLifecycleClose) {
        completed.backend_result = LnbBackendApplyOutcome::Applied;
    }
    fn forbidden_diseqc_result_write(mut completed: ExecutedLnbDiseqc) {
        completed.outcome = LnbBackendApplyOutcome::Applied;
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
        <_ as maleicacid_tuner_hal2_lnb::LnbBackendOps>::apply_lnb_state(
            &mut adapter, id.0, maleicacid_tuner_hal2_lnb::LnbElectricalState::safe(),
        );
    }

    fn forbidden_artifact_cleanup_command_write(mut command: ObjectArtifactCleanupCommand) {
        command.generation = AidlObjectGeneration(2);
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


def compile_probe(probe):
    # 検査中の編集や並行実行を妨げないよう、元の作業ツリーには書き込まない。
    with tempfile.TemporaryDirectory(prefix="tuner-hal2-issuer-privacy-") as temporary:
        copied = Path(temporary) / HOST_CI.parent.name
        shutil.copytree(
            HOST_CI.parent, copied,
            ignore=shutil.ignore_patterns("target", "__pycache__"),
        )
        source = copied / "service_runtime/src/lib.rs"
        source.write_bytes(source.read_bytes() + probe.encode())
        result = subprocess.run(
            [
                "cargo", "check", "-p", "maleicacid-tuner-hal2-service-runtime-host-ci",
                "--tests", "--locked", "--message-format=json",
                "--target-dir", str(Path(temporary) / "target"),
            ],
            cwd=copied / HOST_CI.name,
            capture_output=True,
            text=True,
            check=False,
        )

    errors = []
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-message":
            diagnostic = message["message"]
            if diagnostic["level"] == "error" and diagnostic["spans"]:
                errors.append(diagnostic)
    return result, errors


def main():
    result, errors = compile_probe(PROBE)
    expected = {
        "FixedPowerReleaseUpdate": {"id", "lease", "generation", "action"},
        "CommittedScanContinuation": {"runtime", "frontend_id", "generation", "lease", "inherited_release"},
        "LockedScanReplacement": {"runtime", "guard"},
        "ReservedFixedPowerBegin": {"runtime", "reservation"},
        "ObjectArtifactCleanupCommand": {"fence", "kind", "object_kind", "object_id", "generation", "step", "owner_callback_cleanup_command"},
        "ObjectRuntimeCleanupCommand": {"fence", "kind", "entries"},
        "CloseCleanupAuthority": {"owner", "object_id", "generation", "key"},
        "ObjectCloseUseCasePlan": {"authority", "cascade_entries", "domain_cleanup_step", "artifact_cleanup_commands"},
        "ObjectCloseCleanupAttempt": {"completion", "cascade_entries", "domain_cleanup_step", "artifact_cleanup_commands", "domain_cleanup_command"},
        "ObjectDropLeakQuarantinePlan": {"owner", "object_id", "generation", "cascade_entries", "artifact_cleanup_commands", "domain_cleanup_command"},
        "CloseCleanupAttemptCompletion": {"identity", "cleanup_result"},
        "QuarantineCleanupReport": {"owner", "object_id", "generation", "report"},
        "ObjectDomainCleanupCommand": {"fence", "object_kind", "cleanup_kind"},
        "PreparedLnbControlTxn": {"lnb_key", "runtime_apply", "backend", "reuse_confirmed_voltage"},
        "CompletedLnbControlTxn": {"lnb_key", "runtime_apply", "backend_result", "failure_diagnostic"},
        "PreparedLnbLifecycleClose": {"lnb_key", "runtime_close", "backend"},
        "ExecutedLnbLifecycleClose": {"lnb_key", "runtime_close", "backend_result", "failure_diagnostic"},
        "PreparedLnbDiseqc": {"lnb_key", "completion", "lnb_id", "message", "backend"},
        "ExecutedLnbDiseqc": {"lnb_key", "completion", "outcome"},
    }
    actual = {}
    for error in errors:
        code = error.get("code") or {}
        match = re.fullmatch(r"field `(\w+)` of struct `(?:[\w:]+::)?(\w+)` is private", error["message"])
        if code.get("code") == "E0451" and match:
            field, name = match.groups()
            actual.setdefault(name, set()).add(field)
    if result.returncode == 0 or len(errors) != sum(map(len, expected.values())) or actual != expected:
        raise SystemExit(
            f"Expected only the issuer privacy errors for {expected}; got {actual}\n"
            + "\n".join(error.get("rendered") or error["message"] for error in errors)
            + result.stderr
        )
    result, errors = compile_probe(METHOD_PROBE)
    expected_methods = ["begin_close_cascade_with_owned_lnbs", "begin_quarantine_cleanup_with_owned_lnbs", "for_root", "from_close", "new", "new", "new", "new", "register_verified_frontend", "register_verified_lnb", "reserved"]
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
    if (result.returncode == 0
            or len(actual_terminal_mismatch) != 1
            or len(errors) != len(expected_methods) + len(expected_raw_assignment) + 1
            or actual_methods != expected_methods
            or actual_raw_assignment != expected_raw_assignment):
        raise SystemExit(
            f"Expected only private issuer methods {expected_methods} and raw assignment errors {expected_raw_assignment}; got {actual_methods}, {actual_raw_assignment}\n"
            + "\n".join(error.get("rendered") or error["message"] for error in errors)
            + result.stderr
        )
    result, errors = compile_probe(ACCESS_PROBE)
    expected_private_access = [
        ("E0616", "field `generation` of struct `object_close_txn::ObjectArtifactCleanupCommand` is private"),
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
        ("E0616", "field `outcome` of struct `ExecutedLnbDiseqc` is private"),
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
    result, errors = compile_probe(FIXED_POWER_RETENTION_PROBE)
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
    print("Unauthorized same-crate construction rejected for every issuer field and method.")


if __name__ == "__main__":
    main()
