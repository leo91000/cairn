"""Beacon-scoped sessions, one-use links and exclusive display access."""

import asyncio
import base64
import contextlib
import hmac
import re
import secrets

from aiohttp import WSMsgType, web
from display import agent_jpeg, element_boxes
from playwright.async_api import TimeoutError as BrowserTimeout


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
        self.supports_elements = False
        self.captures = {}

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
        self.captures = {}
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
            self.captures = {}
            self.controller = socket
            for other, task in self.viewers.items():
                if other is not socket:
                    task.cancel()

    async def release(self, socket):
        async with self.lock:
            if self.controller is socket:
                self.controller = None

    async def snapshot(self, socket):
        # Serialize viewer refresh with takeover and input.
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
            frame, _ = await self._dispatch(event, include_elements=False)
            return frame

    async def _dispatch(self, event, *, include_elements):
        # The caller owns the control lock through dispatch and image selection.
        if self.kind == "android":
            if not valid_emulator_event(event):
                raise web.HTTPBadRequest()
        elif event["action"] == "viewport":
            if event.get("size") not in ("desktop", "phone", "tablet"):
                raise web.HTTPBadRequest()
            if self.kind == "nodeBrowser" and not self.supports_elements:
                raise web.HTTPConflict()
        elif event["action"] not in {"tap", "swipe", "key", "text", "navigate"}:
            raise web.HTTPBadRequest()
        if self.kind == "browser":
            try:
                await self.browser.dispatch(event)
            except (asyncio.CancelledError, BrowserTimeout, TimeoutError):
                # Chromium can commit a navigation even after the caller
                # cancels or Playwright stops waiting for the response.
                self.expiry = 0
                self.revoke()
                raise
            if include_elements:
                self.frame, elements = await self.browser.capture_with_elements()
                return self.frame, elements
            self.frame = await self.browser.capture()
            return self.frame, []
        if self.kind in ("nodeBrowser", "android"):
            return await self._worker_frame(event, include_elements)
        raise web.HTTPBadRequest()

    async def _worker_frame(self, event, include_elements):
        ack = asyncio.get_running_loop().create_future()
        reference = token()
        navigation = self.kind == "nodeBrowser" and (
            event["action"] == "navigate" or (event["action"] == "key" and event.get("key") == "Back")
        )
        self.pending_input = (reference, ack, navigation)
        try:
            await self.worker.send_json({
                "reference": reference,
                "event": event,
                "includeElements": include_elements,
            })
            return await asyncio.wait_for(ack, timeout=6)
        except TimeoutError as error:
            raise web.HTTPGatewayTimeout() from error
        finally:
            # The worker may still execute a command after our caller leaves.
            # Retire the session before releasing the lock. The sweeper will
            # close its socket, and no new viewer can take control in between.
            if not ack.done() or ack.cancelled():
                self.expiry = 0
                self.revoke()
            self.pending_input = None

    async def agent_frame(self, event=None, annotation=None):
        # Never queue an agent request behind an in-flight human action and
        # execute it after control is returned or revoked.
        if self.controller is not None or not self.ready:
            raise web.HTTPConflict()
        captures = self.captures
        async with self.lock:
            if self.kind not in ("browser", "nodeBrowser", "android"):
                raise web.HTTPConflict()
            if not self.ready or self.controller is not None or self.captures is not captures:
                raise web.HTTPConflict()
            if annotation is not None:
                # A stale reference must never silently select a newer screen.
                if set(annotation) != {"reference", "marks"} or not annotation["marks"]:
                    raise web.HTTPBadRequest()
                original = captures.get(annotation["reference"])
                if original is None:
                    raise web.HTTPConflict()
                frame = await asyncio.to_thread(agent_jpeg, original, annotation["marks"])
                result = {"annotated": True}
            else:
                if event is not None:
                    frame, elements = await self._dispatch(event, include_elements=True)
                elif self.browser:
                    self.frame, elements = await self.browser.capture_with_elements()
                    frame = self.frame
                elif self.kind == "nodeBrowser" and self.supports_elements:
                    frame, elements = await self._worker_frame({"action": "snapshot"}, True)
                else:
                    frame, elements = self.frame, []
                frame = await asyncio.to_thread(agent_jpeg, frame)
                reference = token()
                result = {"reference": reference}
                if elements and self.kind != "android":
                    result["elements"] = element_boxes(elements)
                if len(captures) == 2:
                    del captures[next(iter(captures))]
                captures[reference] = frame
            if not self.ready or self.captures is not captures:
                raise web.HTTPConflict()
            return {**result, "jpeg": base64.b64encode(frame).decode()}

    def receive(self, message):
        if self.kind in ("nodeBrowser", "android"):
            magic = b"\x89PNG\r\n\x1a\n" if self.kind == "android" else b"\xff\xd8"
            if message.type == WSMsgType.BINARY and message.data.startswith(magic):
                self.frame = message.data
            elif message.type == WSMsgType.TEXT:
                update = message.json()
                self.node_address = str(update.get("address", ""))[:2048]
                self.supports_elements = update.get("supportsElements") is True
                if self.pending_input:
                    expected, pending, navigation = self.pending_input
                    if pending.done():
                        return
                    acknowledged = update.get("reference") == expected
                    # Older node browsers did not distinguish a navigation
                    # timeout from a definitive rejection.
                    uncertain = (
                        navigation and acknowledged and update.get("failed") and not update.get("settled")
                    )
                    if update.get("timedOut") == expected or uncertain:
                        self.expiry = 0
                        self.revoke()
                        pending.set_exception(web.HTTPGatewayTimeout())
                    elif acknowledged and update.get("failed"):
                        pending.set_exception(ValueError("Node action failed"))
                    elif acknowledged:
                        pending.set_result((self.frame, update.get("elements", [])))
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
        if "marks" in body or "reference" in body:
            raise web.HTTPBadRequest()
        if action == "input":
            event = body.get("event")
            if not isinstance(event, dict) or "marks" in event or "reference" in event:
                raise web.HTTPBadRequest()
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
        elif action == "frame":
            return await session.agent_frame(annotation=body.get("event"))
        elif action == "input":
            return await session.agent_frame(event=body["event"])
        else:
            raise web.HTTPBadRequest()
        return {"ok": True}
