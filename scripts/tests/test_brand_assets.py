import contextlib
import importlib.util
import io
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load_module(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


badges = load_module("generate_brand_badges", "generate-brand-badges.py")
quickstart = load_module("generate_quickstart_flow", "generate-quickstart-flow.py")


class BrandAssetGeneratorTests(unittest.TestCase):
    def test_checked_in_badges_match_generator(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = badges.main(["--check"])
        self.assertEqual(code, 0, out.getvalue())

    def test_badges_round_trip_and_check_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "badges"
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                missing_code = badges.main(["--output-dir", str(target), "--check"])
            self.assertEqual(missing_code, 1)
            with contextlib.redirect_stdout(out):
                write_code = badges.main(["--output-dir", str(target)])
            self.assertEqual(write_code, 0)
            self.assertEqual(
                sorted(p.name for p in target.iterdir()),
                sorted(badges.expected_badges().keys()),
            )

    def test_checked_in_quickstart_flow_matches_generator(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = quickstart.main(["--check"])
        self.assertEqual(code, 0, out.getvalue())

    def test_quickstart_flow_round_trip_and_check_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "images" / "quickstart-flow.svg"
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                missing_code = quickstart.main(["--output", str(target), "--check"])
            self.assertEqual(missing_code, 1)
            with contextlib.redirect_stdout(out):
                write_code = quickstart.main(["--output", str(target)])
            self.assertEqual(write_code, 0)
            self.assertEqual(target.read_text(encoding="utf-8"), quickstart.render_quickstart_flow())


if __name__ == "__main__":
    unittest.main()
