"""MCP leg of the HyperTrade end-to-end check (called by hypertrade_e2e.mjs).

Starts the stdio MCP server (``mcp/mcpserver.py <apikey> <host>``) with the
official MCP Python client, lists its tools, calls ``broker_login_status`` and
``broker_login_link``, and prints one JSON object on stdout.

The API key is read from the HYPERTRADE_E2E_APIKEY environment variable so it
does not appear in this process's argument list. It is redacted from
everything printed.

Usage:
    HYPERTRADE_E2E_APIKEY=... uv run python scripts/hypertrade_e2e_mcp.py \
        --app-dir /path/to/checkout --host http://127.0.0.1:5000
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import sys
import time


def _redact(text: str, secret: str) -> str:
    if secret:
        text = text.replace(secret, secret[:4] + "...[redacted]")
    return text


async def _run(app_dir: str, host: str, api_key: str, timeout: float) -> dict:
    from mcp import ClientSession, StdioServerParameters
    from mcp.client.stdio import stdio_client

    params = StdioServerParameters(
        command="uv",
        args=["run", "--directory", app_dir, "mcp/mcpserver.py", api_key, host],
        cwd=app_dir,
        env={**os.environ},
    )
    out: dict = {"started": False, "tools": [], "calls": {}}
    t0 = time.monotonic()
    errlog = open(os.devnull, "w")  # noqa: SIM115 - closed in finally
    try:
        async with stdio_client(params, errlog=errlog) as (read, write):
            async with ClientSession(read, write) as session:
                init = await asyncio.wait_for(session.initialize(), timeout)
                out["started"] = True
                out["server_name"] = getattr(init.serverInfo, "name", None)
                out["startup_seconds"] = round(time.monotonic() - t0, 2)
                tools = await asyncio.wait_for(session.list_tools(), timeout)
                out["tools"] = sorted(t.name for t in tools.tools)
                for name, args in (
                    ("broker_login_status", {}),
                    ("broker_login_link", {"broker": "zerodha"}),
                ):
                    try:
                        res = await asyncio.wait_for(session.call_tool(name, args), timeout)
                        text = "\n".join(
                            getattr(c, "text", "") for c in res.content if getattr(c, "text", None)
                        )
                        out["calls"][name] = {
                            "is_error": bool(res.isError),
                            "text": _redact(text, api_key),
                        }
                    except Exception as exc:  # recorded, not raised
                        out["calls"][name] = {"is_error": True, "text": f"{type(exc).__name__}: {exc}"}
    except Exception as exc:
        out["error"] = _redact(f"{type(exc).__name__}: {exc}", api_key)
    finally:
        errlog.close()
    return out


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--app-dir", required=True)
    parser.add_argument("--host", required=True)
    parser.add_argument("--timeout", type=float, default=90.0)
    a = parser.parse_args()
    api_key = os.environ.get("HYPERTRADE_E2E_APIKEY", "")
    if not api_key:
        json.dump({"started": False, "error": "HYPERTRADE_E2E_APIKEY not set"}, sys.stdout)
        return 2
    result = asyncio.run(_run(a.app_dir, a.host, api_key, a.timeout))
    sys.stdout.write(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
