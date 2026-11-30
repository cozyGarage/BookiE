import json
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]


class GpuiCutoverCiTests(unittest.TestCase):
    def test_both_gates_require_gpui_and_keep_headless_security_layers(self):
        expected = {"gpui-build", "gpui-tests", "unit", "sandbox", "driver", "driver-tls", "pg-release", "keyring", "security-policy"}
        removed = {"widgets", "linux-build", "gtk", "gtk-followup", "gtk-server", "gtk-server-followup", "gtk-server-final", "distro-floor-scenarios"}
        catalog = json.loads((ROOT / "scripts/test-layers.json").read_text())
        for path in (ROOT / ".forgejo/workflows/ci.yml", ROOT / ".github/workflows/build-linux.yml"):
            workflow = path.read_text()
            jobs = set(re.findall(r"(?m)^  ([a-z][a-z0-9_-]*):$", workflow.split("\njobs:\n", 1)[1]))
            self.assertTrue(expected <= jobs, (path, expected - jobs))
            self.assertFalse(removed & jobs, (path, removed & jobs))
            gate = workflow.split("\n  regression-gate:\n", 1)[1]
            needs = set(re.findall(r"(?m)^      - ([a-z0-9-]+)$", gate))
            self.assertTrue(expected <= needs, (path, expected - needs))
            self.assertFalse(removed & needs, (path, removed & needs))
        self.assertTrue(expected <= set(catalog["gate_jobs"]))
        self.assertTrue({"gpui-build", "gpui-tests"} <= set(catalog["push_required_jobs"]))

    def test_workspace_bundles_exclude_gtk_but_keep_headless_tests(self):
        script = (ROOT / "scripts/build-test-bundles.sh").read_text()
        self.assertIn("cargo test --locked --workspace --exclude bookie-app", script)
        self.assertIn("nextest archive --locked --workspace --exclude bookie-app", script)
        config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        for group in config["groups"].values():
            self.assertFalse(any("bookie-app" in packages for packages in group.values()))
        self.assertIn("bookie-agentd", config["groups"]["pg-release"]["bin"])
        self.assertIn("bookie-storage", config["groups"]["keyring"]["lib"])


if __name__ == "__main__":
    unittest.main()
