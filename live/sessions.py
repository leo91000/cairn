"""Beacon-scoped sessions, one-use links and exclusive display access."""

import asyncio
import base64
import contextlib
import hmac
import re
import secrets

from aiohttp import WSMsgType, web
from display import emulator_jpeg


def token():
    return secrets.token_urlsafe(32)


def now():
    return asyncio.get_running_loop().time()


def valid_emulator_event(event):
    action = event.get("action")
    if action in ("tap", "swipe"):
        keys = ("x", "y") if action == "tap" else ("x", "y", "endX", "endY")
        return all(type(event.get(k)) is int and abs(event[k]) <= 16384 for k in keys)
    if action == "text":
        return isinstance(event.get("text"), str) and re.fullmatch(
            r"[a-zA-Z0-9 ._@+-]{1,256}", event["text"]
        )
    if action == "key":
        return event.get("key") in ("Back", "Home", "Enter", "Backspace", "Tab", "Recents")
    if action == "dark":
        return type(event.get("enabled")) is bool
    if action == "rotate":
        return type(event.get("rotation")) is int and event["rotation"] in range(4)
    if action == "resolution":
        return event.get("size") in ("720x1280", "1080x1920", "reset")
    if action == "location":
        return (
            type(event.get("lat")) in (int, float)
            and -90 <= event["lat"] <= 90
            and type(event.get("lon")) in (int, float)
            and -180 <= event["lon"] <= 180
        )
    return False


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

    @property
    def ready(self):
        return (
            self.active()
            and self.worker is not None
            and (self.kind == "web" or self.frame is not None)
        )

    def summary(self):
        current = now()
        shared = any(
            shared and until > current
            for until, shared in [*self.links.values(), *self.visitors.values()]
        )
        return {
            "id": self.id,
            "title": self.title,
            "kind": self.kind,
            "ready": self.ready,
            "remaining": max(0, int(self.expiry - current)),
            "controlled": self.controller is not None,
            "shared": shared,
        }

    def link(self, key, *, shared, human):
        if self.kind != "web" and (shared or not human):
            raise web.HTTPForbidden()
        if not self.ready or self.controller is not None:
            raise web.HTTPConflict()
        if not isinstance(key, str) or len(key) < 32:
            raise web.HTTPBadRequest()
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

    async def take(self, socket):
        async with self.lock:
            if self.controller is not None or not self.ready:
                raise web.HTTPConflict()
            self.controller = socket
            for other, task in self.viewers.items():
                if other is not socket:
                    task.cancel()

    async def release(self, socket):
        async with self.lock:
            if self.controller is socket:
                self.controller = None

    async def snapshot(self, socket):
        # Serialize capture with takeover and input. None represents the agent.
        async with self.lock:
            if not self.ready or (self.controller is not None and self.controller is not socket):
                raise web.HTTPConflict()
            if self.browser:
                self.frame = await self.browser.capture()
                return self.frame, self.browser.page.url
            return self.frame, self.node_address

    async def dispatch(self, event, controller):
        async with self.lock:
            if self.controller is not controller or not self.ready:
                raise web.HTTPConflict()
            if self.kind == "android":
                if not valid_emulator_event(event):
                    raise web.HTTPBadRequest()
            elif event["action"] not in {"tap", "swipe", "key", "text", "navigate"}:
                raise web.HTTPBadRequest()
            if self.kind == "browser":
                await self.browser.dispatch(event)
                self.frame = await self.browser.capture()
            elif self.kind in ("nodeBrowser", "android"):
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
            else:
                raise web.HTTPBadRequest()
            return self.frame

    async def agent_frame(self, event=None):
        if self.kind not in ("browser", "nodeBrowser", "android"):
            raise web.HTTPConflict()
        if event is None:
            frame, _ = await self.snapshot(None)
        else:
            frame = await self.dispatch(event, None)
        if self.kind == "android":
            frame = await asyncio.to_thread(emulator_jpeg, frame)
        if not self.active() or self.controller is not None or not frame or len(frame) > 600000:
            raise web.HTTPConflict()
        return {"jpeg": base64.b64encode(frame).decode()}

    def receive(self, message):
        if self.kind in ("nodeBrowser", "android"):
            magic = b"\x89PNG\r\n\x1a\n" if self.kind == "android" else b"\xff\xd8"
            if message.type == WSMsgType.BINARY and message.data.startswith(magic):
                self.frame = message.data
            elif message.type == WSMsgType.TEXT:
                update = message.json()
                self.node_address = str(update.get("address", ""))[:2048]
                if self.pending_input:
                    expected, pending = self.pending_input
                    if update.get("reference") == expected and not pending.done():
                        if update.get("failed"):
                            pending.set_exception(ValueError("Node action failed"))
                        else:
                            pending.set_result(None)
        elif self.kind == "web" and message.type == WSMsgType.TEXT:
            item = message.json()
            stream = self.streams.get(item["id"])
            if stream:
                task, queue = stream
                if queue.full():
                    task.cancel()
                else:
                    queue.put_nowait(item)

    def claim(self, authorization):
        if (
            not self.active()
            or self.worker is not None
            or not self.ticket
            or not hmac.compare_digest(authorization.encode(), ("Bearer " + self.ticket).encode())
        ):
            raise web.HTTPForbidden()
        self.ticket = None


class Sessions:
    """The public socket host and Beacon's private commands share this registry."""

    def __init__(self, domain):
        self.domain = domain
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

    async def execute(self, body):
        action = body["action"]
        scope = body["scope"]
        chat = body["chatId"]
        if not re.fullmatch(r"[a-f0-9]{64}", scope):
            raise web.HTTPBadRequest()
        owned = [s for s in self.sessions.values() if s.scope == scope]
        if action == "list":
            return {"sessions": [s.summary() for s in owned if s.chat == chat and s.active()]}
        if action == "create":
            if body.get("domain") != self.domain:
                raise web.HTTPBadRequest()
            if not re.fullmatch(r"[a-f0-9]{32}", body["id"]) or body["id"] in self.sessions:
                raise web.HTTPConflict()
            if body["kind"] not in ("android", "web", "browser", "nodeBrowser"):
                raise web.HTTPBadRequest()
            if (
                len(self.sessions) >= 64
                or len(owned) >= 8
                or sum(s.chat == chat for s in owned) >= 4
            ):
                raise web.HTTPTooManyRequests()
            if body["kind"] == "browser" and (
                sum(s.kind == "browser" for s in owned) >= 2
                or sum(s.kind == "browser" for s in self.sessions.values()) >= 8
            ):
                raise web.HTTPTooManyRequests()
            session = Session(self.domain, body)
            self.sessions[session.id] = session
            return {"session": session.summary()}

        session = self.sessions.get(body.get("id"))
        if not session or session.scope != scope or session.chat != chat or not session.active():
            raise web.HTTPNotFound()
        if action == "renew":
            session.renew_by = now() + 30
        elif action == "stop":
            await self.close(session)
        elif action == "revoke":
            session.revoke()
        elif action in ("open", "share"):
            session.link(
                body.get("ticket"), shared=action == "share", human=body.get("human") is True
            )
        elif action in ("frame", "input"):
            return await session.agent_frame(body["event"] if action == "input" else None)
        else:
            raise web.HTTPBadRequest()
        return {"ok": True}
