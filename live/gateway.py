"""Shared Beacon Live media and preview relay. Management runs on a private listener."""

import asyncio
import contextlib
import hmac
import os
import re
from pathlib import Path

from aiohttp import web
from browser import Browser
from playwright.async_api import Error as BrowserError
from preview import preview
from sessions import Sessions, now
from viewer import serve_viewer

ROOT = Path(__file__).parent
COOKIE = "__Host-CairnLive"


class Gateway:
    def __init__(self, domain, secret):
        if not re.fullmatch(r"[a-z0-9.-]+", domain) or len(secret) < 32:
            raise ValueError("Set a dedicated domain and a strong management key")
        self.domain = domain
        self.secret = secret
        self.registry = Sessions(domain)

    async def manage(self, request):
        if not hmac.compare_digest(
            request.headers.get("Authorization", "").encode(), ("Bearer " + self.secret).encode()
        ):
            raise web.HTTPForbidden()
        body = await request.json()
        try:
            return web.json_response(await self.registry.execute(body))
        except (KeyError, TypeError, ValueError, BrowserError) as error:
            raise web.HTTPBadRequest() from error

    async def connect(self, request, session):
        session.claim(request.headers.get("Authorization", ""))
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
                    session.receive(message)
        finally:
            await self.registry.close(session)
        return worker

    async def public(self, request):
        host = request.host
        if host == self.domain and request.path.startswith("/connect/"):
            session = self.registry.sessions.get(request.path.removeprefix("/connect/"))
            if not session:
                raise web.HTTPNotFound()
            return await self.connect(request, session)
        session = self.registry.sessions.get(host.partition(".")[0])
        if (
            not session
            or "https://" + host != session.origin
            or not session.active()
            or not session.worker
        ):
            raise web.HTTPNotFound()
        path = request.path
        if path == "/_live/enter":
            if request.method == "GET":
                return page("enter.html")
            if request.method != "POST" or request.headers.get("Origin") != session.origin:
                raise web.HTTPForbidden()
            cookie = session.redeem(await request.text())
            response = web.json_response({"ok": True}, headers={"Cache-Control": "no-store"})
            response.set_cookie(
                COOKIE, cookie, secure=True, httponly=True, samesite="Strict", max_age=300
            )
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
            return await serve_viewer(request, session, expiry, self.registry.close)
        raise web.HTTPNotFound()

    def apps(self):
        private = web.Application(client_max_size=65536)
        private.router.add_post("/manage", self.manage)
        public = web.Application(client_max_size=4 * 1024**2)
        public.router.add_route("*", "/{tail:.*}", self.public)
        public.cleanup_ctx.append(self.registry.sweep)
        return private, public


def page(name):
    return web.Response(
        text=(ROOT / name).read_text(),
        content_type="text/html",
        headers={
            "Cache-Control": "no-store",
            "Referrer-Policy": "no-referrer",
            "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self' wss:; img-src blob:; media-src blob:; frame-ancestors 'none'",
        },
    )


async def main():
    gateway = Gateway(
        os.environ["CAIRN_BEACON_LIVE_DOMAIN"], os.environ.pop("CAIRN_BEACON_LIVE_KEY")
    )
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
