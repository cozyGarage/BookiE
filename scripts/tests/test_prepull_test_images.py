from pathlib import Path
import os
import re
import stat
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/prepull-test-images.sh"
IMAGES = ROOT / "ci/test-images.txt"

TESTCONTAINERS_MODULES_0_15_IMAGES = {
    "Postgres": ("postgres", "11-alpine"),
    "Mysql": ("mysql", "8.1"),
    "MysqlImage": ("mysql", "8.1"),
    "Mongo": ("mongo", "5.0.6"),
    "MssqlServer": ("mcr.microsoft.com/mssql/server", "2022-CU14-ubuntu-22.04"),
    "Redis": ("redis", "5.0"),
}

GROUP_SOURCES = {
    "postgres": "crates/drivers/postgres/tests",
    "mysql": "crates/drivers/mysql/tests",
    "mssql": "crates/drivers/mssql/tests",
    "clickhouse": "crates/drivers/clickhouse/tests",
    "redis": "crates/drivers/redis/tests",
    "mongodb": "crates/drivers/mongodb/tests",
    "oracle": "crates/drivers/oracle/tests",
    "cassandra": "crates/drivers/cassandra/tests",
    "app-server": "crates/mcp/tests/mysql_preview_engines.rs",
}
# The consumers job: its fixture step and the app-server test layer.
GROUP_EXTRA_SOURCES = {"app-server": (
    "crates/mcp/tests/mongodb_extended_json.rs",
    "crates/mcp/tests/postgres_custom_enum.rs",
    "crates/policy/tests/session_postgres.rs",
    "crates/policy/tests/session_mssql.rs",
    "crates/app-services/tests/it/value_search_postgres.rs",
    "crates/app-services/tests/it/snapshot_export_postgres.rs",
    "crates/app-services/tests/it/browse_long_text_preview_engines.rs",
    "crates/app-services/tests/it/data_dictionary_postgres.rs",
    "crates/app-services/tests/it/value_path/null_default.rs",
    "crates/app-services/tests/it/bulk_import_mysql_baseline.rs",
)}
PINNED_TEST_SOURCES = tuple(GROUP_SOURCES.values()) + (
    "crates/mcp/tests",
    "crates/policy/tests",
    "crates/app-services/tests",
)
DRIVER_TLS_FIXTURES = ROOT / "tests/fixtures/driver-tls"

MODULE_START = re.compile(r"\b(" + "|".join(TESTCONTAINERS_MODULES_0_15_IMAGES) + r")::default\(\)")
GENERIC_START = re.compile(r'GenericImage::new\(\s*"([^"]+)"\s*,\s*"([^"]+)"')
POSTGRES_EXTENSION_START = re.compile(r'start_extension_postgres\(\s*"([^"]+)"\s*,\s*"([^"]+)"')
TAG_ARGUMENT = re.compile(r"with_tag\(\s*([^)]+?)\s*\)")
TAG_CONSTANT = re.compile(r"const ([A-Z_]+):\s*&(?:'static )?str\s*=\s*\"([^\"]+)\"")


def listed_groups():
    groups = {}
    for line in IMAGES.read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            group, image = line.split()
            groups.setdefault(group, set()).add(image)
    return groups


def tag_constants(sources):
    constants = {}
    for text in sources.values():
        constants.update(TAG_CONSTANT.findall(text))
    return constants


def module_image(text, match, constants):
    name, default_tag = TESTCONTAINERS_MODULES_0_15_IMAGES[match.group(1)]
    chain = text[match.end() : match.end() + 600]
    start = chain.find(".start()")
    tag = TAG_ARGUMENT.search(chain[: start if start >= 0 else len(chain)])
    if not tag:
        return f"{name}:{default_tag}"
    argument = tag.group(1)
    if argument.startswith('"'):
        return f"{name}:{argument.strip(chr(34))}"
    return f"{name}:{constants[argument.split('::')[-1]]}"


def started_images(directory):
    source = ROOT / directory
    paths = [source] if source.is_file() else source.rglob("*.rs")
    sources = {path: path.read_text(errors="replace") for path in paths}
    constants = tag_constants(sources)
    images = set()
    for text in sources.values():
        images.update(module_image(text, match, constants) for match in MODULE_START.finditer(text))
        for pattern in (GENERIC_START, POSTGRES_EXTENSION_START):
            images.update(f"{name}:{tag}" for name, tag in pattern.findall(text))
    return images


def fixture_images():
    compose = (DRIVER_TLS_FIXTURES / "docker-compose.yml").read_text()
    images = set(re.findall(r"^\s+image:\s*([^\s#]+)", compose, re.MULTILINE))
    for dockerfile in DRIVER_TLS_FIXTURES.rglob("Dockerfile"):
        images.update(re.findall(r"^FROM\s+(?:--platform=\S+\s+)?([^\s]+)", dockerfile.read_text(), re.MULTILINE))
    return images

STUB = """#!/usr/bin/env bash
echo "$*" >> "$STUB_LOG"
case "$1 $2" in
  "image inspect")
    grep -qx "$3" "$STUB_PRESENT" 2>/dev/null
    exit $?
    ;;
  "pull --quiet")
    if [ -n "$STUB_PULL_LIMIT" ]; then
      echo "$STUB_PULL_LIMIT" >&2
      exit 1
    fi
    count=$(grep -c "^pull --quiet $3$" "$STUB_LOG")
    [ "$count" -gt "$STUB_FAIL_FIRST" ]
    exit $?
    ;;
esac
exit 0
"""


def run(group, fail_first=0, present=(), images=None, pull_limit=""):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        stub = tmp / "docker"
        stub.write_text(STUB)
        stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
        log = tmp / "log"
        log.write_text("")
        present_file = tmp / "present"
        present_file.write_text("".join(f"{image}\n" for image in present))
        env = dict(
            os.environ,
            PATH=f"{tmp}:{os.environ['PATH']}",
            STUB_LOG=str(log),
            STUB_PRESENT=str(present_file),
            STUB_FAIL_FIRST=str(fail_first),
            STUB_PULL_LIMIT=pull_limit,
            PREPULL_BACKOFF_SECONDS="0",
            PREPULL_IMAGE_LIST=str(images or IMAGES),
        )
        result = subprocess.run(["bash", str(SCRIPT), group], env=env, capture_output=True, text=True)
        return result, log.read_text().splitlines()


class PrepullTestImagesTests(unittest.TestCase):
    def test_every_image_in_a_group_is_pulled_once_when_the_pull_works(self):
        result, calls = run("mongodb")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("pull --quiet mongo:7", calls)
        self.assertEqual(calls.count("pull --quiet mongo:7"), 1)

    def test_an_image_already_on_the_host_is_not_pulled(self):
        result, calls = run("mongodb", present=["mongo:7"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("pull --quiet mongo:7", calls)

    def test_a_dropped_download_is_retried_and_then_succeeds(self):
        result, calls = run("mongodb", fail_first=2)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls.count("pull --quiet mongo:7"), 3)

    def test_a_pull_that_never_works_fails_the_step_and_names_the_image(self):
        result, calls = run("mongodb", fail_first=99)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("mongo:7", result.stderr)
        self.assertEqual(calls.count("pull --quiet mongo:7"), 3)

    def test_registry_pull_quota_stops_retries_and_remaining_pulls(self):
        result, calls = run("driver-tls", pull_limit="toomanyrequests: You have reached your pull rate limit")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stopping fixture pre-pull", result.stderr)
        self.assertEqual(sum(call.startswith("pull --quiet ") for call in calls), 1)

    def test_an_unknown_group_is_an_error_not_a_silent_skip(self):
        result, calls = run("no-such-group")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [])

    def test_the_list_covers_each_driver_and_the_tls_fixtures(self):
        groups = {line.split()[0] for line in IMAGES.read_text().splitlines() if line and not line.startswith("#")}
        for group in ("postgres", "mysql", "mssql", "clickhouse", "redis", "mongodb", "oracle", "cassandra", "driver-tls"):
            self.assertIn(group, groups)

    def test_each_group_pulls_exactly_the_images_its_tests_start(self):
        groups = listed_groups()
        for group, directory in GROUP_SOURCES.items():
            with self.subTest(group=group):
                sources = (directory, *GROUP_EXTRA_SOURCES.get(group, ()))
                expected = set().union(*(started_images(source) for source in sources))
                self.assertEqual(groups.get(group, set()), expected)

    def test_rollback_pre_pull_skips_unrelated_driver_fixtures(self):
        result, calls = run("b4-rollback")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            {call for call in calls if call.startswith("pull ")},
            {"pull --quiet mysql:8.4.13", "pull --quiet mariadb:11", "pull --quiet postgres:16-alpine"},
        )

    def test_the_tls_group_pulls_all_fixture_and_compose_images(self):
        self.assertEqual(listed_groups().get("driver-tls", set()), fixture_images())

    def test_forgejo_fixture_jobs_pre_pull_their_container_images(self):
        ci = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        for job, group, command in (
            ("pg-release", "pg-release", "python3 scripts/run-test-layer.py postgres-release"),
            ("driver", "pg-dump", "python3 scripts/run-test-layer.py pg-dump"),
            ("driver", "socket-ssh", 'python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"'),
            ("driver-tls", "driver-tls", "python3 scripts/run-test-layer.py tls"),
        ):
            end_job = "b4-rollback" if job == "driver" else "[a-z][a-z0-9-]*"
            body = re.search(rf"(?ms)^  {job}:\n(.*?)(?=^  {end_job}:\n|\Z)", ci).group(1)
            prepull = body.index(f"bash src/scripts/prepull-test-images.sh {group}")
            self.assertLess(prepull, body.index(command))

    def test_pg_dump_reuses_the_pre_pulled_image(self):
        script = (ROOT / "scripts/test-pg-dump.sh").read_text()
        inspect = script.index('if ! docker image inspect "$IMAGE"')
        pull = script.index('docker pull --quiet "$IMAGE"')
        self.assertLess(inspect, pull)
        self.assertIn("-e PGPASSWORD", script)

    def test_a_tag_given_by_constant_resolves_to_that_tag(self):
        text = 'const DB_TAG: &str = "7";\nlet c = Mongo::default().with_tag(DB_TAG).start();'
        match = MODULE_START.search(text)
        self.assertEqual(module_image(text, match, tag_constants({"x": text})), "mongo:7")

    def test_a_module_started_without_a_tag_uses_the_crate_default(self):
        text = "let c = Mysql::default().with_env_var(\"A\", \"b\").start();"
        self.assertEqual(module_image(text, MODULE_START.search(text), {}), "mysql:8.1")

    def test_mysql_mssql_and_redis_tests_pin_their_container_images(self):
        unpinned = []
        for directory in PINNED_TEST_SOURCES:
            for path in (ROOT / directory).rglob("*.rs"):
                text = path.read_text(errors="replace")
                for match in MODULE_START.finditer(text):
                    if match.group(1) not in {"Mysql", "MysqlImage", "MssqlServer", "Redis"}:
                        continue
                    chain = text[match.end() : match.end() + 600]
                    start = chain.find(".start()")
                    chain = chain[:start] if start >= 0 else chain
                    if not TAG_ARGUMENT.search(chain):
                        unpinned.append(path.relative_to(ROOT).as_posix())
        self.assertEqual(unpinned, [])

    def test_the_driver_jobs_pre_pull_before_their_tests(self):
        ci = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        driver = ci.split("  driver:\n", 1)[1].split("  b4-rollback:\n", 1)[0]
        group = (ROOT / "scripts/run-driver-group.sh").read_text()
        self.assertIn("group: [driver-core-mssql, driver-core-mysql, driver-core-postgres, driver-analytics]", driver)
        self.assertIn("group: [driver-extended, socket-ssh]", driver)
        self.assertIn('mkdir -p "$TMPDIR" "$CARGO_TARGET_DIR"', driver)
        self.assertIn("if: matrix.group == 'socket-ssh'", driver)
        self.assertIn("needs: [pin-revision, guards, clippy, test-build, driver]", driver)
        self.assertIn('python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"', driver)
        self.assertLess(driver.index("bash src/scripts/prepull-test-images.sh socket-ssh"),
                        driver.index('python3 scripts/run-test-layer.py "$BOOKIE_TEST_LAYER"'))
        self.assertIn('bash scripts/prepull-test-images.sh "$driver"', group)
        self.assertLess(group.index('bash scripts/prepull-test-images.sh "$driver"'), group.index("bash scripts/run-rust-tests.sh"))
        self.assertIn("bash src/scripts/prepull-test-images.sh driver-tls", ci)

    def test_the_embedded_duckdb_driver_skips_container_image_setup(self):
        group = (ROOT / "scripts/run-driver-group.sh").read_text()
        self.assertIn('if [[ "$driver" != duckdb ]]; then\n    bash scripts/prepull-test-images.sh "$driver"', group)

    def test_the_github_consumers_job_pre_pulls_before_its_database_fixtures(self):
        workflow = (ROOT / ".github/workflows/build-linux.yml").read_text()
        consumers = workflow.split("  consumers:\n", 1)[1].split("\n  keyring:\n", 1)[0]
        prepull = consumers.index("bash scripts/prepull-test-images.sh app-server")
        self.assertLess(prepull, consumers.index("MCP and policy session fixtures"))
        self.assertLess(prepull, consumers.index("run-test-layer.py app-server"))

    def test_the_fast_job_image_can_run_the_pre_pull_script(self):
        dockerfile = (ROOT / "ci/debian-testing/Dockerfile").read_text()
        self.assertIn("docker-cli", dockerfile)


if __name__ == "__main__":
    unittest.main()
