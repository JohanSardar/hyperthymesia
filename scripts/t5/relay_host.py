"""Exercise hosted relay enrollment and export against a real local hx-server."""

import asyncio
import errno
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from unittest.mock import patch

from aiohttp import ClientSession, web
from aiohttp.test_utils import TestClient, TestServer

import control
from oauth import BIN, home

NAME = "a" * 48
HOST = NAME + ".homes.test"
PHONE_PATH = "/v1/phone/phone/control"
REPORT = {
    "applied": 0,
    "blocked": [],
    "time_zone": "UTC",
    "push": {"token": "ab" * 32, "sandbox": True, "topic": "com.example.test"},
}


def token(state, scope, *args):
    return subprocess.check_output(
        [
            BIN / "hx-server",
            "--state-dir",
            state,
            "token",
            "create",
            "--name",
            scope,
            "--scopes",
            scope,
            *args,
        ],
        text=True,
    ).strip()


async def recover_publication(client, host, phone_token):
    headers = {"Host": HOST, "Authorization": "Bearer " + phone_token}
    registrations = host.root / "registrations"
    registrations.touch()
    replace = os.replace
    should_fail = True

    def replace_once(source, destination):
        nonlocal should_fail
        if destination == registrations and should_fail:
            should_fail = False
            raise OSError(errno.ENOSPC, "simulated one-time registration write failure")
        return replace(source, destination)

    statuses = []
    with patch.object(control.os, "replace", side_effect=replace_once):
        for _ in range(2):
            async with client.post(PHONE_PATH, json=REPORT, headers=headers) as reply:
                statuses.append(reply.status)
                if reply.status == 200:
                    assert (await reply.json())["version"] == 0

    registered = len(registrations.read_text().splitlines())
    assert not should_fail, "the filesystem fault was never exercised"
    print(
        f"Phone report HTTP statuses {statuses}; registrations after retry {registered}"
    )
    assert (statuses, registered) == ([200, 200], 1)


async def read_during_export(client, host, agent_token):
    export_open = asyncio.Event()
    finish_export = asyncio.Event()

    async def owner(_request):
        return NAME, "synthetic-owner"

    async def export(request, _name):
        response = web.StreamResponse(headers={"Content-Type": "application/x-tar"})
        await response.prepare(request)
        await response.write(b"synthetic archive stream")
        export_open.set()
        await finish_export.wait()
        return response

    host.owner = owner
    host.export = export
    headers = {
        "Host": HOST,
        "Authorization": "Bearer " + agent_token,
        "Accept": "application/json, text/event-stream",
        "MCP-Protocol-Version": "2025-11-25",
    }

    async def list_tools():
        async with client.post(
            "/mcp",
            headers=headers,
            json={
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
            },
        ) as reply:
            assert reply.status == 200, await reply.text()
            return [tool["name"] for tool in (await reply.json())["result"]["tools"]]

    assert "get_status" in await list_tools()
    async with client.get(
        f"/homes/{NAME}/export", headers={"Host": "accounts.homes.test"}
    ) as download:
        assert download.status == 200
        try:
            await export_open.wait()
            read = asyncio.create_task(list_tools())
            done, _ = await asyncio.wait({read}, timeout=2)
            completed_during_export = bool(done)
        finally:
            finish_export.set()
            await download.read()
        assert "get_status" in await read
    print(f"Legacy MCP list completed during export: {completed_during_export}")
    assert completed_during_export, "a successful legacy MCP read waited for the export"


async def run(root, upstream_url, case):
    state = root / "state"
    host = control.Host.__new__(control.Host)
    host.root = root
    host.domain = "homes.test"
    host.relay = "https://relay.example.invalid"
    host.secrets = root / "secrets"
    host.secrets.mkdir()
    (host.secrets / NAME).write_text("synthetic-home-credential")
    host.enrolled = {}
    host.registrations = threading.Lock()
    sock = root / "home"
    host.routes = {NAME: str(sock)}
    host.locks = {NAME: asyncio.Lock()}

    # This is the local equivalent of the Docker Unix-to-TCP bridge.
    async def bridge(request):
        async with ClientSession() as client:
            async with client.request(
                request.method,
                upstream_url + request.raw_path,
                headers=request.headers,
                data=await request.read(),
            ) as upstream:
                return web.Response(
                    status=upstream.status,
                    body=await upstream.read(),
                    content_type=upstream.content_type,
                )

    def local_sqlite(*args):
        assert args[:5] == ("exec", "hx-" + NAME, "sqlite3", "-readonly", "-json")
        return subprocess.check_output(
            [
                "sqlite3",
                "-readonly",
                "-json",
                state / "core.sqlite",
                args[-1],
            ],
            text=True,
        ).strip()

    upstream = web.Application()
    upstream.router.add_route("*", "/{path:.*}", bridge)
    runner = web.AppRunner(upstream)
    await runner.setup()
    await web.UnixSite(runner, str(sock)).start()
    controller = web.Application()
    controller.router.add_route("*", "/{path:.*}", host.handle)
    try:
        with patch.object(control, "docker", side_effect=local_sqlite):
            async with TestClient(TestServer(controller)) as client:
                if case == "publication":
                    await recover_publication(
                        client, host, token(state, "ingest", "--prefix", "ios:phone")
                    )
                else:
                    await read_during_export(client, host, token(state, "agent"))
    finally:
        await runner.cleanup()


if __name__ == "__main__":
    case = sys.argv[1]
    assert case in {"publication", "export"}
    with tempfile.TemporaryDirectory(prefix="hx-r2-", dir="/tmp") as temp:
        root = Path(temp)
        with home(root / "state", HX_MCP_ORIGIN="https://" + HOST) as url:
            asyncio.run(run(root, url, case))
