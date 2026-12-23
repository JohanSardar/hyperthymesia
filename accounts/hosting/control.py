"""Single local control process. Only a verified Supabase user selects a home."""

import asyncio
import fcntl
import hmac
import logging
import json
import hashlib
import tempfile
import threading
import socket
import os
from pathlib import Path
import re
import subprocess
import time
from urllib.parse import urlsplit
from uuid import UUID

from aiohttp import ClientSession, ClientTimeout, UnixConnector, web
from multidict import CIMultiDict
from yarl import URL

from volume import Volume

# Do not forward connection-specific or proxy routing headers between hops.
HOP = {
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailers",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "forwarded",
    "expect",
}


def clean(headers):
    return CIMultiDict(
        (k, v)
        for k, v in headers.items()
        if k.lower() not in HOP and not k.lower().startswith("x-forwarded-")
    )


def docker(*args, stdin=None):
    return (
        subprocess.run(
            ["docker", *args],
            input=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
        )
        .stdout.decode()
        .strip()
    )


class Host:
    def __init__(self):
        self.root = Path(os.environ["HX_HOMES"]).resolve()
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.guard = (self.root / ".controller").open("a")
        fcntl.flock(self.guard, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.key = Path(os.environ["HX_WRAPPING_KEY_FILE"]).read_bytes()
        self.domain = os.environ["HX_HOMES_DOMAIN"]
        self.issuer = os.environ["HX_SUPABASE_URL"]
        self.public = os.environ["HX_SUPABASE_PUBLISHABLE_KEY"]
        self.image = os.environ["HX_HOME_IMAGE"]
        if not re.fullmatch(r"[a-z0-9.-]+", self.domain) or not self.public.startswith(
            "sb_publishable_"
        ):
            raise ValueError("invalid domain or Supabase publishable key")
        if (
            urlsplit(self.issuer).scheme != "https"
            or self.issuer != "https://" + urlsplit(self.issuer).netloc
        ):
            raise ValueError("Supabase requires an HTTPS origin")
        self.relay = os.environ.get("HX_PUSH_RELAY_URL")
        self.registrations = threading.Lock()
        self.enrolled = {}
        runtime = Path("/run") / (
            "hx-" + hashlib.sha256(bytes(self.root)).hexdigest()[:24]
        )
        runtime.mkdir(mode=0o700, exist_ok=True)
        self.sockets = runtime / "s"
        self.sockets.mkdir(mode=0o700, exist_ok=True)
        self.secrets = runtime / "keys"
        if self.relay:
            if (
                not self.relay.startswith("https://")
                or subprocess.check_output(["findmnt", "-no", "FSTYPE", "/run"]).strip()
                != b"tmpfs"
            ):
                raise RuntimeError("relay needs HTTPS and a memory-backed /run")
            self.secrets.mkdir(mode=0o700, exist_ok=True)
        self.routes = {}
        self.locks = {}

    def volume(self, name):
        return Volume(self.root, name, self.key)

    def domain_for(self, name):
        return name + "." + self.domain

    async def owner(self, request):
        auth = request.headers.getall("Authorization", [])
        if not auth and "__Host-hx" in request.cookies:
            self.same_origin(request)
            auth = ["Bearer " + request.cookies["__Host-hx"]]
        if len(auth) != 1 or not auth[0].startswith("Bearer "):
            raise web.HTTPUnauthorized()
        async with ClientSession() as client:
            async with client.get(
                self.issuer + "/auth/v1/user",
                allow_redirects=False,
                headers={"apikey": self.public, "Authorization": auth[0]},
            ) as reply:
                if reply.status != 200:
                    raise web.HTTPUnauthorized()
                user = await reply.json()
        if user.get("is_anonymous") or not user.get("email_confirmed_at"):
            raise web.HTTPForbidden()
        subject = str(UUID(user["id"]))
        # Account identity is never taken from a request path, body or user metadata.
        name = hmac.digest(
            self.key, ("hx-route/" + self.issuer + "/" + subject).encode(), "sha256"
        ).hex()[:48]
        return name, subject

    def remove_runtime(self, name):
        container = "hx-" + name
        if docker("ps", "-aq", "--filter", "name=^/" + container + "$"):
            docker("rm", "-f", container)
        directory = self.sockets / name
        if directory.exists():
            (directory / "home").unlink(missing_ok=True)
            directory.rmdir()
        if docker("network", "ls", "-q", "--filter", "name=^" + container + "$"):
            docker("network", "rm", container)

    def relay_config(self, volume, remove=False):
        if not self.relay:
            return []
        # Each home receives only its own bearer in a read-only memory mount.
        # The relay gets a separate file of digests, never the home keys.
        secret = self.secrets / volume.path.name
        with self.registrations:
            secret.unlink(missing_ok=True)
            if not remove:
                token = hmac.digest(
                    self.key, b"hx-wake/" + volume.wrapped.read_bytes(), "sha256"
                ).hex()
                secret.write_text(token)
                secret.chmod(0o444)
            self.publish(name=volume.path.name, digests=set())
        return [
            "-e",
            "HX_PUSH_RELAY_URL=" + self.relay,
            "--mount",
            f"type=bind,src={secret},dst=/run/wake,readonly",
        ]

    def publish(self, name, digests):
        pending = self.enrolled.copy()
        if digests:
            pending[name] = digests
        else:
            pending.pop(name, None)
        tmp = tempfile.NamedTemporaryFile(dir=self.root, delete=False, mode="w")
        try:
            with tmp:
                for destinations in pending.values():
                    for digest in destinations:
                        print(digest, file=tmp)
            os.replace(tmp.name, self.root / "registrations")
            self.enrolled = pending
        finally:
            Path(tmp.name).unlink(missing_ok=True)

    async def reconcile(self, name):
        # Serialize reports and teardown, independently of the owner's export.
        async with self.locks.setdefault((name, "relay"), asyncio.Lock()):
            if name not in self.routes:
                return
            try:
                await asyncio.to_thread(self.refresh_phones, name)
            except (OSError, subprocess.CalledProcessError, ValueError) as error:
                # An auxiliary wake failure must not discard the real phone
                # response. An unchanged report will retry the unpublished state.
                logging.error(
                    "Wake registration pending for %s (%s)", name, type(error).__name__
                )

    def refresh_phones(self, name):
        # Query inside the unprivileged container. Only APNs addresses for
        # currently paired phones leave the home. Never project activity.
        rows = docker(
            "exec",
            "hx-" + name,
            "sqlite3",
            "-readonly",
            "-json",
            "/data/state/core.sqlite",
            """SELECT push->>'token' AS address, push->>'sandbox' AS sandbox
                FROM phone_control AS p WHERE push IS NOT NULL AND EXISTS (
                SELECT 1 FROM device_tokens AS t, json_each(t.prefixes) AS prefix,
                json_each(t.scopes) AS scope WHERE NOT t.revoked
                AND prefix.value='ios:'||p.device AND scope.value='ingest')""",
        )
        token = (self.secrets / name).read_text()
        digests = {
            hashlib.sha256(
                f"{token}:{row['sandbox']}:{row['address'].lower()}".encode()
            ).hexdigest()
            for row in json.loads(rows or "[]")
            if re.fullmatch("[a-fA-F0-9]+", row["address"])
        }
        with self.registrations:
            if digests != self.enrolled.get(name, set()):
                self.publish(name, digests)

    def start(self, name, subject=None):
        volume = self.volume(name)
        if not volume.path.exists():
            volume.create()
        if (volume.path / "deleting").exists():
            raise RuntimeError("unfinished deletion")
        mount = volume.unlock(container=True)
        os.chown(mount, 65534, 65534)
        container = "hx-" + name
        origin = "https://" + self.domain_for(name)
        self.remove_runtime(name)
        isolation = [
            "--read-only",
            "--user",
            "65534:65534",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--log-driver",
            "none",
            "--ulimit",
            "core=0",
            "--tmpfs",
            "/tmp:mode=1777",
            "--mount",
            f"type=bind,src={mount},dst=/data",
        ]
        ready = volume.path / "ready"
        if not ready.exists():
            if not subject:
                raise RuntimeError("unclaimed home")
            # Authenticate first. Neither the subject nor a service key goes
            # into the container config. SQL parameters are hex-encoded.
            sql = f"""INSERT OR IGNORE INTO account_owner(singleton,issuer,subject)
                VALUES(1,cast(X'{self.issuer.encode().hex()}' AS text),'{UUID(subject)}');
                SELECT subject FROM account_owner WHERE issuer=cast(X'{self.issuer.encode().hex()}' AS text);"""
            actual = docker(
                "run",
                "--rm",
                "-i",
                "--network",
                "none",
                *isolation,
                self.image,
                "sh",
                "-ec",
                "hx-server migrate && exec sqlite3 -bail /data/state/core.sqlite",
                stdin=sql.encode(),
            )
            if actual != subject:
                raise RuntimeError("owner mismatch")
            ready.touch()
        directory = self.sockets / name
        directory.mkdir(mode=0o700)
        os.chown(directory, 65534, 65534)
        docker("network", "create", container)
        docker(
            "run",
            "--detach",
            "--name",
            container,
            "--network",
            container,
            "--mount",
            f"type=bind,src={directory},dst=/bridge",
            *isolation,
            "-e",
            "HX_ACCOUNT_ORIGIN=" + origin,
            "-e",
            "HX_SUPABASE_URL=" + self.issuer,
            "-e",
            "HX_SUPABASE_PUBLISHABLE_KEY=" + self.public,
            *self.relay_config(volume),
            self.image,
        )
        address = str(directory / "home")
        # A stale route can only reach this home's socket, even after a crash.
        deadline = time.monotonic() + 60
        while True:
            try:
                with socket.socket(socket.AF_UNIX) as connection:
                    connection.settimeout(2)
                    connection.connect(address)
                    connection.sendall(
                        b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n"
                    )
                    with connection.makefile("rb") as response:
                        if response.readline().split()[1:2] == [b"200"]:
                            break
            except OSError:
                pass
            if time.monotonic() >= deadline:
                raise RuntimeError("home failed to start")
            time.sleep(0.1)
        if self.relay:
            self.refresh_phones(name)
        return address

    def destroy(self, name):
        volume = self.volume(name)
        (volume.path / "deleting").touch()
        self.remove_runtime(name)
        self.relay_config(volume, remove=True)
        volume.destroy()

    async def restore(self, app):
        for path in self.root.iterdir():
            if not re.fullmatch("[0-9a-f]{48}", path.name):
                continue
            self.locks[path.name] = asyncio.Lock()
            try:
                if (path / "deleting").exists():
                    await asyncio.to_thread(self.destroy, path.name)
                elif (path / "ready").exists():
                    self.routes[path.name] = await asyncio.to_thread(
                        self.start, path.name
                    )
                else:
                    await asyncio.to_thread(self.remove_runtime, path.name)
            except Exception as error:
                # Keep this home offline until its owner retries provisioning.
                # Docker errors may include credentials, so log only the type.
                logging.error(
                    "Home %s unavailable (%s)", path.name, type(error).__name__
                )

    async def manage(self, request):
        name, subject = await self.owner(request)
        if (
            request.path != "/homes"
            and not request.path.startswith("/homes/" + name + "/")
            and request.path != "/homes/" + name
        ):
            raise web.HTTPNotFound()
        async with self.locks.setdefault(name, asyncio.Lock()):
            origin = "https://" + self.domain_for(name)
            if request.path == "/homes" and request.method == "POST":
                if name not in self.routes:
                    self.routes[name] = await asyncio.to_thread(
                        self.start, name, subject
                    )
                return web.json_response(
                    {"home": name, "origin": origin, "mcp": origin + "/mcp"}
                )
            if (
                request.path == "/homes/" + name
                and request.method == "DELETE"
                and self.volume(name).path.exists()
            ):
                async with self.locks.setdefault((name, "relay"), asyncio.Lock()):
                    self.routes.pop(name, None)
                    await asyncio.to_thread(self.destroy, name)
                return web.Response(status=204)
            if name not in self.routes:
                raise web.HTTPNotFound()
            if request.path == f"/homes/{name}/export" and request.method == "GET":
                return await self.export(request, name)
            for device in ("mac", "phone"):
                if (
                    request.path == f"/homes/{name}/pair/{device}"
                    and request.method == "POST"
                ):
                    flags = ["--phone"] if device == "phone" else []
                    link = await asyncio.to_thread(
                        docker,
                        "exec",
                        "hx-" + name,
                        "hx-server",
                        "pair",
                        "--name",
                        device,
                        "--url",
                        origin,
                        *flags,
                    )
                    return web.json_response({"link": link})
        raise web.HTTPNotFound()

    async def export(self, request, name):
        # A verified online snapshot is produced inside the encrypted mount.
        # Stream directly to the owner, never stage plaintext on the host.
        process = await asyncio.create_subprocess_exec(
            "docker",
            "exec",
            "hx-" + name,
            "export.sh",
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        response = web.StreamResponse(
            headers={
                "Content-Type": "application/x-tar",
                "Cache-Control": "no-store",
                "Content-Disposition": 'attachment; filename="home.tar"',
            }
        )
        try:
            while chunk := await process.stdout.read(65536):
                if not response.prepared:
                    await response.prepare(request)
                await response.write(chunk)
            if await process.wait() != 0 or not response.prepared:
                raise RuntimeError("home export failed")
            await response.write_eof()
            return response
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()

    def same_origin(self, request):
        if request.method != "GET" and request.headers.getall("Origin", []) != [
            "https://accounts." + self.domain
        ]:
            raise web.HTTPForbidden()

    async def portal(self, request):
        if request.method == "GET" and request.path in ("/", "/portal.js"):
            asset = "portal.js" if request.path == "/portal.js" else "index.html"
            return web.Response(
                body=Path(__file__).with_name(asset).read_bytes(),
                content_type="text/javascript" if asset == "portal.js" else "text/html",
                headers={
                    "Content-Security-Policy": "default-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
                    "X-Content-Type-Options": "nosniff",
                    "Referrer-Policy": "no-referrer",
                },
            )
        if request.method == "POST" and request.path in ("/signup", "/verify"):
            self.same_origin(request)
            verify = request.path == "/verify"
            try:
                data = await request.json()
            except ValueError as exc:
                raise web.HTTPBadRequest() from exc
            fields = ("email", "code") if verify else ("email",)
            if not isinstance(data, dict) or not all(
                isinstance(data.get(k), str) and data[k] for k in fields
            ):
                raise web.HTTPBadRequest()
            payload = {"email": data["email"]}
            if verify:
                payload.update(type="email", token=data["code"])
            else:
                payload["create_user"] = True
            path = "/verify" if verify else "/otp"
            async with ClientSession() as client:
                async with client.post(
                    self.issuer + "/auth/v1" + path,
                    headers={"apikey": self.public},
                    json=payload,
                    allow_redirects=False,
                ) as reply:
                    if not 200 <= reply.status < 300:
                        raise web.HTTPUnauthorized()
                    response = web.Response(status=204)
                    if verify:
                        session = await reply.json()
                        response.set_cookie(
                            "__Host-hx",
                            session["access_token"],
                            secure=True,
                            httponly=True,
                            samesite="Strict",
                        )
                    return response
        response = await self.manage(request)
        if request.method == "DELETE":
            response.set_cookie(
                "__Host-hx",
                "",
                max_age=0,
                secure=True,
                httponly=True,
                samesite="Strict",
            )
        return response

    async def handle(self, request):
        if (
            len(request.headers.getall("Host", [])) != 1
            or request.rel_url.is_absolute()
        ):
            raise web.HTTPBadRequest()
        if request.host == "accounts." + self.domain:
            response = await self.portal(request)
            response.headers["Cache-Control"] = "no-store"
            return response
        name = request.host.split(".")[0]
        if request.host != self.domain_for(name) or name not in self.routes:
            raise web.HTTPNotFound()
        # No shared connection pool, redirect following, or persistent cookie jar.
        # A slow request must not prevent the owner from deleting their home.
        async with ClientSession(
            connector=UnixConnector(path=self.routes[name]),
            auto_decompress=False,
            timeout=ClientTimeout(total=None),
        ) as client:
            url = URL("http://localhost" + request.raw_path, encoded=True)
            if url.raw_authority != "localhost":
                raise web.HTTPBadRequest()
            upstream = await client.request(
                request.method,
                url,
                headers=clean(request.headers),
                data=request.content if request.can_read_body else None,
                allow_redirects=False,
            )
            async with upstream:
                if (
                    self.relay
                    and upstream.status < 300
                    and (
                        (
                            request.method == "POST"
                            and request.path.endswith(
                                ("/control", "/operations", "/logout")
                            )
                        )
                        or request.method == "DELETE"
                        or (
                            request.path == "/mcp"
                            and (
                                # Earlier MCP versions do not validate routing headers.
                                request.headers.get("MCP-Protocol-Version", "")
                                < "2026-07-28"
                                or (
                                    request.headers.get("Mcp-Method")
                                    in (None, "tools/call")
                                    and request.headers.get("Mcp-Name")
                                    in (None, "run_action")
                                )
                            )
                        )
                    )
                ):
                    await self.reconcile(name)
                response = web.StreamResponse(
                    status=upstream.status, headers=clean(upstream.headers)
                )
                await response.prepare(request)
                async for chunk in upstream.content.iter_any():
                    await response.write(chunk)
                return response


def application():
    host = Host()
    app = web.Application(handler_args={"auto_decompress": False})
    app.on_startup.append(host.restore)
    app.router.add_route("*", "/{path:.*}", host.handle)
    return app


if __name__ == "__main__":
    web.run_app(
        application(),
        host="127.0.0.1",
        port=int(os.environ["HX_CONTROL_PORT"]),
        access_log=None,
    )
