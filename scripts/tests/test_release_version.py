import contextlib
import io
import importlib.util
from pathlib import Path
import tempfile
import unittest
import xml.etree.ElementTree as ET
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("release_version", Path(__file__).resolve().parents[1] / "check-release-version.py")
VERSION = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(VERSION)


class ReleaseVersionTests(unittest.TestCase):
    def test_published_release_metadata_matches_record_after_newer_release(self):
        root = Path(__file__).resolve().parents[2]
        metadata = ET.parse(root / "apps/linux/flatpak/com.bookie.linux.metainfo.xml")
        releases = metadata.find("releases")

        self.assertIsNotNone(releases)
        if releases is None:
            return
        releases.insert(0, ET.Element("release", {"version": "0.2.1", "type": "stable", "date": "2026-10-24"}))
        release = metadata.find("releases/release[@version='0.2.0']")

        self.assertIsNotNone(release)
        if release is None:
            return
        self.assertEqual(
            (release.get("version"), release.get("type"), release.get("date")),
            ("0.2.0", "stable", "2026-10-23"),
        )

    def fixture(self, root):
        (root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/*", "apps/linux/app", "apps/gpui"]\n[workspace.package]\nversion = "0.2.0"\n'
        )
        crate = root / "crates/core/Cargo.toml"
        crate.parent.mkdir(parents=True)
        crate.write_text('[package]\nname = "fixture"\nversion.workspace = true\n')
        gtk = root / "apps/linux/app/Cargo.toml"
        gtk.parent.mkdir(parents=True)
        gtk.write_text('[package]\nname = "bookie-app"\nversion.workspace = true\n')
        (root / "meson.build").write_text("project('bookie', version: '0.2.0')\n")
        metadata = root / "apps/linux/flatpak/com.bookie.linux.metainfo.xml"
        metadata.parent.mkdir(parents=True)
        metadata.write_text('<component><releases><release version="0.2.0" type="development"/><release version="0.1.5"/></releases></component>')
        gpui = root / "apps/gpui/Cargo.toml"
        gpui.parent.mkdir(parents=True)
        gpui.write_text('[package]\nname = "bookie-gpui"\nversion.workspace = true\n')
        (root / "Cargo.lock").write_text('[[package]]\nname = "bookie-gpui"\nversion = "0.2.0"\n')
        return crate, metadata

    def test_accepts_shared_version_and_preserves_older_releases(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.fixture(root)
            self.assertEqual(VERSION.release_version(root), "0.2.0")
            self.assertEqual(VERSION.problems(root), [])

    def test_archived_gtk_metadata_is_optional_after_gtk_leaves_the_workspace(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            _, metainfo = self.fixture(root)
            metainfo.unlink()
            with self.assertRaises(FileNotFoundError):
                VERSION.problems(root)
            (root / "meson.build").unlink()
            (root / "apps/linux/app/Cargo.toml").unlink()
            workspace = root / "Cargo.toml"
            workspace.write_text(workspace.read_text().replace(', "apps/linux/app"', ""))
            self.assertEqual(VERSION.problems(root), [])
            workspace.write_text(workspace.read_text().replace('"crates/*"', '"crates/*", "apps/typo"'))
            self.assertIn("workspace member pattern apps/typo matches no package", VERSION.problems(root))

    def test_root_workspace_requires_gpui_and_uses_its_lock(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.fixture(root)
            workspace = root / "Cargo.toml"
            workspace.write_text(workspace.read_text().replace(', "apps/gpui"', ''))
            self.assertIn("apps/gpui must be a member of the root Cargo workspace", VERSION.problems(root))
            workspace.write_text(workspace.read_text().replace('"apps/linux/app"', '"apps/linux/app", "apps/gpui"'))
            gpui = root / "apps/gpui"
            (gpui / "Cargo.toml").write_text('[package]\nname = "bookie-gpui"\nversion.workspace = true\n')
            self.assertEqual(VERSION.problems(root), [])
            (root / "Cargo.lock").write_text('[[package]]\nname = "bookie-gpui"\nversion = "0.2.1"\n')
            self.assertEqual(VERSION.problems(root), [
                "Cargo.lock bookie-gpui version differs from the workspace version",
            ])

    def test_rejects_independent_crate_gpui_meson_and_appstream_drift(self):
        for target in ("crate", "gpui", "meson", "appstream"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                crate, metadata = self.fixture(root)
                if target == "crate":
                    crate.write_text('[package]\nversion = "0.1.0"\n')
                elif target == "gpui":
                    (root / "apps/gpui/Cargo.toml").write_text('[package]\nname = "bookie-gpui"\nversion = "0.1.0"\n')
                elif target == "meson":
                    (root / "meson.build").write_text("project('bookie', version: '0.1.6-dev')\n")
                else:
                    metadata.write_text('<component><releases><release version="0.1.5"/></releases></component>')
                self.assertEqual(len(VERSION.problems(root)), 1)

    def test_cli_prints_the_source_version_and_reports_drift_or_missing_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.fixture(root)
            with patch.object(VERSION, "ROOT", root):
                for arguments, expected in ((["check", "--print"], 0), (["check"], 0)):
                    with patch("sys.argv", arguments), contextlib.redirect_stdout(io.StringIO()) as output:
                        self.assertEqual(VERSION.main(), expected)
                        self.assertIn("0.2.0", output.getvalue())
                (root / "meson.build").write_text("project('bookie', version: '0.1.0')")
                with patch("sys.argv", ["check"]), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(VERSION.main(), 1)
                (root / "Cargo.toml").unlink()
                with patch("sys.argv", ["check"]), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(VERSION.main(), 1)

    def test_refuses_a_non_release_workspace_version(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.fixture(root)
            manifest = root / "Cargo.toml"
            manifest.write_text(manifest.read_text().replace('version = "0.2.0"', 'version = "0.2.0-dev"'))
            self.assertTrue(VERSION.problems(root))

    def test_rejects_missing_or_stale_gpui_lock_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.fixture(root)
            lock = root / "Cargo.lock"
            for content in ('[[package]]\nname = "bookie-gpui"\nversion = "0.1.0"\n', 'package = []\n'):
                lock.write_text(content)
                self.assertTrue(any("Cargo.lock" in error for error in VERSION.problems(root)))
