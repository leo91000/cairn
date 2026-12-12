"""Browser control and optional WebRTC video. Input always uses the revocable socket."""
import asyncio
import io
import os

import av
from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription, VideoStreamTrack
from playwright.async_api import async_playwright


class Browser:
    async def __aenter__(self):
        self.engine = await async_playwright().start()
        try:
            self.browser = await self.engine.chromium.launch(
                chromium_sandbox=True, env={"HOME": os.environ["HOME"], "PATH": os.environ["PATH"]})
            self.page = await self.browser.new_page(accept_downloads=False,
                                                    viewport={"width": 1280, "height": 800})
            self.page.set_default_timeout(5000)
            return self
        except BaseException:
            await self.engine.stop()
            raise

    async def __aexit__(self, *_):
        try:
            await self.browser.close()
        finally:
            await self.engine.stop()

    async def capture(self):
        return await self.page.screenshot(type="jpeg", quality=73, timeout=5000)

    async def dispatch(self, event):
        page = self.page
        action = event["action"]
        if action == "navigate":
            from urllib.parse import urlsplit
            url = event["url"]
            if urlsplit(url).scheme != "https" or not urlsplit(url).hostname:
                raise ValueError("HTTPS required")
            await page.goto(url, wait_until="commit")
        elif action == "tap":
            await page.mouse.click(event["x"], event["y"])
        elif action == "swipe":
            await page.mouse.move(event["x"], event["y"])
            await page.mouse.wheel(event["x"] - event["endX"], event["y"] - event["endY"])
        elif action == "text":
            await page.keyboard.insert_text(event["text"])
        elif action == "key":
            key = event["key"]
            if key == "Back":
                await page.go_back(wait_until="commit")
            elif key in ("Enter", "Tab", "Backspace", "Escape", "ArrowUp", "ArrowDown", "ArrowRight", "ArrowLeft"):
                await page.keyboard.press(key)


def decode(data):
    with av.open(io.BytesIO(data), format="image2pipe") as stream:
        return next(stream.decode(video=0))


class ScreenTrack(VideoStreamTrack):
    def __init__(self, session):
        super().__init__()
        self.session = session
        self.last = None

    async def recv(self):
        while self.session.frame is self.last:
            await asyncio.sleep(.04)
        self.last = self.session.frame
        frame = await asyncio.to_thread(decode, self.last)
        frame.pts, frame.time_base = await self.next_timestamp()
        return frame


async def offer(session, socket):
    peer = RTCPeerConnection(RTCConfiguration(iceServers=[]))
    try:
        peer.addTrack(ScreenTrack(session))
        await peer.setLocalDescription(await peer.createOffer())
        await socket.send_json({"offer": peer.localDescription.sdp})
        return peer
    except BaseException:
        await peer.close()
        raise


async def answer(peer, sdp):
    await peer.setRemoteDescription(RTCSessionDescription(sdp=sdp, type="answer"))
