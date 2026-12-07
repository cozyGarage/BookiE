#!/usr/bin/env python3
"""Run a SQLite query in an extracted BookiE GPUI build on an isolated X display."""

import contextlib
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

from Xlib import X, XK, display, error, protocol
from Xlib.ext import xtest


def wait_for_window(connection, app, deadline):
    wm_class = connection.intern_atom("WM_CLASS")
    while time.monotonic() < deadline and app.poll() is None:
        for window in connection.screen().root.query_tree().children:
            try:
                identity = window.get_full_property(wm_class, X.AnyPropertyType)
                if identity and b"bookie" in identity.value.lower() and window.get_attributes().map_state == X.IsViewable:
                    return window
            except error.BadWindow:
                continue
        time.sleep(0.1)
    raise RuntimeError(f"BookiE did not map a window (exit={app.poll()})")


def type_keys(connection, key, *modifiers):
    codes = [connection.keysym_to_keycode(XK.string_to_keysym(name)) for name in (*modifiers, key)]
    if not all(codes):
        raise RuntimeError(f"unmapped smoke-test key: {key}")
    for code in codes:
        xtest.fake_input(connection, X.KeyPress, code)
    for code in reversed(codes):
        xtest.fake_input(connection, X.KeyRelease, code)
    connection.sync()


def read_clipboard(connection, requestor):
    clipboard = connection.intern_atom("CLIPBOARD")
    utf8 = connection.intern_atom("UTF8_STRING")
    property_atom = connection.intern_atom("BOOKIE_SMOKE_CLIPBOARD")
    requestor.delete_property(property_atom)
    requestor.convert_selection(clipboard, utf8, property_atom, X.CurrentTime)
    connection.flush()
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        reply = requestor.get_full_property(property_atom, utf8)
        if reply is not None:
            return bytes(reply.value)
        time.sleep(0.02)
    return b""


def verify_query(connection, window, app):
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    time.sleep(0.5)
    # The first-launch release notes can take keyboard focus.
    type_keys(connection, "Escape")
    origin = connection.screen().root.translate_coords(window, 0, 0)
    xtest.fake_input(connection, X.MotionNotify, x=origin.x + window.get_geometry().width * 3 // 4, y=origin.y + 132)
    xtest.fake_input(connection, X.ButtonPress, 1)
    xtest.fake_input(connection, X.ButtonRelease, 1)
    connection.sync()
    time.sleep(0.3)
    type_keys(connection, "a", "Control_L")
    for character in "select 1 as smokevalue":
        type_keys(connection, "space" if character == " " else character)
    type_keys(connection, "Return", "Control_L")
    time.sleep(0.3)
    root = connection.screen().root
    requestor = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
    deadline = time.monotonic() + 15
    output = b""
    while time.monotonic() < deadline and app.poll() is None:
        type_keys(connection, "p", "Control_L", "Shift_L")
        for character in "copy current page":
            type_keys(connection, "space" if character == " " else character)
        type_keys(connection, "Return")
        output = read_clipboard(connection, requestor)
        if output.splitlines() == [b"smokevalue", b"1"]:
            return
        type_keys(connection, "Escape")
    raise RuntimeError(f"BookiE did not return the expected SQLite query result: {output[:160]!r}")


def smoke(binary, home, log):
    fixture = home / "smoke.sqlite"
    with contextlib.closing(sqlite3.connect(fixture)) as db, db:
        db.execute("CREATE TABLE smoke (id INTEGER PRIMARY KEY)")
        db.execute("INSERT INTO smoke VALUES (1)")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("XDG_", "WAYLAND_", "BOOKIE_"))}
    env.update(
        HOME=str(home),
        XDG_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"],
        BOOKIE_PROTOTYPE_FILE=str(fixture),
        BOOKIE_PROTOTYPE_TABLE="smoke",
        BOOKIE_PROTOTYPE_START="query",
    )
    subprocess.run(
        ["gnome-keyring-daemon", "--unlock", "--components=secrets"],
        input=b"gpui-smoke",
        stdout=subprocess.DEVNULL,
        check=True,
        timeout=10,
    )
    connection = display.Display()
    with subprocess.Popen([binary], env=env, stdout=log, stderr=subprocess.STDOUT) as app:
        try:
            window = wait_for_window(connection, app, time.monotonic() + 30)
            verify_query(connection, window, app)
            protocols = connection.intern_atom("WM_PROTOCOLS")
            close = connection.intern_atom("WM_DELETE_WINDOW")
            window.send_event(protocol.event.ClientMessage(window=window, client_type=protocols, data=(32, [close, 0, 0, 0, 0])))
            connection.sync()
            if app.wait(timeout=10) != 0:
                raise RuntimeError(f"BookiE exited with {app.returncode}")
        finally:
            if app.poll() is None:
                app.kill()
                app.wait()
            connection.close()


def main(argv=None):
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 1:
        raise SystemExit("usage: smoke-gpui.py /path/to/bookie")
    with tempfile.TemporaryDirectory(prefix="bookie-gpui-smoke-") as directory, tempfile.TemporaryFile() as log:
        try:
            smoke(Path(args[0]).resolve(), Path(directory), log)
            log.seek(0)
            if b"panicked at" in log.read():
                raise RuntimeError("BookiE reported a panic")
        except Exception:
            log.seek(0)
            sys.stderr.write(log.read().decode(errors="replace"))
            raise
    print("BookiE GPUI opened a SQLite fixture, ran SELECT 1, copied its result, and exited cleanly")


if __name__ == "__main__":
    main()
