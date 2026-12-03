import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ENTRY = ROOT / "apps/gpui/packaging/com.bookie.linux.desktop"


def fields():
    values = {}
    for line in ENTRY.read_text(encoding="utf-8").splitlines():
        if "=" in line and not line.startswith("["):
            key, value = line.split("=", 1)
            values[key] = value
    return values


class GpuiDesktopEntryTests(unittest.TestCase):
    def test_the_entry_launches_the_gpui_binary_with_the_files_and_urls_it_is_given(self):
        self.assertEqual(fields()["Exec"], "bookie %U")

    def test_the_entry_names_the_window_class_the_app_sets(self):
        source = (ROOT / "apps/gpui/src/main.rs").read_text(encoding="utf-8")
        app_id = re.search(r'app_id: Some\("([^"]+)"\.into\(\)\)', source).group(1)
        self.assertEqual(fields()["StartupWMClass"], app_id)
        self.assertEqual(fields()["Icon"], app_id)
        self.assertTrue(ENTRY.name.startswith(app_id + "."))

    def test_the_entry_claims_database_files_scripts_and_connection_urls(self):
        types = set(filter(None, fields()["MimeType"].split(";")))
        for expected in (
            "application/vnd.sqlite3",
            "application/x-sqlite3",
            "application/vnd.duckdb",
            "text/x-sql",
            "x-scheme-handler/postgres",
            "x-scheme-handler/postgresql",
            "x-scheme-handler/mysql",
            "x-scheme-handler/sqlite",
        ):
            self.assertIn(expected, types)
        self.assertTrue(fields()["MimeType"].endswith(";"), "a desktop list ends with a semicolon")

    def test_the_gpui_entry_preserves_gtk_types(self):
        gtk = (ROOT / "apps/linux/flatpak/com.bookie.linux.desktop").read_text(encoding="utf-8")
        gtk_types = re.search(r"^MimeType=(.*)$", gtk, re.M).group(1)
        self.assertEqual(set(fields()["MimeType"].split(";")) - {"application/vnd.duckdb"}, set(gtk_types.split(";")))

    def test_the_staging_script_installs_the_entry_and_the_icon(self):
        script = (ROOT / "scripts/stage-gpui-linux.sh").read_text(encoding="utf-8")
        self.assertIn("apps/gpui/packaging/com.bookie.linux.desktop", script)
        self.assertIn("share/applications/com.bookie.linux.desktop", script)
        self.assertIn("share/icons/hicolor/scalable/apps/com.bookie.linux.svg", script)


if __name__ == "__main__":
    unittest.main()
