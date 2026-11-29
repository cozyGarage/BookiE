import os
import signal
from pathlib import Path
import subprocess


def application_command(binary, environment):
    if environment.get("BOOKIE_GTK_NATIVE_BACKTRACE") != "1":
        return [str(binary)]
    return [
        "gdb", "-nx", "--batch", "--return-child-result",
        "-ex", "set startup-with-shell off",
        "-ex", "set print thread-events off",
        "-ex", "set disable-randomization off",
        "-ex", "set print frame-arguments none",
        "-ex", "set debuginfod enabled off",
        "-ex", "handle SIGTERM nostop noprint pass",
        "-ex", "run",
        "-ex", "python if gdb.selected_inferior().pid: gdb.execute('thread apply all bt')",
        "-ex", "python if str(gdb.parse_and_eval('$_exitsignal')) == '15': gdb.execute('quit 0')",
        "--args", str(binary),
    ]


class OwnedApplication:
    def __init__(self, process, executable, environment, proc_root=Path("/proc")):
        self.process = process
        self.executable = Path(executable).resolve()
        self._environment = environment.copy()
        self.proc = Path(proc_root) / str(process.pid)
        try:
            self._executable_identity = self._file_identity(self.executable)
            self.started = self._start_time()
        except (OSError, ValueError, IndexError):
            self._executable_identity = None
            self.started = None

    def request_debugger_shutdown(self):
        if self._environment.get("BOOKIE_GTK_NATIVE_BACKTRACE") != "1":
            return
        child = self.accessibility_pid()
        if child is None or self.process.poll() is not None:
            return
        try:
            os.kill(child, signal.SIGTERM)
            self.process.wait(timeout=5)
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass

    def accessibility_pid(self):
        if self._environment.get("BOOKIE_GTK_NATIVE_BACKTRACE") != "1":
            return self.process.pid
        try:
            path = self.proc / "task" / str(self.process.pid) / "children"
            for child in path.read_text().split():
                try:
                    if self._file_identity(self.proc.parent / child / "exe") == self._file_identity(self.executable):
                        return int(child)
                except FileNotFoundError:
                    continue
        except OSError:
            pass
        return None

    @staticmethod
    def _file_identity(path):
        metadata = path.stat()
        return metadata.st_dev, metadata.st_ino

    def _start_time(self):
        fields = (self.proc / "stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[19])

    def _verify(self):
        if self.process.poll() is not None:
            raise AssertionError("the owned application has exited")
        try:
            if self.started is None or self._start_time() != self.started:
                raise AssertionError("the owned process identity changed")
            actual = self._file_identity(self.proc / "exe")
            expected = self._file_identity(self.executable)
            if actual != self._executable_identity or expected != self._executable_identity:
                raise AssertionError("the owned executable changed")
        except (OSError, ValueError, IndexError):
            raise AssertionError("the owned application identity is unavailable") from None
        if self.process.poll() is not None:
            raise AssertionError("the owned application has exited")

    def memory_kb(self):
        self._verify()
        try:
            text = (self.proc / "status").read_text()
            fields = dict(line.split(":", 1) for line in text.splitlines() if ":" in line)
            memory = tuple(int(fields[name].split()[0]) for name in ("VmRSS", "VmHWM"))
        except (OSError, KeyError, ValueError, IndexError):
            raise AssertionError("the owned application memory is unavailable") from None
        self._verify()
        return memory

    def cpu_seconds(self):
        self._verify()
        try:
            fields = (self.proc / "stat").read_text().rsplit(")", 1)[1].split()
            ticks = int(fields[11]) + int(fields[12])
            ticks_per_second = os.sysconf("SC_CLK_TCK")
            if ticks_per_second <= 0:
                raise ValueError
        except (OSError, ValueError, IndexError):
            raise AssertionError("the owned application CPU time is unavailable") from None
        self._verify()
        return ticks / ticks_per_second

    def identity(self):
        self._verify()
        return {"application_pid": self.process.pid, "application_start_ticks": self.started}

    def assert_owns_tcp_listener(self, port):
        self._verify()
        try:
            sockets = {entry.readlink().name for entry in (self.proc / "fd").iterdir()}
            endpoint = f"0100007F:{port:04X}"
            listeners = [line.split() for line in (self.proc / "net/tcp").read_text().splitlines()[1:]]
            owned = any(
                len(fields) > 9 and fields[1] == endpoint and fields[3] == "0A"
                and f"socket:[{fields[9]}]" in sockets
                for fields in listeners
            )
        except OSError:
            raise AssertionError("the owned application's TCP listener cannot be verified") from None
        self._verify()
        if not owned:
            raise AssertionError("the MCP test port is not listening in the owned application")

    def launch_again(self):
        self._verify()
        result = subprocess.run(
            [str(self.executable)], env=self._environment.copy(), capture_output=True, text=True, timeout=30
        )
        self._verify()
        return result
