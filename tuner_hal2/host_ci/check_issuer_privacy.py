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
    };
    use crate::registry::FrontendRuntimeId;
    use crate::object_close_txn::ObjectCleanupExecutionFence;
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use maleicacid_tuner_hal2_domain_request::AidlObjectKind;
    use crate::{FilterCallbackDeliveryPermit, FilterEventDeliverySnapshot};
    use maleicacid_tuner_hal2_demux::FilterCallbackPermit;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
    use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;

    fn forbidden_update(id: FrontendRuntimeId, lease: FixedPowerLeaseIdentity) {
        let update = FixedPowerReleaseUpdate {
            id, lease, generation: 1, action: FixedPowerReleaseAction::Terminal,
        };
        // 受取側のモジュールは正規の票を消費できる。
        let _ = update.into_parts();
    }

    fn forbidden_continuation(frontend_id: FrontendRuntimeId) {
        let _ = CommittedScanContinuation {
            frontend_id, generation: 1, lease: None, inherited_release: false,
        };
    }

    fn forbidden_domain_command(fence: ObjectCleanupExecutionFence) {
        let _ = ObjectDomainCleanupCommand {
            fence, object_kind: AidlObjectKind::Lnb,
            cleanup_kind: ObjectDomainCleanupKind::Lnb,
        };
    }

    fn forbidden_callback(gate: FilterCallbackPermit) {
        let _ = FilterCallbackDeliveryPermit {
            gate, object_id: AidlObjectId(1), object_generation: AidlObjectGeneration(1), filter_id: 1,
        };
    }

    fn forbidden_snapshot() {
        let _ = FilterEventDeliverySnapshot {
            object_id: AidlObjectId(1), generation: AidlObjectGeneration(1), filter_id: 1,
            delivery_generation: 1,
            // cargo check --tests による型検査専用で、関数は実行されない。
            delivery: unreachable!(),
        };
    }
}
"""


DEMUX_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::{FilterCallbackAdmission, FilterCallbackEvent, FilterCallbackOrder, FilterCallbackPermit, FilterCallbackStart, FilterStatusEvent};

    fn forbidden_admission() {
        let _ = FilterCallbackAdmission {
            delivery_generation: 1, start_id: Some(1), order: 1, revision: 0,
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
            delivery_generation: 1, start_id: Some(1), order: 1, revision: 0,
            // cargo check --tests による型検査専用で、関数は実行されない。
            kind: unreachable!(), started: true, committed: false,
            // cargo check --tests による型検査専用で、関数は実行されない。
            inner: unreachable!(),
        };
    }
}
"""


# E0624を含むコンパイルでは後段のE0451が出ないため、構築入口の検査を分ける。
METHOD_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::object_close_txn::ObjectCleanupExecutionFence;
    use crate::object_domain_cleanup::{ObjectDomainCleanupCommand, ObjectDomainCleanupKind};
    use crate::object_table::RuntimeObjectTable;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};
    use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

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

    fn forbidden_drop(table: &RuntimeObjectTable) {
        let _ = ObjectDomainCleanupCommand::new(
            table, AidlObjectKind::Lnb, AidlObjectId(1), AidlObjectGeneration(1),
            ObjectDomainCleanupKind::LnbDropLeakRecord,
        );
    }
}
"""


def compile_probe(crate, directory, probe):
    # 検査中の編集や並行実行を妨げないよう、元の作業ツリーには書き込まない。
    with tempfile.TemporaryDirectory(prefix="tuner-hal2-issuer-privacy-") as temporary:
        copied = Path(temporary) / HOST_CI.parent.name
        shutil.copytree(
            HOST_CI.parent, copied,
            ignore=shutil.ignore_patterns("target", "__pycache__"),
        )
        source = copied / directory / "src/lib.rs"
        source.write_bytes(source.read_bytes() + probe.encode())
        result = subprocess.run(
            [
                "cargo", "check", "-p", f"maleicacid-tuner-hal2-{crate}-host-ci",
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
    crate = sys.argv[1]
    probes = {
        "service-runtime": (
            "service_runtime", SERVICE_PROBE, {
                "FixedPowerReleaseUpdate": {"id", "lease", "generation", "action"},
                "CommittedScanContinuation": {"frontend_id", "generation", "lease", "inherited_release"},
                "ObjectDomainCleanupCommand": {"fence", "object_kind", "cleanup_kind"},
                "FilterCallbackDeliveryPermit": {"gate", "object_id", "object_generation", "filter_id"},
                "FilterEventDeliverySnapshot": {"object_id", "generation", "filter_id", "delivery_generation", "delivery"},
            },
        ),
        "demux": (
            "demux", DEMUX_PROBE, {
                "FilterCallbackAdmission": {"inner", "delivery_generation", "start_id", "order", "revision"},
                "FilterCallbackOrder": {"key", "filter_id", "event"},
                "FilterCallbackStart": {"gate", "generation", "sequence", "revision", "filter_id", "start_id"},
                "FilterCallbackPermit": {"inner", "delivery_generation", "start_id", "order", "revision", "kind", "started", "committed"},
            },
        ),
    }
    directory, probe, expected = probes[crate]
    result, errors = compile_probe(crate, directory, probe)

    actual = {}
    for error in errors:
        code = error.get("code") or {}
        match = re.fullmatch(r"field `(\w+)` of struct `(?:[\w:]+::)?(\w+)` is private", error["message"])
        if code.get("code") == "E0451" and match:
            field, name = match.groups()
            actual.setdefault(name, set()).add(field)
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
    if crate == "service-runtime":
        result, errors = compile_probe(crate, directory, METHOD_PROBE)
        expected_methods = ["begin_close_cascade_with_owned_lnbs", "begin_quarantine_cleanup_with_owned_lnbs", "for_root", "new", "new"]
        actual_methods = sorted(
            match.group(1) for error in errors
            if (error.get("code") or {}).get("code") == "E0624"
            and (match := re.fullmatch(r"(?:associated function|method) `(\w+)` is private", error["message"]))
        )
        if result.returncode == 0 or len(errors) != len(expected_methods) or actual_methods != expected_methods:
            raise SystemExit(
                f"Expected only private issuer methods {expected_methods}; got {actual_methods}\n"
                + "\n".join(error.get("rendered") or error["message"] for error in errors)
                + result.stderr
            )
    print("Unauthorized same-crate issuer construction rejected as expected.")


if __name__ == "__main__":
    main()
