"""Compile same-crate construction attempts against the real issuer types."""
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
    use crate::{FilterCallbackDeliveryPermit, FilterEventDeliverySnapshot, FilterEventDelivery};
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
            delivery_generation: 1, callback_order: None, callback_start: None, event: FilterEventDelivery::StartId(1),
        };
    }
}
"""


DEMUX_PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::{FilterCallbackAdmission, FilterCallbackOrder, FilterCallbackPermit, FilterCallbackStart};

    fn forbidden_admission() {
        let _ = FilterCallbackAdmission {
            delivery_generation: 1, start_id: Some(1), order: 1, inner: unreachable!(),
        };
    }

    fn forbidden_order() {
        let _ = FilterCallbackOrder {
            generation: 1, sequence: 1, filter_id: 1, event: None, gate: unreachable!(),
        };
    }

    fn forbidden_start() {
        let _ = FilterCallbackStart {
            generation: 1, sequence: 1, filter_id: 1, start_id: 1, gate: unreachable!(),
        };
    }

    fn forbidden_permit() {
        let _ = FilterCallbackPermit {
            delivery_generation: 1, start_id: Some(1), order: 1, started: true, inner: unreachable!(),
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
                "FilterEventDeliverySnapshot": {"object_id", "generation", "filter_id", "delivery_generation", "callback_order", "callback_start", "event"},
            },
        ),
        "demux": (
            "demux", DEMUX_PROBE, {
                "FilterCallbackAdmission": {"inner", "delivery_generation", "start_id", "order"},
                "FilterCallbackOrder": {"gate", "generation", "sequence", "filter_id", "event"},
                "FilterCallbackStart": {"gate", "generation", "sequence", "filter_id", "start_id"},
                "FilterCallbackPermit": {"inner", "delivery_generation", "start_id", "order", "started"},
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
    # The opaque GateInner fields also emit a private-type error; never accept that
    # error alone as proof that their fields are private.
    private_type_errors = sum(error["message"] == "type `GateInner` is private" for error in errors)
    expected_type_errors = 4 if crate == "demux" else 0
    if (
        result.returncode == 0
        or private_type_errors != expected_type_errors
        or len(errors) != sum(map(len, expected.values())) + expected_type_errors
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
