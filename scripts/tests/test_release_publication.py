import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class ReleasePublicationTests(unittest.TestCase):
    def test_publish_preparation_enforces_tag_format_for_source_version(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - id: version\n", 1)[1].split("      - name:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "--quiet", str(root)], check=True)
            self.run_git(root, "-c", "user.name=Release Test", "-c", "user.email=release@example.test",
                         "commit", "--quiet", "--allow-empty", "-m", "candidate")
            commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
            self.run_git(root, "update-ref", "refs/remotes/origin/main", commit)
            scripts = root / "scripts"
            scripts.mkdir()
            shutil.copyfile(ROOT / "scripts/release-notes.py", scripts / "release-notes.py")
            cases = (
                ("0.3.0", "v0.3.0", True),
                ("0.3.0", "linux-v0.3.0", False),
                ("0.3.0", "v0.3.1", False),
                ("0.2.12", "linux-v0.2.12", True),
            )
            for version, tag, accepted in cases:
                (root / "CHANGELOG.md").write_text(f"## [{version}] - 2026-11-29\n\nTest release notes.\n")
                (scripts / "check-release-version.py").write_text(f"print({version!r})\n")
                with self.subTest(tag=tag):
                    env = os.environ | {
                        "REF": f"refs/tags/{tag}", "EVENT": "push", "ARTIFACT_RUN": "",
                        "RELEASE_TAG": "", "GITHUB_SHA": commit, "GITHUB_OUTPUT": "job-output",
                    }
                    (root / "job-output").write_text("")
                    result = subprocess.run(["bash", "-e", "-c", script], cwd=root, env=env,
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode == 0, accepted, result.stderr)
                    if accepted:
                        legacy = tag.startswith("linux-v")
                        self.assertIn(f"legacy={str(legacy).lower()}", (root / "job-output").read_text())
                        notes = (root / "release-notes.md").read_text()
                        self.assertTrue(notes.startswith("Test release notes.\n"))
                        self.assertIn("Linux x86_64 preview tarball", notes)
                        self.assertIn("glibc 2.39 or newer", notes)
                        self.assertEqual("GTK frontend" in notes, legacy)

    def test_gpui_binary_validates_smoke_script_changes_on_pull_requests(self):
        workflow = (ROOT / ".github/workflows/gpui-binary.yml").read_text()
        trigger = workflow.split("  pull_request:\n", 1)[1].split("  workflow_dispatch:", 1)[0]
        self.assertIn('      - "scripts/smoke-gpui-preview.py"', trigger)

    def test_gpui_candidate_contains_adjacent_helpers_and_licenses(self):
        workflow = (ROOT / ".github/workflows/gpui-binary.yml").read_text()
        block = workflow.split("      - name: Package\n", 1)[1].split("      - name: Smoke-launch", 1)[0]
        script = "\n".join(line[10:] for line in block.splitlines()[1:] if line.startswith("          "))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "--quiet", str(root)], check=True)
            self.run_git(root, "-c", "user.name=Release Test", "-c", "user.email=release@example.test",
                         "commit", "--quiet", "--allow-empty", "-m", "candidate")
            for path in ("scripts/stage-gpui-linux.sh", "LICENSE.md", "apps/gpui/assets/icons/LICENSE",
                         "docs/adopted-code-attribution.md", "apps/gpui/themes/One-LICENSE.txt",
                         "apps/gpui/packaging/com.bookie.linux.desktop", "apps/gpui/packaging/com.bookie.linux-duckdb.xml",
                         "apps/linux/flatpak/icons/scalable/com.bookie.linux.svg"):
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / path, root / path)
            output = root / "target/release"
            output.mkdir(parents=True)
            executables = ("bookie", "bookie-askpass", "bookie-agentd", "bookie-audit")
            for name in executables:
                shutil.copyfile("/usr/bin/true", output / name)
            (output.parent / "THIRD_PARTY_NOTICES.md").write_text("Fixture notices\n")
            (root / "job-output").touch()
            (root / "step-summary").touch()
            command = ["bash", "-e", "-c", "export CARGO_TARGET_DIR=target GITHUB_OUTPUT=job-output "
                       "GITHUB_STEP_SUMMARY=step-summary\n" + script]
            result = subprocess.run(command, cwd=root, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            archive, = (root / "dist").glob("*.tar.gz")
            directory_name = archive.name.removesuffix(".tar.gz")
            with tarfile.open(archive) as bundle:
                for name in executables:
                    self.assertEqual(bundle.getmember(f"{directory_name}/{name}").mode, 0o755)
                for path in ("SOURCE_COMMIT", "RUNTIME_DEPENDENCIES.txt", "LICENSE.md", "THIRD_PARTY_NOTICES.md",
                             "licenses/icons/LICENSE", "licenses/adopted-code-attribution.md",
                             "licenses/themes/One-LICENSE.txt", "share/applications/com.bookie.linux.desktop",
                             "share/icons/hicolor/scalable/apps/com.bookie.linux.svg",
                             "share/mime/packages/com.bookie.linux-duckdb.xml"):
                    bundle.getmember(f"{directory_name}/{path}")
            subprocess.run(["sha256sum", "--check", f"{archive.name}.sha256"],
                           cwd=archive.parent, check=True, capture_output=True)
            (output / "bookie-askpass").unlink()
            result = subprocess.run(command, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("bookie-askpass", result.stderr)

    def test_nested_translation_template_is_collected_with_packages(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Collect release files\n", 1)[1].split("      - uses:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            artifacts = base / "artifacts"
            (artifacts / "translations").mkdir(parents=True)
            for name in (
                "bookie.AppImage",
                "bookie.pkg.tar.zst",
                "bookie-gpui-linux-x86_64-0.2.8.tar.gz",
                "bookie-gpui-linux-x86_64-0.2.8.tar.gz.sha256",
                "release-notes.md",
                "translations/bookie.pot",
            ):
                (artifacts / name).write_text(name)
            archive = "bookie-gpui-linux-x86_64-0.2.8.tar.gz"
            checksum = subprocess.check_output(["sha256sum", "--", archive], cwd=artifacts, text=True)
            (artifacts / f"{archive}.sha256").write_text(checksum)
            result = subprocess.run(["bash", "-e", "-c", "LEGACY_RELEASE=true VERSION=0.2.8\n" + script],
                                    cwd=base, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((base / "release/bookie.pot").read_text(), "translations/bookie.pot")
            self.assertEqual((base / "release" / archive).read_text(), archive)
            self.assertEqual((base / "release" / f"{archive}.sha256").read_text(), checksum)
            subprocess.run(["sha256sum", "--check", "SHA256SUMS"], cwd=base / "release", check=True, capture_output=True)

    def test_platform_neutral_release_collects_only_gpui_assets(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Collect release files\n", 1)[1].split("      - uses:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            assets = base / "artifacts"
            assets.mkdir()
            names = ("bookie-gpui-linux-x86_64-0.3.0.tar.gz", "bookie-gpui-linux-x86_64-0.3.0.tar.gz.sha256")
            for name in (*names, "bookie.AppImage", "release-notes.md"):
                (assets / name).write_text(name)
            checksum = subprocess.check_output(["sha256sum", "--", names[0]], cwd=assets, text=True)
            (assets / names[1]).write_text(checksum)
            result = subprocess.run(["bash", "-e", "-c", "LEGACY_RELEASE=false VERSION=0.3.0\n" + script],
                                    cwd=base, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual({path.name for path in (base / "release").iterdir()}, {*names, "SHA256SUMS"})

    def test_gpui_release_rejects_wrong_version_or_checksum(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Collect release files\n", 1)[1].split("      - uses:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        for version, valid_checksum in [("0.3.1", True), ("0.3.0", False)]:
            with self.subTest(version=version, valid_checksum=valid_checksum), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                assets = base / "artifacts"
                assets.mkdir()
                archive = f"bookie-gpui-linux-x86_64-{version}.tar.gz"
                (assets / archive).write_bytes(b"fixture")
                (assets / "release-notes.md").write_text("Notes")
                checksum = subprocess.check_output(["sha256sum", "--", archive], cwd=assets, text=True)
                if not valid_checksum:
                    (assets / archive).write_bytes(b"changed")
                (assets / f"{archive}.sha256").write_text(checksum)
                result = subprocess.run(
                    ["bash", "-e", "-c", "LEGACY_RELEASE=false VERSION=0.3.0\n" + script],
                    cwd=base, capture_output=True, text=True,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((base / "release/SHA256SUMS").exists())

    def test_gpui_preview_job_is_required_for_release_publication(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        gpui = re.search(r"(?ms)^  gpui-linux:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        publish = re.search(r"(?ms)^  publish:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)

        self.assertIn("name: GPUI Linux preview", gpui)
        self.assertIn("CARGO_TARGET_DIR: target", gpui)
        self.assertIn("cargo build --release --locked -p bookie-gpui", gpui)
        self.assertIn('bash scripts/stage-gpui-linux.sh "$CARGO_TARGET_DIR" "dist/$name"', gpui)
        self.assertIn("glibc 2.39", gpui)
        self.assertIn("scripts/smoke-gpui-preview.py", gpui)
        self.assertLess(gpui.index("Smoke-launch the packaged GPUI preview"), gpui.index("name: package-gpui-linux"))
        self.assertIn('name="bookie-gpui-linux-x86_64-${VERSION}"', gpui)
        self.assertIn("needs: [prepare, appimage, arch, gpui-linux]", publish)
        self.assertIn("needs.gpui-linux.result == 'success'", publish)
        self.assertIn("needs.prepare.outputs.legacy == 'false'", publish)
        self.assertIn('archive="bookie-gpui-linux-x86_64-${VERSION}.tar.gz"', publish)
        self.assertIn('cp -- "$archive" "$archive.sha256" ../release/', publish)
        self.assertIn("GTK frontend: Arch package and AppImage.", workflow)
        self.assertIn("GPUI frontend: unsupported Linux x86_64 preview tarball", workflow)

    def load_validator(self):
        spec = importlib.util.spec_from_file_location("release_recovery", ROOT / "scripts/validate-release-recovery.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def fixture(self):
        run = {"head_sha": "a" * 40, "head_branch": "linux-v0.2.0", "event": "push", "path": ".github/workflows/release.yml"}
        jobs = {"jobs": [{"name": name, "conclusion": "success"} for name in ["Arch package", "AppImage", "GPUI Linux preview"]]}
        return run, jobs

    def test_successful_packages_can_recover_a_failed_publication(self):
        run, jobs = self.fixture()
        self.load_validator().validate(run, jobs, "linux-v0.2.0", "a" * 40)

    def test_platform_neutral_release_recovery_requires_the_exact_gpui_job(self):
        run, jobs = self.fixture()
        run["head_branch"] = "v0.3.0"
        jobs["jobs"] = [job for job in jobs["jobs"] if job["name"] == "GPUI Linux preview"]
        validator = self.load_validator()
        validator.validate(run, jobs, "v0.3.0", "a" * 40)
        jobs["jobs"][0]["conclusion"] = "cancelled"
        with self.assertRaisesRegex(ValueError, "GPUI Linux preview.*succeed"):
            validator.validate(run, jobs, "v0.3.0", "a" * 40)

    def test_other_source_or_incomplete_packages_are_refused(self):
        validator = self.load_validator()
        for key, value in [("head_sha", "b" * 40), ("head_branch", "linux-v0.1.5"), ("event", "pull_request"), ("path", ".github/workflows/other.yml")]:
            with self.subTest(key=key):
                run, jobs = self.fixture()
                run[key] = value
                with self.assertRaises(ValueError):
                    validator.validate(run, jobs, "linux-v0.2.0", "a" * 40)
        for conclusion in ["failure", "skipped", None]:
            with self.subTest(conclusion=conclusion):
                run, jobs = self.fixture()
                jobs["jobs"][0]["conclusion"] = conclusion
                with self.assertRaises(ValueError):
                    validator.validate(run, jobs, "linux-v0.2.0", "a" * 40)
        run, jobs = self.fixture()
        jobs["jobs"].pop()
        with self.assertRaises(ValueError):
            validator.validate(run, jobs, "linux-v0.2.0", "a" * 40)

    def test_duplicate_package_jobs_are_refused(self):
        run, jobs = self.fixture()
        jobs["jobs"].append({"name": "Arch package", "conclusion": "failure"})
        with self.assertRaises(ValueError):
            self.load_validator().validate(run, jobs, "linux-v0.2.0", "a" * 40)

    def test_old_release_run_missing_gpui_reports_the_missing_job(self):
        run, jobs = self.fixture()
        jobs["jobs"].pop()
        with self.assertRaisesRegex(ValueError, "GPUI Linux preview.*missing"):
            self.load_validator().validate(run, jobs, "linux-v0.2.0", "a" * 40)

    def test_release_tag_verifier_accepts_only_a_trusted_ssh_signature(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repository = root / "repository"
            repository.mkdir()
            signing_key = root / "signing_key"
            wrong_key = root / "wrong_key"
            allowed_signers = root / "allowed_signers"
            subprocess.run(
                ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(signing_key)],
                check=True,
                capture_output=True,
                text=True,
            )
            subprocess.run(
                ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(wrong_key)],
                check=True,
                capture_output=True,
                text=True,
            )
            public_key = signing_key.with_suffix(".pub").read_text().strip()
            allowed_signers.write_text(f"release@example.test namespaces=\"git\" {public_key}\n")
            subprocess.run(["git", "init", "--quiet", str(repository)], check=True)
            self.run_git(repository, "config", "user.name", "Release Test")
            self.run_git(repository, "config", "user.email", "release@example.test")
            self.run_git(repository, "config", "gpg.format", "ssh")
            self.run_git(repository, "config", "user.signingkey", str(signing_key))
            (repository / "source.txt").write_text("release source\n")
            self.run_git(repository, "add", "source.txt")
            self.run_git(repository, "commit", "--quiet", "-m", "release source")
            self.run_git(repository, "tag", "-s", "-m", "BookiE release", "linux-v0.3.0")

            accepted = self.verify_tag(repository, "linux-v0.3.0", allowed_signers)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)

            wrong_public_key = wrong_key.with_suffix(".pub").read_text().strip()
            allowed_signers.write_text(f"release@example.test namespaces=\"git\" {wrong_public_key}\n")
            refused = self.verify_tag(repository, "linux-v0.3.0", allowed_signers)
            self.assertNotEqual(refused.returncode, 0)

            self.run_git(repository, "tag", "-a", "-m", "unsigned tag", "linux-v0.3.1")
            refused = self.verify_tag(repository, "linux-v0.3.1", allowed_signers)
            self.assertNotEqual(refused.returncode, 0)

    def run_git(self, repository: Path, *arguments: str) -> None:
        subprocess.run(["git", "-C", str(repository), *arguments], check=True, capture_output=True, text=True)

    def verify_tag(self, repository: Path, tag: str, allowed_signers: Path) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(ROOT / "scripts/verify-release-tag.sh"), tag, str(allowed_signers)],
            cwd=repository,
            capture_output=True,
            text=True,
            check=False,
        )
