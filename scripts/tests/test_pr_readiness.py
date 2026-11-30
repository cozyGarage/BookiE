import importlib.util
import json
import os
import subprocess
import sys
import unittest
from io import BytesIO
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError, URLError

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("pr_readiness", ROOT / "scripts/check-pr-readiness.py")
readiness = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(readiness)


class PullRequestReadinessTests(unittest.TestCase):
    def test_required_contexts_still_match_the_workflow_job_names(self):
        sources = {
            "pr-title": ("pr-title.yml", "  pr-title:"),
            "Pin tested revision": ("build-linux.yml", "name: Pin tested revision"),
            "Ensure generic Debian testing image": ("build-linux.yml", "name: Ensure generic Debian testing image"),
            "Linux regression gate": ("build-linux.yml", "name: Linux regression gate"),
            "workflow-lint": ("linux-ci-contracts.yml", "  workflow-lint:"),
            "workflow-security": ("linux-ci-contracts.yml", "  workflow-security:"),
            "harness": ("linux-ci-contracts.yml", "  harness:"),
        }

        for context, (filename, marker) in sources.items():
            with self.subTest(context=context):
                workflow = (ROOT / ".github/workflows" / filename).read_text()
                self.assertIn(marker, workflow)

    def test_code_changes_require_build_and_security_contexts(self):
        required = readiness.required_contexts(["crates/core/src/query.rs"])

        self.assertTrue(
            {
                "pr-title",
                "Pin tested revision",
                "Ensure generic Debian testing image",
                "Linux regression gate",
            }.issubset(required)
        )
        self.assertNotIn("harness", required)

    def test_a_manifest_change_requires_the_full_regression_gate(self):
        for path in ["crates/agentd/Cargo.toml", "Cargo.lock", "apps/gpui/Cargo.toml", "Cargo.toml"]:
            with self.subTest(path=path):
                required = readiness.required_contexts([path])

                self.assertIn("Linux regression gate", required)

    def test_a_source_only_change_does_not_require_the_unused_dependency_check(self):
        required = readiness.required_contexts(["crates/core/src/query.rs"])

        self.assertIn("Linux regression gate", required)

    def test_the_contracts_workflow_runs_when_a_manifest_changes(self):
        contracts = (ROOT / ".github/workflows/linux-ci-contracts.yml").read_text()
        build = (ROOT / ".github/workflows/build-linux.yml").read_text()
        self.assertNotIn('"**/Cargo.toml"', contracts)
        self.assertNotIn('"Cargo.lock"', contracts)
        self.assertIn('"**"', build.split("on:", 1)[1].split("permissions:", 1)[0])

    def test_docs_only_changes_require_only_the_harness_and_hygiene_checks(self):
        required = readiness.required_contexts(["docs/testing.md", "README.md"])

        self.assertEqual(set(required), {"pr-title", "harness"})

    def test_mixed_changes_require_code_and_contract_checks(self):
        required = readiness.required_contexts(["docs/testing.md", "scripts/check-pr-title.py"])

        self.assertIn("Linux regression gate", required)
        self.assertIn("harness", required)
        self.assertIn("workflow-lint", required)

    def test_a_check_suite_must_match_the_pull_request_and_exact_head(self):
        suite = {
            "head_sha": "a" * 40,
            "app": {"slug": "github-actions"},
            "pull_requests": [{"number": 7}],
        }

        self.assertTrue(readiness.check_suite_matches(suite, 7, "a" * 40))
        self.assertFalse(readiness.check_suite_matches(suite, 8, "a" * 40))
        self.assertFalse(readiness.check_suite_matches(suite, 7, "b" * 40))

    def test_checks_from_other_apps_do_not_satisfy_the_gate(self):
        suite = {
            "head_sha": "a" * 40,
            "app": {"slug": "sonarqubecloud"},
            "pull_requests": [{"number": 7}],
        }

        self.assertFalse(readiness.check_suite_matches(suite, 7, "a" * 40))

    def test_renamed_files_classify_both_paths_when_selecting_checks(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")

            def get(self, _path):
                return {"changed_files": 1}

            def pages(self, _path, _key=None):
                return [{"filename": "docs/query.md", "previous_filename": "crates/core/src/query.rs"}]

        paths = Api().pull_request_paths(7)
        required = readiness.required_contexts(paths)

        self.assertIn("crates/core/src/query.rs", paths)
        self.assertIn("docs/query.md", paths)
        self.assertIn("Linux regression gate", required)
        self.assertIn("harness", required)

    def test_missing_checks_remain_pending(self):
        result = readiness.evaluate_checks(["pr-title"], [])

        self.assertEqual(result["state"], "waiting")
        self.assertEqual(result["waiting"], ["pr-title: missing"])

    def test_a_failure_takes_precedence_over_checks_that_are_still_waiting(self):
        result = readiness.evaluate_checks(
            ["pr-title", "harness"],
            [{"name": "pr-title", "status": "completed", "conclusion": "failure", "id": 1}],
        )

        self.assertEqual(result["state"], "failed")
        self.assertEqual(result["waiting"], ["harness: missing"])
        self.assertEqual(result["failed"], ["pr-title: failure"])

    def test_a_pending_latest_attempt_does_not_inherit_an_older_success(self):
        runs = [
            {"name": "pr-title", "status": "completed", "conclusion": "success", "started_at": "2026-01-01T00:00:00Z", "id": 1},
            {"name": "pr-title", "status": "in_progress", "conclusion": None, "started_at": "2026-01-01T00:01:00Z", "id": 2},
        ]

        result = readiness.evaluate_checks(["pr-title"], runs)

        self.assertEqual(result["state"], "waiting")
        self.assertEqual(result["waiting"], ["pr-title: in_progress"])

    def test_a_newer_successful_attempt_replaces_an_older_failure(self):
        runs = [
            {"name": "pr-title", "status": "completed", "conclusion": "failure", "started_at": "2026-01-01T00:00:00Z", "id": 1},
            {"name": "pr-title", "status": "completed", "conclusion": "success", "started_at": "2026-01-01T00:01:00Z", "id": 2},
        ]

        result = readiness.evaluate_checks(["pr-title"], runs)

        self.assertEqual(result["state"], "passed")

    def test_a_failed_or_skipped_applicable_check_fails_closed(self):
        for conclusion in ("failure", "cancelled", "skipped", "timed_out", "neutral"):
            with self.subTest(conclusion=conclusion):
                result = readiness.evaluate_checks(
                    ["pr-title"],
                    [{"name": "pr-title", "status": "completed", "conclusion": conclusion, "started_at": "2026-01-01T00:00:00Z", "id": 1}],
                )

                self.assertEqual(result["state"], "failed")

    def test_all_required_checks_must_succeed(self):
        runs = [
            {"name": name, "status": "completed", "conclusion": "success", "started_at": "2026-01-01T00:00:00Z", "id": index}
            for index, name in enumerate(("pr-title", "harness"), start=1)
        ]

        result = readiness.evaluate_checks(["pr-title", "harness"], runs)

        self.assertEqual(result["state"], "passed")
        self.assertEqual(result["passed"], ["pr-title", "harness"])

    def test_a_successful_forgejo_gate_status_satisfies_the_regression_gate(self):
        status = {"context": "Forgejo regression gate", "state": "success", "created_at": "2026-01-01T00:00:00Z", "id": 1}

        result = readiness.evaluate_checks(["Linux regression gate"], [], [status])

        self.assertEqual(result["state"], "passed")
        self.assertEqual(result["passed"], ["Linux regression gate"])

    def test_a_forgejo_gate_status_does_not_satisfy_other_checks(self):
        status = {"context": "Forgejo regression gate", "state": "success", "id": 1}

        result = readiness.evaluate_checks(["pr-title"], [], [status])

        self.assertEqual(result["state"], "waiting")
        self.assertEqual(result["waiting"], ["pr-title: missing"])

    def test_a_non_successful_or_superseded_forgejo_status_falls_back_to_the_github_check(self):
        cases = {
            "failure": [{"context": "Forgejo regression gate", "state": "failure", "id": 1}],
            "pending": [{"context": "Forgejo regression gate", "state": "pending", "id": 1}],
            "error": [{"context": "Forgejo regression gate", "state": "error", "id": 1}],
            "other context": [{"context": "Forgejo gate", "state": "success", "id": 1}],
            "newer failure": [
                {"context": "Forgejo regression gate", "state": "success", "created_at": "2026-01-01T00:00:00Z", "id": 1},
                {"context": "Forgejo regression gate", "state": "failure", "created_at": "2026-01-01T00:01:00Z", "id": 2},
            ],
            "posted by a workflow": [
                {
                    "context": "Forgejo regression gate",
                    "state": "success",
                    "id": 1,
                    "creator": {"login": "github-actions[bot]"},
                }
            ],
        }
        for case, statuses in cases.items():
            with self.subTest(case=case):
                result = readiness.evaluate_checks(["Linux regression gate"], [], statuses)

                self.assertEqual(result["state"], "waiting")
                self.assertEqual(result["waiting"], ["Linux regression gate: missing"])

        failed = [{"name": "Linux regression gate", "status": "completed", "conclusion": "failure", "id": 3}]
        result = readiness.evaluate_checks(["Linux regression gate"], failed, cases["failure"])
        self.assertEqual(result["state"], "failed")

    def test_wait_for_checks_reads_exact_head_statuses_when_the_regression_gate_applies(self):
        head = "a" * 40
        required = readiness.required_contexts(["crates/core/src/query.rs"])

        class Client:
            status_reads = []

            def pull_request_paths(self, _pull_number):
                return ["crates/core/src/query.rs"]

            def pull_request_is_current(self, _pull_number, _head_sha):
                return True

            def check_runs_for_pull_request(self, _pull_number, _head_sha):
                return [
                    {"name": name, "status": "completed", "conclusion": "success", "id": index}
                    for index, name in enumerate(required, start=1)
                    if name != "Linux regression gate"
                ]

            def commit_statuses(self, head_sha):
                self.status_reads.append(head_sha)
                return [{"context": "Forgejo regression gate", "state": "success", "id": 1}]

        client = Client()
        result = readiness.wait_for_checks(client, 7, head, monotonic=lambda: 0)

        self.assertEqual(result, 0)
        self.assertEqual(client.status_reads, [head])

    def test_commit_statuses_read_the_exact_head(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.paths = []

            def pages(self, path, key=None):
                self.paths.append((path, key))
                return []

        api = Api()
        api.commit_statuses("a" * 40)

        self.assertEqual(api.paths, [(f"/repos/cozyGarage/BookiE/commits/{'a' * 40}/statuses", None)])

    def test_a_transient_github_api_error_retries_before_reporting_readiness(self):
        class Client:
            attempts = 0

            def pull_request_paths(self, _pull_number):
                return ["README.md"]

            def pull_request_is_current(self, _pull_number, _head_sha):
                return True

            def check_runs_for_pull_request(self, _pull_number, _head_sha):
                self.attempts += 1
                if self.attempts == 1:
                    raise readiness.TransientGitHubError("temporary")
                names = readiness.required_contexts(["README.md"])
                return [
                    {"name": name, "status": "completed", "conclusion": "success", "started_at": "2026-01-01T00:00:00Z", "id": index}
                    for index, name in enumerate(names, start=1)
                ]

        sleeps = []
        result = readiness.wait_for_checks(
            Client(),
            7,
            "a" * 40,
            timeout_seconds=10,
            poll_seconds=1,
            sleep=sleeps.append,
            monotonic=lambda: 0,
        )

        self.assertEqual(result, 0)
        self.assertEqual(sleeps, [1])

    def test_latest_checks_ignore_unnamed_runs_and_use_run_id_for_timestamp_ties(self):
        result = readiness.latest_checks(
            [
                {"created_at": "2026-01-01T00:00:00Z", "id": 9},
                {
                    "name": "pr-title",
                    "created_at": "2026-01-01T00:00:00Z",
                    "id": 3,
                    "conclusion": "failure",
                },
                {
                    "name": "pr-title",
                    "created_at": "2026-01-01T00:00:00Z",
                    "id": 4,
                    "conclusion": "success",
                },
                {
                    "name": "pr-title",
                    "created_at": "2025-01-01T00:00:00Z",
                    "id": 10,
                    "conclusion": "failure",
                },
            ]
        )

        self.assertEqual(result["pr-title"]["id"], 4)
        self.assertEqual(result["pr-title"]["conclusion"], "success")

    def test_transient_retries_stop_at_the_deadline(self):
        times = iter((0, 2))
        sleeps = []

        def unavailable():
            raise readiness.TransientGitHubError("temporary")

        with self.assertRaisesRegex(readiness.ReadinessError, "Timed out"):
            readiness.retry_transient(unavailable, 1, 0.5, sleeps.append, lambda: next(times))

        self.assertEqual(sleeps, [0.5])

    def test_github_api_rejects_invalid_repository_identity(self):
        invalid_repositories = ("owner", "owner/repo/extra", "../repo", "./repo", "owner/..", "owner/.")
        for repository in invalid_repositories:
            with self.subTest(repository=repository), self.assertRaises(readiness.ReadinessError):
                readiness.GitHubApi(repository, "token", "https://api.github.com")

    def test_github_api_get_decodes_json_and_classifies_transport_errors(self):
        api = readiness.GitHubApi("cozyGarage/BookiE", "token", "https://api.github.com/")
        response = BytesIO(json.dumps({"ok": True}).encode())

        with patch.object(readiness, "urlopen", return_value=response) as urlopen:
            self.assertEqual(api.get("/repos/cozyGarage/BookiE"), {"ok": True})
        self.assertEqual(urlopen.call_args.args[0].full_url, "https://api.github.com/repos/cozyGarage/BookiE")

        for code in (429, 500):
            error = HTTPError("https://api.github.com", code, "temporary", None, None)
            with self.subTest(code=code), patch.object(readiness, "urlopen", side_effect=error):
                with self.assertRaises(readiness.TransientGitHubError):
                    api.get("/repos/cozyGarage/BookiE")
            error.close()

        error = HTTPError("https://api.github.com", 404, "missing", None, None)
        with patch.object(readiness, "urlopen", side_effect=error):
            with self.assertRaises(readiness.ReadinessError):
                api.get("/repos/cozyGarage/BookiE")
        error.close()

        with patch.object(readiness, "urlopen", side_effect=URLError("offline")):
            with self.assertRaises(readiness.TransientGitHubError):
                api.get("/repos/cozyGarage/BookiE")

    def test_github_api_pages_follow_full_pages_and_reject_invalid_lists(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.requests = []

            def get(self, path):
                self.requests.append(path)
                if path.endswith("page=1"):
                    return {"rows": list(range(readiness.PAGE_SIZE))}
                return {"rows": [readiness.PAGE_SIZE]}

        api = Api()
        self.assertEqual(api.pages("/items", "rows"), list(range(readiness.PAGE_SIZE + 1)))
        self.assertEqual(len(api.requests), 2)

        with patch.object(api, "get", return_value={"rows": "invalid"}):
            with self.assertRaises(readiness.ReadinessError):
                api.pages("/items", "rows")

        with patch.object(api, "get", return_value=["row"]):
            self.assertEqual(api.pages("/items"), ["row"])

    def test_pull_request_paths_reject_incomplete_file_lists_and_invalid_names(self):
        class Api(readiness.GitHubApi):
            def __init__(self, changed_files, rows):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.changed_files = changed_files
                self.rows = rows

            def get(self, _path):
                return {"changed_files": self.changed_files}

            def pages(self, _path, _key=None):
                return self.rows

        with self.assertRaisesRegex(readiness.ReadinessError, "file list is incomplete"):
            Api(2, [{"filename": "README.md"}]).pull_request_paths(7)
        with self.assertRaisesRegex(readiness.ReadinessError, "invalid pull request path"):
            Api(1, [{"filename": ""}]).pull_request_paths(7)
        self.assertEqual(Api(1, [{"filename": "README.md"}]).pull_request_paths(7), ["README.md"])

    def test_check_runs_are_limited_to_matching_github_suites_and_cached(self):
        head = "a" * 40

        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.suite_requests = []

            def pages(self, _path, _key=None):
                return [
                    {"name": "good", "head_sha": head, "app": {"slug": "github-actions"}, "check_suite": {"id": 1}},
                    {"name": "other-pr", "head_sha": head, "app": {"slug": "github-actions"}, "check_suite": {"id": 2}},
                    {
                        "name": "old-head",
                        "head_sha": "b" * 40,
                        "app": {"slug": "github-actions"},
                        "check_suite": {"id": 1},
                    },
                    {
                        "name": "other-app",
                        "head_sha": head,
                        "app": {"slug": "sonarqubecloud"},
                        "check_suite": {"id": 1},
                    },
                    {"name": "no-suite", "head_sha": head, "app": {"slug": "github-actions"}},
                ]

            def get(self, path):
                self.suite_requests.append(path)
                suite_id = int(path.rsplit("/", 1)[1])
                return {
                    "head_sha": head,
                    "app": {"slug": "github-actions"},
                    "pull_requests": [{"number": 7 if suite_id == 1 else 8}],
                }

        api = Api()
        for _ in range(2):
            result = api.check_runs_for_pull_request(7, head)

        self.assertEqual([run["name"] for run in result], ["good"])
        self.assertEqual(
            api.suite_requests,
            ["/repos/cozyGarage/BookiE/check-suites/1", "/repos/cozyGarage/BookiE/check-suites/2"],
        )

    def test_wait_for_checks_reports_failed_checks_and_times_out_pending_checks(self):
        required = readiness.required_contexts(["README.md"])

        class FailedClient:
            def pull_request_paths(self, _pull_number):
                return ["README.md"]

            def pull_request_is_current(self, _pull_number, _head_sha):
                return True

            def check_runs_for_pull_request(self, _pull_number, _head_sha):
                return [
                    {
                        "name": name,
                        "status": "completed",
                        "conclusion": "failure" if name == "pr-title" else "success",
                        "id": index,
                    }
                    for index, name in enumerate(required, start=1)
                ]

        with self.assertRaisesRegex(readiness.ReadinessError, "checks failed"):
            readiness.wait_for_checks(FailedClient(), 7, "a" * 40, monotonic=lambda: 0)

        class PendingClient:
            def pull_request_paths(self, _pull_number):
                return ["README.md"]

            def pull_request_is_current(self, _pull_number, _head_sha):
                return True

            def check_runs_for_pull_request(self, _pull_number, _head_sha):
                return []

        times = iter((0, 0, 1))
        sleeps = []
        with self.assertRaisesRegex(readiness.ReadinessError, "Timed out waiting"):
            readiness.wait_for_checks(
                PendingClient(),
                7,
                "a" * 40,
                timeout_seconds=1,
                poll_seconds=0.5,
                sleep=sleeps.append,
                monotonic=lambda: next(times),
            )
        self.assertEqual(sleeps, [0.5])

    def test_wait_for_checks_stops_when_the_pull_request_is_no_longer_current(self):
        polls = []
        times = iter((0, 0, 1))

        class ClosedClient:
            def pull_request_paths(self, _pull_number):
                return ["README.md"]

            def pull_request_is_current(self, _pull_number, _head_sha):
                return False

            def check_runs_for_pull_request(self, _pull_number, _head_sha):
                polls.append(1)
                return []

        self.assertEqual(
            readiness.wait_for_checks(
                ClosedClient(),
                7,
                "a" * 40,
                timeout_seconds=1,
                poll_seconds=0.5,
                sleep=lambda _seconds: None,
                monotonic=lambda: next(times, 1),
            ),
            0,
        )
        self.assertEqual(polls, [])

    def test_main_uses_the_exact_pull_request_head_and_validates_inputs(self):
        values = {
            "GITHUB_REPOSITORY": "cozyGarage/BookiE",
            "GITHUB_TOKEN": "token",
            "PR_NUMBER": "17",
            "PR_HEAD_SHA": "a" * 40,
        }
        with (
            patch.dict(os.environ, values, clear=True),
            patch.object(readiness, "GitHubApi") as client,
            patch.object(readiness, "wait_for_checks", return_value=0) as wait,
        ):
            self.assertEqual(readiness.main(), 0)
        wait.assert_called_once_with(client.return_value, 17, "a" * 40)

        with patch.dict(os.environ, {"GITHUB_TOKEN": "", "PR_NUMBER": "7", "PR_HEAD_SHA": "bad"}, clear=True):
            with self.assertRaisesRegex(readiness.ReadinessError, "inputs are incomplete"):
                readiness.main()

    def test_cli_formats_readiness_errors_for_github_actions(self):
        env = dict(os.environ)
        env.update(
            {"GITHUB_REPOSITORY": "cozyGarage/BookiE", "GITHUB_TOKEN": "", "PR_NUMBER": "7", "PR_HEAD_SHA": "bad"}
        )
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts/check-pr-readiness.py")],
            capture_output=True,
            check=False,
            env=env,
            text=True,
        )

        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Pull request readiness inputs are incomplete", result.stdout)

    def test_readiness_workflow_checks_exact_head_with_read_only_permissions(self):
        workflow = (ROOT / ".github/workflows/linux-pr-readiness.yml").read_text()
        checkout = workflow.split("- uses: actions/checkout", 1)[1].split("\n      - name", 1)[0]

        self.assertIn("pull_request:", workflow)
        self.assertNotIn("pull_request_target:", workflow)
        self.assertIn("ref: ${{ github.event.pull_request.head.sha }}", checkout)
        self.assertIn("  checks: read", workflow)
        self.assertIn("  contents: read", workflow)
        self.assertIn("  pull-requests: read", workflow)
        self.assertIn("  statuses: read", workflow)
        self.assertNotIn("contents: write", workflow)

    def test_rerun_workflow_uses_trusted_code_and_scoped_check_write_permission(self):
        workflow = (ROOT / ".github/workflows/linux-pr-readiness-rerun.yml").read_text()
        checkout = workflow.split("- uses: actions/checkout", 1)[1].split("\n      - name", 1)[0]

        self.assertIn("workflow_run:", workflow)
        self.assertIn("zizmor: ignore[dangerous-triggers]", workflow)
        self.assertIn("- Build Linux", workflow)
        self.assertIn("- Linux Security", workflow)
        self.assertIn("- Linux CI contracts", workflow)
        self.assertIn("- GPUI macOS build", workflow)
        self.assertNotIn("- Release note", workflow)
        self.assertIn("      statuses: read", workflow)
        self.assertIn("types: [completed]", workflow)
        self.assertIn("ref: ${{ github.sha }}", checkout)
        self.assertIn("permissions: {}", workflow)
        self.assertIn("      checks: write", workflow)
        self.assertNotIn("contents: write", workflow)
        self.assertIn("cancel-in-progress: true", workflow)

    def test_rerun_workflow_only_follows_workflows_that_exist(self):
        workflow = (ROOT / ".github/workflows/linux-pr-readiness-rerun.yml").read_text()
        listed = workflow.split("workflows:\n", 1)[1].split("    types:", 1)[0]
        followed = [line.strip()[2:] for line in listed.splitlines() if line.strip().startswith("- ")]
        names = set()
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            first = path.read_text().splitlines()[0]
            if first.startswith("name: "):
                names.add(first[len("name: "):].strip())

        self.assertTrue(followed)
        for name in followed:
            with self.subTest(name=name):
                self.assertIn(name, names)

    def test_release_note_trailer_workflow_stays_retired_for_changelog_fragments(self):
        workflows = ROOT / ".github/workflows"
        self.assertFalse((workflows / "release-note-check.yml").exists())
        self.assertNotIn("- Release note", (workflows / "linux-pr-readiness-rerun.yml").read_text())
        self.assertIn("scripts/release-notes.py", (workflows / "release.yml").read_text())
        self.assertTrue((ROOT / "scripts/release-notes.py").is_file())
        self.assertTrue((ROOT / "changelog.d").is_dir())

    def test_workflow_run_recheck_publishes_a_check_on_the_exact_pull_request_head(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.requests = []

            def request(self, path, method="GET", body=None):
                self.requests.append((path, method, body))
                if method == "POST":
                    return {"id": 42}
                if path.endswith("/pulls/7"):
                    return {"state": "open", "head": {"sha": "a" * 40}, "changed_files": 1}
                if "/files?" in path:
                    return [{"filename": "README.md"}]
                if "/check-runs?" in path:
                    return {"check_runs": []}
                if "/check-suites/" in path:
                    return {"head_sha": "a" * 40, "app": {"slug": "github-actions"}, "pull_requests": [{"number": 7}]}
                return {}

        values = {
            "GITHUB_REPOSITORY": "cozyGarage/BookiE",
            "GITHUB_TOKEN": "token",
            "GITHUB_API_URL": "https://api.github.com",
            "PR_NUMBER": "7",
            "PR_HEAD_SHA": "a" * 40,
            "READINESS_RECHECK": "true",
            "READINESS_CHECK_EXTERNAL_ID": "run-1",
        }
        client = Api()
        with (
            patch.dict(os.environ, values, clear=True),
            patch.object(readiness, "GitHubApi", return_value=client),
            patch.object(readiness, "wait_for_checks", return_value=0) as wait,
        ):
            self.assertEqual(readiness.main(), 0)

        wait.assert_called_once_with(client, 7, "a" * 40)
        created = next(request for request in client.requests if request[1] == "POST")
        completed = client.requests[-1]
        self.assertEqual(created[0], "/repos/cozyGarage/BookiE/check-runs")
        self.assertEqual(created[1], "POST")
        self.assertEqual(created[2]["head_sha"], "a" * 40)
        self.assertEqual(completed[0], "/repos/cozyGarage/BookiE/check-runs/42")
        self.assertEqual(completed[1], "PATCH")
        self.assertEqual(completed[2]["conclusion"], "success")

    def test_workflow_run_recheck_publishes_failed_checks_as_a_failed_head_check(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.requests = []

            def request(self, path, method="GET", body=None):
                self.requests.append((path, method, body))
                if path.endswith("/pulls/7"):
                    return {"state": "open", "head": {"sha": "a" * 40}}
                return {"id": 43} if method == "POST" else {}

        values = {
            "GITHUB_REPOSITORY": "cozyGarage/BookiE",
            "GITHUB_TOKEN": "token",
            "PR_NUMBER": "7",
            "PR_HEAD_SHA": "a" * 40,
            "READINESS_RECHECK": "true",
            "READINESS_CHECK_EXTERNAL_ID": "run-2",
        }
        client = Api()
        with (
            patch.dict(os.environ, values, clear=True),
            patch.object(readiness, "GitHubApi", return_value=client),
            patch.object(readiness, "wait_for_checks", side_effect=readiness.ReadinessError("required check failed")),
        ):
            with self.assertRaisesRegex(readiness.ReadinessError, "required check failed"):
                readiness.main()

        self.assertEqual(client.requests[-1][0], "/repos/cozyGarage/BookiE/check-runs/43")
        self.assertEqual(client.requests[-1][1], "PATCH")
        self.assertEqual(client.requests[-1][2]["conclusion"], "failure")
        self.assertEqual(client.requests[-1][2]["output"]["summary"], "required check failed")

    def test_workflow_run_recheck_skips_closed_pull_requests(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.requests = []

            def request(self, path, method="GET", body=None):
                self.requests.append((path, method, body))
                if path.endswith("/pulls/7"):
                    return {"state": "closed", "head": {"sha": "a" * 40}}
                raise AssertionError(f"unexpected request {method} {path}")

        values = {
            "GITHUB_REPOSITORY": "cozyGarage/BookiE",
            "GITHUB_TOKEN": "token",
            "PR_NUMBER": "7",
            "PR_HEAD_SHA": "a" * 40,
            "READINESS_RECHECK": "true",
            "READINESS_CHECK_EXTERNAL_ID": "run-3",
        }
        client = Api()
        with (
            patch.dict(os.environ, values, clear=True),
            patch.object(readiness, "GitHubApi", return_value=client),
            patch.object(readiness, "wait_for_checks") as wait,
        ):
            self.assertEqual(readiness.main(), 0)

        wait.assert_not_called()
        self.assertEqual(client.requests, [("/repos/cozyGarage/BookiE/pulls/7", "GET", None)])

    def test_workflow_run_recheck_skips_stale_head_sha(self):
        class Api(readiness.GitHubApi):
            def __init__(self):
                super().__init__("cozyGarage/BookiE", "token", "https://api.github.com")
                self.requests = []

            def request(self, path, method="GET", body=None):
                self.requests.append((path, method, body))
                if path.endswith("/pulls/7"):
                    return {"state": "open", "head": {"sha": "b" * 40}}
                raise AssertionError(f"unexpected request {method} {path}")

        values = {
            "GITHUB_REPOSITORY": "cozyGarage/BookiE",
            "GITHUB_TOKEN": "token",
            "PR_NUMBER": "7",
            "PR_HEAD_SHA": "a" * 40,
            "READINESS_RECHECK": "true",
            "READINESS_CHECK_EXTERNAL_ID": "run-4",
        }
        client = Api()
        with (
            patch.dict(os.environ, values, clear=True),
            patch.object(readiness, "GitHubApi", return_value=client),
            patch.object(readiness, "wait_for_checks") as wait,
        ):
            self.assertEqual(readiness.main(), 0)

        wait.assert_not_called()
        self.assertEqual(client.requests, [("/repos/cozyGarage/BookiE/pulls/7", "GET", None)])


if __name__ == "__main__":
    unittest.main()
