#!/usr/bin/env python3
"""Launch an extracted GPUI preview on an isolated X display and close its window."""

import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

from Xlib import X, display, error, protocol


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
    raise RuntimeError(f"preview did not map a BookiE window (exit={app.poll()})")


def smoke(binary, home, log):
    fixture = home / "smoke.sqlite"
    with sqlite3.connect(fixture) as db:
        db.execute("CREATE TABLE smoke (id INTEGER PRIMARY KEY)")
        db.execute("INSERT INTO smoke VALUES (1)")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("XDG_", "WAYLAND_", "BOOKIE_"))}
    env.update(
        HOME=str(home),
        XDG_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"],
        BOOKIE_PROTOTYPE_FILE=str(fixture),
        BOOKIE_PROTOTYPE_TABLE="smoke",
    )
    subprocess.run(
        ["gnome-keyring-daemon", "--unlock", "--components=secrets"],
        input=b"preview-smoke",
        stdout=subprocess.DEVNULL,
        check=True,
        timeout=10,
    )
    connection = display.Display()
    with subprocess.Popen([binary], env=env, stdout=log, stderr=subprocess.STDOUT) as app:
        try:
            window = wait_for_window(connection, app, time.monotonic() + 30)
            protocols = connection.intern_atom("WM_PROTOCOLS")
            close = connection.intern_atom("WM_DELETE_WINDOW")
            window.send_event(protocol.event.ClientMessage(window=window, client_type=protocols, data=(32, [close, 0, 0, 0, 0])))
            connection.sync()
            if app.wait(timeout=10) != 0:
                raise RuntimeError(f"preview exited with {app.returncode}")
        finally:
            if app.poll() is None:
                app.kill()
                app.wait()
            connection.close()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: smoke-gpui-preview.py /path/to/bookie-gpui")
    with tempfile.TemporaryDirectory(prefix="bookie-gpui-smoke-") as directory, tempfile.TemporaryFile() as log:
        try:
            smoke(Path(sys.argv[1]).resolve(), Path(directory), log)
            log.seek(0)
            if b"panicked at" in log.read():
                raise RuntimeError("preview reported a panic")
        except Exception:
            log.seek(0)
            sys.stderr.write(log.read().decode(errors="replace"))
            raise
    print("GPUI preview opened a SQLite fixture, mapped its window, and exited cleanly")
