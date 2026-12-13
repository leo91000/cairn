"""Shared Beacon Live media and preview relay. Management runs on a private listener."""
import asyncio
import base64
import contextlib
import hmac
import os
import re
import secrets
from pathlib import Path

from aiohttp import WSMsgType, web
from playwright.async_api import Error as BrowserError

from browser import Browser
from display import answer, offer
from preview import preview

ROOT = Path(__file__).parent
COOKIE = "__Host-CairnLive"


def token():
    return secrets.token_urlsafe(32)


def now():
    return asyncio.get_running_loop().time()


class Session:
    def __init__(self, domain, body):
        self.scope = body["scope"]
        self.id = body["id"]
        self.origin = f"https://{self.id}.{domain}"
        self.chat = body["chatId"]
        self.kind = body["kind"]
        self.title = body["title"][:80]
        self.ticket = body["ticket"]
        self.connect_by = now() + 60
        self.renew_by = now() + 30
        self.expiry = now() + 1800
        self.links = {}
        self.visitors = {}
        self.worker = self.browser = self.frame = None
        self.streams = {}
        self.viewers = {}
        self.controller = None
        self.lock = asyncio.Lock()
        self.node_address = None
        self.pending_input = None

    def active(self):
        return now() < min(self.expiry, self.renew_by) and (
            self.ticket is None or now() < self.connect_by
        )

    def summary(self):
        return dict(id=self.id, title=self.title, kind=self.kind, ready=self.worker is not None,
                    remaining=max(0, int(self.expiry - now())), controlled=self.controller is not None,
                    shared=any(shared and until > now() for until, shared in
                               [*self.links.values(), *self.visitors.values()]))

    def link(self, key, shared):
        if shared and self.kind != "web":
            raise web.HTTPForbidden()
        self.links = {k: v for k, v in self.links.items() if v[0] > now()}
        if len(self.links) >= 16:
            raise web.HTTPTooManyRequests()
        self.links[key] = (min(self.expiry, now() + (300 if shared else 45)), shared)

    def redeem(self, key):
        until, shared = self.links.pop(key, (0, False))
        if now() >= until:
            raise web.HTTPForbidden()
        self.visitors = {k: v for k, v in self.visitors.items() if v[0] > now()}
        if len(self.visitors) >= 32:
            raise web.HTTPTooManyRequests()
        cookie = token()
        self.visitors[cookie] = (until if shared else min(self.expiry, now() + 300), shared)
        return cookie

    def revoke(self):
        self.links.clear()
        self.visitors.clear()
        for task, _ in self.streams.values():
            task.cancel()
        for task in self.viewers.values():
            task.cancel()

    async def dispatch(self, event, controller=None):
        async with self.lock:
            if self.controller is not controller or not self.active():
                raise web.HTTPConflict()
            if event["action"] not in {"tap", "swipe", "key", "text", "navigate", "dark", "rotate", "resolution", "location"}:
                raise web.HTTPBadRequest()
            if self.kind == "browser":
                await self.browser.dispatch(event)
                self.frame = await self.browser.capture()
            elif self.kind == "nodeBrowser":
                # Pair the returned image with this action before granting another turn.
                ack = asyncio.get_running_loop().create_future()
                reference = token()
                self.pending_input = (reference, ack)
                try:
                    await self.worker.send_json({"reference": reference, "event": event})
                    await asyncio.wait_for(ack, timeout=6)
                except TimeoutError as error:
                    raise web.HTTPGatewayTimeout() from error
                finally:
                    self.pending_input = None
            elif self.kind == "android":
                await self.worker.send_json(event)
            else:
                raise web.HTTPBadRequest()


class Gateway:
    def __init__(self, domain, secret):
        if not re.fullmatch(r"[a-z0-9.-]+", domain) or len(secret) < 32:
            raise ValueError("Set a dedicated domain and a strong management key")
        self.domain = domain
        self.secret = secret
        self.sessions = {}

    async def close(self, session):
        if self.sessions.get(session.id) is not session:
            return
        del self.sessions[session.id]
        session.expiry = 0
        session.revoke()
        if session.worker is not None:
            # One stalled producer must not delay expiry for the other installations.
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(session.worker.close(), timeout=1)

    async def sweep(self, app):
        async def expire():
            while True:
                await asyncio.sleep(1)
                expired = [s for s in self.sessions.values() if not s.active()]
                await asyncio.gather(*(self.close(s) for s in expired), return_exceptions=True)

        task = asyncio.create_task(expire())
        yield
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)
        for session in list(self.sessions.values()):
            await self.close(session)

    async def manage(self, request):
        if not hmac.compare_digest(request.headers.get("Authorization", "").encode(),
                                   ("Bearer " + self.secret).encode()):
            raise web.HTTPForbidden()
        body = await request.json()
        action = body["action"]
        scope = body["scope"]
        chat = body["chatId"]
        if not re.fullmatch(r"[a-f0-9]{64}", scope):
            raise web.HTTPBadRequest()
        owned = [s for s in self.sessions.values() if s.scope == scope]
        if action == "list":
            return web.json_response({"sessions": [s.summary() for s in owned
                                                   if s.chat == chat and s.active()]})
        if action == "create":
            if body.get("domain") != self.domain:
                raise web.HTTPBadRequest()
            if not re.fullmatch(r"[a-f0-9]{32}", body["id"]) or body["id"] in self.sessions:
                raise web.HTTPConflict()
            if body["kind"] not in ("android", "web", "browser", "nodeBrowser"):
                raise web.HTTPBadRequest()
            if (len(self.sessions) >= 64 or len(owned) >= 8 or
                    sum(s.chat == chat for s in owned) >= 4):
                raise web.HTTPTooManyRequests()
            if body["kind"] == "browser" and (
                    sum(s.kind == "browser" for s in owned) >= 2 or
                    sum(s.kind == "browser" for s in self.sessions.values()) >= 8):
                raise web.HTTPTooManyRequests()
            session = Session(self.domain, body)
            self.sessions[session.id] = session
            return web.json_response({"session": session.summary()})

        session = self.sessions.get(body.get("id"))
        if (not session or session.scope != scope or session.chat != chat or
                not session.active()):
            raise web.HTTPNotFound()
        if action == "renew":
            session.renew_by = now() + 30
        elif action == "stop":
            await self.close(session)
        elif action == "revoke":
            session.revoke()
        elif action in ("open", "share"):
            if not session.worker or (session.kind != "web" and body.get("human") is not True):
                raise web.HTTPForbidden()
            session.link(body["ticket"], action == "share")
        elif action in ("frame", "input"):
            if (session.controller is not None or not session.frame or
                    session.kind not in ("browser", "nodeBrowser")):
                raise web.HTTPConflict()
            if action == "input":
                try:
                    await session.dispatch(body["event"])
                except (KeyError, TypeError, ValueError, BrowserError) as error:
                    raise web.HTTPBadRequest() from error
            elif session.browser:
                async with session.lock:
                    if session.controller is not None:
                        raise web.HTTPConflict()
                    session.frame = await session.browser.capture()
            if not session.active() or session.controller is not None or not session.frame or len(session.frame) > 600000:
                raise web.HTTPConflict()
            return web.json_response({"jpeg": base64.b64encode(session.frame).decode()})
        else:
            raise web.HTTPBadRequest()
        return web.json_response({"ok": True})

    async def connect(self, request, session):
        if not session.active() or session.worker is not None or not session.ticket or not hmac.compare_digest(
                request.headers.get("Authorization", "").encode(), ("Bearer " + session.ticket).encode()):
            raise web.HTTPForbidden()
        session.ticket = None
        worker = web.WebSocketResponse(heartbeat=20, max_msg_size=8_000_000)
        try:
            await worker.prepare(request)
            async with contextlib.AsyncExitStack() as stack:
                if session.kind == "browser":
                    session.browser = await stack.enter_async_context(Browser())
                    session.frame = await session.browser.capture()
                if not session.active():
                    await worker.close()
                    return worker
                session.worker = worker
                async for message in worker:
                    if not session.active():
                        break
                    if session.kind == "nodeBrowser":
                        if message.type == WSMsgType.BINARY and message.data.startswith(b"\xff\xd8"):
                            session.frame = message.data
                        elif message.type == WSMsgType.TEXT:
                            update = message.json()
                            session.node_address = str(update.get("address", ""))[:2048]
                            if session.pending_input:
                                expected, pending = session.pending_input
                                if update.get("reference") == expected and not pending.done():
                                    if update.get("failed"):
                                        pending.set_exception(ValueError("Node action failed"))
                                    else:
                                        pending.set_result(None)
                    elif session.kind == "android" and message.type == WSMsgType.BINARY:
                        if message.data.startswith(b"\x89PNG\r\n\x1a\n"):
                            session.frame = message.data
                    elif session.kind == "web" and message.type == WSMsgType.TEXT:
                        item = message.json()
                        stream = session.streams.get(item["id"])
                        if stream:
                            task, queue = stream
                            if queue.full():
                                task.cancel()
                            else:
                                queue.put_nowait(item)
        finally:
            await self.close(session)
        return worker

    async def viewer(self, request, session, expiry):
        if len(session.viewers) >= 3:
            raise web.HTTPTooManyRequests()
        socket = web.WebSocketResponse(heartbeat=15, max_msg_size=65536)
        await socket.prepare(request)
        session.viewers[socket] = asyncio.current_task()
        peer = None

        async def refresh():
            last = None
            previous = None
            address = None
            while True:
                if not session.active():
                    await socket.close()
                    return
                state = "control" if session.controller is socket else "watch" if session.controller is None else "locked"
                if state != previous:
                    await socket.send_json({"state": state, "kind": session.kind})
                    previous = state
                if state != "locked":
                    if session.browser:
                        async with session.lock:
                            if session.controller in (None, socket):
                                session.frame = await session.browser.capture()
                                if address != session.browser.page.url:
                                    address = session.browser.page.url
                                    await socket.send_json({"address": address})
                    elif session.node_address and session.node_address != address:
                        address = session.node_address
                        await socket.send_json({"address": address})
                    if session.frame and session.frame is not last:
                        last = session.frame
                        if peer is None or peer.connectionState != "connected":
                            await socket.send_bytes(last)
                await asyncio.sleep(.12)

        frames = asyncio.create_task(refresh())
        try:
            async with asyncio.timeout_at(expiry):
                async for message in socket:
                    if message.type != WSMsgType.TEXT:
                        break
                    event = message.json()
                    action = event["action"]
                    if action == "take" and session.controller is None:
                        async with session.lock:
                            if session.controller is None:
                                session.controller = socket
                                # Disconnect observers before allowing a private interaction.
                                for other, task in session.viewers.items():
                                    if other is not socket:
                                        task.cancel()
                    elif action == "release" and session.controller is socket:
                        async with session.lock:
                            if peer:
                                await peer.close()
                                peer = None
                            session.controller = None
                    elif action == "video" and not peer and session.controller is socket:
                        peer = await offer(session, socket)
                    elif action == "answer" and peer and session.controller is socket:
                        await answer(peer, event["sdp"])
                    elif session.controller is socket:
                        try:
                            await session.dispatch(event, socket)
                        except (BrowserError, ValueError, KeyError):
                            await socket.send_json({"error": "Action failed"})
        except TimeoutError:
            pass
        finally:
            frames.cancel()
            session.viewers.pop(socket, None)
            # Losing a controller must never silently hand authenticated state to the agent.
            if session.controller is socket:
                await self.close(session)
            await asyncio.gather(frames, return_exceptions=True)
            if peer:
                await peer.close()
            await socket.close()
        return socket

    async def public(self, request):
        host = request.host
        if host == self.domain and request.path.startswith("/connect/"):
            session = self.sessions.get(request.path.removeprefix("/connect/"))
            if not session:
                raise web.HTTPNotFound()
            return await self.connect(request, session)
        session = self.sessions.get(host.partition(".")[0])
        if not session or "https://" + host != session.origin or not session.active() or not session.worker:
            raise web.HTTPNotFound()
        path = request.path
        if path == "/_live/enter":
            if request.method == "GET":
                return page("enter.html")
            if request.method != "POST" or request.headers.get("Origin") != session.origin:
                raise web.HTTPForbidden()
            cookie = session.redeem(await request.text())
            response = web.json_response({"ok": True}, headers={"Cache-Control": "no-store"})
            response.set_cookie(COOKIE, cookie, secure=True, httponly=True, samesite="Strict", max_age=300)
            return response
        expiry, _ = session.visitors.get(request.cookies.get(COOKIE), (0, False))
        if expiry <= now():
            raise web.HTTPForbidden(text="Open Live again from Cairn.")
        if session.kind == "web":
            return await preview(request, session, expiry)
        if path == "/" and request.method == "GET":
            return page("viewer.html")
        if path == "/events" and request.headers.get("Origin") == session.origin:
            if session.controller is not None:
                raise web.HTTPConflict()
            return await self.viewer(request, session, expiry)
        raise web.HTTPNotFound()

    def apps(self):
        private = web.Application(client_max_size=65536)
        private.router.add_post("/manage", self.manage)
        public = web.Application(client_max_size=4 * 1024**2)
        public.router.add_route("*", "/{tail:.*}", self.public)
        public.cleanup_ctx.append(self.sweep)
        return private, public


def page(name):
    return web.Response(text=(ROOT / name).read_text(), content_type="text/html", headers={
        "Cache-Control": "no-store", "Referrer-Policy": "no-referrer",
        "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self' wss:; img-src blob:; media-src blob:; frame-ancestors 'none'"})


async def main():
    gateway = Gateway(os.environ["CAIRN_BEACON_LIVE_DOMAIN"], os.environ.pop("CAIRN_BEACON_LIVE_KEY"))
    private, public = gateway.apps()
    async with contextlib.AsyncExitStack() as stack:
        for app, port in [(private, 8788), (public, 8787)]:
            runner = web.AppRunner(app, access_log=None, handler_cancellation=True)
            await runner.setup()
            stack.push_async_callback(runner.cleanup)
            await web.TCPSite(runner, "127.0.0.1", port).start()
        await asyncio.Future()


if __name__ == "__main__":
    asyncio.run(main())
