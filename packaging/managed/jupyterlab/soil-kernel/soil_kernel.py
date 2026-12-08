#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Optional Jupyter kernel adapter for the native Soil REPL.

This is a transport adapter, not an interpreter. One native ``soil-repl``
process is started per kernel and every cell is sent to it unchanged apart from
line joining/comments (the native REPL reads one line at a time).

Framing uses the REPL itself: after the cell source we send a random string
literal as a completion marker. A form that returns ``nil`` (for example a
``defun``) prints nothing, so the marker is what makes the cell finite. No
Soil form is parsed or evaluated in Python.

Errors are read from the REPL's stderr; the REPL stays alive after an
evaluation error, so a kernel restart is not needed for ordinary failures.
"""
import os
import secrets
import selectors
import shlex
import subprocess
import sys
import time

try:
    from ipykernel.kernelbase import Kernel
except ImportError:  # pragma: no cover - import guard only
    sys.stderr.write("ipykernel is required: pip install ipykernel\n")
    raise

REPL = os.environ.get("SOIL_REPL", os.path.expanduser("~/.local/share/soil/bin/soil-repl"))
SOIL_ROOT = os.environ.get("SOIL_ROOT", os.path.expanduser("~/src/fungOS/soil"))
TIMEOUT = float(os.environ.get("SOIL_KERNEL_TIMEOUT", "30"))
BANNER = "Soil REPL. :help for commands."


class ReplError(RuntimeError):
    """The REPL could not be started or did not answer."""


class ReplTimeout(ReplError):
    """A cell exceeded SOIL_KERNEL_TIMEOUT."""


class CellError(ValueError):
    """The cell cannot be framed by the line-oriented native REPL."""


def repl_argv():
    """Return the configured REPL command, preserving a path with spaces."""
    raw = REPL
    if os.path.exists(raw):
        return [raw]
    return shlex.split(raw)


def normalize_cell(source):
    """Collapse a cell to one line for the line-oriented native REPL.

    This is deliberately a line/string scanner, not a Soil reader or evaluator.
    Comments are removed outside strings; runs of whitespace become one space.
    A literal newline inside a string is rejected instead of silently changing
    the value (the native REPL reads one line per form).
    """
    out = []
    index = 0
    in_string = False
    escaped = False
    while index < len(source):
        char = source[index]
        if in_string:
            if char in "\r\n":
                raise CellError("literal newlines inside strings are not supported by the line REPL")
            out.append(char)
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
            index += 1
            continue
        if char == '"':
            in_string = True
            out.append(char)
            index += 1
            continue
        if char == ";":
            while index < len(source) and source[index] not in "\r\n":
                index += 1
            continue
        if char.isspace():
            if out and out[-1] != " ":
                out.append(" ")
            index += 1
            continue
        out.append(char)
        index += 1
    if in_string:
        raise CellError("unterminated string in cell")
    return "".join(out).strip()


class NativeRepl:
    """One persistent native ``soil-repl`` process, framed with a marker."""

    def __init__(self, argv=None, timeout=None):
        self.argv = list(argv) if argv is not None else repl_argv()
        self.timeout = TIMEOUT if timeout is None else timeout
        self.proc = None
        self.selector = None
        self._out = b""
        self._err = b""

    def _start(self):
        if self.proc is not None and self.proc.poll() is None:
            return
        self.close()
        argv = list(self.argv)
        prelude = os.path.join(SOIL_ROOT, "crates/soil-lang/stdlib/prelude.soil")
        if os.path.exists(prelude):
            argv += ["--prelude", prelude]
        self.proc = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        os.set_blocking(self.proc.stdout.fileno(), False)
        os.set_blocking(self.proc.stderr.fileno(), False)
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.proc.stdout, selectors.EVENT_READ)
        self.selector.register(self.proc.stderr, selectors.EVENT_READ)
        self._out = b""
        self._err = b""

    def close(self):
        proc = self.proc
        self.proc = None
        if self.selector is not None:
            self.selector.close()
            self.selector = None
        if proc is None:
            return
        if proc.poll() is None:
            try:
                if proc.stdin is not None:
                    proc.stdin.write(b":quit\n")
                    proc.stdin.flush()
                proc.wait(timeout=1.0)
            except (BrokenPipeError, OSError, subprocess.TimeoutExpired):
                proc.terminate()
                try:
                    proc.wait(timeout=1.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=1.0)
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            if stream is not None:
                try:
                    stream.close()
                except OSError:
                    pass

    def restart(self):
        self.close()

    def _drain(self):
        if self.proc is None:
            return
        for stream, name in ((self.proc.stdout, "out"), (self.proc.stderr, "err")):
            if stream is None:
                continue
            try:
                while True:
                    chunk = os.read(stream.fileno(), 65536)
                    if not chunk:
                        break
                    if name == "out":
                        self._out += chunk
                    else:
                        self._err += chunk
            except (BlockingIOError, OSError):
                pass

    def _read_until_marker(self, marker):
        needle = ('"%s"' % marker).encode("ascii")
        deadline = time.monotonic() + self.timeout
        while needle not in self._out:
            if self.proc is None:
                raise ReplError("REPL is not running")
            if self.proc.poll() is not None:
                self._drain()
                if needle in self._out:
                    break
                message = self._err.decode("utf-8", "replace").strip()
                raise ReplError(message or "Soil REPL exited")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                self.close()
                raise ReplTimeout("Soil REPL did not finish within %gs" % self.timeout)
            events = self.selector.select(min(0.05, remaining))
            for key, _ in events:
                try:
                    chunk = os.read(key.fileobj.fileno(), 65536)
                except (BlockingIOError, OSError):
                    continue
                if not chunk:
                    try:
                        self.selector.unregister(key.fileobj)
                    except KeyError:
                        pass
                    continue
                if key.fileobj is self.proc.stdout:
                    self._out += chunk
                else:
                    self._err += chunk
        # stderr is a separate pipe; give the child a moment to flush it after
        # printing the marker.
        end = time.monotonic() + 0.02
        while time.monotonic() < end:
            events = self.selector.select(max(0.0, end - time.monotonic()))
            if not events:
                break
            self._drain()

    @staticmethod
    def _clean_stdout(raw, marker):
        decoded = raw.decode("utf-8", "replace").replace("\r\n", "\n")
        position = decoded.rfind('"%s"' % marker)
        if position < 0:
            raise ReplError("REPL did not return its completion marker")
        lines = []
        for line in decoded[:position].split("\n"):
            if line.startswith("> ") or line.startswith("... "):
                line = line[2:]
            if line == BANNER:
                continue
            lines.append(line)
        while lines and not lines[-1].strip():
            lines.pop()
        text = "\n".join(lines)
        return text if text else None

    def execute(self, source):
        """Return (text, stderr) for one cell, or raise a typed ReplError."""
        normalized = normalize_cell(source)
        if not normalized:
            return None, ""
        try:
            self._start()
        except OSError as error:
            raise ReplError("cannot start Soil REPL %r: %s" % (self.argv, error)) from error
        marker = "__SOIL_KERNEL_DONE_%s__" % secrets.token_hex(16)
        payload = ("%s\n\"%s\"\n" % (normalized, marker)).encode("utf-8")
        try:
            self.proc.stdin.write(payload)
            self.proc.stdin.flush()
        except (BrokenPipeError, OSError) as error:
            self._drain()
            message = self._err.decode("utf-8", "replace").strip()
            self.close()
            raise ReplError(message or ("REPL stdin closed: %s" % error)) from error
        self._read_until_marker(marker)
        stdout, stderr = self._out, self._err
        self._out = b""
        self._err = b""
        text = self._clean_stdout(stdout, marker)
        message = stderr.decode("utf-8", "replace").strip()
        return text, message


class SoilKernel(Kernel):
    implementation = "soil"
    implementation_version = "0.2.0"
    language = "soil"
    language_version = "0.1"
    language_info = {
        "name": "soil",
        "mimetype": "text/x-soil",
        "file_extension": ".soil",
        # JupyterLab 4.6.7 resolves codemirror_mode through CodeMirror 6.
        # Common Lisp is a built-in Lisp mode, so Soil cells get native
        # comments/strings/numbers/def*/cond/let/if/defmacro coloring without
        # a Python Soil parser or a second runtime.
        "codemirror_mode": {
            "name": "Common Lisp",
            "mime": "text/x-common-lisp",
        },
    }
    banner = "Soil (native REPL adapter)"

    def __init__(self, **kwargs):
        super().__init__(**kwargs)
        self.repl = NativeRepl()

    def do_execute(self, code, silent, store_history=True, user_expressions=None,
                   allow_stdin=False, **_):
        try:
            text, stderr = self.repl.execute(code)
        except ReplTimeout as error:
            self.repl.restart()
            return self._fail("SoilTimeout", str(error), silent)
        except CellError as error:
            return self._fail("SoilCellError", str(error), silent)
        except ReplError as error:
            self.repl.restart()
            return self._fail("SoilReplError", str(error), silent)
        except Exception as error:  # never leave a bare traceback in the shell reply
            self.repl.restart()
            return self._fail(type(error).__name__, str(error), silent)

        if stderr:
            return self._fail("SoilError", stderr, silent)
        if not silent and text is not None:
            self.send_response(
                self.iopub_socket,
                "execute_result",
                {
                    "execution_count": self.execution_count,
                    "data": {"text/plain": text},
                    "metadata": {},
                },
            )
        return {"status": "ok", "execution_count": self.execution_count,
                "payload": [], "user_expressions": {}}

    def _fail(self, ename, evalue, silent):
        if not silent:
            self.send_response(
                self.iopub_socket,
                "error",
                {"ename": ename, "evalue": evalue, "traceback": [evalue]},
            )
        return {"status": "error", "execution_count": self.execution_count,
                "ename": ename, "evalue": evalue, "traceback": [evalue]}

    def do_is_complete(self, code):
        return {"status": "complete"}

    def do_interrupt(self):
        try:
            self.repl.restart()
        except Exception:
            pass
        return {"status": "ok"}

    def do_shutdown(self, restart):
        self.repl.close()
        return {"status": "ok", "restart": restart}


if __name__ == "__main__":
    from ipykernel.kernelapp import IPKernelApp

    IPKernelApp.launch_instance(kernel_class=SoilKernel)
