"""One display connection. A failed display must also stop its input channel."""

import asyncio

from aiohttp import WSMsgType, web
from display import answer, offer
from playwright.async_api import Error as BrowserError


class Viewer:
    def __init__(self, session, socket):
        self.session = session
        self.socket = socket
        self.peer = None

    @property
    def controlling(self):
        return self.session.controller is self.socket

    async def status(self):
        state = "control" if self.controlling else "watch"
        await self.socket.send_json({"state": state, "kind": self.session.kind})

    async def close_peer(self):
        if self.peer:
            await self.peer.close()
            self.peer = None

    async def refresh(self):
        last = address = None
        while self.session.active():
            frame, current = await self.session.snapshot(self.socket)
            if current and current != address:
                address = current
                await self.socket.send_json({"address": address})
            if frame and frame is not last:
                last = frame
                if self.peer is None or self.peer.connectionState != "connected":
                    await self.socket.send_bytes(frame)
            await asyncio.sleep(0.12)

    async def receive(self):
        async for message in self.socket:
            if message.type != WSMsgType.TEXT:
                return
            event = message.json()
            action = event["action"]
            if action == "take" and not self.controlling:
                await self.session.take(self.socket)
                await self.status()
            elif not self.controlling:
                continue
            elif action == "release":
                await self.close_peer()
                await self.session.release(self.socket)
                await self.status()
            elif action == "video" and not self.peer:
                self.peer = await offer(self.session, self.socket)
            elif action == "answer" and self.peer:
                await answer(self.peer, event["sdp"])
            else:
                try:
                    await self.session.dispatch(event, self.socket)
                except (BrowserError, ValueError, KeyError, web.HTTPBadRequest):
                    await self.socket.send_json({"error": "Action failed"})

    async def run(self, expiry):
        await self.status()
        tasks = [asyncio.create_task(action()) for action in (self.refresh, self.receive)]
        try:
            async with asyncio.timeout_at(expiry):
                done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
                for task in done:
                    task.result()
        except (TimeoutError, BrowserError, ConnectionError, web.HTTPException):
            # A closed display is terminal. Do not silently restore agent control.
            pass
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)


async def serve_viewer(request, session, expiry, close_session):
    if len(session.viewers) >= 3:
        raise web.HTTPTooManyRequests()
    socket = web.WebSocketResponse(heartbeat=15, max_msg_size=65536)
    viewer = Viewer(session, socket)
    session.viewers[socket] = asyncio.current_task()
    try:
        await socket.prepare(request)
        await viewer.run(expiry)
    finally:
        session.viewers.pop(socket, None)
        if viewer.controlling:
            await close_session(session)
        await viewer.close_peer()
        await socket.close()
    return socket
