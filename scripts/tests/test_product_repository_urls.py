from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[2]
PRODUCT_URL = "https://github.com/cozyGarage/BookiE"


class ProductRepositoryUrlTests(unittest.TestCase):
    def test_shared_about_points_to_the_product_repository(self):
        contents = (ROOT / "crates/app-services/src/about.rs").read_text(encoding="utf-8")
        self.assertIn(f'pub const WEBSITE: &str = "{PRODUCT_URL}";', contents)
        self.assertNotIn("https://github.com/cozyGarage/TablePro", contents)


if __name__ == "__main__":
    unittest.main()
