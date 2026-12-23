"""Controller startup should expose Bob's healthy home if Alice's mount fails."""

import asyncio
from pathlib import Path
import tempfile
from unittest.mock import patch

from aiohttp import web

import control


async def run(root):
    alice, bob = "a" * 48, "b" * 48
    for name in (alice, bob):
        (root / name).mkdir()
        (root / name / "ready").touch()
    host = control.Host.__new__(control.Host)
    host.root = root
    host.routes = {}
    host.locks = {}

    def start(name):
        if name == alice:
            raise RuntimeError("Alice's simulated volume mount failed")
        return str(root / "bob.sock")

    runner = None
    try:
        with (
            patch.object(control, "Host", return_value=host),
            patch.object(host, "start", side_effect=start),
        ):
            runner = web.AppRunner(control.application())
            await runner.setup()
            await web.TCPSite(runner, "127.0.0.1", 0).start()
            assert host.routes == {bob: str(root / "bob.sock")}, host.routes
    finally:
        if runner:
            await runner.cleanup()


with tempfile.TemporaryDirectory() as temp:
    asyncio.run(run(Path(temp)))
