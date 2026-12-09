"""Child process for HyperTrade MCP code mode.

Runs one script for code_mode.run_code. Stdlib only and no repository imports:
it starts with ``python -I`` in an empty directory and holds no API key. Every
tool call is a JSON line on stdout answered by the parent on stdin, so the
parent decides what a script may call. stdout carries protocol lines only.
"""

import builtins
import io
import json
import os
import sys
import traceback
from typing import Any

# The protocol keeps private copies of fds 0 and 1, and the script's own fds 0
# and 1 point elsewhere: a script that writes to stdout (even an unterminated
# line, or os.write(1, ...)) or reads stdin would otherwise corrupt the channel,
# drop a call line or forge a done line.
_PROTOCOL = os.fdopen(os.dup(1), "w", encoding="utf-8")
_STDIN = os.fdopen(os.dup(0), "r", encoding="utf-8")
os.dup2(2, 1)
_devnull = os.open(os.devnull, os.O_RDONLY)
os.dup2(_devnull, 0)
os.close(_devnull)


def _send(message: dict[str, Any]) -> None:
    _PROTOCOL.write(json.dumps(message, default=str) + "\n")
    _PROTOCOL.flush()


class _Tools:
    """Attribute access returns a function that asks the parent to call a tool."""

    def __getattr__(self, name: str) -> Any:
        if name.startswith("_"):
            raise AttributeError(name)

        def call(*args: Any, **kwargs: Any) -> Any:
            if args:
                raise TypeError(
                    f"tools.{name} takes keyword arguments only, for example tools.{name}(symbol='INFY')"
                )
            _send({"call": name, "kwargs": kwargs})
            line = _STDIN.readline()
            if not line:
                raise RuntimeError("The HyperTrade server closed the connection.")
            reply = json.loads(line)
            if "error" in reply:
                raise RuntimeError(reply["error"])
            return reply.get("ok")

        return call


def main() -> None:
    code = json.loads(_STDIN.readline())["code"]
    buffer: list[str] = []

    def capture(*args: Any, sep: str = " ", end: str = "\n", **_ignored: Any) -> None:
        buffer.append(sep.join(str(a) for a in args) + end)

    class _Capture(io.TextIOBase):
        def write(self, text: str) -> int:
            buffer.append(text)
            return len(text)

    sys.stdout = _Capture()
    sys.stdin = io.StringIO()
    scope: dict[str, Any] = {
        "__builtins__": builtins,
        "__name__": "__hypertrade_script__",
        "tools": _Tools(),
        "print": capture,
    }
    done: dict[str, Any] = {"done": True}
    try:
        exec(compile(code, "<script>", "exec"), scope)  # noqa: S102 (running the script is the purpose; the parent holds every key and checks every call)
        done["result"] = scope.get("result")
    except BaseException as exc:  # noqa: BLE001 (any failure of the script, including SystemExit, is reported to the parent)
        # Keep the line number: a bare message gives the author nothing to fix.
        tb = traceback.extract_tb(exc.__traceback__)
        line = next((f.lineno for f in reversed(tb) if f.filename == "<script>"), None)
        where = f" (line {line})" if line else ""
        done["error"] = f"{type(exc).__name__}: {exc}{where}"
    done["output"] = "".join(buffer)
    _send(done)


if __name__ == "__main__":
    main()
