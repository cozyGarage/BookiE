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

    def test_guard_fetches_do_not_depend_on_the_gtk_manifest(self):
        for name in (".forgejo/workflows/ci.yml", ".forgejo/workflows/ci-contracts.yml", ".github/workflows/build-linux.yml",
                     ".github/workflows/linux-ci-contracts.yml"):
            workflow = (ROOT / name).read_text()
            self.assertIn("cargo fetch --locked", workflow, name)
            self.assertNotIn("cargo fetch --locked --manifest-path apps/linux/", workflow, name)

    def test_contract_jobs_do_not_require_gtk_translation_tools(self):
        for name in (".forgejo/workflows/ci-contracts.yml", ".github/workflows/linux-ci-contracts.yml"):
            workflow = (ROOT / name).read_text()
            self.assertNotIn("msgfmt", workflow, name)
            self.assertNotIn("apt-get install --no-install-recommends -y gettext", workflow, name)

    def test_ci_validates_gpui_notices_and_keeps_legacy_checks_local(self):
        harness = (ROOT / "scripts/test-harness.sh").read_text()
        self.assertIn('python3 scripts/update-third-party-notices.py --gpui-output "$notice_output"', harness)
        for check in ("update-translations.py --check", "check-packaging-metadata.py",
                      "tests/test_arch_candidate.py", "tests/test_deb_package.py"):
            self.assertRegex(harness, rf'(?s)if \[\[ -z "\$on_ci" \]\]; then(?:(?!\nfi).)*{re.escape(check)}')

    def test_both_gates_require_gpui_and_keep_headless_security_layers(self):
        expected = {
            "gpui-build", "gpui-tests", "unit", "sandbox", "driver", "driver-tls", "pg-release", "keyring",
            "security-policy",
        }
        removed = {
            "widgets", "linux-build", "gtk", "gtk-followup", "gtk-server", "gtk-server-followup",
            "gtk-server-final", "distro-floor", "distro-floor-scenarios",
        }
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
        nextest = (ROOT / ".config/nextest.toml").read_text()
        self.assertIn("[profile.gpui-ci]", nextest)
        self.assertIn('final-status-level = "flaky"', nextest)
        retries = re.findall(r"(?m)^retries\s*=\s*(.+)$", nextest)
        self.assertTrue(retries and all(value.strip() == "0" for value in retries), retries)

    def test_hosted_workflows_do_not_schedule_gtk_or_distro_floor_tests(self):
        legacy_test = re.compile(
            r"(?:scripts/test-gtk-[\w-]+\.sh|scripts/test-distro-floor\.sh|"
            r"scripts/run-test-layer\.py\s+(?:widgets|ui|gtk(?:-[\w-]+)?|distro-floor)\b)"
        )
        workflows = sorted((ROOT / ".forgejo/workflows").glob("*.yml"))
        workflows += sorted((ROOT / ".github/workflows").glob("*.yml"))
        for path in workflows:
            self.assertIsNone(legacy_test.search(path.read_text()), path)

        tests = ROOT / "scripts/tests"
        self.assertFalse(list(tests.glob("test_gtk_*.py")))
        self.assertTrue(list(tests.glob("gtk_test_*.py")))
        harness = (ROOT / "scripts/test-harness.sh").read_text()
        self.assertIn("python3 -m unittest discover -s scripts/tests -p 'gtk_test_*.py'", harness)

        self.assertFalse((ROOT / ".github/workflows/gtk-soak.yml").exists())
        catalog = json.loads((ROOT / "scripts/test-layers.json").read_text())
        for name in ("widgets", "ui", "gtk-clickhouse", "gtk-postgres", "gtk-mysql",
                     "gtk-mysql-approval", "gtk-mongodb"):
            self.assertTrue(catalog["layers"][name]["hosted_gate"].startswith("None;"), name)
        self.assertNotIn("distro-floor", catalog["layers"])

        nightly = (ROOT / ".forgejo/workflows/nightly.yml").read_text()
        coverage = nightly.split("cargo llvm-cov --workspace", 1)[1].split("\n", 1)[0]
        self.assertIn("--exclude bookie-app --exclude bookie-gpui", coverage)

        build = (ROOT / ".github/workflows/build-linux.yml").read_text()
        stable_clippy = build.split("  current-stable-clippy:\n", 1)[1].split("\n  driver:", 1)[0]
        self.assertIn("--exclude bookie-app --exclude bookie-gpui", stable_clippy)
        self.assertNotIn("libgtk-4-dev", stable_clippy)

        github_quality = (ROOT / ".github/workflows/linux-quality.yml").read_text()
        self.assertIn("--exclude bookie-app", github_quality)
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
            self.assertIn("--exclude bookie-app --exclude bookie-gpui", clippy.group(1))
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

        image = (ROOT / "ci/debian-testing/Dockerfile").read_text()
        for package in ("libgtk-4-dev", "libadwaita-1-dev", "libgtksourceview-5-dev",
                        "xvfb", "at-spi2-core", "python3-pyatspi"):
            self.assertNotIn(package, image)

    def test_workspace_bundles_exclude_gtk_but_keep_headless_tests(self):
        script = (ROOT / "scripts/build-test-bundles.sh").read_text()
        self.assertIn("cargo test --locked --workspace --exclude bookie-app", script)
        self.assertIn("--exclude bookie-app --exclude bookie-gpui", script)
        self.assertIn("nextest archive --locked --workspace --exclude bookie-app", script)
        config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        for group in config["groups"].values():
            self.assertFalse(any("bookie-app" in packages for packages in group.values()))
        self.assertIn("bookie-agentd", config["groups"]["pg-release"]["bin"])
        self.assertIn("bookie-storage", config["groups"]["keyring"]["lib"])


if __name__ == "__main__":
    unittest.main()
