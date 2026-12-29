"""Compile same-crate construction attempts against the real issuer types."""
import json
import re
from pathlib import Path
import subprocess

HOST_CI = Path(__file__).resolve().parents[1]
SOURCE = HOST_CI.parent / "service_runtime/src/lib.rs"
PROBE = r"""
#[cfg(test)]
mod issuer_privacy_probe {
    use crate::frontend_ops::{
        CommittedScanContinuation, FixedPowerReleaseAction, FixedPowerReleaseUpdate,
    };
    use crate::registry::FrontendRuntimeId;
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
}
"""


def main():
    original = SOURCE.read_bytes()
    try:
        SOURCE.write_bytes(original + PROBE.encode())
        result = subprocess.run(
            [
                "cargo", "check", "-p", "maleicacid-tuner-hal2-service-runtime-host-ci",
                "--tests", "--locked", "--message-format=json",
            ],
            cwd=HOST_CI,
            capture_output=True,
            text=True,
            check=False,
        )
    finally:
        SOURCE.write_bytes(original)

    errors = []
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-message":
            diagnostic = message["message"]
            if diagnostic["level"] == "error" and diagnostic["spans"]:
                errors.append(diagnostic)

    expected = {
        "FixedPowerReleaseUpdate": {"id", "lease", "generation", "action"},
        "CommittedScanContinuation": {"frontend_id", "generation", "lease", "inherited_release"},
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
    print("Unauthorized same-crate construction rejected for every issuer field.")


if __name__ == "__main__":
    main()
