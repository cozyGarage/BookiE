import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]


class ReleasePublicationTests(unittest.TestCase):
    def test_gpui_linux_install_lists_observed_missing_runtime_packages(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        install = workflow.split("cat > \"dist/${name}/INSTALL.txt\" <<'EOF'\n", 1)[1].split("\n          EOF", 1)[0]
        for package in ("libxcb1", "libxkbcommon-x11-0", "libgssapi-krb5-2", "libsqlite3-0"):
            with self.subTest(package=package):
                self.assertIn(package, install)

    def test_publish_preparation_enforces_tag_format_for_source_version(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = re.split(r"\n      - (?:name|uses):", workflow.split("      - id: version\n", 1)[1], maxsplit=1)[0]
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
                ("0.2.12", "linux-v0.2.12", False),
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
                        notes = (root / "release-notes.md").read_text()
                        self.assertTrue(notes.startswith("Test release notes.\n"))
                        self.assertIn("bookie-gpui-linux-x86_64-0.3.0.tar.gz", notes)
                        self.assertIn("glibc 2.39 or newer", notes)
                        self.assertIn("bookie-gpui-macos-arm64-0.3.0.app.zip", notes)
                        self.assertIn("xattr -cr BookiE.app", notes)
                        self.assertNotIn("preview", notes.lower())
                        self.assertNotIn("unsupported", notes.lower())
                    elif version == "0.2.12":
                        self.assertIn("built by the release workflow at their own tag", result.stderr)

    def test_gpui_binary_validates_smoke_script_changes_on_pull_requests(self):
        workflow = (ROOT / ".github/workflows/gpui-binary.yml").read_text()
        trigger = workflow.split("  pull_request:\n", 1)[1].split("  workflow_dispatch:", 1)[0]
        self.assertIn('      - "scripts/smoke-gpui.py"', trigger)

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
                         "apps/gpui/packaging/com.bookie.linux.svg"):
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

    def test_gpui_macos_bundle_staging_populates_plist_icons_and_helpers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "--quiet", str(root)], check=True)
            self.run_git(root, "-c", "user.name=Release Test", "-c", "user.email=release@example.test",
                         "commit", "--quiet", "--allow-empty", "-m", "candidate")
            for path in (
                "scripts/stage-gpui-macos.sh",
                "LICENSE.md",
                "apps/gpui/assets/icons/LICENSE",
                "docs/adopted-code-attribution.md",
                "apps/gpui/themes/One-LICENSE.txt",
                "apps/gpui/packaging/Info.plist.in",
                "apps/gpui/packaging/bookie.png",
            ):
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / path, root / path)
            output = root / "target/release"
            output.mkdir(parents=True)
            executables = ("bookie", "bookie-askpass", "bookie-agentd", "bookie-audit")
            for name in executables:
                shutil.copyfile("/usr/bin/true", output / name)
            (output.parent / "THIRD_PARTY_NOTICES.md").write_text("Fixture notices\n")

            mock_bin = root / "mock-bin"
            mock_bin.mkdir()
            for tool, body in {
                "sips": '#!/usr/bin/env bash\nout=""; while [ $# -gt 0 ]; do [ "$1" = "--out" ] && out="$2"; shift; done; printf "png" > "$out"\n',
                "iconutil": '#!/usr/bin/env bash\nout=""; while [ $# -gt 0 ]; do [ "$1" = "-o" ] && out="$2"; shift; done; printf "icns" > "$out"\n',
                "plutil": '#!/usr/bin/env bash\nexit 0\n',
                "otool": '#!/usr/bin/env bash\nprintf "/usr/lib/libSystem.B.dylib\\n"\n',
            }.items():
                tool_path = mock_bin / tool
                tool_path.write_text(body)
                tool_path.chmod(0o755)
            mock_env = os.environ | {"PATH": f"{mock_bin}:{os.environ['PATH']}"}

            bundle = root / "dist/staging/BookiE.app"
            result = subprocess.run(
                ["bash", "scripts/stage-gpui-macos.sh", "target", str(bundle), "0.3.0"],
                cwd=root, env=mock_env, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            for name in executables:
                binary = bundle / "Contents/MacOS" / name
                self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
            plist = bundle / "Contents/Info.plist"
            plist_text = plist.read_text()
            self.assertNotIn("__VERSION__", plist_text)
            ET.fromstring(plist_text)
            for expected in ("com.bookie.macos", "BookiE.icns", "0.3.0", "postgres", "postgresql", "mysql", "sqlite", "sqlserver"):
                self.assertIn(expected, plist_text)
            for path in (
                "Contents/Resources/BookiE.icns",
                "Contents/Resources/LICENSE.md",
                "Contents/Resources/THIRD_PARTY_NOTICES.md",
                "Contents/Resources/licenses/icons/LICENSE",
                "Contents/Resources/licenses/adopted-code-attribution.md",
                "Contents/Resources/licenses/themes/One-LICENSE.txt",
                "Contents/Resources/RUNTIME_DEPENDENCIES.txt",
                "Contents/Resources/VERSION",
                "Contents/Resources/SOURCE_COMMIT",
            ):
                self.assertTrue((bundle / path).is_file(), f"missing {path}")

            # Reject external Homebrew/rpath runtime dependencies when otool reports them.
            (mock_bin / "otool").write_text('#!/usr/bin/env bash\nprintf "\\t/opt/homebrew/lib/libbad.dylib\\n"\n')
            bad_deps = subprocess.run(
                ["bash", "scripts/stage-gpui-macos.sh", "target", str(bundle), "0.3.0"],
                cwd=root, env=mock_env, capture_output=True, text=True,
            )
            self.assertNotEqual(bad_deps.returncode, 0)

            bad_version = subprocess.run(
                ["bash", "scripts/stage-gpui-macos.sh", "target", str(bundle), "0.3.0<bad>"],
                cwd=root, env=mock_env, capture_output=True, text=True,
            )
            self.assertNotEqual(bad_version.returncode, 0)

            (output / "bookie-askpass").unlink()
            missing_helper = subprocess.run(
                ["bash", "scripts/stage-gpui-macos.sh", "target", str(bundle), "0.3.0"],
                cwd=root, env=mock_env, capture_output=True, text=True,
            )
            self.assertNotEqual(missing_helper.returncode, 0)
            self.assertIn("bookie-askpass", missing_helper.stderr)

    def test_platform_neutral_release_collects_only_gpui_assets(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Collect release files\n", 1)[1].split("      - uses:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            assets = base / "artifacts"
            assets.mkdir()
            archives = (
                "bookie-gpui-linux-x86_64-0.3.0.tar.gz",
                "bookie-gpui-macos-arm64-0.3.0.app.zip",
            )
            expected = set()
            for name in archives:
                (assets / name).write_text(name)
                checksum = subprocess.check_output(["sha256sum", "--", name], cwd=assets, text=True)
                (assets / f"{name}.sha256").write_text(checksum)
                expected.update((name, f"{name}.sha256"))
            for extra in ("bookie.AppImage", "release-notes.md"):
                (assets / extra).write_text(extra)
            result = subprocess.run(["bash", "-e", "-c", "VERSION=0.3.0\n" + script],
                                    cwd=base, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual({path.name for path in (base / "release").iterdir()}, expected | {"SHA256SUMS"})

    def test_gpui_release_rejects_wrong_version_or_checksum(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Collect release files\n", 1)[1].split("      - uses:", 1)[0]
        script = "\n".join(line[10:] for line in block.split("        run: |\n", 1)[1].splitlines())
        cases = [
            ("0.3.1", True, True, "macOS & Linux wrong version"),
            ("0.3.0", False, True, "Linux bad checksum"),
            ("0.3.0", True, False, "Missing macOS archive"),
        ]
        for version, valid_linux_checksum, include_macos, label in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                assets = base / "artifacts"
                assets.mkdir()
                (assets / "release-notes.md").write_text("Notes")
                linux_archive = f"bookie-gpui-linux-x86_64-{version}.tar.gz"
                (assets / linux_archive).write_bytes(b"fixture")
                linux_checksum = subprocess.check_output(["sha256sum", "--", linux_archive], cwd=assets, text=True)
                if not valid_linux_checksum:
                    (assets / linux_archive).write_bytes(b"changed")
                (assets / f"{linux_archive}.sha256").write_text(linux_checksum)
                if include_macos:
                    macos_archive = f"bookie-gpui-macos-arm64-{version}.app.zip"
                    (assets / macos_archive).write_bytes(b"macos-fixture")
                    macos_checksum = subprocess.check_output(["sha256sum", "--", macos_archive], cwd=assets, text=True)
                    (assets / f"{macos_archive}.sha256").write_text(macos_checksum)
                result = subprocess.run(
                    ["bash", "-e", "-c", "VERSION=0.3.0\n" + script],
                    cwd=base, capture_output=True, text=True,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((base / "release/SHA256SUMS").exists())

    def test_gpui_release_jobs_are_required_for_release_publication(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        gpui_linux = re.search(r"(?ms)^  gpui-linux:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        gpui_macos = re.search(r"(?ms)^  gpui-macos:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)
        publish = re.search(r"(?ms)^  publish:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow).group(1)

        self.assertIn("name: GPUI Linux", gpui_linux)
        self.assertIn("CARGO_TARGET_DIR: target", gpui_linux)
        self.assertIn("cargo build --release --locked -p bookie-gpui", gpui_linux)
        self.assertIn('bash scripts/stage-gpui-linux.sh "$CARGO_TARGET_DIR" "dist/$name"', gpui_linux)
        self.assertIn("glibc 2.39", gpui_linux)
        self.assertIn("scripts/smoke-gpui.py", gpui_linux)
        self.assertLess(gpui_linux.index("Smoke-launch the packaged GPUI build"), gpui_linux.index("name: package-gpui-linux"))
        self.assertIn('name="bookie-gpui-linux-x86_64-${VERSION}"', gpui_linux)

        self.assertIn("name: GPUI macOS", gpui_macos)
        self.assertIn("runs-on: macos-15", gpui_macos)
        self.assertIn("CARGO_TARGET_DIR: target", gpui_macos)
        self.assertIn("cargo build --release --locked -p bookie-gpui", gpui_macos)
        self.assertIn('bash scripts/stage-gpui-macos.sh "$CARGO_TARGET_DIR" "$bundle" "$VERSION"', gpui_macos)
        self.assertIn('archive="bookie-gpui-macos-arm64-${VERSION}.app.zip"', gpui_macos)
        self.assertLess(gpui_macos.index("Verify the packaged macOS bundle archive"), gpui_macos.index("name: package-gpui-macos"))

        self.assertIn("needs: [prepare, gpui-linux, gpui-macos]", publish)
        self.assertIn("needs.gpui-linux.result == 'success'", publish)
        self.assertIn("needs.gpui-macos.result == 'success'", publish)
        self.assertIn('bookie-gpui-linux-x86_64-${VERSION}.tar.gz', publish)
        self.assertIn('bookie-gpui-macos-arm64-${VERSION}.app.zip', publish)
        self.assertIn('cp -- "$archive" "$archive.sha256" ../release/', publish)
        for job in ("appimage", "arch", "aur-recipe"):
            self.assertNotIn(f"\n  {job}:\n", workflow)
        self.assertNotIn("preview", workflow.lower())
        self.assertNotIn("unsupported", workflow.lower())
        self.assertNotIn("legacy", workflow)

    def load_validator(self):
        spec = importlib.util.spec_from_file_location("release_recovery", ROOT / "scripts/validate-release-recovery.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def fixture(self):
        run = {"head_sha": "a" * 40, "head_branch": "v0.3.0", "event": "push", "path": ".github/workflows/release.yml"}
        jobs = {
            "jobs": [
                {"name": "GPUI Linux", "conclusion": "success"},
                {"name": "GPUI macOS", "conclusion": "success"},
            ]
        }
        return run, jobs

    def test_successful_packages_can_recover_a_failed_publication(self):
        run, jobs = self.fixture()
        self.load_validator().validate(run, jobs, "v0.3.0", "a" * 40)

    def test_platform_neutral_release_recovery_requires_the_exact_gpui_jobs(self):
        run, jobs = self.fixture()
        validator = self.load_validator()
        validator.validate(run, jobs, "v0.3.0", "a" * 40)
        jobs["jobs"][0]["conclusion"] = "cancelled"
        with self.assertRaisesRegex(ValueError, "GPUI Linux.*succeed"):
            validator.validate(run, jobs, "v0.3.0", "a" * 40)
        run, jobs = self.fixture()
        jobs["jobs"][1]["conclusion"] = "cancelled"
        with self.assertRaisesRegex(ValueError, "GPUI macOS.*succeed"):
            validator.validate(run, jobs, "v0.3.0", "a" * 40)

    def test_other_source_or_incomplete_packages_are_refused(self):
        validator = self.load_validator()
        for key, value in [("head_sha", "b" * 40), ("head_branch", "v0.2.9"), ("event", "pull_request"), ("path", ".github/workflows/other.yml")]:
            with self.subTest(key=key):
                run, jobs = self.fixture()
                run[key] = value
                with self.assertRaises(ValueError):
                    validator.validate(run, jobs, "v0.3.0", "a" * 40)
        for index in (0, 1):
            for conclusion in ["failure", "skipped", None]:
                with self.subTest(index=index, conclusion=conclusion):
                    run, jobs = self.fixture()
                    jobs["jobs"][index]["conclusion"] = conclusion
                    with self.assertRaises(ValueError):
                        validator.validate(run, jobs, "v0.3.0", "a" * 40)
        run, jobs = self.fixture()
        jobs["jobs"].pop()
        with self.assertRaises(ValueError):
            validator.validate(run, jobs, "v0.3.0", "a" * 40)

    def test_duplicate_package_jobs_are_refused(self):
        for job_name in ("GPUI Linux", "GPUI macOS"):
            with self.subTest(job_name=job_name):
                run, jobs = self.fixture()
                jobs["jobs"].append({"name": job_name, "conclusion": "failure"})
                with self.assertRaises(ValueError):
                    self.load_validator().validate(run, jobs, "v0.3.0", "a" * 40)

    def test_old_release_run_missing_gpui_reports_the_missing_job(self):
        for job_name in ("GPUI Linux", "GPUI macOS"):
            with self.subTest(job_name=job_name):
                run, jobs = self.fixture()
                jobs["jobs"] = [job for job in jobs["jobs"] if job["name"] != job_name]
                with self.assertRaisesRegex(ValueError, f"{job_name}.*missing"):
                    self.load_validator().validate(run, jobs, "v0.3.0", "a" * 40)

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
