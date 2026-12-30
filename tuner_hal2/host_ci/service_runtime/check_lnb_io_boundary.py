"""DESIGN_JA.mdのLnbRegistry規範アンカーを用い、物理電圧操作の迂回候補を検出する。"""

from pathlib import Path
import re
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
# 分類付き適用と計画構築は、サービス側でも規範adapter内でのみ使用できる。
ADAPTER_ONLY = {
    "FrontendBackendLnbApplyPlan",
    "apply_frontend_backend_lnb_voltage_classified",
}
# 分類しない適用と個々のdriver操作は、device層の内部だけで使用する。
DEVICE_ONLY = {
    "apply_frontend_backend_lnb_voltage",
    "FE_SET_VOLTAGE",
    "PTXT_SET_LNB_VOLTAGE",
    "PTX_ENABLE_LNB_POWER",
    "PTX_DISABLE_LNB_POWER",
    "ptx_enable_lnb_power_scalar",
}
SYMBOL = re.compile(r"\b(?:" + "|".join(sorted(ADAPTER_ONLY | DEVICE_ONLY)) + r")\b")


ASSIGNMENT_SYMBOL = re.compile(r"\b(?:assignment_leases|commit_lnb_assignment|release_lnb_assignment)\b")


def find_assignment_violations(root):
    design = (root / "DESIGN_JA.md").read_text(encoding="utf-8")
    anchors = re.findall(r"`(service_runtime/src/[^ `]+\.rs)::FrontendLnbRelationTxn`", design)
    if len(anchors) != 1 or not (root / anchors[0]).is_file():
        raise ValueError("FrontendLnbRelationTxnの規範実装アンカーがない、または一意ではありません")
    owner = root / anchors[0]
    violations = []
    for path in sorted((root / "service_runtime/src").rglob("*.rs")):
        for line_no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if line.lstrip().startswith("//"):
                continue
            for symbol in ASSIGNMENT_SYMBOL.findall(line):
                if path != owner or symbol != "assignment_leases":
                    violations.append((str(path.relative_to(root)), line_no, symbol))
    return violations


def find_violations(root):
    design = (root / "DESIGN_JA.md").read_text(encoding="utf-8")
    anchors = re.findall(r"`(service_runtime/src/[^ `]+\.rs)::ServiceRuntimeLnbProfileAdapter`", design)
    if len(anchors) != 1 or not (root / anchors[0]).is_file():
        raise ValueError("LnbRegistryの規範adapterの実装アンカーがない、または一意ではありません")
    adapter = root / anchors[0]
    violations = []
    for path in sorted(root.rglob("*.rs")):
        relative = path.relative_to(root)
        if relative.parts[0] == "device" or "target" in relative.parts:
            continue
        for line_no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            # 説明の行コメントを呼出し候補と混同しない。静的検査は候補検出に限る。
            if line.lstrip().startswith("//"):
                continue
            for symbol in SYMBOL.findall(line):
                if path != adapter or symbol in DEVICE_ONLY:
                    violations.append((str(relative), line_no, symbol))
    return violations


class LnbIoBoundaryTest(unittest.TestCase):
    def test_direct_and_aliased_access_is_rejected_outside_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            owner = root / "service_runtime/src/boot/lnb_txn/adapter.rs"
            owner.parent.mkdir(parents=True)
            (root / "DESIGN_JA.md").write_text(
                "`service_runtime/src/boot/lnb_txn/adapter.rs::ServiceRuntimeLnbProfileAdapter`",
                encoding="utf-8",
            )
            owner.write_text(
                "\n".join(sorted(ADAPTER_ONLY)), encoding="utf-8",
            )
            device = root / "device/src/backend.rs"
            device.parent.mkdir(parents=True)
            device.write_text("\n".join(sorted(ADAPTER_ONLY | DEVICE_ONLY)), encoding="utf-8")
            forbidden = root / "service_runtime/src/other.rs"
            forbidden.write_text(
                "\n".join(f"use device::{symbol} as alias;" for symbol in sorted(ADAPTER_ONLY | DEVICE_ONLY)),
                encoding="utf-8",
            )
            self.assertEqual(
                {symbol for _, _, symbol in find_violations(root)},
                ADAPTER_ONLY | DEVICE_ONLY,
            )
            forbidden.write_text("// FE_SET_VOLTAGE\n", encoding="utf-8")
            self.assertEqual(find_violations(root), [])
            owner.write_text("apply_frontend_backend_lnb_voltage(&plan);", encoding="utf-8")
            self.assertEqual([symbol for _, _, symbol in find_violations(root)],
                             ["apply_frontend_backend_lnb_voltage"])


    def test_assignment_state_and_old_registry_entries_are_not_accessible(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            owner = root / "service_runtime/src/registry/frontend_lnb_relation.rs"
            owner.parent.mkdir(parents=True)
            (root / "DESIGN_JA.md").write_text(
                "`service_runtime/src/registry/frontend_lnb_relation.rs::FrontendLnbRelationTxn`",
                encoding="utf-8",
            )
            owner.write_text("self.assignment_leases.insert(id, lnb);", encoding="utf-8")
            caller = root / "service_runtime/src/registry.rs"
            caller.write_text("owner.assignment_leases.clear();\nfn commit_lnb_assignment() {}\nfn release_lnb_assignment() {}",
                              encoding="utf-8")
            self.assertEqual(
                {symbol for _, _, symbol in find_assignment_violations(root)},
                {"assignment_leases", "commit_lnb_assignment", "release_lnb_assignment"},
            )
            caller.write_text("FrontendLnbRelationTxn::release(&mut service, id);", encoding="utf-8")
            self.assertEqual(find_assignment_violations(root), [])


def main():
    violations = find_violations(ROOT)
    if violations:
        raise SystemExit("\n".join(
            f"{path}:{line}: LnbRegistryを迂回する物理電圧操作候補: {symbol}"
            for path, line, symbol in violations
        ))
    assignment_violations = find_assignment_violations(ROOT)
    if assignment_violations:
        raise SystemExit("\n".join(
            f"{path}:{line}: FrontendLnbRelationTxnを迂回する割当変更候補: {symbol}"
            for path, line, symbol in assignment_violations
        ))
    print("LNB voltage plans, I/O and assignment mutation stay within their designated owners.")


if __name__ == "__main__":
    result = unittest.main(exit=False).result  # 静的検査自体の回帰試験
    if not result.wasSuccessful():
        raise SystemExit(1)
    main()
