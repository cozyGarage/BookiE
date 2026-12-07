import contextlib
import importlib.util
import io
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import types
import unittest
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[2]


class BadWindowError(Exception):
    pass


def load_smoke_module():
    x_mod = types.SimpleNamespace(
        AnyPropertyType=0,
        IsViewable=2,
        KeyPress=2,
        KeyRelease=3,
        CurrentTime=0,
        RevertToParent=2,
        MotionNotify=6,
        ButtonPress=4,
        ButtonRelease=5,
        CopyFromParent=0,
    )
    xk_mod = types.SimpleNamespace(string_to_keysym=lambda name: 100 if name != "BadKey" else 0)
    display_mod = types.SimpleNamespace(Display=MagicMock())
    error_mod = types.SimpleNamespace(BadWindow=BadWindowError)
    protocol_mod = types.SimpleNamespace(event=types.SimpleNamespace(ClientMessage=MagicMock()))
    xtest_mod = types.SimpleNamespace(fake_input=MagicMock())
    xlib_pkg = types.ModuleType("Xlib")
    xlib_pkg.X = x_mod
    xlib_pkg.XK = xk_mod
    xlib_pkg.display = display_mod
    xlib_pkg.error = error_mod
    xlib_pkg.protocol = protocol_mod
    ext_pkg = types.ModuleType("Xlib.ext")
    ext_pkg.xtest = xtest_mod
    xlib_pkg.ext = ext_pkg

    with patch.dict(sys.modules, {"Xlib": xlib_pkg, "Xlib.ext": ext_pkg}):
        spec = importlib.util.spec_from_file_location("smoke_gpui", ROOT / "scripts/smoke-gpui.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    return module


smoke_gpui = load_smoke_module()


def make_connection(clipboard_bytes=b"smokevalue\n1\n"):
    bad_window = MagicMock()
    bad_window.get_full_property.side_effect = BadWindowError("gone")

    good_window = MagicMock()
    good_window.get_full_property.return_value = types.SimpleNamespace(value=b"bookie\x00BookiE")
    good_window.get_attributes.return_value = types.SimpleNamespace(map_state=smoke_gpui.X.IsViewable)
    good_window.get_geometry.return_value = types.SimpleNamespace(width=800)

    requestor = MagicMock()
    requestor.get_full_property.return_value = (
        types.SimpleNamespace(value=clipboard_bytes) if clipboard_bytes is not None else None
    )

    root = MagicMock()
    root.query_tree.return_value = types.SimpleNamespace(children=[bad_window, good_window])
    root.translate_coords.return_value = types.SimpleNamespace(x=10, y=20)
    root.create_window.return_value = requestor

    connection = MagicMock()
    connection.screen.return_value = types.SimpleNamespace(root=root)
    connection.intern_atom.side_effect = lambda name: name
    connection.keysym_to_keycode.side_effect = lambda sym: sym
    return connection, good_window, requestor


class SmokeGpuiTests(unittest.TestCase):
    def test_wait_for_window_skips_bad_windows_and_times_out(self):
        connection, window, _ = make_connection()
        app = MagicMock()
        app.poll.return_value = None
        found = smoke_gpui.wait_for_window(connection, app, smoke_gpui.time.monotonic() + 10)
        self.assertIs(found, window)

        empty_conn, _, _ = make_connection()
        empty_conn.screen.return_value.root.query_tree.return_value.children = []
        app.poll.return_value = 1
        with patch.object(smoke_gpui.time, "sleep"), patch.object(
            smoke_gpui.time, "monotonic", side_effect=[0.0, 0.1, 100.0]
        ), self.assertRaisesRegex(RuntimeError, "did not map a window"):
            smoke_gpui.wait_for_window(empty_conn, app, 50.0)

    def test_type_keys_and_clipboard_paths(self):
        connection, _, requestor = make_connection()
        smoke_gpui.type_keys(connection, "a", "Control_L")
        self.assertTrue(connection.sync.called)
        with self.assertRaisesRegex(RuntimeError, "unmapped"):
            smoke_gpui.type_keys(connection, "BadKey")

        self.assertEqual(smoke_gpui.read_clipboard(connection, requestor), b"smokevalue\n1\n")
        _, _, empty_requestor = make_connection(clipboard_bytes=None)
        ticks = [0.0]

        def advance():
            ticks[0] += 1.0
            return ticks[0]

        with patch.object(smoke_gpui.time, "sleep"), patch.object(
            smoke_gpui.time, "monotonic", side_effect=advance
        ):
            self.assertEqual(smoke_gpui.read_clipboard(connection, empty_requestor), b"")

    def test_verify_query_succeeds_and_rejects_unexpected_clipboard(self):
        connection, window, _ = make_connection()
        app = MagicMock()
        app.poll.return_value = None
        with patch.object(smoke_gpui.time, "sleep"):
            smoke_gpui.verify_query(connection, window, app)

        bad_conn, bad_win, _ = make_connection(clipboard_bytes=b"wrong\n")
        ticks = [0.0]

        def advance():
            ticks[0] += 5.0
            return ticks[0]

        with patch.object(smoke_gpui.time, "sleep"), patch.object(
            smoke_gpui.time, "monotonic", side_effect=advance
        ), self.assertRaisesRegex(RuntimeError, "expected SQLite query result"):
            smoke_gpui.verify_query(bad_conn, bad_win, app)

    def test_main_and_smoke_handle_success_nonzero_exit_panic_and_usage(self):
        with self.assertRaises(SystemExit):
            smoke_gpui.main([])

        connection, _, _ = make_connection()

        class FakeProc:
            def __init__(self, returncode=0, panic=False, stdout=None, **_kwargs):
                self.returncode = returncode
                self._panic = panic
                self._stdout = stdout
                self._waited = False

            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def poll(self):
                return None if not self._waited else self.returncode

            def wait(self, timeout=None):
                self._waited = True
                if self._panic and self._stdout is not None:
                    self._stdout.write(b"thread panicked at src/main.rs:1\n")
                    self._stdout.flush()
                return self.returncode

            def kill(self):
                self._waited = True

        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "bookie"
            binary.write_text("#!/bin/sh\n")
            env = {**os.environ, "XDG_RUNTIME_DIR": directory}

            with patch.dict(os.environ, env, clear=True), patch.object(
                smoke_gpui.subprocess, "run"
            ), patch.object(
                smoke_gpui.subprocess, "Popen", side_effect=lambda *a, **kw: FakeProc(0, False, kw.get("stdout"))
            ), patch.object(smoke_gpui.display, "Display", return_value=connection), patch.object(
                smoke_gpui.time, "sleep"
            ), patch.object(smoke_gpui.sys, "stdout", new_callable=io.StringIO) as out:
                smoke_gpui.main([str(binary)])
            self.assertIn("exited cleanly", out.getvalue())

            with patch.dict(os.environ, env, clear=True), patch.object(
                smoke_gpui.subprocess, "run"
            ), patch.object(
                smoke_gpui.subprocess, "Popen", side_effect=lambda *a, **kw: FakeProc(0, True, kw.get("stdout"))
            ), patch.object(smoke_gpui.display, "Display", return_value=connection), patch.object(
                smoke_gpui.time, "sleep"
            ), patch.object(smoke_gpui.sys, "stderr", new_callable=io.StringIO) as err:
                with self.assertRaisesRegex(RuntimeError, "reported a panic"):
                    smoke_gpui.main([str(binary)])
            self.assertIn("panicked at", err.getvalue())

            home = Path(directory) / "h2"
            home.mkdir()
            with tempfile.TemporaryFile() as log, patch.dict(os.environ, env, clear=True), patch.object(
                smoke_gpui.subprocess, "run"
            ), patch.object(
                smoke_gpui.subprocess, "Popen", side_effect=lambda *a, **kw: FakeProc(2, False, kw.get("stdout"))
            ), patch.object(smoke_gpui.display, "Display", return_value=connection), patch.object(
                smoke_gpui.time, "sleep"
            ):
                with self.assertRaisesRegex(RuntimeError, "exited with 2"):
                    smoke_gpui.smoke(binary, home, log)
            with contextlib.closing(sqlite3.connect(home / "smoke.sqlite")) as db:
                self.assertEqual(db.execute("SELECT id FROM smoke").fetchall(), [(1,)])


if __name__ == "__main__":
    unittest.main()
