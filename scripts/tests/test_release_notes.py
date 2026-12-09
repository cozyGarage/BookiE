import contextlib
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("release_notes", ROOT / "scripts/release-notes.py")
release_notes = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(release_notes)


class ReleaseNotesTests(unittest.TestCase):
    def test_cut_adds_a_link_for_the_new_release(self):
        text = "## [Unreleased]\n\n## [0.2.0] - 2026-10-01\n\n- Existing change\n\n[Unreleased]: old\n"

        result = release_notes.cut(text, "0.3.0", "2026-10-21")

        self.assertIn("[0.3.0]: https://github.com/cozyGarage/BookiE/releases/tag/v0.3.0", result)
        self.assertIn(
            "[Unreleased]: https://github.com/cozyGarage/BookiE/compare/v0.3.0...main",
            result,
        )

        with self.assertRaisesRegex(SystemExit, "real calendar date"):
            release_notes.cut(text, "0.3.0", "2026-02-30")

    def test_release_tags_keep_historical_names_and_use_platform_neutral_names_from_030(self):
        self.assertEqual(release_notes.release_tag("0.2.12"), "linux-v0.2.12")
        self.assertEqual(release_notes.release_tag("0.3.0"), "v0.3.0")
        self.assertEqual(release_notes.release_tag("1.0.0"), "v1.0.0")
        with self.assertRaises(SystemExit):
            release_notes.release_tag("0.3.0-rc1")

    def test_fragments_group_by_category_and_reject_bad_names_and_bodies(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "README.md").write_text("docs")
            (root / "a.fixed.md").write_text("Export keeps NULLs\n")
            (root / "b.added.md").write_text("Pager\n")
            grouped, errors = release_notes.read_fragments(root)
            self.assertEqual(errors, [])
            self.assertEqual(release_notes.render_fragments(grouped), "### Added\n\n- Pager\n\n### Fixed\n\n- Export keeps NULLs\n")
            for name, body in (("c.improved.md", "x"), ("d.Fixed.md", "x"), ("e.txt", "x"), ("f.fixed.md", ""), ("g.fixed.md", "one\ntwo")):
                (root / name).write_text(body)
            self.assertEqual(len(release_notes.read_fragments(root)[1]), 5)

    def test_releasing_fragments_adds_a_version_section_and_refuses_none(self):
        text = "## [Unreleased]\n\n## [0.2.0] - 2026-10-01\n\n[Unreleased]: old\n"
        grouped = {category: [] for category in release_notes.CATEGORIES}
        with self.assertRaises(SystemExit):
            release_notes.cut_fragments(text, "0.3.0", "2026-11-12", grouped)
        grouped["Fixed"].append("Export keeps NULLs")

        result = release_notes.cut_fragments(text, "0.3.0", "2026-11-12", grouped)

        self.assertIn("## [0.3.0] - 2026-11-12\n\n### Fixed\n\n- Export keeps NULLs\n", result)
        self.assertEqual(release_notes.section(result, "0.3.0"), "### Fixed\n\n- Export keeps NULLs\n")

    def test_release_section_requires_a_real_iso_date(self):
        self.assertEqual(
            release_notes.section("## [0.3.0] - 2026-12-02\n\nNotes\n", "0.3.0"),
            "Notes\n",
        )
        for date in ("", "2026-13-01", "2026-02-30", "2026/12/02"):
            with self.subTest(date=date), self.assertRaises(SystemExit):
                date_suffix = f" - {date}" if date else ""
                heading = f"## [0.3.0]{date_suffix}\n\nNotes\n"
                release_notes.section(heading, "0.3.0")

    def test_cli_commands_release_fragments_notes_cut_and_validate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            changelog = root / "CHANGELOG.md"
            changelog.write_text("## [Unreleased]\n\n[Unreleased]: old\n")
            fragments = root / "changelog.d"
            fragments.mkdir()
            (fragments / "README.md").write_text("docs")
            fragment = fragments / "a.added.md"
            fragment.write_text("Added macOS bundle\n")
            with patch.object(release_notes, "CHANGELOG", changelog), patch.object(release_notes, "FRAGMENTS", fragments):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    release_notes.main(["tag", "0.3.0"])
                self.assertEqual(out.getvalue().strip(), "v0.3.0")

                release_notes.main(["fragments"])
                with self.assertRaises(SystemExit):
                    release_notes.main(["release", "0.3.0", "bad-date"])
                release_notes.main(["release", "0.3.0", "2026-12-07"])
                self.assertFalse(fragment.exists())

                notes_out = io.StringIO()
                with contextlib.redirect_stdout(notes_out):
                    release_notes.main(["notes", "0.3.0"])
                self.assertIn("- Added macOS bundle", notes_out.getvalue())

                with self.assertRaises(SystemExit):
                    release_notes.main(["cut", "0.3.1", "invalid"])
                release_notes.main(["cut", "0.3.1", "2026-12-08"])
                self.assertIn("## [0.3.1] - 2026-12-08", changelog.read_text())


if __name__ == "__main__":
    unittest.main()
