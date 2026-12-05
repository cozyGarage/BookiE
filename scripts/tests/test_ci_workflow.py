from pathlib import Path
import configparser
import fnmatch
import importlib.util
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("ci_jobs", ROOT / "scripts/check-ci-jobs.py")
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)
bounded_spec = importlib.util.spec_from_file_location("bounded_operations", ROOT / "scripts/check-bounded-operations.py")
bounded_checker = importlib.util.module_from_spec(bounded_spec)
bounded_spec.loader.exec_module(bounded_checker)
port_spec = importlib.util.spec_from_file_location("ci_mcp_port", ROOT / "scripts/ci-mcp-port.py")
port_helper = importlib.util.module_from_spec(port_spec)
port_spec.loader.exec_module(port_helper)
bundle_spec = importlib.util.spec_from_file_location("ci_test_bundle", ROOT / "scripts/ci-test-bundle.py")
bundle_helper = importlib.util.module_from_spec(bundle_spec)
bundle_spec.loader.exec_module(bundle_helper)


def workflow_job_graph(paths, adapter_jobs=()):
    if isinstance(paths, Path):
        paths = (paths,)
    graph = {}
    for path in paths:
        source = path.read_text()
        section = source.split("\njobs:\n", 1)[1]
        headings = list(re.finditer(r"(?m)^  ([A-Za-z0-9_-]+):\s*$", section))
        for index, heading in enumerate(headings):
            name = heading.group(1)
            if name in adapter_jobs:
                continue
            if name in graph:
                raise ValueError(f"duplicate workflow job name: {name}")
            end = headings[index + 1].start() if index + 1 < len(headings) else len(section)
            block = section[heading.start():end]
            needs_match = re.search(r"(?m)^    needs:[ \t]*(.*)$", block)
            needs = []
            if needs_match:
                raw_needs = needs_match.group(1).strip()
                if raw_needs:
                    needs = re.findall(r"[A-Za-z0-9_-]+", raw_needs)
                else:
                    needs = re.findall(r"(?m)^      - ([A-Za-z0-9_-]+)\s*$", block)
                needs = [dependency for dependency in needs if dependency not in adapter_jobs]
            timeout_match = re.search(r"(?m)^    timeout-minutes:\s*(\d+)\s*$", block)
            condition_match = re.search(r"(?m)^    if:\s*(.*?)\s*$", block)
            strategy = re.search(r"(?ms)^    strategy:\n(.*?)(?=^    [A-Za-z][A-Za-z0-9_-]*:|\Z)", block)
            matrix = {}
            if strategy:
                max_parallel = re.search(r"(?m)^      max-parallel:\s*(\d+)\s*$", strategy.group(1))
                if max_parallel:
                    matrix["max-parallel"] = int(max_parallel.group(1))
                for key in ("group", "layer", "server", "shard", "shard_group"):
                    values = re.search(rf"(?m)^        {key}:\s*(.*)$", strategy.group(1))
                    if values:
                        matrix[key] = re.findall(r"[A-Za-z0-9_-]+", values.group(1))
                if "server" not in matrix:
                    include = re.search(r"(?ms)^        include:\n(.*?)(?=^    [A-Za-z][A-Za-z0-9_-]*:|\Z)", strategy.group(1))
                    if include:
                        matrix["server"] = re.findall(r"(?m)^\s+- server:\s*([A-Za-z0-9_-]+)\s*$", include.group(1))
            graph[name] = {
                "needs": sorted(needs),
                "timeout_minutes": int(timeout_match.group(1)) if timeout_match else None,
                "condition": condition_match.group(1) if condition_match else None,
                "matrix": matrix,
            }
            if graph[name]["condition"]:
                for adapter in adapter_jobs:
                    graph[name]["condition"] = graph[name]["condition"].replace(
                        f" && needs.{adapter}.result == 'success'", ""
                    )
    return graph


def workflow_job_test_layers(path):
    section = path.read_text().split("\njobs:\n", 1)[1]
    headings = list(re.finditer(r"(?m)^  ([A-Za-z0-9_-]+):\s*$", section))
    layers = {}
    for index, heading in enumerate(headings):
        end = headings[index + 1].start() if index + 1 < len(headings) else len(section)
        block = section[heading.start():end]
        layers[heading.group(1)] = sorted(
            layer
            for match in re.finditer(r"python3 scripts/run-test-layer\.py\s+([^\n;]+)", block)
            for layer in shlex.split(match.group(1))
        )
    return layers


class CiWorkflowTests(unittest.TestCase):
    def test_forgejo_ci_contracts_fetch_unmirrored_actions_from_github(self):
        workflow = (ROOT / ".forgejo/workflows/ci-contracts.yml").read_text()
        actionlint = (ROOT / ".github/actionlint.yaml").read_text()

        self.assertEqual(
            workflow.count("uses: https://github.com/taiki-e/install-action@"),
            2,
        )
        self.assertIn(
            "uses: https://github.com/dtolnay/rust-toolchain@",
            workflow,
        )
        self.assertIn(
            "https://github\\.com/(taiki-e/install-action|dtolnay/rust-toolchain)",
            actionlint,
        )

    def test_forgejo_workflow_omits_unsupported_permissions_block(self):
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()

        for workflow in (ROOT / ".forgejo/workflows").glob("*.yml"):
            with self.subTest(workflow=workflow.name):
                self.assertNotRegex(workflow.read_text(), r"(?m)^\s*permissions\s*:")
        self.assertIn("\npermissions:\n  contents: read\n", github)

    def test_forgejo_gate_event_profile_matches_github_build_linux(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()

        def event_block(workflow, event, stop_at):
            triggers = workflow.split("\non:\n", 1)[1].split(stop_at, 1)[0]
            start = triggers.index(f"  {event}:\n")
            remainder = triggers[start + len(f"  {event}:\n"):]
            next_event = re.search(r"(?m)^  [a-z_]+:\n", remainder)
            if next_event is None:
                return triggers[start:]
            return triggers[start:start + len(f"  {event}:\n") + next_event.start()]

        def trigger_events(workflow, stop_at):
            triggers = workflow.split("\non:\n", 1)[1].split(stop_at, 1)[0]
            return set(re.findall(r"(?m)^  ([a-z_]+):\n", triggers))

        github_events = trigger_events(github, "\npermissions:\n")
        forgejo_events = trigger_events(forgejo, "\nconcurrency:\n")
        self.assertEqual(
            github_events - {"schedule"},
            forgejo_events,
            "Forgejo should run on pushes, pull requests and manual dispatch, not on a timer",
        )

        for event in ("push", "pull_request"):
            if event in github_events and event in forgejo_events:
                with self.subTest(event=event):
                    self.assertTrue(
                        event_block(github, event, "\npermissions:\n")
                        == event_block(forgejo, event, "\nconcurrency:\n"),
                        f"{event} trigger settings differ",
                    )

        self.assertIn('cron: "13 14 * * 1"', github)

        github_triggers = github.split("\non:\n", 1)[1].split("\npermissions:\n", 1)[0]
        forgejo_triggers = forgejo.split("\non:\n", 1)[1].split("\nconcurrency:\n", 1)[0]
        self.assertNotIn("  schedule:\n", forgejo_triggers)
        self.assertIn("  workflow_dispatch:\n", github_triggers)
        self.assertIn("  workflow_dispatch:\n", forgejo_triggers)
        self.assertEqual(
            event_block(github, "workflow_dispatch", "\npermissions:\n"),
            event_block(forgejo, "workflow_dispatch", "\nconcurrency:\n"),
        )
        self.assertNotIn("if: github.event_name != 'pull_request'", forgejo)

    def test_forgejo_and_github_gate_job_graphs_match(self):
        expected = json.loads((ROOT / "scripts/test-layers.json").read_text())["gate_jobs"]
        github = workflow_job_graph(
            ROOT / ".github/workflows/build-linux.yml",
            {"ensure-ci-build-image", "current-stable-clippy"},
        )
        forgejo = workflow_job_graph(ROOT / ".forgejo/workflows/ci.yml")
        self.maxDiff = None
        self.assertEqual(expected, forgejo)
        self.assertEqual(github, forgejo)

    def test_heavy_matrix_parallelism_uses_dependency_stages(self):
        for path, adapters in (
            (ROOT / ".github/workflows/build-linux.yml", {"ensure-ci-build-image", "current-stable-clippy"}),
            (ROOT / ".forgejo/workflows/ci.yml", set()),
        ):
            graph = workflow_job_graph(path, adapters)
            with self.subTest(workflow=path.name):
                for first, followup in (("driver", "driver-followup"),):
                    self.assertIn(first, graph[followup]["needs"])
                    self.assertEqual(graph[first]["matrix"]["max-parallel"], 2)
                    self.assertEqual(len(graph[first]["matrix"]["group"]), 4)
                    self.assertLessEqual(len(graph[followup]["matrix"]["group"]), 2)
                source = path.read_text()
                for job, prerequisites in (
                    ("driver-followup", ("needs.pin-revision.result == 'success'", "needs.guards.result == 'success'", "needs.clippy.result == 'success'", "needs.test-build.result == 'success'")),
                ):
                    body = re.search(rf"(?ms)^  {job}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", source).group(1)
                    condition = re.search(r"(?m)^    if: (.+)$", body).group(1)
                    self.assertIn("always()", condition)
                    for prerequisite in prerequisites:
                        self.assertIn(prerequisite, condition)
    def test_forgejo_and_github_gate_concurrency_matches(self):
        concurrency = re.compile(r"(?ms)^concurrency:\n(.*?)(?=^[A-Za-z_][A-Za-z0-9_-]*:|\Z)")
        github = concurrency.search((ROOT / ".github/workflows/build-linux.yml").read_text())
        forgejo = concurrency.search((ROOT / ".forgejo/workflows/ci.yml").read_text())
        self.assertIsNotNone(github)
        self.assertIsNotNone(forgejo)
        self.assertEqual(github.group(1), forgejo.group(1))

    def test_every_forgejo_gate_job_finalizes_its_runner(self):
        source = (ROOT / ".forgejo/workflows/ci.yml").read_text().split("\njobs:\n", 1)[1]
        headings = list(re.finditer(r"(?m)^  ([A-Za-z0-9_-]+):\s*$", source))
        for index, heading in enumerate(headings):
            end = headings[index + 1].start() if index + 1 < len(headings) else len(source)
            job = source[heading.start():end]
            with self.subTest(job=heading.group(1)):
                self.assertRegex(job, r"(?m)^      - name: Finalize runner job\n        if: always\(\)")
                self.assertIn("bash src/scripts/cleanup-ci-job.sh", job)

    def test_forgejo_and_github_run_the_same_test_layers_per_gate_job(self):
        github = workflow_job_test_layers(ROOT / ".github/workflows/build-linux.yml")
        forgejo = workflow_job_test_layers(ROOT / ".forgejo/workflows/ci.yml")
        github.pop("ensure-ci-build-image")
        github.pop("current-stable-clippy")
        self.assertEqual(github, forgejo)

    def test_driver_bundle_permissions_handle_missing_empty_directories(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        section = workflow.split("\njobs:\n", 1)[1]
        driver = re.search(r"(?ms)^  driver:\n(.*?)(?=^  [A-Za-z0-9_-]+:\s*$|\Z)", section).group(1)
        self.assertIn('find "$RUNNER_TEMP/bookie-test-bundle" -type f \\', driver)
        self.assertNotIn(
            'find "$RUNNER_TEMP/bookie-test-bundle/tests" "$RUNNER_TEMP/bookie-test-bundle/bin"',
            driver,
        )

    def test_forgejo_contract_workflow_matches_github_contracts(self):
        github_path = ROOT / ".github/workflows/linux-ci-contracts.yml"
        forgejo_path = ROOT / ".forgejo/workflows/ci-contracts.yml"
        github = github_path.read_text()
        forgejo = forgejo_path.read_text()
        github_triggers = github.split("\non:\n", 1)[1].split("\npermissions:\n", 1)[0]
        forgejo_triggers = forgejo.split("\non:\n", 1)[1].split("\nconcurrency:\n", 1)[0]
        github_jobs = workflow_job_graph(github_path)
        forgejo_jobs = workflow_job_graph(forgejo_path)

        self.assertEqual(github_triggers, forgejo_triggers)
        self.assertEqual(set(github_jobs), {"workflow-lint", "workflow-security", "harness"})
        self.assertEqual(github_jobs, forgejo_jobs)
        self.assertIn("python3 scripts/run-test-layer.py workflow-lint", forgejo)
        self.assertIn("zizmor --offline", forgejo)
        self.assertIn("python3 scripts/run-test-layer.py harness packaging-contracts", forgejo)

    def test_forgejo_pr_title_workflow_matches_github_merge_rules(self):
        github_path = ROOT / ".github/workflows/pr-title.yml"
        forgejo_path = ROOT / ".forgejo/workflows/pr-title.yml"
        github = github_path.read_text()
        forgejo = forgejo_path.read_text()
        github_triggers = github.split("\non:\n", 1)[1].split("\npermissions:\n", 1)[0]
        forgejo_triggers = forgejo.split("\non:\n", 1)[1].split("\nconcurrency:\n", 1)[0]

        self.assertEqual(github_triggers, forgejo_triggers)
        self.assertEqual(workflow_job_graph(github_path), workflow_job_graph(forgejo_path))
        for workflow in (github, forgejo):
            self.assertIn("python3 scripts/check-pr-title.py \"$TITLE\"", workflow)
            self.assertIn("git diff --no-renames --name-only HEAD^1 HEAD -- CHANGELOG.md", workflow)

    def test_forgejo_and_github_pin_dispatch_revisions_with_the_same_script(self):
        workflows = {
            ".github/workflows/build-linux.yml": (ROOT / ".github/workflows/build-linux.yml").read_text(),
            ".forgejo/workflows/ci.yml": (ROOT / ".forgejo/workflows/ci.yml").read_text(),
        }
        for name, workflow in workflows.items():
            with self.subTest(workflow=name):
                self.assertIn("python3 scripts/check-ci-revision.py", workflow)
                self.assertIn("outputs:\n      revision: ${{ steps.pin.outputs.revision }}", workflow)
                jobs = workflow.split("\njobs:\n", 1)[1]
                headings = list(re.finditer(r"^  ([A-Za-z0-9_-]+):\s*$", jobs, re.MULTILINE))
                self.assertIn("pin-revision", {heading.group(1) for heading in headings})
                pin_job = re.search(r"(?ms)^  pin-revision:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                if name.startswith(".github/"):
                    self.assertIn("fetch-depth: 0", pin_job)
                else:
                    self.assertIn("uses: actions/checkout@", pin_job)
                    self.assertIn("fetch-depth: 0", pin_job)
                self.assertIn("ref: ${{ github.sha }}", pin_job)
                for index, heading in enumerate(headings):
                    if heading.group(1) == "pin-revision":
                        continue
                    end = headings[index + 1].start() if index + 1 < len(headings) else len(jobs)
                    block = jobs[heading.start() : end]
                    self.assertRegex(block, r"(?m)(^    needs:.*pin-revision|^      - pin-revision$)")
                    self.assertNotIn("${{ github.sha }}", block)
        self.assertIn("${{ needs.pin-revision.outputs.revision }}", workflows[".forgejo/workflows/ci.yml"])
        self.assertIn("ci-bundle-registry.py publish", workflows[".forgejo/workflows/ci.yml"])

    def test_ci_revision_validator_records_a_tag_and_refuses_pull_refs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            remote = root / "remote.git"
            source = root / "source"
            clone = root / "clone"
            output = root / "output"
            subprocess.run(["git", "init", "--bare", str(remote)], check=True, capture_output=True)
            subprocess.run(["git", "init", "--initial-branch=main", str(source)], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(source), "config", "user.name", "CI Test"], check=True)
            subprocess.run(["git", "-C", str(source), "config", "user.email", "ci@example.invalid"], check=True)
            (source / "source.txt").write_text("revision\n")
            subprocess.run(["git", "-C", str(source), "add", "source.txt"], check=True)
            subprocess.run(["git", "-C", str(source), "commit", "-m", "test revision"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(source), "tag", "v1"], check=True)
            (source / "source.txt").write_text("newer revision\n")
            subprocess.run(["git", "-C", str(source), "add", "source.txt"], check=True)
            subprocess.run(["git", "-C", str(source), "commit", "-m", "newer revision"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(source), "remote", "add", "origin", str(remote)], check=True)
            subprocess.run(["git", "-C", str(source), "push", "--all", "origin"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(source), "push", "--tags", "origin"], check=True, capture_output=True)
            subprocess.run(
                ["git", "--git-dir", str(remote), "symbolic-ref", "HEAD", "refs/heads/main"],
                check=True,
                capture_output=True,
            )
            subprocess.run(["git", "clone", str(remote), str(clone)], check=True, capture_output=True)
            revision = subprocess.run(
                ["git", "-C", str(clone), "rev-parse", "HEAD"],
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
            environment = os.environ | {
                "CI_EVENT_NAME": "workflow_dispatch",
                "CI_REQUESTED_REF": "v1",
                "GITHUB_OUTPUT": str(output),
            }
            subprocess.run(
                [sys.executable, str(ROOT / "scripts/check-ci-revision.py")],
                cwd=clone,
                env=environment,
                check=True,
                capture_output=True,
                text=True,
            )
            tagged_revision = subprocess.run(
                ["git", "-C", str(clone), "rev-parse", "v1"],
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
            self.assertNotEqual(revision, tagged_revision)
            self.assertEqual(output.read_text(), f"revision={tagged_revision}\n")
            subprocess.run(["git", "-C", str(clone), "switch", "--detach", "HEAD"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(clone), "branch", "-D", "main"], check=True, capture_output=True)
            environment["CI_REQUESTED_REF"] = "main"
            branch_output = root / "branch-output"
            environment["GITHUB_OUTPUT"] = str(branch_output)
            subprocess.run(
                [sys.executable, str(ROOT / "scripts/check-ci-revision.py")],
                cwd=clone,
                env=environment,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(branch_output.read_text(), f"revision={revision}\n")
            environment["GITHUB_OUTPUT"] = str(output)
            environment["CI_REQUESTED_REF"] = "refs/pull/12/head"
            rejected = subprocess.run(
                [sys.executable, str(ROOT / "scripts/check-ci-revision.py")],
                cwd=clone,
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertEqual(rejected.returncode, 1)
            self.assertIn("cannot pin a pull request ref", rejected.stderr)

    def test_closing_a_pull_request_cancels_its_runs_and_release_records_queue_wait(self):
        cancel = (ROOT / ".github/workflows/cancel-closed-pr-runs.yml").read_text()
        release = (ROOT / ".github/workflows/release.yml").read_text()

        self.assertIn("types: [closed]", cancel)
        self.assertIn("branches: [main]", cancel)
        self.assertIn("head_sha=$HEAD_SHA", cancel)
        self.assertIn("event=pull_request", cancel)
        self.assertIn("actions: write", cancel)
        self.assertIn("Queue wait before start", release)

    def test_gpui_jobs_build_into_the_directory_they_package_and_cache(self):
        workspace_config = (ROOT / ".cargo/config.toml").read_text()
        self.assertIn('target-dir = "target"', workspace_config)
        for workflow in ("release.yml", "gpui-binary.yml", "gpui-macos.yml"):
            text = (ROOT / ".github/workflows" / workflow).read_text().split("\njobs:\n", 1)[1]
            jobs = re.findall(r"(?ms)^  [a-z][a-z-]*:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", text)
            gpui_jobs = [job for job in jobs if "-p bookie-gpui" in job]
            self.assertTrue(gpui_jobs, workflow)
            for job in gpui_jobs:
                self.assertIn("CARGO_TARGET_DIR: target", job, workflow)

    def test_gpui_macos_always_reports_one_aggregate_check(self):
        workflow = (ROOT / ".github/workflows/gpui-macos.yml").read_text()
        trigger, jobs = workflow.split("\njobs:\n", 1)
        build = re.search(r"(?ms)^  build-and-test:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", jobs).group(1)
        result = re.search(r"(?ms)^  result:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", jobs).group(1)

        self.assertNotIn("paths:", trigger)
        self.assertIn("if: needs.changes.outputs.gpui == 'true'", build)
        self.assertLess(build.index("cargo clippy"), build.index("cargo build"))
        self.assertLess(build.index("cargo build"), build.index("cargo nextest run"))
        self.assertNotIn("\n  lint:\n", jobs)
        self.assertIn("name: GPUI macOS\n", result)
        self.assertIn("if: always() && !cancelled()", result)
        self.assertIn("needs: [changes, build-and-test]", result)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", trigger)
        self.assertIn('"$BUILD_RESULT" = "skipped" ] && [ "$GPUI_CHANGED" = "false"', result)

    def test_gpui_linux_clippy_always_reports_one_aggregate_check(self):
        workflow = (ROOT / ".github/workflows/gpui-clippy.yml").read_text()
        trigger, jobs = workflow.split("\njobs:\n", 1)
        pull_request = trigger.split("  pull_request:\n", 1)[1].split("  workflow_dispatch:", 1)[0]
        changes_match = re.search(r"(?ms)^  changes:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", jobs)
        clippy_match = re.search(r"(?ms)^  clippy:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", jobs)
        result_match = re.search(r"(?ms)^  result:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", jobs)
        self.assertIsNotNone(changes_match)
        self.assertIsNotNone(clippy_match)
        self.assertIsNotNone(result_match)
        changes = changes_match.group(1)
        clippy = clippy_match.group(1)
        result = result_match.group(1)

        self.assertNotIn("paths:", pull_request)
        self.assertIn("name: Detect GPUI changes", changes)
        self.assertIn("if: needs.changes.outputs.gpui == 'true'", clippy)
        self.assertIn("name: GPUI clippy (Linux)", result)
        self.assertIn("needs: [changes, clippy]", result)
        self.assertIn("if: always() && !cancelled()", result)
        self.assertIn('"$CLIPPY_RESULT" = "skipped" ] && [ "$GPUI_CHANGED" = "false"', result)
        self.assertIn('"$CLIPPY_RESULT" = "success" ] && [ "$GPUI_CHANGED" = "true"', result)

    def test_release_appimage_uses_the_arch_candidate_vendor_inputs_offline(self):
        release = (ROOT / ".github/workflows/release.yml").read_text()
        builder = (ROOT / "scripts/build-appimage.sh").read_text()
        appimage_job = re.search(r"(?ms)^  appimage:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", release).group(1)
        arch_job = re.search(r"(?ms)^  arch:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", release).group(1)

        self.assertIn("needs: [prepare, arch]", appimage_job)
        self.assertIn("actions/download-artifact", appimage_job)
        self.assertIn("name: release-inputs", appimage_job)
        self.assertIn("BOOKIE_RELEASE_INPUTS_DIR", appimage_job)
        self.assertIn("BOOKIE_RELEASE_COMMIT: ${{ github.sha }}", appimage_job)
        self.assertIn("BOOKIE_RELEASE_VERSION: ${{ needs.prepare.outputs.version }}", appimage_job)
        self.assertIn("name: release-inputs", arch_job)
        self.assertIn("target/arch-release-inputs/bookie-*", arch_job)
        self.assertIn("validate_release_inputs.py", builder)
        self.assertIn("CARGO_NET_OFFLINE=true", builder)
        self.assertIn("BUILD_INPUTS.json", builder)
        self.assertIn("appimage_build_toolchain", builder)
        self.assertIn("vendor_archive", builder)

    def test_test_bundle_groups_cover_their_consumers_without_copying_every_test_binary(self):
        bundle_config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        bundle_groups = bundle_config["groups"]
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version=1"], cwd=ROOT, text=True
        ))
        packages = {package["name"]: package for package in metadata["packages"]}
        for group, selections in bundle_groups.items():
            with self.subTest(group=group):
                self.assertIn(group, bundle_helper.BUNDLE_GROUPS)
                for kind, names in selections.items():
                    for name in names:
                        self.assertTrue(
                            any(target["test"] and kind in target["kind"]
                                for target in packages[name]["targets"]),
                            f"{group} has no testable {name}:{kind} target",
                        )
        direct = {(package, kind) for kind, packages in bundle_groups["direct"].items() for package in packages}

        self.assertEqual(
            {package for package, kind in direct if kind == "lib"},
            {"bookie-app-services", "bookie-core", "bookie-driver-clickhouse", "bookie-driver-sqlite", "bookie-policy"},
        )
        self.assertEqual(
            {package for package, kind in direct if kind == "test"},
            {"bookie-core", "bookie-driver-postgres", "bookie-driver-sqlite", "bookie-policy"},
        )
        self.assertNotIn("bin", bundle_groups["direct"])
        self.assertFalse(bundle_helper.target_selected("bookie-app", "lib", set(), direct))
        self.assertFalse(bundle_helper.target_selected("bookie-driver-duckdb", "test", set(), direct))
        self.assertEqual(
            set(bundle_groups),
            {"direct", "sandbox", "consumers", "driver-core", "driver-analytics", "driver-extended", "drivers",
             "pg-release", "socket-ssh", "driver-tls", "keyring"},
        )
        self.assertTrue({"bookie-mcp", "bookie-policy"} <= set(bundle_groups["consumers"]["lib"] + bundle_groups["consumers"]["test"]))
        self.assertNotIn("bookie-app", bundle_groups["consumers"]["test"])
        required_binaries = {
            "sandbox": {"bookie-agentd", "bookie-ssh"},
            "pg-release": {"bookie-agentd"},
            "socket-ssh": {"bookie-agentd", "bookie-ssh"},
            "keyring": {"bookie-agentd"},
        }
        for group, packages in required_binaries.items():
            with self.subTest(group=group):
                self.assertTrue(packages <= set(bundle_groups[group]["bin"]))
        for group in ("driver-core", "driver-analytics", "driver-extended"):
            self.assertTrue(bundle_groups[group]["test"])
        self.assertIn("bookie-policy", bundle_groups["driver-extended"]["test"])

    def test_test_bundle_copies_only_binaries_declared_for_its_group(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            messages = root / "build.jsonl"
            app_binary = root / "bookie-app"
            test_binary = root / "postgres-test"
            app_binary.write_bytes(b"app")
            test_binary.write_bytes(b"test")
            packages = [
                {"id": "app", "name": "bookie-app", "manifest_path": str(ROOT / "apps/linux/app/Cargo.toml")},
                {"id": "postgres", "name": "bookie-driver-postgres", "manifest_path": str(ROOT / "crates/drivers/postgres/Cargo.toml")},
            ]
            messages.write_text("\n".join(json.dumps(message) for message in (
                {"reason": "compiler-artifact", "package_id": "app", "target": {"kind": ["bin"], "name": "bookie-app"},
                 "profile": {"test": False}, "executable": str(app_binary)},
                {"reason": "compiler-artifact", "package_id": "postgres", "target": {"kind": ["test"], "name": "integration"},
                 "profile": {"test": True}, "executable": str(test_binary)},
            )) + "\n")

            def check_output(command, **kwargs):
                if command[0] == "cargo":
                    return json.dumps({"packages": packages}).encode()
                return "rustc 1.98.0" if kwargs.get("text") else b"rustc 1.98.0"

            with patch.object(bundle_helper.subprocess, "check_output", side_effect=check_output), \
                    patch.object(bundle_helper.subprocess, "run"):
                bundle_helper.create(root / "bundle", messages, "revision", "driver-core", package_kinds={
                    ("bookie-driver-postgres", "test"),
                })
                bundle_helper.create(root / "direct", messages, "revision", "direct", package_kinds={
                    ("bookie-app", "bin"), ("bookie-driver-postgres", "test"),
                })

            index = json.loads((root / "bundle/index.json").read_text())
            self.assertEqual(index["binaries"], {})
            self.assertNotIn("bin/bookie-app", index["files"])
            direct_index = json.loads((root / "direct/index.json").read_text())
            self.assertEqual(direct_index["binaries"], {})

    def test_headless_bundles_do_not_require_gtk_schemas(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            executable = root / "gpui-test"
            executable.write_bytes(b"test")
            messages = root / "build.jsonl"
            messages.write_text(json.dumps({
                "reason": "compiler-artifact", "package_id": "gpui",
                "target": {"kind": ["test"], "name": "ui"},
                "profile": {"test": True}, "executable": str(executable),
            }) + "\n")
            packages = [{"id": "gpui", "name": "bookie-gpui", "manifest_path": str(ROOT / "apps/gpui/Cargo.toml")}]

            def check_output(command, **kwargs):
                if command[0] == "cargo":
                    return json.dumps({"packages": packages}).encode()
                return "rustc 1.98.0" if kwargs.get("text") else b"rustc 1.98.0"

            with patch.object(bundle_helper.subprocess, "check_output", side_effect=check_output), \
                    patch.object(bundle_helper.subprocess, "run") as run:
                for group in ("gpui", "driver-core", "keyring"):
                    bundle_helper.create(root / group, messages, "revision", group)
            run.assert_not_called()
            for group in ("gpui", "driver-core", "keyring"):
                self.assertEqual(bundle_helper.verify(root / group, "revision", group)["build_group"], group)

    def test_only_gtk_test_bundle_groups_require_schemas(self):
        for group in ("gpui", "workspace", "sandbox", "direct", "consumers", "pg-release", "driver-core",
                      "driver-analytics", "driver-extended", "drivers", "socket-ssh", "driver-tls", "keyring"):
            with self.subTest(group=group):
                self.assertFalse(bundle_helper.needs_gtk_schemas(group))
        for group in ("default", "unit"):
            with self.subTest(group=group):
                self.assertTrue(bundle_helper.needs_gtk_schemas(group))

    def test_forgejo_driver_core_bundle_includes_pg_dump_targets(self):
        bundle_groups = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())["groups"]
        self.assertTrue({"bookie-app-services", "bookie-dump"} <= set(bundle_groups["driver-core"]["test"]))

    def test_specialized_bundles_include_everything_their_scripts_consume(self):
        config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        isolated = json.loads((ROOT / "scripts/isolated-tests.json").read_text())
        for package, target, _ in isolated["keyring"]:
            kind = "lib" if target.startswith("--") else "test"
            with self.subTest(package=package, target=target):
                self.assertIn(package, config["groups"]["keyring"][kind])
        for group in ("pg-release", "socket-ssh"):
            with self.subTest(group=group):
                self.assertIn("bookie-ssh", config["groups"][group]["bin"])

    def test_forgejo_workflow_and_actionlint_config_changes_run_contract_checks(self):
        workflow = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()

        self.assertEqual(workflow.count('".forgejo/workflows/**"'), 2)
        self.assertEqual(workflow.count('".github/actionlint.yaml"'), 2)

    def test_zizmor_scans_github_actions_not_forgejo_workflows(self):
        workflow = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        security = re.search(r"(?ms)^  workflow-security:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)

        self.assertIn("zizmor --offline", security)
        self.assertIn(".github/workflows/*.yml", security)
        self.assertNotIn(".forgejo/workflows/*.yml", security)

    def test_forgejo_change_contract_step_uses_env_for_event_values(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        step = re.search(
            r"(?ms)^      - name: Focused value-path change contracts\n(.*?)(?=^      - name: )",
            workflow,
        ).group(1)

        self.assertIn("BOOKIE_CI_REF: ${{ github.ref }}", step)
        self.assertIn("BOOKIE_CI_EVENT_NAME: ${{ github.event_name }}", step)
        self.assertIn("BOOKIE_CI_EVENT_BEFORE: ${{ github.event.before || 'HEAD^' }}", step)
        self.assertIn('"$BOOKIE_CI_REF"', step)
        self.assertNotIn('${{ github.ref }}"', step)
        self.assertNotIn('${{ github.event_name }}"', step)
        self.assertNotIn('${{ github.event.before', step.split("        run: |", 1)[1])

    def test_shared_github_and_forgejo_tiers_use_the_layer_catalog(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        for layer in (
            "app-server",
            "change-contracts",
            "keyring",
            "pg-dump",
            "postgres-release",
            "tls",
        ):
            with self.subTest(layer=layer):
                invocation = f"python3 scripts/run-test-layer.py {layer}"
                self.assertIn(invocation, github)
                self.assertIn(invocation, forgejo)

    def test_unused_dependency_check_uses_the_same_layer_on_both_providers(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        layer = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]["unused-dependencies"]
        invocation = "python3 scripts/run-test-layer.py unused-dependencies"
        github_supply_chain = re.search(r"(?ms)^  supply-chain:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", github).group(1)
        supply_chain = re.search(r"(?ms)^  supply-chain:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        self.assertIn("python3 scripts/run-test-layer.py supply-chain unused-dependencies", github_supply_chain)
        self.assertIn("python3 scripts/run-test-layer.py unused-dependencies", supply_chain)
        self.assertIn("cargo install --locked cargo-shear --version 1.13.4", github_supply_chain)
        self.assertIn("python3 scripts/check-integrity-markers.py", github_supply_chain)
        self.assertIn("cargo install --locked cargo-shear --version 1.13.4", supply_chain)
        self.assertNotRegex(supply_chain, r"(?m)^      CARGO_HOME: /cargo$")
        self.assertNotRegex(supply_chain, r"(?m)^      PATH: /cargo/bin:")
        self.assertIn("cargo-shear 1.13.4", layer["prerequisites"])
        self.assertEqual(layer["steps"][0]["argv"], ["cargo", "shear"])
        contracts = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        self.assertNotIn("  unused-dependencies:", contracts)
        self.assertNotIn('"**/Cargo.toml"', contracts)
        self.assertNotIn('"Cargo.lock"', contracts)

    def test_packaging_contracts_run_in_both_hosted_gates(self):
        layers = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        guards = re.search(r"(?ms)^  guards:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)
        harness = (ROOT / "scripts/test-harness.sh").read_text()

        self.assertEqual(layers["packaging-contracts"]["hosted_gate"],
                         "Linux CI contracts / harness; lab-ci / guards; lab-ci-contracts / harness")
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        github_guards = re.search(r"(?ms)^  guards:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", github).group(1)
        self.assertIn("bash scripts/test-harness.sh", guards)
        self.assertIn("bash scripts/test-harness.sh", github_guards)
        for command in (
            "python3 scripts/check-crate-boundaries.py",
            "python3 scripts/check-driver-id-branches.py",
            "python3 scripts/check-ui-patterns.py",
            "python3 scripts/release-notes.py fragments",
        ):
            with self.subTest(command=command):
                self.assertIn(command, guards)
                self.assertIn(command, github_guards)
        self.assertIn("python3 scripts/tests/test_arch_candidate.py", harness)
        self.assertIn("python3 scripts/tests/test_deb_package.py", harness)

    def test_forgejo_runs_the_shared_security_policy_layer(self):
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        security_policy = re.search(r"(?ms)^  security-policy:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)
        github_policy = re.search(r"(?ms)^  security-policy:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", github).group(1)

        self.assertIn("python3 scripts/run-test-layer.py security-policy", security_policy)
        self.assertIn("python3 scripts/run-test-layer.py security-policy", github_policy)

    def test_both_test_builders_run_the_shared_no_default_features_layer(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github_builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", github).group(1)
        forgejo_builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        self.assertIn("python3 scripts/run-test-layer.py no-default-features", github_builder)
        self.assertIn("python3 scripts/run-test-layer.py no-default-features", forgejo_builder)



    def test_driver_tls_and_postgres_release_fixtures_reach_the_docker_host(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo_workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        driver_tls = re.search(r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        forgejo_driver_tls = re.search(
            r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", forgejo_workflow
        ).group(1)
        self.assertIn("runs-on: [any-host, build-host]", forgejo_driver_tls)
        pg_release = re.search(r"(?ms)^  pg-release:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        forgejo_pg_release = re.search(
            r"(?ms)^  pg-release:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", forgejo_workflow
        ).group(1)
        tls_compose = (ROOT / "tests/fixtures/driver-tls/docker-compose.yml").read_text()
        release_compose = (ROOT / "tests/fixtures/postgres-release/docker-compose.yml").read_text()
        tls_fixture_script = (ROOT / "scripts/test-driver-tls.sh").read_text()
        tls_test_helpers = (ROOT / "tests/driver-tls/src/lib.rs").read_text()

        self.assertIn("BOOKIE_DRIVER_TLS_MYSQL_PORT: 13307", forgejo_driver_tls)
        self.assertIn(
            '"${BOOKIE_FIXTURE_BIND_ADDRESS:-127.0.0.1}:${BOOKIE_DRIVER_TLS_MYSQL_PORT:-3307}:3306"',
            tls_compose,
        )
        self.assertIn(
            '"${BOOKIE_FIXTURE_BIND_ADDRESS:-127.0.0.1}:${BOOKIE_DRIVER_TLS_REDIS_PORT:-6380}:6379"',
            tls_compose,
        )
        self.assertIn("options: --add-host=host.docker.internal:host-gateway", driver_tls)
        self.assertIn("BOOKIE_DRIVER_TLS_HOST: host.docker.internal", driver_tls)
        self.assertIn("BOOKIE_DRIVER_TLS_SSH_HOST: host.docker.internal", driver_tls)
        self.assertIn("BOOKIE_DRIVER_TLS_HOSTNAME: host.docker.internal", driver_tls)
        self.assertIn("BOOKIE_FIXTURE_BIND_ADDRESS: 0.0.0.0", driver_tls)
        self.assertEqual(
            len(re.findall(r"(?m)^    ports:$", tls_compose)),
            len(
                re.findall(
                    r'(?m)^\s+- "\$\{BOOKIE_FIXTURE_BIND_ADDRESS:-127\.0\.0\.1\}:(?:\d+|\$\{BOOKIE_DRIVER_TLS_MYSQL_PORT:-3307\}|\$\{BOOKIE_DRIVER_TLS_REDIS_PORT:-6380\}):\d+"$',
                    tls_compose,
                )
            ),
        )
        self.assertIn('getent ahostsv4 "$BOOKIE_DRIVER_TLS_HOST"', tls_fixture_script)
        self.assertIn("BOOKIE_DRIVER_TLS_WRONG_IDENTITY_HOST", tls_test_helpers)
        self.assertIn("/var/tmp/bookie-pg-release-fixtures:/var/tmp/bookie-pg-release-fixtures", pg_release)
        self.assertIn(
            "BOOKIE_FIXTURE_TOXIPROXY_CONFIG: /var/tmp/bookie-pg-release-fixtures/toxiproxy.json",
            pg_release,
        )
        self.assertIn(
            'install -m 0644 tests/fixtures/postgres-release/toxiproxy/toxiproxy.json "$BOOKIE_FIXTURE_TOXIPROXY_CONFIG"',
            pg_release,
        )
        self.assertIn(
            "BOOKIE_FIXTURE_TOXIPROXY_CONFIG: /var/cache/ci/tmp/bookie-pg-release-${{ github.run_id }}-${{ github.run_attempt }}.json",
            forgejo_pg_release,
        )
        self.assertIn(
            'install -D -m 0644 src/tests/fixtures/postgres-release/toxiproxy/toxiproxy.json "$BOOKIE_FIXTURE_TOXIPROXY_CONFIG"',
            forgejo_pg_release,
        )
        self.assertIn("TMPDIR: /var/cache/ci/tmp\n", forgejo_pg_release)
        self.assertIn('mkdir -p "$TMPDIR"', forgejo_pg_release)
        self.assertIn("${BOOKIE_FIXTURE_TOXIPROXY_CONFIG:-./toxiproxy/toxiproxy.json}", release_compose)
        self.assertIn("create_host_path: false", release_compose)

    def test_mongo_fixture_health_checks_wait_for_seeded_rows(self):
        compose = (ROOT / "tests/fixtures/driver-tls/docker-compose.yml").read_text()
        dockerfiles = {
            "mongo": "mongo/Dockerfile",
            "mongo-plain": "mongo-plain/Dockerfile",
        }
        for service, host in (("mongo", "mongo.bookie.test"), ("mongo-plain", "mongo-plain")):
            with self.subTest(service=service):
                block = re.search(rf"(?ms)^  {service}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", compose).group(1)
                self.assertIn(f"- {host}", block)
                self.assertIn("countDocuments() !== 3", block)
                self.assertNotIn("./seed:/docker-entrypoint-initdb.d:ro", block)
                dockerfile = (ROOT / "tests/fixtures/driver-tls" / dockerfiles[service]).read_text()
                self.assertIn("COPY seed/01-seed.js /docker-entrypoint-initdb.d/01-seed.js", dockerfile)

    def test_postgres_release_database_image_contains_seed_data(self):
        compose = (ROOT / "tests/fixtures/postgres-release/docker-compose.yml").read_text()
        db_dockerfile = (ROOT / "tests/fixtures/postgres-release/db/Dockerfile").read_text()
        db = re.search(r"(?ms)^  db:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", compose).group(1)
        self.assertNotIn("./seed:/docker-entrypoint-initdb.d:ro", db)
        self.assertIn("COPY seed/01-seed.sql /docker-entrypoint-initdb.d/01-seed.sql", db_dockerfile)
        self.assertIn("to_regclass('public.release_items')", db)


    def test_github_quick_and_forgejo_sandbox_use_the_same_test_script(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        preflight = (ROOT / "scripts/preflight.sh").read_text()
        layers = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]

        unit = re.search(r"(?ms)^  unit:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", github).group(1)
        self.assertIn('"$ROOT/scripts/test-sandbox.sh"', preflight)
        self.assertEqual(layers["sandbox"]["steps"][0]["argv"], ["bash", "scripts/test-sandbox.sh"])
        self.assertIn("python3 scripts/run-test-layer.py sandbox", github)
        self.assertIn("python3 scripts/run-test-layer.py sandbox", forgejo)
        self.assertIn("--expected-group workspace", unit)
        self.assertIn("--expected-group workspace", github)

    def test_github_and_forgejo_driver_tiers_both_run_duckdb_fixture_targets(self):
        local = (ROOT / "scripts/ci-local.sh").read_text()
        integration = local.split("run_integration() {", 1)[1].split("run_release() {", 1)[0]
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        driver = "".join(
            re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo)
        )
        groups = {
            "core": {"postgres", "mysql", "mssql"},
            "analytics": {"clickhouse", "redis", "mongodb"},
            "extended": {"oracle", "cassandra", "duckdb"},
        }
        group_script = (ROOT / "scripts/run-driver-group.sh").read_text()

        self.assertIn('bash scripts/run-driver-group.sh "$group"', integration)
        for group in ("driver-core-mssql", "driver-core-mysql", "driver-core-postgres", "driver-analytics",
                      "driver-extended", "socket-ssh"):
            self.assertRegex(driver, rf"(?m)^        group: \[.*\b{re.escape(group)}\b")
        self.assertIn('python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"', driver)
        for group, drivers in groups.items():
            with self.subTest(group=group):
                self.assertIn(f"{group}) drivers=({' '.join(sorted(drivers))}) ;;", group_script)
                self.assertIn(f'"driver-{group}"', (ROOT / "scripts/test-layers.json").read_text())

    def test_github_and_forgejo_run_the_same_change_contract_layer(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        unit = re.search(r"(?ms)^  unit:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        self.assertIn("python3 scripts/run-test-layer.py change-contracts", github)
        self.assertIn("python3 scripts/run-test-layer.py change-contracts", unit)
        self.assertIn('git merge-base HEAD origin/main', unit)
        self.assertIn("github.event.before", unit)
        self.assertIn('"$BOOKIE_CI_EVENT_NAME" != "push"', unit)
        direct_bundle = 'prepare-test-bundle.sh "${{ needs.pin-revision.outputs.revision }}" direct'
        self.assertIn(direct_bundle, unit)
        self.assertLess(unit.index(direct_bundle), unit.index("Focused value-path change contracts"))

    def test_forgejo_runs_gpui_model_and_interaction_tests(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        job = re.search(r"(?ms)^  gpui-tests:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("timeout-minutes:", job)
        self.assertIn("needs: [pin-revision, gpui-build]", job)
        self.assertIn('prepare-test-bundle.sh "${{ needs.pin-revision.outputs.revision }}" gpui', job)
        self.assertIn('nextest run --archive-file "$BOOKIE_TEST_BUNDLE/nextest.tar.zst"', job)
        self.assertIn('mkdir -p "$TMPDIR/bookie-gpui-${GITHUB_RUN_ID}"', job)
        self.assertIn('workspace_root="$PWD"', job)
        self.assertIn('test -r "$workspace_root/apps/gpui/tests/fixtures/orders.sqlite"', job)
        self.assertIn('--workspace-remap "$workspace_root"', job)
        self.assertIn('--extract-to "$TMPDIR/bookie-gpui-${GITHUB_RUN_ID}"', job)
        self.assertNotIn("cargo test", job)
        self.assertIn('rm -rf -- "$TMPDIR/bookie-gpui-${GITHUB_RUN_ID}"', job)

    def test_forgejo_jobs_fetch_the_bundle_group_they_execute(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        for name, group in (("unit", "workspace"), ("sandbox", "workspace"), ("gpui-tests", "gpui"),
                            ("security-policy", "consumers"),
                            ("consumers", "consumers"), ("pg-release", "pg-release"),
                            ("driver-tls", "driver-tls"), ("keyring", "keyring")):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                self.assertIn(f'prepare-test-bundle.sh "${{{{ needs.pin-revision.outputs.revision }}}}" {group}', job)
                self.assertIn("BOOKIE_REGISTRY_TOKEN: ${{ secrets.BOOKIE_REGISTRY_TOKEN }}", job)
                self.assertIn("/api/packages/trung/generic/bookie-test-bundles", job)
                self.assertNotIn("actions/download-artifact", job)
        driver = "".join(
            re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow)
        )
        self.assertIn('bash src/scripts/prepare-test-bundle.sh "${{ needs.pin-revision.outputs.revision }}" "$bundle_group"', driver)
        self.assertIn("BOOKIE_REGISTRY_TOKEN: ${{ secrets.BOOKIE_REGISTRY_TOKEN }}", driver)
        self.assertNotIn("actions/download-artifact", driver)

    def test_forgejo_bundle_transfer_uses_registry_and_github_keeps_actions_artifacts(self):
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        self.assertIn("ci-bundle-registry.py publish", builder)
        self.assertIn("BOOKIE_REGISTRY_TOKEN: ${{ secrets.BOOKIE_REGISTRY_TOKEN }}", builder)
        self.assertIn("/api/packages/trung/generic/bookie-test-bundles", builder)
        self.assertNotRegex(builder, r"bookie-tests-.*upload-artifact")
        self.assertIn("BOOKIE_BUNDLE_CACHE", (ROOT / "scripts/prepare-test-bundle.sh").read_text())
        self.assertIn("actions/upload-artifact@", github)
        self.assertIn("actions/download-artifact@", github)

    def test_forgejo_publishes_only_provider_consumed_bundle_groups(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        groups = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())["publish_groups"] + ["workspace"]
        self.assertIn('"publish_groups"', builder)
        self.assertIn('"workspace"', builder)
        self.assertIn('ci-bundle-registry.py publish "test-bundles/$group"', builder)
        self.assertIn("BOOKIE_REGISTRY_TOKEN: ${{ secrets.BOOKIE_REGISTRY_TOKEN }}", builder)
        self.assertEqual(builder.count("ci-bundle-registry.py publish"), 1)
        self.assertIn('print("\\n".join(json.load(open("src/scripts/ci-test-bundle-groups.json"))["publish_groups"] + ["workspace"]))', builder)
        self.assertNotIn("actions/upload-artifact", builder)
        self.assertIn("prune", builder)
        self.assertIn("--discover-references", builder)
        self.assertIn("BOOKIE_FORGEJO_TOKEN: ${{ secrets.FORGEJO_TOKEN }}", builder)
        prune_step = re.search(
            r"(?ms)^      - name: Remove expired test bundles with reference protection\n(.*?)(?=^      - name:|\Z)",
            builder,
        ).group(0)
        self.assertLess(builder.index("Remove expired test bundles"), builder.index("Build the default test bundle"))
        self.assertLess(builder.index("Remove expired test bundles"), builder.index("Publish source-pinned test bundles"))
        self.assertNotIn("if:", prune_step)
        self.assertIn("--retention-days 1 --delete --discover-references", prune_step)
        gpui_builder = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("src/scripts/ci-bundle-registry.py publish test-bundles/gpui", gpui_builder)
        self.assertNotIn("actions/upload-artifact", gpui_builder)

    def test_github_builds_and_runs_gpui_bundles_without_the_gtk_image(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        job = re.search(r"(?ms)^  gpui-tests:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn("needs: [pin-revision, gpui-build]", job)
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-gpui", job)
        self.assertIn("--expected-group gpui", job)
        self.assertIn("nextest run --archive-file", job)
        self.assertIn('mkdir -p "$RUNNER_TEMP/bookie-gpui-extract"', job)
        self.assertIn('workspace_root="$GITHUB_WORKSPACE"', job)
        self.assertIn('test -r "$workspace_root/apps/gpui/tests/fixtures/orders.sqlite"', job)
        self.assertIn('--workspace-remap "$workspace_root"', job)
        self.assertIn('--extract-to "$RUNNER_TEMP/bookie-gpui-extract"', job)
        self.assertNotIn("cargo test", job)
        self.assertIn('build-test-bundles.sh "$GITHUB_WORKSPACE/reusable-builds" all', builder)
        for group in ("direct", "workspace"):
            with self.subTest(group=group):
                self.assertIn(f"bookie-tests-${{{{ needs.pin-revision.outputs.revision }}}}-{group}", builder)
                self.assertIn(f"path: reusable-builds/{group}/", builder)
        self.assertNotIn('path: reusable-builds/gpui/', builder)
        gpui_builder = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn('path: gpui-build/gpui/', gpui_builder)
        self.assertIn('RUSTC_WRAPPER: ""', job)
        self.assertIn('"gpui-tests"', (ROOT / "scripts/test-layers.json").read_text())
        self.assertIn("needs: [pin-revision]", gpui_builder)
        for gpui_job in (gpui_builder, job):
            self.assertIn("runs-on: ubuntu-24.04", gpui_job)
            self.assertNotIn("ensure-ci-build-image", gpui_job)
            self.assertNotIn("container:", gpui_job)
            self.assertIn("bash scripts/install-gpui-ci-deps.sh", gpui_job)
        self.assertIn("libxkbcommon-x11-dev", (ROOT / "scripts/install-gpui-ci-deps.sh").read_text())

    def test_test_bundle_publication_contains_only_provider_consumed_groups(self):
        bundle_groups = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        groups = set(bundle_groups["publish_groups"]) | {"workspace"}

        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", github).group(1)
        forgejo_builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", forgejo).group(1)

        self.assertIn('build-test-bundles.sh "$GITHUB_WORKSPACE/reusable-builds" all', builder)
        self.assertIn('build-test-bundles.sh "$GITHUB_WORKSPACE/test-bundles" all', forgejo_builder)
        self.assertEqual(
            set(re.findall(r"name: bookie-tests-\$\{\{ needs\.pin-revision\.outputs\.revision \}\}-([a-z-]+)", builder)),
            groups,
        )
        self.assertEqual(builder.count("retention-days: 1"), len(bundle_groups["publish_groups"]) + 1)
        gpui_builder = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", github).group(1)
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-gpui", gpui_builder)
        self.assertIn("retention-days: 1", gpui_builder)
        self.assertIn('ci-bundle-registry.py publish "test-bundles/$group"', forgejo_builder)
        self.assertIn('"publish_groups"', forgejo_builder)
        self.assertNotIn('actions/upload-artifact', forgejo_builder)

    def test_driver_tls_uses_the_source_pinned_prebuilt_bundle_on_both_providers(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github_job = re.search(r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", github).group(1)
        forgejo_job = re.search(r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-driver-tls", github_job)
        self.assertIn('prepare-test-bundle.sh "${{ needs.pin-revision.outputs.revision }}" driver-tls', forgejo_job)
        for provider, job in (("github", github_job), ("forgejo", forgejo_job)):
            with self.subTest(provider=provider):
                self.assertIn('python3 scripts/run-test-layer.py tls', job)
                self.assertIn('BOOKIE_TEST_RUN_ID:', job)
        self.assertIn('BOOKIE_REQUIRE_PREBUILT: "1"', github_job)
        self.assertIn("needs: [pin-revision, ensure-ci-build-image, guards, clippy, test-build]", github_job)
        self.assertIn("timeout-minutes: 45", github_job)
        self.assertNotIn("dtolnay/rust-toolchain", github_job)
        self.assertNotIn("cargo test", github_job)

    def test_driver_tls_retains_failure_diagnostics_on_both_providers(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github_job = re.search(r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", github).group(1)
        forgejo_job = re.search(r"(?ms)^  driver-tls:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo).group(1)

        for provider, job, artifact_root in (
            ("github", github_job, "target/quality/*-layers"),
            ("forgejo", forgejo_job, "src/target/quality/*-layers"),
        ):
            with self.subTest(provider=provider):
                self.assertRegex(job, r"(?m)^      - name: (?:Retain driver TLS diagnostics|Upload validation evidence)$")
                if provider == "github":
                    self.assertIn("id: tls-fixture", job)
                    self.assertIn("always() && (steps.tls-fixture.outcome == 'success' ||", job)
                    self.assertIn("steps.tls-fixture.outcome == 'failure')", job)
                    self.assertIn("if-no-files-found: error", job)
                else:
                    self.assertIn("if: always()", job)
                self.assertIn(artifact_root, job)


    def test_github_fixture_uploads_require_a_completed_test_step(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        for job_id, step_id in (("b4-rollback", "rollback-fixture"), ("pg-release", "release-fixture")):
            with self.subTest(job=job_id):
                job = re.search(rf"(?ms)^  {job_id}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                upload = job.split("      - name: Upload validation evidence\n", 1)[1]
                self.assertIn(f"id: {step_id}", job)
                self.assertIn(f"always() && (steps.{step_id}.outcome == 'success' ||", upload)
                self.assertIn(f"steps.{step_id}.outcome == 'failure')", upload)
                self.assertIn("if-no-files-found: error", upload)

    def test_containerized_preflight_marks_workspace_safe_before_git(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        job = re.search(r"(?ms)^  guards:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        checkout = job.index("actions/checkout@")
        git_call = job.index("git rev-parse HEAD")
        safe_directory = job.index('git config --global --add safe.directory "$GITHUB_WORKSPACE"')
        self.assertLess(checkout, safe_directory)
        self.assertLess(safe_directory, git_call)



    def test_fast_checks_fetch_the_comparison_base_before_change_contracts(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        job = re.search(r"(?ms)^  unit:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        step = "      - name: Fetch the comparison base for changed-path tests"
        self.assertIn(step, job)
        fetch_step = job.split(step, 1)[1].split("      - ", 1)[0]
        self.assertIn("if: github.event_name == 'pull_request' || github.event_name == 'push'", fetch_step)
        self.assertIn("BOOKIE_CHANGE_BASE: ${{ github.event.pull_request.base.sha || github.event.before }}", fetch_step)
        self.assertIn('git fetch --no-tags --depth=1 origin "$BOOKIE_CHANGE_BASE"', fetch_step)
        self.assertLess(job.index(step), job.index("python3 scripts/run-test-layer.py change-contracts"))
        self.assertNotIn("fetch-depth: 0", job)

    def test_containerized_gtk_job_shares_docker_config_with_image_pulls(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        fast = re.search(r"^  consumers:\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)", workflow, re.M | re.S).group(1)
        container = fast.split("    container:\n", 1)[1].split("\n    env:\n", 1)[0]
        action = (ROOT / ".github/actions/dockerhub-login/action.yml").read_text()
        self.assertIn("DOCKER_CONFIG: /github/home/.docker", container)
        self.assertIn('docker login --username "${DOCKERHUB_USERNAME}" --password-stdin', action)

    def test_ci_build_artifacts_strip_symbols(self):
        build = (ROOT / "scripts/build-test-bundles.sh").read_text()
        self.assertIn('export CARGO_PROFILE_TEST_STRIP="${CARGO_PROFILE_TEST_STRIP:-symbols}"', build)
        self.assertIn('--message-format=json-render-diagnostics', build)
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()

    def test_root_lockfile_is_checked_before_building_test_bundles(self):
        build = (ROOT / "scripts/build-test-bundles.sh").read_text()
        lock_check = 'cargo metadata --locked --format-version 1 >/dev/null'
        self.assertIn(lock_check, build)
        self.assertLess(build.index(lock_check), build.index('cargo test --locked'))

    def test_forgejo_gpui_test_builder_installs_native_dependencies_and_builds_tests(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        job = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("- name: Install GPUI native dependencies", job)
        for package in ("libfontconfig-dev", "libwayland-dev", "libxkbcommon-x11-dev", "libvulkan-dev"):
            with self.subTest(package=package):
                self.assertIn(package, job)
        self.assertIn("- name: Build the GPUI test bundle", job)
        self.assertIn("build-test-bundles.sh", job)

    def test_forgejo_temporary_files_use_the_persistent_runner_volume(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        self.assertIn("TMPDIR: /var/cache/ci/target\n", workflow)
        self.assertIn("BOOKIE_BUNDLE_CACHE: /var/cache/ci/bundles", workflow)
        for name in ("clippy", "test-build"):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                self.assertIn("CARGO_TARGET_DIR: /target/bookie-${{ github.job }}", job)
                self.assertIn("TMPDIR: /target/tmp-${{ github.run_id }}-${{ github.job }}", job)
                self.assertIn('mkdir -p "$CARGO_TARGET_DIR" "$TMPDIR"', job)
                self.assertIn('touch "$CARGO_TARGET_DIR/.bookie-last-used" /target/.bookie-build-cache.lock', job)
                self.assertIn('exec 9>>/target/.bookie-build-cache.lock', job)
                self.assertIn('flock --exclusive 9', job)
                self.assertNotIn('rm -rf -- "$CARGO_TARGET_DIR"', job)
                self.assertIn('cleanup --min-free-gib 30', job)
        supply_chain = re.search(r"(?ms)^  supply-chain:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("runs-on: any-host", supply_chain)
        self.assertIn("CARGO_TARGET_DIR: /var/cache/ci/target/${{ github.run_id }}/${{ github.job }}", supply_chain)
        self.assertIn("TMPDIR: /var/cache/ci/tmp/${{ github.run_id }}/${{ github.job }}", supply_chain)
        self.assertNotIn("CARGO_TARGET_DIR: /target/", supply_chain)
        self.assertNotIn("TMPDIR: /target/", supply_chain)
        self.assertNotIn("CARGO_HOME:", supply_chain)
        self.assertNotIn("PATH:", supply_chain)
        self.assertIn('rm -rf -- "$CARGO_TARGET_DIR" "$TMPDIR"', supply_chain)
        guards = re.search(r"(?ms)^  guards:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("CARGO_TARGET_DIR: /var/cache/ci/target/bookie-guards-${{ github.run_id }}", guards)
        self.assertIn("TMPDIR: /var/cache/ci/tmp/bookie-guards-${{ github.run_id }}", guards)
        self.assertIn('RUSTC_WRAPPER: ""', guards)
        self.assertIn('mkdir -p "$TMPDIR"', guards)

    def test_build_host_jobs_ignore_sccache_server_io_errors(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        for name in ("clippy", "test-build"):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                self.assertIn("SCCACHE_IGNORE_SERVER_IO_ERROR: \"1\"", job)

    def test_postgres_release_temp_directory_stays_short_for_unix_sockets(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        job = re.search(r"(?ms)^  pg-release:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("CARGO_TARGET_DIR: /var/cache/ci/target/pg-release\n", job)
        self.assertIn("TMPDIR: /var/cache/ci/tmp\n", job)
        self.assertIn('mkdir -p "$TMPDIR"', job)
        control_path = Path("/var/cache/ci/tmp/bookie.XXXXXX/runtime/bookie/ssh/0123456789abcdef/01234567/control.0123456789abcdef")
        self.assertLess(len(os.fsencode(control_path)), 108)

    def test_github_postgres_release_temp_directory_stays_short_for_unix_sockets(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        job = re.search(r"(?ms)^  pg-release:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn("TMPDIR: /tmp\n", job)
        self.assertIn('mkdir -p "$TMPDIR"', job)
        control_path = Path("/tmp/bookie.XXXXXX/runtime/bookie/ssh/0123456789abcdef/01234567/control.0123456789abcdef")
        self.assertLess(len(os.fsencode(control_path)), 108)

    def test_postgres_socket_fixture_waits_for_server_readiness(self):
        script = (ROOT / "scripts/test-postgres-socket.sh").read_text()
        self.assertIn('docker exec "$container_name" pg_isready', script)
        self.assertIn("for _ in $(seq 1 60); do", script)

    def test_actionlint_uses_a_read_only_go_module_lock(self):
        workflow = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        module = (ROOT / "scripts/tools/actionlint/go.mod").read_text()
        sums = ROOT / "scripts/tools/actionlint/go.sum"
        self.assertIn("go-version: 1.25.12", workflow)
        self.assertIn("working-directory: scripts/tools/actionlint", workflow)
        self.assertIn("GOFLAGS: -mod=readonly", workflow)
        self.assertIn("GOTOOLCHAIN: local", workflow)
        self.assertIn("go install github.com/rhysd/actionlint/cmd/actionlint", workflow)
        self.assertNotIn("actionlint/cmd/actionlint@", workflow)
        self.assertIn("go 1.25.12", module)
        self.assertIn("tool github.com/rhysd/actionlint/cmd/actionlint", module)
        self.assertIn("github.com/rhysd/actionlint v1.7.12", module)
        self.assertTrue(sums.is_file())
        self.assertGreater(sums.stat().st_size, 0)
    def test_headless_fixtures_wait_for_cheap_checks_without_serializing_behind_widgets(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        expected = {"pin-revision", "guards", "clippy", "test-build"}
        for name in ("driver", "pg-release", "driver-tls"):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                dependencies = re.search(r"(?m)^    needs: \[(.+)\]$", job).group(1)
                self.assertEqual({item.strip() for item in dependencies.split(",")}, expected)

    def test_default_test_jobs_wait_for_the_one_test_bundle_and_duckdb_runs_with_the_drivers(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        default_build = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
        self.assertIn('build-test-bundles.sh "$GITHUB_WORKSPACE/test-bundles" all', default_build)
        bundle_config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        self.assertEqual(set(bundle_config["publish_groups"]) | {"workspace"},
                         {"direct", "consumers", "driver-core", "driver-analytics", "driver-extended",
                          "pg-release", "socket-ssh", "driver-tls", "keyring", "workspace"})
        gpui_build = re.search(r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn('build-test-bundles.sh "$GITHUB_WORKSPACE/test-bundles" gpui', gpui_build)
        self.assertIn('src/scripts/ci-bundle-registry.py publish test-bundles/gpui', gpui_build)
        self.assertIn('BOOKIE_REGISTRY_TOKEN: ${{ secrets.BOOKIE_REGISTRY_TOKEN }}', gpui_build)
        self.assertNotIn("duckdb-build", workflow)
        self.assertNotRegex(workflow, r"(?m)^  duckdb:\n")
        for name in ("unit", "sandbox", "driver", "consumers"):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                self.assertIn("test-build", re.search(r"(?m)^    needs: \[(.+)\]$", job).group(1))
        driver = "".join(
            re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow)
        )
        workspace_driver_names = {
            tomllib.loads(path.read_text())["package"]["name"].removeprefix("bookie-driver-")
            for path in (ROOT / "crates/drivers").glob("*/Cargo.toml")
        }
        forgejo_groups = {
            name.strip()
            for matrix in re.findall(r"(?m)^        group: \[(.+)\]$", driver)
            for name in matrix.split(",")
        }
        local_integration = (ROOT / "scripts/ci-local.sh").read_text().split("run_integration() {", 1)[1]
        group_script = (ROOT / "scripts/run-driver-group.sh").read_text()
        github_groups = set(re.findall(r"for group in ([^;]+);", local_integration)[0].split())
        group_drivers = set(re.findall(r"\w+\) drivers=\(([^)]*)\)", group_script)[0].split())
        for match in re.findall(r"\w+\) drivers=\(([^)]*)\)", group_script)[1:]:
            group_drivers.update(match.split())
        self.assertEqual(forgejo_groups, {
            "driver-core-mssql", "driver-core-mysql", "driver-core-postgres", "driver-analytics",
            "driver-extended", "socket-ssh",
        })
        self.assertEqual(group_drivers, workspace_driver_names - {"sqlite"})
        suites = json.loads((ROOT / "scripts/test-layers.json").read_text())["driver_suites"]
        self.assertEqual(set(suites), group_drivers)
        self.assertEqual(suites["duckdb"]["driver"], ["integration", "read_only", "missing_file", "conformance"])

    def test_github_jobs_fetch_the_bundle_groups_they_execute(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        expected = {"unit": ("workspace", "direct"), "sandbox": ("workspace",)}
        for name, groups in expected.items():
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
                self.assertIn("test-build", job)
                self.assertIn("actions/download-artifact@", job)
                for group in groups:
                    with self.subTest(group=group):
                        self.assertIn(f"--expected-group {group}", job)
                        self.assertIn(f"bookie-tests-${{{{ needs.pin-revision.outputs.revision }}}}-{group}", job)
                self.assertNotIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-default", job)
        integration = "".join(
            re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow)
        )
        for group in ("driver-core-mssql", "driver-core-mysql", "driver-core-postgres", "driver-analytics",
                      "driver-extended", "socket-ssh"):
            self.assertRegex(integration, rf"(?m)^        group: \[.*\b{re.escape(group)}\b")
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-driver-core", integration)
        self.assertIn('--expected-group "$bundle_group"', integration)
        self.assertIn('python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"', integration)
        self.assertIn("regression-integration-${{ matrix.group }}-${{ github.run_id }}-${{ github.run_attempt }}", integration)
        sandbox = re.search(r"(?ms)^  sandbox:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn('BOOKIE_REQUIRE_PREBUILT: "1"', sandbox)
        consumers = re.search(r"(?ms)^  consumers:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn('BOOKIE_REQUIRE_PREBUILT: "1"', consumers)
        preflight = re.search(r"(?ms)^  guards:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        self.assertIn("needs.ensure-ci-build-image.outputs.tag", preflight)
        preflight_script = (ROOT / "scripts/preflight.sh").read_text()
        sandbox_script = (ROOT / "scripts/test-sandbox.sh").read_text()
        builder = (ROOT / "scripts/build-test-bundles.sh").read_text()
        self.assertIn("bookie-driver-redis", (ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        self.assertIn("--package-kind", builder)
        self.assertIn("ci-test-bundle-groups.json", builder)
        self.assertIn("nextest archive --locked --workspace --exclude bookie-app --exclude bookie-gpui --lib --bins --tests", builder)
        self.assertIn("--group workspace", builder)
        self.assertNotIn("sandbox-nextest.tar.zst", builder)
        bundle_config = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())
        bundle_groups = bundle_config["groups"]
        self.assertIn("bookie-core", bundle_groups["direct"]["lib"])
        self.assertIn("bookie-mcp", bundle_groups["consumers"]["lib"])
        builder_workflow = re.search(
            r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)",
            (ROOT / ".github/workflows/build-linux.yml").read_text(),
        ).group(1)
        uploaded_groups = re.findall(
            r"name: bookie-tests-\$\{\{ needs\.pin-revision\.outputs\.revision \}\}-([a-z-]+)",
            builder_workflow,
        )
        self.assertEqual(
            set(uploaded_groups), set(bundle_config["publish_groups"]) | {"workspace"}
        )
        gpui_builder = re.search(
            r"(?ms)^  gpui-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)",
            (ROOT / ".github/workflows/build-linux.yml").read_text(),
        ).group(1)
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-gpui", gpui_builder)
        self.assertIn('BOOKIE_UNIT_BUNDLE:-${BOOKIE_TEST_BUNDLE:-}', preflight_script)
        self.assertIn('BOOKIE_SANDBOX_BUNDLE:-${BOOKIE_TEST_BUNDLE:-}', sandbox_script)
        self.assertIn("--workspace-remap", preflight_script)

    def test_native_duckdb_build_jobs_normalize_and_clean_the_shared_compiler_cache(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        for name in ("clippy", "test-build"):
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                self.assertIn("RUSTC_WRAPPER: sccache", job)
                self.assertIn("CMAKE_C_COMPILER_LAUNCHER: /tools/sccache", job)
                self.assertIn("CMAKE_CXX_COMPILER_LAUNCHER: /tools/sccache", job)
                self.assertIn("SCCACHE_DIR: /cargo/sccache", job)
                self.assertIn("PATH: /tools:/opt/cargo/bin:/usr/local/bin:/usr/bin:/bin", job)
                self.assertIn("CARGO_TARGET_DIR: /target/bookie-${{ github.job }}", job)
                self.assertIn("TMPDIR: /target/tmp-${{ github.run_id }}-${{ github.job }}", job)
                self.assertIn("SCCACHE_BASEDIRS: /target/bookie-${{ github.job }}", job)
                self.assertIn("SCCACHE_SERVER_UDS: /target/tmp-${{ github.run_id }}-${{ github.job }}/sccache.sock", job)
                self.assertIn("sccache --start-server", job)
                self.assertIn("sccache --show-stats", job)
                self.assertIn("ci-cache.py --root /target", job)
                if name == "linux-build":
                    self.assertIn("python3 src/scripts/ci-cache.py --root /target", job)
                stop = job.index("sccache --stop-server")
                cleanup = job.index('rm -rf -- "$TMPDIR"')
                self.assertLess(stop, cleanup)
                self.assertNotIn('rm -rf -- "$CARGO_TARGET_DIR"', job)

    def test_long_jobs_keep_artifact_dependencies_when_scheduled_after_fast_checks(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        jobs = (
            "driver", "consumers",
            "pg-release", "driver-tls",
            "keyring", "supply-chain",
        )
        for name in jobs:
            with self.subTest(job=name):
                job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
                dependencies = re.search(r"(?m)^    needs: \[(.+)\]$", job).group(1)
                expected = {"pin-revision", "guards", "clippy"}
                if name not in {"supply-chain", "gtk", "gtk-server"}:
                    expected.add("test-build")
                if name in {"gtk", "gtk-server"}:
                    expected.remove("clippy")
                    expected.add("linux-build")
                self.assertEqual({item.strip() for item in dependencies.split(",")}, expected)
        for name in ("unit", "sandbox"):
            job = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow).group(1)
            self.assertNotRegex(job, r"(?m)^    (if|continue-on-error):")


    def test_cargo_path_covers_runner_service_homes(self):
        for name in ("ci", "nightly"):
            workflow = (ROOT / f".forgejo/workflows/{name}.yml").read_text()
            cargo_path = re.search(r"(?m)^  PATH: (.+)$", workflow).group(1)
            self.assertIn("/opt/cargo/bin", cargo_path, name)
            self.assertIn("/home/runner/.cargo/bin", cargo_path, name)
            self.assertIn("/home/ubuntu/.cargo/bin", cargo_path, name)

    def test_driver_tls_mssql_healthchecks_wait_for_the_seeded_database(self):
        compose = (ROOT / "tests/fixtures/driver-tls/docker-compose.yml").read_text()
        mssql_services = compose[compose.index("  mssql:"):]
        self.assertEqual(mssql_services.count('-d bookie -Q "SELECT 1"'), 3)

    def test_acceptance_jobs_use_any_host_and_builder_pools(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"(?ms)^  ([a-z][a-z0-9-]*):\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow))
        self.assertNotIn("ci-pilot", workflow)
        for name in ("clippy", "test-build"):
            with self.subTest(job=name):
                self.assertIn("runs-on: build-host", jobs[name])
        self.assertIn("runs-on: [any-host, build-host]", jobs["driver-tls"])
        for name in (
            "guards", "unit", "sandbox", "driver",
            "consumers", "pg-release", "keyring", "supply-chain",
        ):
            with self.subTest(job=name):
                self.assertIn("runs-on: any-host", jobs[name])

    def test_driver_tls_fixture_wait_is_bounded_with_failure_diagnostics(self):
        script = (ROOT / "scripts/test-driver-tls.sh").read_text()
        self.assertIn("compose up -d --build --wait --wait-timeout 300", script)
        self.assertIn("compose ps --all", script)
        self.assertIn("docker inspect --format '{{json .State.Health}}'", script)
        self.assertIn("compose logs --no-color --tail 50", script)

    def test_forgejo_jobs_bound_runtime_and_scope_checkout_credentials(self):
        for name, expected_checkouts in (("ci", 18), ("nightly", 5)):
            workflow = (ROOT / f".forgejo/workflows/{name}.yml").read_text()
            jobs = workflow.split("\njobs:\n", 1)[1]
            headings = list(re.finditer(r"^  ([A-Za-z0-9_-]+):\s*$", jobs, re.MULTILINE))
            self.assertTrue(headings, name)
            for index, heading in enumerate(headings):
                end = headings[index + 1].start() if index + 1 < len(headings) else len(jobs)
                block = jobs[heading.start() : end]
                self.assertRegex(block, r"(?m)^    timeout-minutes: [1-9][0-9]*$", heading.group(1))

            self.assertNotIn("git clone --quiet", workflow)
            self.assertEqual(
                workflow.count("BOOKIE_FORGEJO_TOKEN: ${{ secrets.FORGEJO_TOKEN }}"),
                1 if name == "ci" else 0,
            )
            self.assertEqual(workflow.count("uses: actions/checkout@11bd71901bbe5b1630ceea73d27597364c9af683"), expected_checkouts)
            self.assertEqual(workflow.count("token: ${{ secrets.FORGEJO_TOKEN }}"), expected_checkouts)
            self.assertEqual(workflow.count("persist-credentials: false"), expected_checkouts)
            expected_full_fetches = 2 if name == "ci" else 1
            self.assertEqual(workflow.count("fetch-depth: 0"), expected_full_fetches)
            self.assertEqual(workflow.count("fetch-depth: 1"), expected_checkouts - expected_full_fetches)
            self.assertEqual(len(re.findall(r"(?m)^\s+path: src\s*$", workflow)), expected_checkouts)
            self.assertIn("name: Check runner space before checkout", workflow)
            for index, heading in enumerate(headings):
                end = headings[index + 1].start() if index + 1 < len(headings) else len(jobs)
                block = jobs[heading.start() : end]
                if "uses: actions/checkout@" not in block:
                    continue
                full_history = {"ci": {"pin-revision", "unit"}, "nightly": {"plan"}}[name]
                expected_depth = "0" if heading.group(1) in full_history else "1"
                self.assertRegex(block, rf"(?m)^          fetch-depth: {expected_depth}$", heading.group(1))

    def test_cargo_about_comes_from_the_pinned_installer_and_is_never_built_in_ci(self):
        for path in (
            ".github/workflows/build-linux.yml",
            ".github/workflows/linux-ci-contracts.yml",
            ".forgejo/workflows/ci.yml",
        ):
            with self.subTest(workflow=path):
                self.assertNotIn("cargo install cargo-about", (ROOT / path).read_text())
        harness = (ROOT / "scripts/test-harness.sh").read_text()
        self.assertLess(
            harness.index("scripts/ensure-cargo-about.sh"),
            harness.index("scripts/update-third-party-notices.py --check"),
        )

    def test_forgejo_ci_concurrency_group_is_per_ref(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        match = re.search(r"^concurrency:\n((?:[ \t]+[^\n]*\n)+)", workflow, re.MULTILINE)
        self.assertIsNotNone(match)
        settings = dict(line.strip().split(":", 1) for line in match[1].splitlines())
        self.assertEqual(
            settings["group"].strip(),
            "build-linux-${{ github.event_name }}-${{ github.ref }}-${{ inputs.ref || 'auto' }}",
        )
        self.assertEqual(settings["cancel-in-progress"].strip(), "${{ github.event_name == 'pull_request' }}")
        gate = (ROOT / "scripts/forgejo-gate.sh").read_text()
        self.assertIn('printf \'%s/%s\' "$remote" "$target" | sha256sum', gate)


    def test_forgejo_driver_jobs_reuse_and_clean_the_run_scoped_database(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        driver = workflow.split("  driver:\n", 1)[1].split("  consumers:\n", 1)[0]
        script = (ROOT / "scripts/run-driver-group.sh").read_text()
        self.assertIn("TMPDIR: /var/cache/ci/tmp/b-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.group }}", driver)
        self.assertIn("BOOKIE_TEST_RUN_ID: forgejo-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.group }}", driver)
        self.assertIn('python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"', driver)
        self.assertIn("timeout-minutes: 90", driver)
        self.assertIn('mkdir -p "${TMPDIR:-/tmp}"', script)
        self.assertIn("cleanup-testcontainers.py", script)
        self.assertIn("trap finish EXIT", script)
        self.assertIn("--test-threads=1", script)

    def test_socket_ssh_control_path_fits_the_unix_socket_limit(self):
        temporary = "/var/cache/ci/tmp/b-" + "9" * 12 + "-99-socket-ssh"
        control_path = f"{temporary}/.tmpABCDEF/run/ssh/{'a' * 16}/{'b' * 8}/control.askpass"
        self.assertLessEqual(len(control_path.encode()), 107)

    def test_socket_ssh_job_cleans_run_scoped_containers_on_cancel(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        job = "".join(re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", workflow))
        script = (ROOT / "scripts/test-postgres-socket.sh").read_text()
        self.assertIn("BOOKIE_TEST_RUN_ID: forgejo-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.group }}", job)
        for group in ("driver-core-mssql", "driver-core-mysql", "driver-core-postgres", "driver-analytics",
                      "driver-extended", "socket-ssh"):
            self.assertRegex(job, rf"(?m)^        group: \[.*\b{re.escape(group)}\b")
        self.assertIn("if: matrix.group == 'socket-ssh'", job)
        self.assertIn("cleanup-testcontainers.py", job)
        self.assertIn("trap 'cleanup_testcontainers; exit 143' TERM", job)
        self.assertIn("trap 'cleanup_testcontainers; exit 130' INT", job)
        self.assertIn('--label "com.bookie.test-run=$test_run_id"', script)
        self.assertIn("trap 'exit 143' TERM", script)
        self.assertIn("trap 'exit 130' INT", script)

    def test_bounded_operation_guard_catches_multiline_calls(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "fixture.rs"
            source.write_text("connection\n    .query(\"SELECT 1\");\nconn.fetch_columns(None, \"x\");\nconnection.execute_controlled(\"ok\", &control);\n")
            found = list(bounded_checker.unbounded_calls([source]))
        self.assertEqual([row[2] for row in found], ["connection .query(", "conn.fetch_columns("])

    def test_bounded_operation_guard_checks_gpui_production_sources(self):
        import contextlib
        import io

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "apps/gpui/src/live.rs"
            source.parent.mkdir(parents=True)
            source.write_text('connection.query("SELECT 1");\n')
            with patch.object(bounded_checker, "ROOT", root), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(bounded_checker.main(), 1)
                source.write_text('connection.query_controlled("SELECT 1", control);\n')
                self.assertEqual(bounded_checker.main(), 0)

    def test_cross_consumer_server_targets_are_gated_and_documented(self):
        local = (ROOT / "scripts/ci-local.sh").read_text()
        for package, target in [
            ("bookie-mcp", "mongodb_extended_json"),
            ("bookie-mcp", "postgres_custom_enum"),
            ("bookie-policy", "session_postgres"),
            ("bookie-policy", "session_mssql"),
        ]:
            self.assertIn(f"-p {package} --test {target} -- --include-ignored --test-threads=1", local)
        registry = json.loads((ROOT / "scripts/isolated-tests.json").read_text())
        self.assertEqual({entry[0] for entry in registry["gtk"]}, {"bookie-app"})
        self.assertEqual(
            {entry[2].split("::")[-1] for entry in registry["app-server"]},
            {
                "postgres_numeric_parser_outputs_round_trip_through_server",
                "postgres_extended_temporal_grid_edits_preserve_native_values",
                "value_contract_postgres_temporal_array_grid_edits_preserve_boundaries_and_siblings",
                "value_contract_postgres_float4_array_grid_edit_preserves_extreme_values_and_sibling",
                "value_contract_postgres_integer_array_grid_edits_preserve_width_and_siblings",
                "value_contract_postgres_text_array_grid_edit_preserves_escaped_values_and_siblings",
                "value_contract_postgres_bit_array_grid_edit_preserves_wire_values_and_sibling",
                "value_contract_postgres_citext_array_grid_edit_preserves_case_nulls_and_sibling",
                "value_contract_clickhouse_enum8_and_enum16_preserve_labels_and_refuse_ambiguous_edits",
                "value_contract_mysql_unparseable_procedure_uses_human_approval_before_execution",
                "value_contract_mongodb_int32_grid_edit_preserves_integer_width",
                "value_contract_mongodb_date_grid_edit_preserves_millisecond_instant",
                "value_contract_mongodb_decimal128_grid_edit_preserves_wide_precision",
                "value_contract_mongodb_nested_document_edit_preserves_extended_bson_and_row_identity",
                "value_contract_mongodb_off_page_type_change_during_census_refuses_edit",
                "value_contract_mongodb_browse_uses_a_bounded_sample_and_page_find",
                "value_contract_mongodb_census_is_not_a_snapshot_for_already_read_documents",
                "value_contract_mongodb_run_find_merges_page_types_and_exports_materialized_values",
                "postgres_value_query_refetches_by_enum_and_domain_composite_key",
                "a_select_that_calls_a_writing_function_runs_outside_a_read_only_cursor",
                "mysql_value_query_refetches_the_exact_blob_for_a_composite_key",
                "mssql_value_query_refetches_the_exact_blob_for_a_composite_key",
                "clickhouse_value_query_refuses_duplicate_sort_keys",
                "mongodb_guarded_refetch_preserves_long_text_and_binary_values",
                "redis_guarded_refetch_preserves_binary_key_and_value",
                "value_contract_mysql_unsigned_integer_grid_edits_refuse_coercion_and_preserve_u64",
                "value_contract_mysql_temporal_parser_keyed_edit_preserves_native_values_and_siblings",
                "value_contract_mysql_enum_set_keyed_edits_preserve_native_values_across_sql_modes",
                "value_contract_mariadb_enum_set_grid_edit_preserves_values_across_sql_modes",
                "value_contract_mysql_spatial_grid_refusal_preserves_native_bytes",
                "value_contract_mysql_bit_parser_edits_preserve_native_values",
                "value_contract_mongodb_collection_wide_mixed_metadata_refuses_edit",
                "value_contract_mssql_legacy_datetime_text_grid_edit_preserves_wire_value_and_siblings",
                "value_contract_mssql_datetimeoffset_grid_edit_preserves_local_time_offset_and_siblings",
                "value_contract_mssql_max_values_survive_connection_session_and_consumers",
                "value_contract_mssql_server_owned_columns_use_native_defaults_across_consumers",
                "value_contract_postgres_csv_import_preserves_explicit_identity_values",
                "a_pinned_spooled_page_reloads_without_retaining_its_payload",
                "evicting_old_stream_pins_releases_their_pages_and_unpin_releases_the_rest",
                "closing_one_of_two_editors_releases_only_its_pinned_and_active_stream_pages",
                "mcp_catalog_tools_follow_restricted_postgres_role_visibility",
            },
        )
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        fast = workflow.split("  consumers:\n", 1)[1].split("  gtk-safety:\n", 1)[0]
        for required in [
            "run-test-layer.py app-server",
            "/var/run/docker.sock:/var/run/docker.sock",
            "./.github/actions/dockerhub-login",
            "secrets.DOCKERHUB_USERNAME",
            "secrets.DOCKERHUB_TOKEN",
            "credentials:",
        ]:
            self.assertIn(required, fast)
        ledger = subprocess.check_output(["python3", str(ROOT / "scripts/inventory-ignored-tests.py")], text=True)
        for package, target in [
            ("bookie-mcp", "mongodb_extended_json"),
            ("bookie-mcp", "postgres_custom_enum"),
            ("bookie-policy", "session_postgres"),
            ("bookie-policy", "session_mssql"),
        ]:
            self.assertIn(f"-p {package} --test {target}", ledger)
        self.assertIn("scripts/run-test-layer.py app-server", ledger)
        self.assertNotIn("bookie-driver-tests", ledger)
        self.assertNotIn("bookie-driver-src", ledger)

    def test_value_search_postgres_runs_in_every_consumer_gate(self):
        command = "-p bookie-app-services --test it value_search_postgres:: -- --include-ignored --test-threads=1"
        for path in ("scripts/ci-local.sh", ".github/workflows/build-linux.yml", ".forgejo/workflows/ci.yml"):
            self.assertIn(command, (ROOT / path).read_text(), path)
        groups = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())["groups"]
        self.assertIn("bookie-app-services", groups["consumers"]["test"])

    def test_mysql_preview_tests_are_in_the_source_pinned_consumer_gate(self):
        bundle_groups = json.loads((ROOT / "scripts/ci-test-bundle-groups.json").read_text())["groups"]
        self.assertTrue({"bookie-app-services", "bookie-mcp"} <= set(bundle_groups["consumers"]["test"]))
        layer = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]["app-server"]
        commands = [step["argv"] for step in layer["steps"]]
        self.assertEqual(commands, [
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-mcp", "--test",
                "mysql_preview_engines", "--", "--include-ignored", "--test-threads=1",
            ],
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-app-services", "--test",
                "it", "snapshot_export_postgres::", "--", "--include-ignored", "--test-threads=1",
            ],
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-app-services", "--test",
                "it", "browse_long_text_preview_engines::mysql_previews_a_huge_longtext_cell", "--",
                "--include-ignored", "--test-threads=1",
            ],
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-app-services", "--test",
                "it", "data_dictionary_postgres::", "--", "--include-ignored", "--test-threads=1",
            ],
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-app-services", "--test",
                "it", "value_path::null_default::tests::", "--", "--include-ignored", "--test-threads=1",
            ],
            [
                "bash", "scripts/run-rust-tests.sh", "--locked", "-p", "bookie-app-services", "--test",
                "it", "bulk_import_mysql_baseline::governed_table_comment_create_and_edit_round_trip", "--",
                "--include-ignored", "--test-threads=1",
            ],
        ])
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        consumers = workflow.split("  consumers:\n", 1)[1].split("  keyring:\n", 1)[0]
        self.assertIn("python3 scripts/run-test-layer.py app-server", consumers)
        ledger = subprocess.check_output(["python3", str(ROOT / "scripts/inventory-ignored-tests.py")], text=True)
        for name in [
            "a_preview_is_refused_for_a_myisam_table_and_still_runs_for_innodb",
            "a_preview_is_refused_for_a_myisam_table_in_another_database",
            "a_preview_is_refused_for_statements_that_commit_on_their_own_and_nothing_runs",
            "mysql_previews_a_huge_longtext_cell",
            "postgres_null_default_intents_survive_insert_and_edit",
            "mysql_null_default_intents_survive_insert_and_edit",
            "mariadb_null_default_intents_survive_insert_and_edit",
        ]:
            row = next(line for line in ledger.splitlines() if f"[{name}]" in line)
            self.assertIn("App server", row)
            self.assertIn("scripts/run-test-layer.py app-server", row)

    def test_ignored_arch_source_does_not_hide_new_nonignored_inventory_tests(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / ".gitignore").write_text("apps/linux/packaging/arch/src/\n")
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/core"]\nresolver = "3"\n')
            crate = root / "crates/core"
            (crate / "src").mkdir(parents=True)
            (crate / "Cargo.toml").write_text(
                '[package]\nname = "bookie-core"\nversion = "0.1.0"\nedition = "2024"\n'
            )
            (crate / "src/lib.rs").write_text(
                '#[ignore = "requires Docker"]\nfn tracked_ignored_test() {}\n'
            )
            untracked = crate / "src/new_test.rs"
            untracked.write_text('#[ignore = "requires Docker"]\nfn untracked_ignored_test() {}\n')
            generated = root / "apps/linux/packaging/arch/src/BookiE/apps/linux/app/src/copied.rs"
            generated.parent.mkdir(parents=True)
            generated.write_text('#[ignore = "requires Docker"]\nfn copied_ignored_test() {}\n')
            (root / "scripts").mkdir()
            inventory = root / "scripts/inventory-ignored-tests.py"
            inventory.write_text((ROOT / "scripts/inventory-ignored-tests.py").read_text())
            (root / "scripts/isolated-tests.json").write_text("{}\n")
            subprocess.run(["git", "-C", str(root), "init", "-q"], check=True)
            subprocess.run(
                ["git", "-C", str(root), "add", ".gitignore", "Cargo.toml", "crates", "scripts"],
                check=True,
            )

            result = subprocess.run(
                ["python3", str(inventory)], capture_output=True, text=True, check=False
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("tracked_ignored_test", result.stdout)
            self.assertIn("untracked_ignored_test", result.stdout)
            self.assertNotIn("copied_ignored_test", result.stdout)

    def test_full_gate_enforces_function_size_like_preflight(self):
        script = (ROOT / "scripts/ci-local.sh").read_text()
        full = script.split("run_full() {", 1)[1].split("run_integration()", 1)[0]
        self.assertIn("python3 scripts/check-function-size.py", full)

    def test_full_gate_runs_the_unit_tier_under_nextest_like_forgejo(self):
        script = (ROOT / "scripts/ci-local.sh").read_text()
        full = script.split("run_full() {", 1)[1].split("run_integration()", 1)[0]
        ci = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        selection = "--workspace --lib --bins"
        self.assertIn("--archive-file \"$BOOKIE_TEST_BUNDLE/nextest.tar.zst\"", ci)
        self.assertIn("-E '(kind(lib) | kind(bin)) & !package(=bookie-app) & !package(=bookie-gpui)'", ci)
        self.assertIn('"$ROOT/scripts/ensure-nextest.sh"', full)
        self.assertIn(f'nextest run {selection} --profile "${{BOOKIE_NEXTEST_PROFILE:-default}}" --no-tests=fail', full)
        self.assertNotIn("cargo test --workspace", full)

    def test_jobs_share_an_immutable_checkout(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        self.assertNotIn("continue-on-error:", workflow)
        self.assertIn("revision: ${{ steps.pin.outputs.revision }}", workflow)
        self.assertIn("ref: ${{ needs.pin-revision.outputs.revision }}", workflow)
        self.assertNotIn("needs.preflight.outputs.commit", workflow)
        self.assertNotIn("needs.resolve-ref.outputs.commit", workflow)


    def test_downloaded_test_bundle_can_omit_empty_bin_directory(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        chmod_command = next(
            line.strip()
            for line in workflow.splitlines()
            if line.strip().startswith('find "$BOOKIE_TEST_BUNDLE') and "-exec chmod u+x" in line
        )

        with tempfile.TemporaryDirectory() as temporary:
            bundle = Path(temporary) / "bundle"
            tests = bundle / "tests"
            tests.mkdir(parents=True)
            executable = tests / "test-binary"
            executable.write_text("binary")
            executable.chmod(0o644)
            schema = bundle / "schemas" / "settings.gschema.xml"
            schema.parent.mkdir()
            schema.write_text("schema")
            schema.chmod(0o644)

            result = subprocess.run(
                ["bash", "-e", "-c", chmod_command],
                env={**os.environ, "BOOKIE_TEST_BUNDLE": str(bundle)},
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(os.access(executable, os.X_OK))
            self.assertFalse(os.access(schema, os.X_OK))

            consumers = Path(temporary) / "bookie-consumers-bundle"
            consumers_tests = consumers / "tests"
            consumers_tests.mkdir(parents=True)
            consumers_executable = consumers_tests / "test-binary"
            consumers_executable.write_text("binary")
            consumers_executable.chmod(0o644)
            consumers_command = next(
                line.strip()
                for line in workflow.splitlines()
                if line.strip().startswith('find "$RUNNER_TEMP/bookie-consumers-bundle"')
                and "-exec chmod u+x" in line
            )
            result = subprocess.run(
                ["bash", "-e", "-c", consumers_command],
                env={**os.environ, "RUNNER_TEMP": temporary},
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(os.access(consumers_executable, os.X_OK))

            binaries = bundle / "bin"
            binaries.mkdir()
            binary = binaries / "test-helper"
            binary.write_text("binary")
            binary.chmod(0o644)
            result = subprocess.run(
                ["bash", "-e", "-c", chmod_command],
                env={**os.environ, "BOOKIE_TEST_BUNDLE": str(bundle)},
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(os.access(binary, os.X_OK))

    def test_shared_test_bundle_build_starts_without_waiting_for_quality_gates(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        graph = workflow_job_graph(
            ROOT / ".github/workflows/build-linux.yml",
            {"ensure-ci-build-image", "current-stable-clippy"},
        )
        for job, expected in {
            "test-build": {"pin-revision"},
            "unit": {"pin-revision", "test-build"},
            "sandbox": {"pin-revision", "test-build"},
            "driver": {"pin-revision", "guards", "clippy", "test-build"},
        }.items():
            with self.subTest(job=job):
                self.assertEqual(set(graph[job]["needs"]), expected)
        self.assertIn("image: ghcr.io/cozygarage/bookie/ci-debian-testing:${{ needs.ensure-ci-build-image.outputs.tag }}", workflow)
        self.assertIn('echo "tag=${tag}" >> "$GITHUB_OUTPUT"', workflow)
        self.assertNotIn("needs.ensure-ci-build-image.outputs.image", workflow)
        final_gate = graph["regression-gate"]["needs"]
        self.assertIn("guards", final_gate)
        self.assertIn("clippy", final_gate)


    def test_quality_workflow_only_saves_caches_from_the_scheduled_default_branch(self):
        workflow = (ROOT / ".github/workflows/linux-quality.yml").read_text().splitlines()
        cache_steps = [
            "\n".join(workflow[index : index + 8])
            for index, line in enumerate(workflow)
            if "uses: Swatinem/rust-cache@" in line
        ]
        self.assertEqual(len(cache_steps), 2)
        for step in cache_steps:
            self.assertIn("save-if: ${{ github.event_name == 'schedule' }}", step)

    def test_quality_workflow_checks_selected_revision_is_in_main_history(self):
        workflow = (ROOT / ".github/workflows/linux-quality.yml").read_text()
        resolver = workflow.split("  resolve-ref:", 1)[1].split("\n  mutation:", 1)[0]
        self.assertIn("fetch-depth: 0", resolver)
        self.assertIn("git merge-base --is-ancestor HEAD origin/main", resolver)

    def test_required_jobs_never_accept_failure_skip_cancel_or_missing(self):
        success = {name: {"result": "success"} for name in checker.REQUIRED}
        self.assertEqual(checker.assess(success, "push")[0], [])
        for name in checker.REQUIRED:
            for state in ["failure", "skipped", "cancelled", "missing"]:
                results = success | {name: {"result": state}}
                expected = [] if state == "skipped" and name in checker.OPTIONAL_ON_PUSH else [name]
                self.assertEqual(checker.assess(results, "push")[0], expected, (name, state))
        self.assertEqual(set(checker.assess({}, "push")[0]), checker.REQUIRED)

    def test_unexpected_job_results_fail_the_final_gate(self):
        results = {name: {"result": "success"} for name in checker.REQUIRED}
        results["unreviewed-job"] = {"result": "success"}

        self.assertEqual(checker.assess(results, "push")[0], ["unreviewed-job"])

    def test_only_pull_request_runs_are_cancelled_when_a_newer_run_starts(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", workflow)
        self.assertNotIn("event_name == 'push' }}", workflow.split("concurrency:", 1)[1].split("jobs:", 1)[0])

    def test_push_requires_t0_and_pull_request_requires_the_full_gate(self):
        self.assertEqual(
            checker.PUSH_REQUIRED,
            {"pin-revision", "guards", "clippy", "test-build", "unit", "sandbox", "gpui-build", "gpui-tests"},
        )
        success = {name: {"result": "success"} for name in checker.REQUIRED}
        for name in checker.REQUIRED:
            results = success | {name: {"result": "skipped"}}
            self.assertEqual(checker.assess(results, "pull_request")[0], [name], name)
            expected_push = [] if name in checker.OPTIONAL_ON_PUSH else [name]
            self.assertEqual(checker.assess(results, "push")[0], expected_push, name)
        results = success | {"driver-tls": {"result": "skipped"}}
        self.assertEqual(checker.assess(results, "pull_request")[0], ["driver-tls"])
        self.assertEqual(checker.assess(results, "push")[0], [])

    def test_scheduled_quality_jobs_are_separate_from_the_required_gate(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        scheduled = set()
        t1 = set()
        for match in re.finditer(r"^  ([a-z0-9-]+):\n(.*?)(?=^  [a-z0-9-]+:|\Z)", workflow, re.M | re.S):
            header = match.group(2).split("\n    steps:\n", 1)[0]
            if re.search(
                r"(?m)^    if: github.event_name == 'schedule' \|\| github.event_name == 'workflow_dispatch'\s*$",
                header,
            ):
                scheduled.add(match.group(1))
            if re.search(r"(?m)^    if: .*github.event_name != 'push'.*$", header):
                t1.add(match.group(1))
        self.assertEqual(scheduled, {"current-stable-clippy"})
        self.assertEqual(t1, checker.OPTIONAL_ON_PUSH)
        self.assertNotIn("current-stable-clippy", checker.REQUIRED)
        gate = workflow.split("  regression-gate:\n", 1)[1]
        self.assertNotIn("- current-stable-clippy", gate)

    def test_github_docker_hub_jobs_authenticate_when_secrets_exist(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        action = (ROOT / ".github/actions/dockerhub-login/action.yml").read_text()
        self.assertIn("if: inputs.username != ''", action)
        self.assertIn('docker login --username "${DOCKERHUB_USERNAME}" --password-stdin', action)
        self.assertNotIn('auth="$(printf', action)
        self.assertNotIn("echo \"$DOCKERHUB_TOKEN\"", action)
        self.assertNotIn("echo '${{ inputs.password }}'", action)
        fast = re.search(r"^  consumers:\n(.*?)(?=^  [a-z0-9-]+:|\Z)", workflow, re.M | re.S).group(1)
        ensure = re.search(r"^  ensure-ci-build-image:\n(.*?)(?=^  [a-z0-9-]+:|\Z)", workflow, re.M | re.S).group(1)
        self.assertIn(
            "image: ghcr.io/cozygarage/bookie/ci-debian-testing:${{ needs.ensure-ci-build-image.outputs.tag }}",
            fast,
        )
        self.assertNotIn("needs.ensure-ci-build-image.outputs.image", fast)
        self.assertIn("secrets.GITHUB_TOKEN", fast)
        self.assertIn("./.github/actions/dockerhub-login", fast)
        self.assertIn("secrets.DOCKERHUB_USERNAME", fast)
        self.assertIn("secrets.DOCKERHUB_TOKEN", fast)
        self.assertIn("ghcr.io/cozygarage/bookie/ci-debian-testing", ensure)
        self.assertIn("tag: ${{ steps.publish.outputs.tag }}", ensure)
        self.assertIn("./.github/actions/dockerhub-login", ensure)
        for job in ["current-stable-clippy"]:
            section = re.search(rf"^  {job}:\n(.*?)(?=^  [a-z0-9-]+:|\Z)", workflow, re.M | re.S).group(1)
            self.assertIn("image: debian:testing", section, job)
            self.assertIn("secrets.DOCKERHUB_USERNAME", section, job)
            self.assertIn("secrets.DOCKERHUB_TOKEN", section, job)
        for job in ["consumers", "driver", "b4-rollback", "driver-tls", "pg-release"]:
            section = re.search(rf"^  {job}:\n(.*?)(?=^  [a-z0-9-]+:|\Z)", workflow, re.M | re.S).group(1)
            self.assertIn("./.github/actions/dockerhub-login", section, job)




    def test_dockerhub_login_smoke_does_not_consume_registry_pull_quota(self):
        workflow = (ROOT / ".github/workflows/dockerhub-login-smoke.yml").read_text()
        self.assertIn("    name: Login to Docker Hub\n", workflow)
        self.assertIn("./.github/actions/dockerhub-login", workflow)
        self.assertNotRegex(workflow, r"(?m)^\s+docker pull\s")
        self.assertNotIn("docker image inspect", workflow)

    def test_summary_depends_on_every_required_job_and_always_runs(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        section = workflow.split("  regression-gate:\n", 1)[1]
        self.assertIn("if: always() && !cancelled()", section)
        self.assertIn("CI_JOB_RESULTS: ${{ toJSON(needs) }}", section)
        self.assertIn("python3 scripts/check-ci-jobs.py", section)
        for name in checker.REQUIRED:
            self.assertIn(f"      - {name}\n", section)
        for name in checker.OPTIONAL_ON_PUSH:
            self.assertIn(f"      - {name}\n", section)

    def test_forgejo_regression_gate_waits_for_every_workflow_job(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        jobs = workflow.split("jobs:\n", 1)[1]
        job_names = [
            name for name in re.findall(r"(?m)^  ([a-z][a-z0-9-]+):\n", jobs) if name != "regression-gate"
        ]
        section = jobs.split("  regression-gate:\n", 1)[1]

        self.assertIn("if: always() && !cancelled()", section)
        self.assertIn("CI_JOB_RESULTS: ${{ toJSON(needs) }}", section)
        self.assertIn("python3 src/scripts/check-ci-jobs.py", section)
        self.assertEqual(set(job_names), checker.REQUIRED)
        for name in job_names:
            with self.subTest(job=name):
                self.assertIn(f"      - {name}\n", section)

    def test_b4_rollback_gate_runs_focused_mysql_and_postgres_tests_before_broad_integration(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        focused = workflow.split("  b4-rollback:\n", 1)[1].split("  driver-tls:\n", 1)[0]
        for required in [
            "bookie-tests-${{ needs.pin-revision.outputs.revision }}-driver-core",
            "BOOKIE_REQUIRE_PREBUILT=1",
            "run-test-layer.py b4-rollback",
            "regression-b4-rollback-${{ github.run_id }}-${{ github.run_attempt }}",
        ]:
            self.assertIn(required, focused)
        self.assertNotIn(
            "if: github.event_name == 'schedule' || github.event_name == 'workflow_dispatch'",
            focused.split("\n    steps:\n", 1)[0],
        )
        integration = workflow.split("  driver:\n", 1)[1].split("  b4-rollback:\n", 1)[0]
        self.assertIn("needs: [pin-revision, ensure-ci-build-image, guards, clippy, test-build]", integration)
        layers = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]["b4-rollback"]
        commands = [step["argv"] for step in layers["steps"]]
        self.assertEqual(len(commands), 2)
        self.assertTrue(all(command[:2] == ["bash", "scripts/run-rust-tests.sh"] for command in commands))
        self.assertIn("mysql_atomic", commands[0])
        self.assertIn(
            "rollback_failure::a_batch_reports_rollback_failure_after_postgres_terminates_its_backend",
            commands[1],
        )

    def test_b4_rollback_runs_in_both_hosted_gates(self):
        github = (ROOT / ".github/workflows/build-linux.yml").read_text()
        forgejo = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        github_job = re.search(r"(?ms)^  b4-rollback:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", github)
        forgejo_job = re.search(r"(?ms)^  b4-rollback:\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", forgejo)
        self.assertIsNotNone(github_job)
        self.assertIsNotNone(forgejo_job)
        self.assertIn("needs: [pin-revision, ensure-ci-build-image, test-build]", github_job.group(1))
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-driver-core", github_job.group(1))
        self.assertIn("BOOKIE_REQUIRE_PREBUILT=1", github_job.group(1))
        self.assertIn("python3 scripts/run-test-layer.py b4-rollback", github_job.group(1))
        self.assertIn("needs: [pin-revision, test-build]", forgejo_job.group(1))
        self.assertIn("Prepare source-pinned driver-core test bundle", forgejo_job.group(1))
        self.assertIn("python3 scripts/run-test-layer.py b4-rollback", forgejo_job.group(1))

        layers = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]
        self.assertEqual(
            layers["b4-rollback"]["hosted_gate"],
            "Build Linux / Policy rollback acceptance; lab-ci / b4-rollback",
        )
        gate = re.search(r"(?ms)^  regression-gate:\n(.*?)(?=\Z)", forgejo).group(1)
        self.assertRegex(gate, r"(?m)^      - b4-rollback$")


    def test_docker_ssh_targets_run_in_hosted_and_local_integration(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        hosted = "".join(re.findall(r"(?ms)^  driver(?:-followup)?:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow))
        local = (ROOT / "scripts/ci-local.sh").read_text().split("run_integration() {", 1)[1].split("run_release()", 1)[0]
        for group in ("driver-core-mssql", "driver-core-mysql", "driver-core-postgres", "driver-analytics",
                      "driver-extended", "socket-ssh"):
            self.assertRegex(hosted, rf"(?m)^        group: \[.*\b{re.escape(group)}\b")
        self.assertIn("socket-ssh", hosted)
        self.assertIn("scripts/test-ssh.sh", local)
        socket_layer = json.loads((ROOT / "scripts/test-layers.json").read_text())["layers"]["socket-ssh"]
        self.assertEqual([step["argv"][-1] for step in socket_layer["steps"]], [
            "scripts/test-postgres-socket.sh", "scripts/test-ssh.sh",
        ])
        script = (ROOT / "scripts/test-ssh.sh").read_text()
        for required in ["set -euo pipefail", "--test agent_auth", "--test openssh_session", "--include-ignored", "--test-threads=1"]:
            self.assertIn(required, script)

    def test_postgres_release_openssh_test_is_listed_in_its_actual_tier(self):
        ledger = subprocess.check_output(["python3", str(ROOT / "scripts/inventory-ignored-tests.py")], text=True)
        self.assertIn(
            "agentd_refuses_without_learning_an_unknown_system_openssh_key_then_queries_after_trust](../crates/agentd/tests/g5_system_openssh.rs) | Release",
            ledger,
        )
        self.assertIn("scripts/test-postgres-release.sh", ledger)

    def test_postgres_release_gtk_uses_the_staged_release_binary(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        release = workflow.split("  pg-release:\n", 1)[1].split("  regression-gate:\n", 1)[0]
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-pg-release", release)
        self.assertIn("--expected-group pg-release", release)
        self.assertIn("python3 scripts/run-test-layer.py postgres-release", release)
        self.assertNotIn("cargo build", release)

    def test_postgres_release_uses_prebuilt_headless_helpers(self):
        script = (ROOT / "scripts/test-postgres-release.sh").read_text()
        self.assertIn('BOOKIE_REQUIRE_PREBUILT', script)
        self.assertIn('cargo build --locked -p bookie-ssh --bin bookie-askpass', script)
        self.assertNotIn('cargo build --locked -p bookie-app', script)
        self.assertNotIn('test-gtk-safety.sh', script)
        self.assertIn('-p bookie-agentd --test g5_system_openssh', script)
        self.assertIn('-p bookie-agentd --test mtls', script)
        self.assertIn('-p bookie-release-tests --tests', script)



    def test_github_keyring_uses_a_source_pinned_prebuilt_bundle(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        keyring = re.search(r"(?ms)^  keyring:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        gate = workflow.split("  regression-gate:\n", 1)[1]

        self.assertIn("needs: [pin-revision, ensure-ci-build-image, guards, clippy, test-build]", keyring)
        self.assertIn("--expected-group keyring", keyring)
        self.assertIn("BOOKIE_REQUIRE_PREBUILT: \"1\"", keyring)
        self.assertIn("python3 scripts/run-test-layer.py keyring", keyring)
        self.assertIn("bookie-tests-${{ needs.pin-revision.outputs.revision }}-keyring", keyring)
        self.assertIn("- keyring", gate)
        self.assertIn("keyring", checker.REQUIRED)

    def test_postgres_release_uses_the_shared_ci_image_and_host_docker(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        release = workflow.split("  pg-release:\n", 1)[1].split("  regression-gate:\n", 1)[0]
        image = (ROOT / "ci/debian-testing/Dockerfile").read_text()
        self.assertIn("needs: [pin-revision, ensure-ci-build-image, guards, clippy, test-build]", release)
        self.assertIn("ci-debian-testing:${{ needs.ensure-ci-build-image.outputs.tag }}", release)
        self.assertIn("/var/run/docker.sock:/var/run/docker.sock", release)
        for package in ["docker-compose", "gettext", "gnome-keyring", "libsecret-tools", "libglib2.0-bin", "openssh-client"]:
            with self.subTest(package=package):
                self.assertIn(package, image)
        for package in ["libgtk-4-dev", "libadwaita-1-dev", "libgtksourceview-5-dev", "xvfb", "at-spi2-core"]:
            with self.subTest(package=package):
                self.assertNotIn(package, image)
        self.assertIn("python3 scripts/run-test-layer.py postgres-release", release)

    def test_postgres_release_uses_the_prebuilt_bundle(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        release = workflow.split("  pg-release:\n", 1)[1].split("  regression-gate:\n", 1)[0]
        self.assertIn("BOOKIE_TEST_BUNDLE: ${{ runner.temp }}/bookie-pg-release-bundle", release)
        self.assertIn('BOOKIE_REQUIRE_PREBUILT: "1"', release)
        self.assertIn("python3 scripts/ci-test-bundle.py verify", release)
        self.assertNotIn("docker run", release)

    def test_postgres_release_cleanup_uses_posix_test_in_container_shell(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        release = workflow.split("  pg-release:\n", 1)[1].split("  regression-gate:\n", 1)[0]
        cleanup = release.split("      - name: Remove shared PostgreSQL fixture files\n", 1)[1]
        cleanup = cleanup.split("      - name:", 1)[0]

        self.assertIn("if [ -d /var/tmp/bookie-pg-release-fixtures ]; then", cleanup)
        self.assertNotIn("[[", cleanup)
        self.assertIn("find /var/tmp/bookie-pg-release-fixtures", cleanup)

    def test_postgres_release_test_build_uses_workspace_toolchain(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        release = workflow.split("  pg-release:\n", 1)[1].split("  regression-gate:\n", 1)[0]
        toolchain = re.search(r"toolchain: ([^\s]+)", (ROOT / ".github/workflows/build-linux.yml").read_text())
        workspace_toolchain = re.search(r"^channel = \"([^\"]+)\"$", (ROOT / "rust-toolchain.toml").read_text(), re.M)

        self.assertIsNotNone(toolchain)
        self.assertIsNotNone(workspace_toolchain)
        self.assertEqual(toolchain.group(1), workspace_toolchain.group(1))
        builder = re.search(r"(?ms)^  test-build:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", (ROOT / ".github/workflows/build-linux.yml").read_text()).group(1)
        self.assertIn("needs: [pin-revision, ensure-ci-build-image]", builder)
        self.assertIn("bash scripts/build-test-bundles.sh", builder)
        self.assertIn("pg-release", builder)

    def test_gtk_scripts_reduce_xvfb_display_collisions(self):
        for path in [
            "scripts/test-gtk-widgets.sh",
            "scripts/test-gtk-safety.sh",
        ]:
            with self.subTest(path=path):
                script = (ROOT / path).read_text()
                self.assertIn("xvfb_server_num=$((1000 + RANDOM))", script)
                self.assertIn('xvfb-run --auto-servernum --server-num="$xvfb_server_num"', script)
                self.assertNotIn("--auto-display", script)
                self.assertNotIn("xvfb-run -a", script)

    def test_widget_wrapper_reports_xvfb_failure_and_preserves_test_status(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binaries = directory / "bin"
            binaries.mkdir()
            xdpyinfo_log = directory / "xdpyinfo.log"
            commands = {
                "dbus-run-session": "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                "xvfb-run": (
                    "error_file=/dev/null\n"
                    "while [ $# -gt 0 ]; do\n"
                    "  case \"$1\" in\n"
                    "    -e) error_file=$2; shift 2 ;;\n"
                    "    -s|--server-num) shift 2 ;;\n"
                    "    --server-num=*) display=${1#*=}; shift ;;\n"
                    "    --auto-servernum) shift ;;\n"
                    "    *) break ;;\n"
                    "  esac\n"
                    "done\n"
                    "printf 'simulated Xvfb startup failure\\n' > \"$error_file\"\n"
                    "DISPLAY=:\"${display:-1234}\" exec \"$@\"\n"
                ),
                "python3": "printf 'simulated GTK initialization failure\\n' >&2\nexit 23\n",
                "localedef": "exit 0\n",
                "xdpyinfo": "printf '%s\\n' \"$*\" >> \"$XDPYINFO_LOG\"\nexit 1\n",
            }
            for name, contents in commands.items():
                executable = binaries / name
                executable.write_text("#!/bin/sh\n" + contents)
                executable.chmod(0o755)
            environment = os.environ.copy()
            environment.update(
                {
                    "PATH": f"{binaries}{os.pathsep}{environment['PATH']}",
                    "XDPYINFO_LOG": str(xdpyinfo_log),
                    "GITHUB_RUN_ID": "unit-run",
                    "GITHUB_RUN_ATTEMPT": "2",
                    "GITHUB_JOB": "widgets",
                }
            )
            result = subprocess.run(
                ["bash", str(ROOT / "scripts/test-gtk-widgets.sh")],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 23, result.stderr)
            self.assertIn("simulated Xvfb startup failure", result.stderr)
            self.assertIn("unit-run", result.stderr)
            self.assertIn("attempt=2", result.stderr)
            self.assertIn("widgets", result.stderr)
            self.assertIn("exit=23", result.stderr)
            self.assertIn("display_alive=unavailable", result.stderr)
            self.assertIn("-display :", xdpyinfo_log.read_text())

    def test_widget_wrapper_generates_missing_locale_in_its_private_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binaries = directory / "bin"
            binaries.mkdir()
            locale_log = directory / "locale.log"
            localedef_log = directory / "localedef.log"
            for name, contents in {
                "dbus-run-session": "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                "xvfb-run": (
                    "while [ $# -gt 0 ]; do\n"
                    "  case \"$1\" in\n"
                    "    -e|-s|--server-num) shift 2 ;;\n"
                    "    --server-num=*) shift ;;\n"
                    "    --auto-servernum) shift ;;\n"
                    "    *) break ;;\n"
                    "  esac\n"
                    "done\n"
                    "DISPLAY=:1234 exec \"$@\"\n"
                ),
                "localedef": "printf '%s\\n' \"$*\" > \"$LOCALEDEF_LOG\"\nmkdir -p \"${6%/*}\"\n",
                "python3": (
                    "if [ \"$1\" = -c ]; then exit 1; fi\n"
                    "printf '%s\\n%s\\n' \"$LOCPATH\" \"$XDG_RUNTIME_DIR\" > \"$LOCALE_LOG\"\n"
                ),
            }.items():
                executable = binaries / name
                executable.write_text("#!/bin/sh\n" + contents)
                executable.chmod(0o755)
            environment = os.environ.copy()
            environment.update(
                {
                    "PATH": f"{binaries}{os.pathsep}{environment['PATH']}",
                    "LOCALE_LOG": str(locale_log),
                    "LOCALEDEF_LOG": str(localedef_log),
                }
            )
            result = subprocess.run(
                ["bash", str(ROOT / "scripts/test-gtk-widgets.sh")],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            locale_path, runtime_path = locale_log.read_text().splitlines()
            self.assertEqual(Path(locale_path).parent, Path(runtime_path).parent)
            self.assertTrue(localedef_log.read_text().endswith(f" {locale_path}/en_US.UTF-8\n"))

    def test_widget_wrapper_falls_back_to_c_utf8_when_locale_data_is_missing(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binaries = directory / "bin"
            binaries.mkdir()
            locale_log = directory / "locale.log"
            for name, contents in {
                "dbus-run-session": "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                "xvfb-run": (
                    "while [ $# -gt 0 ]; do\n"
                    "  case \"$1\" in\n"
                    "    -e|-s|--server-num) shift 2 ;;\n"
                    "    --server-num=*) shift ;;\n"
                    "    --auto-servernum) shift ;;\n"
                    "    *) break ;;\n"
                    "  esac\n"
                    "done\n"
                    "DISPLAY=:1234 exec \"$@\"\n"
                ),
                "localedef": "exit 1\n",
                "python3": (
                    "if [ \"$1\" = -c ]; then\n"
                    "  case \"$2\" in *C.UTF-8*) exit 0 ;; *) exit 1 ;; esac\n"
                    "fi\n"
                    "printf '%s\\n%s\\n' \"$LC_ALL\" \"$XDG_RUNTIME_DIR\" > \"$LOCALE_LOG\"\n"
                ),
            }.items():
                executable = binaries / name
                executable.write_text("#!/bin/sh\n" + contents)
                executable.chmod(0o755)
            environment = os.environ.copy()
            environment.update(
                {
                    "PATH": f"{binaries}{os.pathsep}{environment['PATH']}",
                    "LOCALE_LOG": str(locale_log),
                    "LC_ALL": "",
                }
            )
            result = subprocess.run(
                ["bash", str(ROOT / "scripts/test-gtk-widgets.sh")],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            locale_name, runtime_path = locale_log.read_text().splitlines()
            self.assertEqual(locale_name, "C.UTF-8")
            self.assertTrue(runtime_path.endswith("/runtime"))

    def test_postgres_release_keeps_headless_fixture_and_audit_coverage(self):
        script = (ROOT / "scripts/test-postgres-release.sh").read_text()
        self.assertIn('BOOKIE_FIXTURE_POSTGRES_RELEASE=1', script)
        self.assertIn('-p bookie-agentd --test g5_system_openssh', script)
        self.assertIn('-p bookie-agentd --test mtls', script)
        self.assertIn('-p bookie-release-tests --tests', script)

    def test_codeql_scans_linux_after_merge_and_weekly_but_not_each_pull_request(self):
        workflow = (ROOT / ".github/workflows/codeql.yml").read_text()
        triggers = workflow.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        events = set(re.findall(r"^  ([a-z_]+):", triggers, re.M))
        self.assertEqual(events, {"push", "schedule", "workflow_dispatch"})
        self.assertIn("branches: [main]", triggers.split("  push:", 1)[1])

    def test_analysis_skips_docs_and_reuse_cache(self):
        cancel_push_or_pr = (
            "cancel-in-progress: ${{ github.event_name == 'pull_request' || github.event_name == 'push' }}"
        )
        for name in ["codeql.yml", "sonar-rust.yml"]:
            workflow = (ROOT / ".github/workflows" / name).read_text()
            self.assertIn('"!docs/**"', workflow)
            self.assertIn('"!**.md"', workflow)
            self.assertIn('"**"', workflow)
            self.assertIn(
                cancel_push_or_pr,
                workflow.split("concurrency:", 1)[1].split("jobs:", 1)[0],
            )
        contracts = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        self.assertIn(
            cancel_push_or_pr,
            contracts.split("concurrency:", 1)[1].split("jobs:", 1)[0],
        )

    def test_sonar_imports_python_tool_coverage_report(self):
        workflow = (ROOT / ".github/workflows/sonar-rust.yml").read_text()
        self.assertIn("coverage==7.10.6", workflow)
        self.assertIn("coverage run -m unittest discover -s scripts/tests", workflow)
        config = configparser.ConfigParser()
        config.read(ROOT / '.coveragerc')
        self.assertEqual(set(config['run']['patch'].split()), {'subprocess', 'execv'})
        self.assertTrue(config['run'].getboolean('branch'))
        self.assertTrue(config['run'].getboolean('parallel'))
        self.assertEqual(config['run']['source'], 'scripts')
        self.assertEqual(config['run']['omit'], 'scripts/tests/*')
        commands = ['coverage erase', 'coverage run -m unittest', 'coverage combine', 'coverage xml']
        positions = [workflow.index(command) for command in commands]
        self.assertEqual(positions, sorted(positions))
        self.assertIn("unittest discover -s scripts/tests", workflow)
        self.assertIn("coverage xml -o target/sonar/python-coverage.xml", workflow)
        self.assertIn("-Dsonar.python.coverage.reportPaths=target/sonar/python-coverage.xml", workflow)

    def test_sonar_excludes_python_test_sources_from_coverage(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())
        exclusions = workspace["workspace"]["metadata"]["sonar"]["sonar.coverage.exclusions"]
        for path in (ROOT / 'scripts/tests').rglob('test_*.py'):
            relative = path.relative_to(ROOT).as_posix()
            self.assertTrue(any(fnmatch.fnmatchcase(relative, pattern) for pattern in exclusions), relative)
        self.assertFalse(any(fnmatch.fnmatchcase('scripts/ci-cache.py', pattern) for pattern in exclusions))

    def test_sonar_excludes_app_pinning_test_support_from_coverage(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())
        exclusions = workspace["workspace"]["metadata"]["sonar"]["sonar.coverage.exclusions"]
        self.assertIn("**/pinned_tests.rs", exclusions)

    def test_evidence_harness_fetches_history_for_manifest_blob_checks(self):
        workflow = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        match = re.search(r"(?ms)^  harness:\n(?P<job>.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", workflow)
        self.assertIsNotNone(match)
        self.assertRegex(match.group("job"), r"(?m)^          fetch-depth: 0$")

    def test_arch_package_container_mounts_the_repository_root(self):
        script = (ROOT / "scripts/test-arch-package-container.sh").read_text()
        self.assertIn('-v "$PWD:/src:ro"', script)
        self.assertNotIn('$PWD/..', script)


    def test_forgejo_artifact_actions_are_pinned_and_bootstrap_their_runtime(self):
        allowed = {
            "actions/checkout@11bd71901bbe5b1630ceea73d27597364c9af683",
            "actions/setup-go@4dc6199c7b1a012772edbd06daecab0f50c9053c",
            "taiki-e/install-action@8cca0918f8471c33515202b73f56ab27f2bed283",
            "dtolnay/rust-toolchain@6c977a6ca4077a0ceb28ffbe03f59d46e9ac8772",
            "https://github.com/taiki-e/install-action@8cca0918f8471c33515202b73f56ab27f2bed283",
            "https://github.com/dtolnay/rust-toolchain@6c977a6ca4077a0ceb28ffbe03f59d46e9ac8772",
            "https://code.forgejo.org/actions/upload-artifact@ff15f0306b3f739f7b6fd43fb5d26cd321bd4de5",
            "https://code.forgejo.org/actions/download-artifact@9bc31d5ccc31df68ecc42ccf4149144866c47d8a",
        }
        for workflow in (ROOT / ".forgejo/workflows").glob("*.yml"):
            for job in re.split(r"(?m)^  [a-z0-9-]+:\n", workflow.read_text().split("jobs:\n", 1)[1]):
                actions = re.findall(r"(?m)^        uses: (\S+)$", job)
                if not actions:
                    continue
                self.assertTrue(set(actions) <= allowed, workflow.name)
                artifact_actions = [action for action in actions if "artifact@" in action]
                if artifact_actions:
                    self.assertLess(job.index("ensure-node.sh"), job.index(artifact_actions[0]), workflow.name)
                    self.assertIn('>> "$GITHUB_PATH"', job)


    def test_gtk_safety_uses_private_atspi_activation(self):
        script = (ROOT / "scripts/test-gtk-safety.sh").read_text()
        self.assertIn('XDG_DATA_HOME="$gtk_runtime/data"', script)
        self.assertIn("org.a11y.Bus.service", script)
        self.assertIn('cp "/usr/share/dbus-1/services/org.a11y.Bus.service"', script)
        self.assertIn('"$gtk_runtime/data/dbus-1/services/org.a11y.Bus.service"', script)
        self.assertLess(script.index("xvfb-run --auto-servernum"), script.index('dbus-run-session -- "$ROOT/scripts/test-gtk-safety.sh"'))

    def test_distro_package_builder_uses_a_distinct_image_tag(self):
        builder = (ROOT / "scripts/distro-floor-package.sh").read_text()
        self.assertIn("image=bookie-floor-package-debian-testing", builder)
        self.assertIn('docker build -q -t "$image"', builder)
        self.assertIn('"$image" bash -ceu', builder)


    def test_packaged_distro_smoke_does_not_mount_a_stale_build_target(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binaries = directory / "bin"
            binaries.mkdir()
            docker_log = directory / "docker-args"
            docker = binaries / "docker"
            docker.write_text(
                "#!/bin/sh\nprintf '%s\\0' \"$@\" >> \"$DOCKER_ARG_LOG\"\nprintf '\\n' >> \"$DOCKER_ARG_LOG\"\n"
            )
            docker.chmod(0o755)
            package = directory / "bookie.deb"
            package.write_bytes(b"package")
            environment = os.environ.copy()
            environment["PATH"] = f"{binaries}{os.pathsep}{environment['PATH']}"
            environment["DOCKER_ARG_LOG"] = str(docker_log)
            environment["DISTRO_FLOOR_PACKAGE"] = str(package)

            result = subprocess.run(
                ["bash", str(ROOT / "scripts/test-distro-floor.sh"), "debian:testing"],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            calls = docker_log.read_bytes().splitlines()
            self.assertTrue(calls)
            self.assertFalse(any(b":/target" in call for call in calls))

    def test_distro_runtime_retries_a_docker_hub_rate_limit(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binaries = directory / "bin"
            binaries.mkdir()
            docker_count = directory / "docker-count"
            docker = binaries / "docker"
            docker.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = build ]; then\n"
                "  count=$(cat \"$DOCKER_COUNT_FILE\" 2>/dev/null || printf 0)\n"
                "  count=$((count + 1))\n"
                "  printf '%s' \"$count\" > \"$DOCKER_COUNT_FILE\"\n"
                "  if [ \"$count\" -eq 1 ]; then\n"
                "    echo '429 Too Many Requests'\n"
                "    exit 1\n"
                "  fi\n"
                "fi\n"
            )
            docker.chmod(0o755)
            sleep = binaries / "sleep"
            sleep.write_text("#!/bin/sh\nexit 0\n")
            sleep.chmod(0o755)
            package = directory / "bookie.deb"
            package.write_bytes(b"package")
            environment = os.environ.copy()
            environment["PATH"] = f"{binaries}{os.pathsep}{environment['PATH']}"
            environment["DOCKER_COUNT_FILE"] = str(docker_count)
            environment["DISTRO_FLOOR_PACKAGE"] = str(package)

            result = subprocess.run(
                ["bash", str(ROOT / "scripts/test-distro-floor.sh"), "debian:testing"],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(docker_count.read_text(), "2")


nightly_plan_spec = importlib.util.spec_from_file_location("ci_nightly_plan", ROOT / "scripts/ci-nightly-plan.py")
nightly_plan = importlib.util.module_from_spec(nightly_plan_spec)
nightly_plan_spec.loader.exec_module(nightly_plan)


class NightlyWorkflowContractTests(unittest.TestCase):
    def setUp(self):
        self.workflow = (ROOT / ".forgejo/workflows/nightly.yml").read_text()
        body = self.workflow.split("\njobs:\n", 1)[1]
        self.jobs = dict(re.findall(r"(?ms)^  ([a-z][a-z0-9-]*):\n(.*?)(?=^  [a-z][a-z0-9-]*:\n|\Z)", body))

    def test_nightly_runs_once_a_night_and_can_still_be_dispatched(self):
        code = "\n".join(line for line in self.workflow.splitlines() if not line.startswith("#"))
        triggers = code.split("\njobs:\n", 1)[0]
        self.assertEqual(code.count("cron:"), 1)
        self.assertIn('  schedule:\n    - cron: "0 23 * * *"\n', triggers)
        self.assertIn("  workflow_dispatch:\n", triggers)

    def test_dispatch_offers_full_and_plan_only_booleans(self):
        triggers = self.workflow.split("\njobs:\n", 1)[0]
        for name in ("full", "plan_only"):
            self.assertRegex(triggers, rf"(?m)^      {name}:\n(?:        .*\n)*?        type: boolean\n")

    def test_a_new_nightly_cancels_the_old_one_instead_of_queueing(self):
        self.assertRegex(self.workflow, r"(?m)^concurrency:\n  group: nightly-\$\{\{ github.ref \}\}")
        self.assertRegex(self.workflow, r"(?m)^  cancel-in-progress: true$")

    def test_the_plan_job_runs_the_planner_and_exposes_skip_and_the_matrices(self):
        plan = self.jobs["plan"]
        self.assertIn("python3 scripts/ci-nightly-plan.py", plan)
        self.assertIn("--github-output", plan)
        for output in ("skip", "drivers", "mutation", "values"):
            self.assertIn(f"      {output}: ${{{{ steps.plan.outputs.{output} }}}}", plan)
        self.assertNotIn("needs:", plan)

    def test_every_other_job_waits_for_the_plan_and_honours_skip(self):
        others = {name: block for name, block in self.jobs.items() if name != "plan"}
        self.assertEqual(
            set(others), {"coverage", "docker-coverage", "mutation", "values"}
        )
        for name, block in others.items():
            with self.subTest(job=name):
                self.assertRegex(block, r"(?m)^    needs: (plan|\[plan, [a-z-]+\])$")
                condition = re.search(r"(?m)^    if: (.*)$", block).group(1)
                self.assertIn("needs.plan.outputs.skip != 'true'", condition)
                self.assertIn("needs.plan.result == 'success'", condition)

    def test_matrices_come_from_the_plan(self):
        expected = {
            "docker-coverage": "driver: ${{ fromJSON(needs.plan.outputs.drivers) }}",
            "mutation": "include: ${{ fromJSON(needs.plan.outputs.mutation) }}",
        }
        for name, line in expected.items():
            self.assertIn(line, self.jobs[name], name)

    def test_every_matrix_caps_parallelism_at_the_planner_value(self):
        matrix_jobs = [name for name, block in self.jobs.items() if "    strategy:\n" in block]
        self.assertEqual(set(matrix_jobs), {"docker-coverage", "mutation"})
        for name in matrix_jobs:
            self.assertIn(f"      max-parallel: {nightly_plan.MAX_PARALLEL}\n", self.jobs[name], name)
        self.assertEqual(nightly_plan.MAX_PARALLEL, 3)

    def test_every_job_has_the_timeout_the_planner_budgets(self):
        self.assertEqual(set(self.jobs), set(nightly_plan.JOB_TIMEOUT_MINUTES))
        for name, block in self.jobs.items():
            with self.subTest(job=name):
                self.assertIn(
                    f"    timeout-minutes: {nightly_plan.JOB_TIMEOUT_MINUTES[name]}\n", block
                )

    def test_the_plan_step_passes_the_dispatch_inputs_to_the_planner(self):
        plan = self.jobs["plan"]
        self.assertIn("FULL_RUN: ${{ inputs.full }}", plan)
        self.assertIn("PLAN_ONLY: ${{ inputs.plan_only }}", plan)
        self.assertIn("args+=(--force)", plan)
        self.assertIn("args+=(--plan-only)", plan)

    def test_mutation_files_reach_the_shell_through_the_environment(self):
        mutation = self.jobs["mutation"]
        self.assertIn("MUTANT_FILES: ${{ matrix.files }}", mutation)
        self.assertNotIn("${{ matrix.files }}\"", mutation.split("run: |", 1)[1])

    def test_nightly_never_holds_more_than_half_the_runner_pool(self):
        needs = {}
        for name, block in self.jobs.items():
            found = re.search(r"(?m)^    needs: (.*)$", block)
            needs[name] = [item.strip() for item in found.group(1).strip("[]").split(",")] if found else []

        def depth(name):
            return 0 if not needs[name] else 1 + max(depth(parent) for parent in needs[name])

        def width(name):
            found = re.search(r"max-parallel: (\d+)", self.jobs[name])
            return int(found.group(1)) if found else 1

        stages = {}
        for name in self.jobs:
            stages[depth(name)] = stages.get(depth(name), 0) + width(name)
        self.assertLessEqual(max(stages.values()), 7)
        self.assertEqual(len(needs), len(self.jobs))

    def test_every_nightly_job_picks_its_runner_from_one_variable(self):
        for name, block in self.jobs.items():
            with self.subTest(job=name):
                self.assertIn("    runs-on: ${{ vars.NIGHTLY_LABEL || 'any-host' }}\n", block)
        self.assertNotIn("runs-on: build-host", self.workflow)

    def test_the_workflow_header_tells_the_operator_how_to_reserve_runners(self):
        header = self.workflow.split("\nname: nightly\n", 1)[0]
        for text in ("7 of the 15 runners", "NIGHTLY_LABEL=nightly", "The schedule is on"):
            self.assertIn(text, header)

    def test_the_planner_never_receives_a_printed_token(self):
        self.assertEqual(self.workflow.count("FORGEJO_TOKEN: ${{ secrets.FORGEJO_TOKEN }}"), 1)
        self.assertNotIn("echo \"$FORGEJO_TOKEN", self.workflow)


if __name__ == "__main__":
    unittest.main()
