"""Compile same-crate construction attempts against the real issuer types."""
from collections import Counter
import json
import re
from pathlib import Path
import subprocess
import sys

HOST_CI = Path(__file__).resolve().parent
SERVICE_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::frontend_ops::{
        CommittedScanContinuation, FixedPowerReleaseAction, FixedPowerReleaseUpdate,
    };
    use crate::registry::FrontendRuntimeId;
    use crate::{FilterCallbackDeliveryPermit, FilterEventDeliverySnapshot};
    use maleicacid_tuner_hal2_demux::FilterCallbackPermit;
    use maleicacid_tuner_hal2_domain_request::{AidlObjectId, AidlObjectGeneration};
    use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;

    fn forbidden_update(id: FrontendRuntimeId, lease: FixedPowerLeaseIdentity) {
        let update = FixedPowerReleaseUpdate {
            id, lease, generation: 1, action: FixedPowerReleaseAction::Terminal,
        };
        // The receiving module may consume the real ticket.
        let _ = update.into_parts();
    }

    fn forbidden_continuation(frontend_id: FrontendRuntimeId) {
        let _ = CommittedScanContinuation {
            frontend_id, generation: 1, lease: None, inherited_release: false,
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


def main():
    crate = sys.argv[1]
    probes = {
        "service-runtime": (
            "service_runtime", SERVICE_PROBE, {
                "FixedPowerReleaseUpdate": {"id", "lease", "generation", "action"},
                "CommittedScanContinuation": {"frontend_id", "generation", "lease", "inherited_release"},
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
    source = HOST_CI.parent / directory / "src/lib.rs"
    original = source.read_bytes()
    try:
        source.write_bytes(original + probe.encode())
        result = subprocess.run(
            [
                "cargo", "check", "-p", f"maleicacid-tuner-hal2-{crate}-host-ci",
                "--tests", "--locked", "--message-format=json",
            ],
            cwd=HOST_CI,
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

    actual = {}
    for error in errors:
        code = error.get("code") or {}
        match = re.fullmatch(r"field `(\w+)` of struct `(?:[\w:]+::)?(\w+)` is private", error["message"])
        if code.get("code") == "E0451" and match:
            field, name = match.groups()
            actual.setdefault(name, set()).add(field)
    # Opaque field types also emit private-type errors. They are not a substitute
    # for the exact E0451 field diagnostics, nor are unrelated errors permitted.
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
    print("Unauthorized same-crate construction rejected for every issuer field.")


if __name__ == "__main__":
    main()
