import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class GpuiCutoverCiTests(unittest.TestCase):
    def test_hosted_harness_runs_gpui_notice_generation_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "scripts").mkdir()
            shutil.copy(ROOT / "scripts/test-harness.sh", root / "scripts/test-harness.sh")
            binary = root / "bin"
            binary.mkdir()
            python = binary / "python3"
            python.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$HARNESS_LOG"\n'
                              'case "$*" in *--gpui-output*) [ "${FAIL_NOTICE:-}" != 1 ] || exit 1;; esac\n')
            python.chmod(0o755)
            log = root / "commands.log"
            env = os.environ | {
                "PATH": f"{binary}:{os.environ['PATH']}",
                "CI": "true",
                "CARGO_ABOUT": "/bin/true",
                "TMPDIR": str(root),
                "HARNESS_LOG": str(log),
            }
            subprocess.run(["bash", str(root / "scripts/test-harness.sh")], env=env, check=True)
            commands = log.read_text().splitlines()
            self.assertTrue(any("update-third-party-notices.py --gpui-output" in line for line in commands))
            self.assertFalse(any("update-translations.py" in line for line in commands))
            self.assertFalse(any("check-packaging-metadata.py" in line for line in commands))
            self.assertFalse(list(root.glob("bookie-gpui-notices.*")))
            failed = subprocess.run(["bash", str(root / "scripts/test-harness.sh")], env=env | {"FAIL_NOTICE": "1"})
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(list(root.glob("bookie-gpui-notices.*")))

    def test_guard_fetches_use_the_root_lockfile(self):
        for name in (".forgejo/workflows/ci.yml", ".forgejo/workflows/ci-contracts.yml", ".github/workflows/build-linux.yml",
                     ".github/workflows/linux-ci-contracts.yml"):
            workflow = (ROOT / name).read_text()
            self.assertIn("cargo fetch --locked", workflow, name)

    def test_harness_validates_gpui_notices(self):
        harness = (ROOT / "scripts/test-harness.sh").read_text()
        self.assertIn('python3 scripts/update-third-party-notices.py --gpui-output "$notice_output"', harness)

    def test_both_gates_require_gpui_and_keep_headless_security_layers(self):
        expected = {
            "gpui-build", "gpui-tests", "unit", "sandbox", "driver", "driver-tls", "pg-release", "keyring",
            "security-policy",
        }
        catalog = json.loads((ROOT / "scripts/test-layers.json").read_text())
        for path in (ROOT / ".forgejo/workflows/ci.yml", ROOT / ".github/workflows/build-linux.yml"):
            workflow = path.read_text()
            jobs = set(re.findall(r"(?m)^  ([a-z][a-z0-9_-]*):$", workflow.split("\njobs:\n", 1)[1]))
            self.assertTrue(expected <= jobs, (path, expected - jobs))
            gate = workflow.split("\n  regression-gate:\n", 1)[1]
            needs = set(re.findall(r"(?m)^      - ([a-z0-9-]+)$", gate))
            self.assertTrue(expected <= needs, (path, expected - needs))
        self.assertTrue(expected <= set(catalog["gate_jobs"]))
        self.assertTrue({"gpui-build", "gpui-tests"} <= set(catalog["push_required_jobs"]))
        nextest = (ROOT / ".config/nextest.toml").read_text()
        self.assertIn("[profile.gpui-ci]", nextest)
        self.assertIn('final-status-level = "flaky"', nextest)
        retries = re.findall(r"(?m)^retries\s*=\s*(.+)$", nextest)
        self.assertTrue(retries and all(value.strip() == "0" for value in retries), retries)

    def test_hosted_workflows_keep_gpui_out_of_shared_coverage_and_clippy(self):
        nightly = (ROOT / ".forgejo/workflows/nightly.yml").read_text()
        coverage = nightly.split("cargo llvm-cov --workspace", 1)[1].split("\n", 1)[0]
        self.assertIn("--exclude bookie-gpui", coverage)

        build = (ROOT / ".github/workflows/build-linux.yml").read_text()
        stable_clippy = build.split("  current-stable-clippy:\n", 1)[1].split("\n  driver:", 1)[0]
        self.assertIn("--exclude bookie-gpui", stable_clippy)

        github_quality = (ROOT / ".github/workflows/linux-quality.yml").read_text()
        self.assertIn("--exclude bookie-gpui", github_quality)

    def test_shared_workspace_jobs_leave_gpui_to_its_native_build_job(self):
        workflows = (
            ROOT / ".forgejo/workflows/ci.yml",
            ROOT / ".github/workflows/build-linux.yml",
        )
        for path in workflows:
            workflow = path.read_text()
            clippy = re.search(r"(?ms)^  clippy:\n(.*?)(?=^  [a-z][a-z0-9_-]*:\n|\Z)", workflow)
            self.assertIsNotNone(clippy, path)
            self.assertIn("--exclude bookie-gpui", clippy.group(1))
            gpui_build = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z0-9_-]*:\n|\Z)", workflow)
            self.assertIsNotNone(gpui_build, path)
            self.assertIn("build-test-bundles.sh", gpui_build.group(1))
            self.assertIn('gpui-tests:', workflow)
            gpui_tests = re.search(r"(?ms)^  gpui-tests:\n(.*?)(?=^  [a-z][a-z0-9_-]*:\n|\Z)", workflow).group(1)
            self.assertIn('test -r "$workspace_root/apps/gpui/tests/fixtures/orders.sqlite"', gpui_tests)

        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        gpui_build = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z0-9_-]*:\n|\Z)", forgejo)
        self.assertIsNotNone(gpui_build)
        self.assertIn("cargo clippy -p bookie-gpui --all-targets --locked -- -D warnings", gpui_build.group(1))
        github_gpui_clippy = (ROOT / ".github/workflows/gpui-clippy.yml").read_text()
        self.assertIn("cargo clippy -p bookie-gpui --all-targets --locked -- -D warnings", github_gpui_clippy)
        macos = (ROOT / ".github/workflows/gpui-macos.yml").read_text()
        self.assertIn("cargo clippy --locked -p bookie-gpui --all-targets -- -D warnings", macos)

    def test_workspace_bundles_exclude_gpui_but_keep_headless_tests(self):
        script = (ROOT / "scripts/build-test-bundles.sh").read_text()
        self.assertIn("cargo test --locked --workspace --exclude bookie-gpui", script)
        self.assertIn("nextest archive --locked --workspace --exclude bookie-gpui", script)
        config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        self.assertIn("bookie-agentd", config["groups"]["pg-release"]["bin"])
        self.assertIn("bookie-storage", config["groups"]["keyring"]["lib"])


if __name__ == "__main__":
    unittest.main()
