import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "run-driver-group.sh"


def group_arms():
    arms = {}
    for line in SCRIPT.read_text().splitlines():
        match = re.match(r"\s+(\w+)\) drivers=\((.*)\) ;;", line)
        if match:
            arms[match.group(1)] = match.group(2).split()
    return arms


def single_drivers():
    match = re.search(r'case "((?: \w+)+ )" in', SCRIPT.read_text())
    return set(match.group(1).split())


class RunDriverGroupTests(unittest.TestCase):
    def test_cargo_driver_fallback_requires_every_target_to_run(self):
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "cargo"
            cargo.write_text(
                '#!/bin/sh\nprintf "%s\\n" "test result: ok. 1 passed; 0 failed;" "$SUMMARY"\nexit "$CARGO_EXIT"\n'
            )
            cargo.chmod(0o755)
            env = dict(os.environ, PATH=directory + os.pathsep + os.environ["PATH"],
                       BOOKIE_TEST_BUNDLE="", BOOKIE_REQUIRE_PREBUILT="0", BOOKIE_REQUIRE_EACH_TEST_TARGET="1")
            for summary, cargo_exit, expected in (
                ("test result: ok. 2 passed; 0 failed;", 0, 0),
                ("test result: ok. 0 passed; 0 failed;", 0, 1),
                ("", 0, 1),
                ("", 101, 101),
            ):
                with self.subTest(summary=summary, cargo_exit=cargo_exit):
                    result = subprocess.run(
                        ["bash", str(ROOT / "scripts" / "run-rust-tests.sh"), "--test", "integration",
                         "--test=conformance", "--", "--include-ignored"],
                        env=dict(env, SUMMARY=summary, CARGO_EXIT=str(cargo_exit)),
                        capture_output=True, text=True,
                    )
                    self.assertEqual(result.returncode, expected, result.stderr)

    def test_every_driver_of_a_group_can_also_be_run_alone(self):
        arms = group_arms()
        grouped = {driver for drivers in arms.values() for driver in drivers}
        self.assertEqual(single_drivers(), grouped)
        self.assertEqual(set(arms), {"core", "analytics", "extended"})

    def test_a_single_driver_runs_exactly_that_driver(self):
        self.assertIn('*" $group "*) drivers=("$group") ;;', SCRIPT.read_text())

    def test_an_unknown_name_is_refused_before_anything_runs(self):
        result = subprocess.run(
            ["bash", str(SCRIPT), "nonsense"], cwd=ROOT, capture_output=True, text=True, check=False
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("unknown driver group or driver: nonsense", result.stderr)
        self.assertNotIn("cleanup", result.stdout + result.stderr)

    def test_the_usage_line_names_the_single_driver_form(self):
        result = subprocess.run(["bash", str(SCRIPT)], cwd=ROOT, capture_output=True, text=True, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DRIVER", result.stderr)


class ConformanceTargetTests(unittest.TestCase):
    def scratch_result(self, driver, with_conformance, with_integrity, declare_integrity=False):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "scripts").mkdir()
        shutil.copy(SCRIPT, root / "scripts" / "run-driver-group.sh")
        shutil.copy(ROOT / "scripts" / "test-layers.json", root / "scripts")
        if declare_integrity:
            catalog = root / "scripts" / "test-layers.json"
            contents = json.loads(catalog.read_text())
            contents["driver_suites"][driver]["integrity"] = True
            catalog.write_text(json.dumps(contents))
        (root / "scripts" / "prepull-test-images.sh").write_text("#!/usr/bin/env bash\nexit 0\n")
        (root / "scripts" / "cleanup-testcontainers.py").write_text("")
        (root / "scripts" / "run-rust-tests.sh").write_text("#!/usr/bin/env bash\nexit 0\n")
        tests = root / "crates" / "drivers" / driver / "tests"
        tests.mkdir(parents=True)
        (tests / "integration.rs").touch()
        if driver == "postgres":
            (tests / "snapshot_template_contract.rs").touch()
        if driver == "duckdb":
            (tests / "read_only.rs").touch()
            (tests / "missing_file.rs").touch()
        if driver == "oracle":
            policy = root / "crates" / "policy" / "tests"
            policy.mkdir(parents=True)
            (policy / "oracle_stored_function.rs").touch()
        if with_conformance:
            (tests / "conformance.rs").write_text("")
        if with_integrity:
            integrity = root / "tests" / "data-integrity" / "tests"
            integrity.mkdir(parents=True)
            (integrity / f"{driver}.rs").write_text("")
        return subprocess.run(
            ["bash", "scripts/run-driver-group.sh", driver], cwd=root, capture_output=True, text=True, check=False
        )

    def test_a_missing_declared_suite_fails_before_any_test_runs(self):
        result = self.scratch_result("mysql", with_conformance=True, with_integrity=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("declared test suite is missing: tests/data-integrity/tests/mysql.rs", result.stderr)

    def test_adding_a_manifest_declaration_requires_its_suite(self):
        result = self.scratch_result("mssql", with_conformance=True, with_integrity=False, declare_integrity=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("declared test suite is missing: tests/data-integrity/tests/mssql.rs", result.stderr)

    def test_duckdb_checks_integrity_when_declared_for_the_driver_lane(self):
        result = self.scratch_result("duckdb", with_conformance=True, with_integrity=False, declare_integrity=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("declared test suite is missing: tests/data-integrity/tests/duckdb.rs", result.stderr)

    def test_an_undeclared_suite_fails(self):
        result = self.scratch_result("mssql", with_conformance=True, with_integrity=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not declared in scripts/test-layers.json: tests/data-integrity/tests/mssql.rs", result.stderr)

    def test_the_repository_suites_match_the_declarations(self):
        result = subprocess.run(["bash", str(SCRIPT), "check"], cwd=ROOT, capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)

    def run_in_scratch_tree(self, driver, with_conformance, with_integrity=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            shutil.copy(SCRIPT, root / "scripts" / "run-driver-group.sh")
            shutil.copy(ROOT / "scripts" / "test-layers.json", root / "scripts")
            log = root / "commands.log"
            (root / "scripts" / "prepull-test-images.sh").write_text("#!/usr/bin/env bash\nexit 0\n")
            (root / "scripts" / "cleanup-testcontainers.py").write_text("")
            (root / "scripts" / "run-rust-tests.sh").write_text(
                f'#!/usr/bin/env bash\necho "$@" >> "{log}"\n'
            )
            tests = root / "crates" / "drivers" / driver / "tests"
            tests.mkdir(parents=True)
            (tests / "integration.rs").touch()
            if driver == "postgres":
                (tests / "snapshot_template_contract.rs").touch()
            if driver == "oracle":
                policy = root / "crates" / "policy" / "tests"
                policy.mkdir(parents=True)
                (policy / "oracle_stored_function.rs").touch()
            if with_conformance:
                (tests / "conformance.rs").write_text("")
            if with_integrity:
                integrity = root / "tests" / "data-integrity" / "tests"
                integrity.mkdir(parents=True)
                (integrity / f"{driver}.rs").write_text("")
            result = subprocess.run(
                ["bash", "scripts/run-driver-group.sh", driver], cwd=root, capture_output=True, text=True, check=False
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            return log.read_text().splitlines()

    def test_a_driver_with_a_conformance_file_runs_its_conformance_target(self):
        for driver in ("postgres", "mysql", "mssql", "clickhouse", "redis"):
            commands = self.run_in_scratch_tree(driver, with_conformance=True, with_integrity=driver != "mssql")
            self.assertIn(f"-p bookie-driver-{driver} --test integration --test conformance", commands[0])
            if driver == "postgres":
                self.assertIn("--test snapshot_template_contract", commands[0])

    def test_a_driver_without_a_conformance_file_runs_only_its_integration_target(self):
        for driver in ("mongodb", "cassandra", "oracle"):
            commands = self.run_in_scratch_tree(driver, with_conformance=False)
            self.assertIn(f"-p bookie-driver-{driver} --test integration -- ", commands[0])
            self.assertNotIn("conformance", " ".join(commands))

    def test_a_driver_with_a_data_integrity_corpus_runs_it_after_its_own_targets(self):
        commands = self.run_in_scratch_tree("postgres", with_conformance=True, with_integrity=True)
        self.assertEqual(len(commands), 2, commands)
        self.assertIn("-p bookie-data-integrity-tests --test postgres -- --include-ignored --test-threads=1", commands[1])

    def test_every_data_integrity_engine_target_is_reachable_through_a_group(self):
        grouped = {driver for drivers in group_arms().values() for driver in drivers}
        for path in (ROOT / "tests" / "data-integrity" / "tests").glob("*.rs"):
            if path.stem in {"corpus", "sqlite", "duckdb"}:
                continue
            self.assertIn(path.stem, grouped, f"{path} is not run by any driver group")

    def test_every_network_driver_conformance_file_is_reachable_through_a_group(self):
        grouped = {driver for drivers in group_arms().values() for driver in drivers}
        for path in (ROOT / "crates" / "drivers").glob("*/tests/conformance.rs"):
            name = path.parts[-3]
            if name in {"shared", "sqlite", "duckdb"}:
                continue
            self.assertIn(name, grouped, f"{path} is not run by any driver group")


if __name__ == "__main__":
    unittest.main()
