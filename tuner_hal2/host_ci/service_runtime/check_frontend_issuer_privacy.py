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
    };
    use crate::registry::FrontendRuntimeId;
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
}
"""


def main():
    # 検査中の編集や並行実行を妨げないよう、元の作業ツリーには書き込まない。
    with tempfile.TemporaryDirectory(prefix="tuner-hal2-issuer-privacy-") as temporary:
        copied = Path(temporary) / HOST_CI.parent.name
        shutil.copytree(
            HOST_CI.parent, copied,
            ignore=shutil.ignore_patterns("target", "__pycache__"),
        )
        source = copied / "service_runtime/src/lib.rs"
        source.write_bytes(source.read_bytes() + PROBE.encode())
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
