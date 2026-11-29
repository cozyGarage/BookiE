from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[2]
PRODUCT_URL = "https://github.com/cozyGarage/BookiE"
TABLEPRO = re.compile(r"tablepro", re.IGNORECASE)


class ProductRepositoryUrlTests(unittest.TestCase):
    def test_linux_product_metadata_and_rc_verification_use_the_product_repository(self):
        paths = {
            "scripts/build-arch-rc.sh": f'remote="${{BOOKIE_RC_REMOTE:-{PRODUCT_URL}.git}}"',
            "apps/linux/packaging/arch/PKGBUILD": f'url="{PRODUCT_URL}"',
            "apps/linux/flatpak/com.bookie.linux.metainfo.xml": f"<url type=\"homepage\">{PRODUCT_URL}</url>",
            "apps/linux/app/src/ui/app/status_pages.rs": ".website(bookie_app_services::about::WEBSITE)",
            "crates/app-services/src/about.rs": f'pub const WEBSITE: &str = "{PRODUCT_URL}";',
            "scripts/update-translations.py": f'--msgid-bugs-address={PRODUCT_URL}/issues',
        }
        for relative_path, expected in paths.items():
            with self.subTest(path=relative_path):
                contents = (ROOT / relative_path).read_text(encoding="utf-8")
                self.assertIn(expected, contents)
                self.assertNotIn("https://github.com/cozyGarage/TablePro", contents)

    def test_about_dialog_links_bookie_contributors_to_the_product_repository(self):
        contents = (ROOT / "apps/linux/app/src/ui/app/status_pages.rs").read_text(encoding="utf-8")
        self.assertIn(f"BookiE contributors {PRODUCT_URL}", contents)

    def test_release_and_ci_workflows_do_not_use_tablepro_as_current_product(self):
        workflow_roots = (
            ROOT / ".github" / "workflows",
            ROOT / ".forgejo" / "workflows",
        )
        for workflow_root in workflow_roots:
            for path in sorted(workflow_root.glob("*.yml")):
                with self.subTest(path=str(path.relative_to(ROOT))):
                    self.assertIsNone(TABLEPRO.search(path.read_text(encoding="utf-8")), path)

    def test_linux_packages_are_named_bookie_and_only_replace_legacy_tablepro(self):
        arch = (ROOT / "apps/linux/packaging/arch/PKGBUILD").read_text(encoding="utf-8")
        aur = (ROOT / "apps/linux/packaging/aur/PKGBUILD").read_text(encoding="utf-8")
        deb = (ROOT / "scripts/build-deb.sh").read_text(encoding="utf-8")
        for source, label in ((arch, "arch"), (aur, "aur")):
            with self.subTest(package=label):
                self.assertRegex(source, r"(?m)^pkgname=bookie$")
                self.assertIn("conflicts=('tablepro')", source)
                self.assertIn("replaces=('tablepro')", source)
                self.assertNotRegex(source, r"(?m)^pkgname=tablepro$")
        self.assertIn("Package: bookie", deb)
        self.assertIn("Replaces: tablepro", deb)
        self.assertIn("Conflicts: tablepro", deb)
        self.assertNotRegex(deb, r"(?m)^Package: tablepro$")


if __name__ == "__main__":
    unittest.main()
