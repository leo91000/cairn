"""Loopback-only qualification of the actual worker, gateway and Chromium."""

import asyncio
import base64
import contextlib
import json
import os
import random
import secrets
import ssl
import subprocess
import sys
import tempfile
import unittest
from fractions import Fraction
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, patch

import aiohttp
import av
from aiohttp import web
from aiohttp.test_utils import TestClient, TestServer
from browser import Browser
from display import agent_jpeg, decode, element_boxes
from gateway import COOKIE, Gateway
from playwright.async_api import Error as BrowserError
from playwright.async_api import TimeoutError as BrowserTimeout
from playwright.async_api import async_playwright
from sessions import token

sys.path.insert(
    0, str(Path(__file__).resolve().parents[1] / "crates/installation/src/live_sessions")
)
import connect


class Live(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.secret = token()
        self.gateway = Gateway("live.example", self.secret)
        self.stack = contextlib.AsyncExitStack()
        self.addAsyncCleanup(self.stack.aclose)
        self.manager, self.public = [
            await self.stack.enter_async_context(TestClient(TestServer(app)))
            for app in self.gateway.apps()
        ]
        self.scope = secrets.token_hex(32)
        self.chat = "test"
        self.id = None

    async def call(self, action, status=200, **extra):
        body = {"action": action, "id": self.id, "scope": self.scope, "chatId": self.chat, **extra}
        headers = {"Authorization": "Bearer " + self.secret}
        async with self.manager.post("/manage", json=body, headers=headers) as response:
            self.assertEqual(response.status, status, await response.text())
            if status == 200:
                return await response.json()

    async def start(self, kind):
        ticket = token()
        info = await self.call(
            "create",
            kind=kind,
            title="Example",
            domain="live.example",
            id=secrets.token_hex(16),
            ticket=ticket,
        )
        self.assertNotIn("ticket", info)
        self.assertNotIn("scope", info["session"])
        self.id = info["session"]["id"]
        self.session = self.gateway.registry.sessions[self.id]
        self.host = self.id + ".live.example"
        self.headers = {"Host": self.host, "Origin": self.session.origin}
        headers = {"Host": "live.example", "Authorization": "Bearer " + ticket}
        socket = await self.public.ws_connect("/connect/" + self.id, headers=headers)
        self.stack.push_async_callback(socket.close)
        async with asyncio.timeout(12):
            while self.session.worker is None:
                await asyncio.sleep(0.02)
        return socket

    async def visitor(self, share=False):
        ticket = token()
        await self.call("share" if share else "open", human=True, ticket=ticket)
        response = await self.public.post("/_live/enter", headers=self.headers, data=ticket)
        self.assertEqual(response.status, 200)
        cookie = response.cookies[COOKIE]
        self.assertTrue(cookie["secure"] and cookie["httponly"])
        replay = await self.public.post("/_live/enter", headers=self.headers, data=ticket)
        self.assertEqual(replay.status, 403)
        return {**self.headers, "Cookie": COOKIE + "=" + cookie.value}

    async def test_embedded_connector_uses_a_compatible_interpreter(self):
        # The managed PATH can point at a project Python without aiohttp.
        # Check the job bootstrap with an actual producer handshake.
        ticket = token()
        session_id = secrets.token_hex(16)
        await self.call(
            "create",
            kind="browser",
            title="Login",
            domain="live.example",
            id=session_id,
            ticket=ticket,
        )
        session = self.gateway.registry.sessions[session_id]

        async def route(request):
            return await self.gateway.connect(request, session)

        app = web.Application()
        app.router.add_get("/connect", route)
        server = await self.stack.enter_async_context(TestServer(app))
        data = {
            "ticket": ticket,
            "kind": "browser",
            "endpoint": str(server.make_url("/connect")).replace("http://", "ws://"),
        }
        folder = Path(connect.__file__).parent
        launcher = (folder / "python.sh").read_text()
        script = (folder / "connect.py").read_text() + "\nrun()"
        encoded = base64.b64encode(script.encode()).decode()
        shell = (
            f"live_runtime=connector\n{launcher}\n"
            f'exec "$live_python" -I -c \'import base64; exec(base64.b64decode("{encoded}"))\''
        )
        # Native fallback uses the test environment if system Python lacks aiohttp.
        environment = dict(os.environ, PATH=f"{Path(sys.executable).parent}:/usr/bin:/bin")
        proc = await asyncio.create_subprocess_exec(
            "/bin/sh", "-ec", shell, stdin=asyncio.subprocess.PIPE, env=environment
        )
        proc.stdin.write(base64.b64encode(json.dumps(data).encode()))
        proc.stdin.close()
        try:
            async with asyncio.timeout(12):
                while not session.ready:
                    self.assertIsNone(proc.returncode)
                    await asyncio.sleep(0.05)
                await self.call("stop", id=session_id)
                self.assertEqual(await proc.wait(), 0)
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()

    async def test_high_detail_frames_fit_the_encoded_mcp_result(self):
        image = av.VideoFrame(1080, 1920, "rgb24")
        image.planes[0].update(random.Random(42).randbytes(image.planes[0].buffer_size))
        for kind, codec, fmt in (("android", "png", "rgb24"), ("nodeBrowser", "mjpeg", "yuvj420p")):
            with self.subTest(kind=kind):
                encoder = av.CodecContext.create(codec, "w")
                encoder.width, encoder.height = image.width, image.height
                encoder.pix_fmt = fmt
                encoder.time_base = Fraction(1, 1)
                original = bytes(encoder.encode(image)[0])
                self.assertGreater(len(original), 393216)
                worker = await self.start(kind)
                await worker.send_bytes(original)
                async with asyncio.timeout(4):
                    while not self.session.ready:
                        await asyncio.sleep(0.01)
                frame = await self.call("frame")
                # Account for the maximum geometry payload from a busy page.
                frame["elements"] = [
                    {"x": 0.123456, "y": 0.000033, "width": 0.234567, "height": 0.334567}
                ] * 160
                envelope = {
                    "content": [{"type": "text", "text": json.dumps(frame)}],
                    "structuredContent": {"result": frame},
                }
                self.assertLess(len(json.dumps(envelope)), 1024 * 1024)
                decoded = decode(base64.b64decode(frame["jpeg"]))
                self.assertEqual((decoded.width, decoded.height), (image.width, image.height))
                await self.call("stop")

    def test_worker_geometry_is_bounded_and_never_relays_dom_fields(self):
        bounds = {"x": 0.1, "y": 0, "width": 0.25, "height": 0.5}
        untrusted = {**bounds, "value": "private", "href": "private", "selector": "private"}
        self.assertEqual(element_boxes([untrusted] * 200), [bounds] * 160)
        for value in (True, "private", float("nan"), -1, 2):
            with self.assertRaises(ValueError):
                element_boxes([{**bounds, "x": value}])

    async def emulator_viewer(self):
        worker = await self.start("android")
        encoder = av.CodecContext.create("png", "w")
        encoder.width, encoder.height = 360, 720
        encoder.pix_fmt = "rgb24"
        encoder.time_base = Fraction(1, 1)
        screen = av.VideoFrame(360, 720, "rgb24")
        screen.planes[0].update(bytes(screen.planes[0].buffer_size))
        await worker.send_bytes(bytes(encoder.encode(screen)[0]))
        async with asyncio.timeout(4):
            while not self.session.ready:
                await asyncio.sleep(0.01)
        viewer = await self.open_in_chromium(mobile=True)
        await viewer.get_by_text("Take control").click()
        await viewer.get_by_text("You have control", exact=True).wait_for()
        return worker, viewer

    async def test_emulator_input_fits_phone_viewports(self):
        _, viewer = await self.emulator_viewer()
        for width in (320, 375, 390, 393, 412):
            await viewer.set_viewport_size({"width": width, "height": 844})
            field = await viewer.locator("#text").bounding_box()
            self.assertGreaterEqual(field["width"], 140, width)
            self.assertLessEqual(
                await viewer.evaluate("document.documentElement.scrollWidth"), width
            )
        await self.call("stop")

    async def test_cancelled_browser_input_cannot_outlive_a_control_handoff(self):
        await self.start("browser")
        started = asyncio.Event()
        driver = asyncio.get_running_loop().create_future()

        async def dispatch(event):
            started.set()
            await asyncio.shield(driver)

        with patch.object(self.session.browser, "dispatch", side_effect=dispatch):
            async with asyncio.timeout(5):
                command = asyncio.create_task(self.session.agent_frame({"action": "key", "key": "Enter"}))
                await started.wait()
                human = asyncio.create_task(self.session.take("human"))
                command.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await command
                with self.assertRaises(web.HTTPConflict):
                    await human
                self.assertFalse(driver.done())
                driver.set_result(None)
                self.assertFalse(self.session.active())

    async def check_navigation_timeout(self, browser, expected_error):
        # Hold the response before commit, then queue a takeover while
        # Playwright is still waiting for the navigation.
        intercepted = asyncio.Event()
        release = asyncio.Event()
        url = "https://delayed.test/"

        async def delayed(route):
            intercepted.set()
            await release.wait()
            with contextlib.suppress(BrowserError):
                await route.fulfill(status=200, body="Late page")

        browser.page.set_default_navigation_timeout(1000)
        await browser.page.route(url, delayed)
        command = asyncio.create_task(self.session.agent_frame({"action": "navigate", "url": url}))
        try:
            async with asyncio.timeout(10):
                await intercepted.wait()
                with self.assertRaises(web.HTTPConflict):
                    await self.session.take("human")
                with self.assertRaises(expected_error):
                    await command
                self.assertFalse(self.session.active())
                self.assertIsNone(self.session.controller)
        finally:
            release.set()
            command.cancel()
            await asyncio.gather(command, return_exceptions=True)

    async def test_private_navigation_timeout_blocks_takeover(self):
        await self.start("browser")
        await self.check_navigation_timeout(self.session.browser, BrowserTimeout)

    async def test_node_navigation_timeout_blocks_takeover(self):
        socket = await self.start("nodeBrowser")
        browser = Browser(allow_local=True)
        worker = asyncio.create_task(connect.node_browser(socket, lambda **kwargs: browser))
        try:
            async with asyncio.timeout(12):
                while not self.session.ready:
                    await asyncio.sleep(0.02)
            await self.check_navigation_timeout(browser, web.HTTPGatewayTimeout)
            async with asyncio.timeout(5):
                await worker
        finally:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)

    async def test_legacy_node_navigation_failure_is_ambiguous(self):
        worker = await self.start("nodeBrowser")
        self.session.frame = b"ready"
        event = {"action": "key", "key": "Back"}
        command = asyncio.create_task(self.session.agent_frame(event))
        sent = await worker.receive_json(timeout=4)
        await worker.send_json({"reference": sent["reference"], "failed": True})
        with self.assertRaises(web.HTTPGatewayTimeout):
            await command
        with self.assertRaises(web.HTTPConflict):
            await self.session.take("human")

    async def test_cancelled_worker_input_cannot_outlive_a_control_handoff(self):
        for kind in ("android", "nodeBrowser"):
            worker = await self.start(kind)
            self.session.frame = b"ready"
            command = asyncio.create_task(self.session.agent_frame({"action": "key", "key": "Enter"}))
            await worker.receive_json(timeout=4)
            human = asyncio.create_task(self.session.take("human"))
            command.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await command
            with self.assertRaises(web.HTTPConflict):
                await human
            self.assertFalse(self.session.active())

    async def test_worker_timeout_retires_session_before_takeover(self):
        worker = await self.start("nodeBrowser")
        self.session.frame = b"ready"
        self.session.supports_elements = True
        command = asyncio.create_task(self.session.agent_frame({"action": "viewport", "size": "tablet"}))
        await worker.receive_json(timeout=4)
        with self.assertRaises(web.HTTPGatewayTimeout):
            await command
        with self.assertRaises(web.HTTPConflict):
            await self.session.take("human")

    async def test_emulator_controls_send_explicit_values(self):
        worker, viewer = await self.emulator_viewer()

        async def expect_event(event):
            command = await worker.receive_json(timeout=4)
            self.assertEqual(command["event"], event)
            await worker.send_json({"reference": command["reference"], "failed": False})

        await viewer.locator("#size").press("Tab")
        self.assertEqual(await viewer.evaluate("document.activeElement.id"), "dark")
        for selector, value, event in (
            ("#size", "reset", {"action": "resolution", "size": "reset"}),
            ("#rotate", "0", {"action": "rotate", "rotation": 0}),
            ("#dark", "light", {"action": "dark", "enabled": False}),
        ):
            control = viewer.locator(selector)
            self.assertEqual(await control.input_value(), "")
            await control.select_option(value)
            await expect_event(event)

        for coordinates in ("48,", "  ,2", "0, 2"):
            viewer.once("dialog", lambda dialog, text=coordinates: dialog.accept(text))
            await viewer.locator("#location").click()
        await expect_event({"action": "location", "lat": 0, "lon": 2})
        await self.call("stop")

    async def test_access(self):
        self.assertEqual((await self.manager.post("/manage")).status, 403)
        await self.start("web")
        await self.call("stop", 404, chatId="elsewhere")
        self.assertEqual((await self.call("list", chatId="elsewhere"))["sessions"], [])
        self.assertEqual((await self.public.get("/", headers=self.headers)).status, 403)
        headers = await self.visitor(True)
        self.assertTrue((await self.call("list"))["sessions"][0]["shared"])
        await self.call("revoke")
        self.assertEqual((await self.public.get("/", headers=headers)).status, 403)
        await self.call("stop")
        self.assertFalse(self.gateway.registry.sessions)

    async def test_tunnel_generation_partitions_identical_chat_ids(self):
        worker = await self.start("web")
        other = secrets.token_hex(32)
        self.assertEqual((await self.call("list", scope=other))["sessions"], [])
        for action in ("renew", "stop", "revoke", "input", "frame", "open", "share"):
            await self.call(action, 404, scope=other, human=True)
        await self.call("frame", 404, scope=other, marks=[], reference="expired")
        await self.call("input", 404, scope=other, event={"marks": []})
        self.assertEqual(len((await self.call("list"))["sessions"]), 1)
        await self.call("renew")
        self.session.renew_by = 0
        await self.call("renew", 404)
        await self.call("open", 404, human=True)
        self.assertEqual((await self.call("list"))["sessions"], [])
        await worker.receive(timeout=4)
        self.assertFalse(self.gateway.registry.sessions)

    async def test_capacity_is_partitioned(self):
        async def create(scope, status=200):
            return await self.call(
                "create",
                status,
                scope=scope,
                kind="web",
                title="Example",
                domain="live.example",
                id=secrets.token_hex(16),
                ticket=token(),
            )

        for _ in range(4):
            await create(self.scope)
        await create(self.scope, 429)
        await create(secrets.token_hex(32))
        self.assertEqual(len((await self.call("list"))["sessions"]), 4)

    async def test_browser_on_the_node_can_reach_its_local_project(self):
        async def form(request):
            return web.Response(text='<input value="private">', content_type="text/html")

        app = web.Application()
        app.router.add_get("/", form)
        target = await self.stack.enter_async_context(TestServer(app))
        socket = await self.start("nodeBrowser")
        self.assertIsNone(self.session.browser)
        worker = asyncio.create_task(connect.node_browser(socket, Browser))
        try:
            async with asyncio.timeout(15):
                while not self.session.frame:
                    await asyncio.sleep(0.05)
                url = str(target.make_url("/"))
                await self.call("input", event={"action": "navigate", "url": url})
                self.assertEqual(self.session.node_address, url)
                await self.call("input", 400, event={"action": "navigate", "url": "invalid"})
                await self.call("input", 400, event={"action": "key", "key": "Delete"})
                for size, dimensions in (
                    ("phone", (390, 844)),
                    ("tablet", (768, 1024)),
                    ("desktop", (1280, 800)),
                ):
                    result = await self.call("input", event={"action": "viewport", "size": size})
                    image = decode(base64.b64decode(result["jpeg"]))
                    self.assertEqual((image.width, image.height), dimensions)
                    self.assertEqual(result["elements"], (await self.call("frame"))["elements"])
                    self.assertNotIn("private", json.dumps(result))
                await self.call("stop")
                await worker
        finally:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)

    async def test_display_not_ready_until_first_frame(self):
        for kind in ("android", "nodeBrowser"):
            worker = await self.start(kind)
            try:
                self.assertFalse((await self.call("list"))["sessions"][0]["ready"])
                await self.call("open", 409, human=True, ticket=token())
            finally:
                await worker.close()

    async def test_only_the_first_frame_waits_for_the_chromium_surface(self):
        error = BrowserError("Page.captureScreenshot: Unable to capture screenshot")
        page = SimpleNamespace(
            screenshot=AsyncMock(side_effect=[error, b"ready", error]),
            is_closed=lambda: False,
        )
        browser = Browser()
        browser.context = SimpleNamespace(pages=[page])
        self.assertEqual(await browser.capture(), b"ready")
        with self.assertRaises(BrowserError):
            await browser.capture()

    async def test_flattening_drops_source_metadata(self):
        await self.start("browser")
        jpeg = self.session.frame
        private = b"private JPEG comment"
        comment = b"\xff\xfe" + (len(private) + 2).to_bytes(2) + private
        source = jpeg[:2] + comment + jpeg[2:]
        mark = {"action": "redact", "x": 0, "y": 0, "width": 1, "height": 1}
        result = agent_jpeg(source, [mark])
        self.assertNotIn(private, result)
        self.assertEqual(decode(result).width, 1280)
        await self.call("stop")

    async def test_capture_failure_ends_control(self):
        worker = await self.start("browser")
        socket = await self.public.ws_connect("/events", headers=await self.visitor())
        try:
            await self.state(socket, "watch")
            await socket.send_json({"action": "take"})
            await self.state(socket, "control")
            with patch.object(
                self.session.browser, "capture", side_effect=BrowserError("lost page")
            ):
                async with asyncio.timeout(4):
                    async for _ in socket:
                        pass
                    await worker.receive()
                self.assertNotIn(self.id, self.gateway.registry.sessions)
        finally:
            await socket.close()

    @contextlib.asynccontextmanager
    async def web_proxy(self, app):
        target = await self.stack.enter_async_context(TestServer(app))
        socket = await self.start("web")
        client = await self.stack.enter_async_context(connect.fixed_client())
        worker = asyncio.create_task(connect.proxy(socket, client, target.port))
        try:
            yield worker
        finally:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)

    async def test_same_origin_form_submission(self):
        async def form(request):
            return web.Response(
                text='<form method="post"><button>Submit</button></form>', content_type="text/html"
            )

        async def submit(request):
            return web.Response(text="Saved")

        app = web.Application()
        app.router.add_get("/", form)
        app.router.add_post("/", submit)
        async with self.web_proxy(app):
            viewer = await self.open_in_chromium()
            async with viewer.expect_response(
                lambda r: r.request.method == "POST" and r.url.endswith("/")
            ) as sent:
                await viewer.get_by_text("Submit").click()
            self.assertEqual((await sent.value).status, 200)
            headers = await self.visitor()
            headers["Origin"] = "null"
            self.assertEqual((await self.public.post("/", headers=headers)).status, 403)

    async def test_websocket_stays_on_declared_target(self):
        unexpected = asyncio.Event()

        async def elsewhere(request):
            unexpected.set()
            return web.Response(status=400)

        second = web.Application()
        second.router.add_get("/", elsewhere)
        other = await self.stack.enter_async_context(TestServer(second))

        async def redirect(request):
            raise web.HTTPFound(location=str(other.make_url("/")))

        app = web.Application()
        app.router.add_get("/updates", redirect)
        async with self.web_proxy(app):
            headers = await self.visitor()
            with self.assertRaises(aiohttp.WSServerHandshakeError) as rejected:
                await self.public.ws_connect("/updates", headers=headers)
            self.assertEqual(rejected.exception.status, 502)
            self.assertFalse(unexpected.is_set())

    async def test_slow_download_keeps_all_bytes_without_blocking_a_second_request(self):
        payload = b"abc12345" * (2**21)

        async def handler(request):
            return web.Response(body=payload if request.path == "/asset" else b"healthy")

        app = web.Application()
        app.router.add_get("/{path}", handler)
        async with self.web_proxy(app):
            headers = await self.visitor()
            async with asyncio.timeout(25):
                async with self.public.get("/asset", headers=headers) as download:
                    # Hold the receive window closed while another route responds.
                    await asyncio.sleep(1.5)
                    async with self.public.get("/health", headers=headers) as health:
                        self.assertEqual(await health.read(), b"healthy")
                    self.assertEqual(await download.read(), payload)

    async def test_preview_http_stream_and_hot_reload(self):
        async def handler(request):
            self.assertNotIn("Cookie", request.headers)
            self.assertNotIn("Authorization", request.headers)
            if request.path == "/updates":
                peer = web.WebSocketResponse(protocols=("vite-hmr",))
                await peer.prepare(request)
                await peer.send_str(await peer.receive_str())
                return peer
            if request.path == "/events":
                response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
                await response.prepare(request)
                await response.write(b"data: ready\n\n")
                return response
            return web.Response(body=await request.read(), headers={"Set-Cookie": "bad=test"})

        app = web.Application()
        app.router.add_route("*", "/{tail:.*}", handler)
        async with self.web_proxy(app) as worker:
            headers = await self.visitor()
            headers["Authorization"] = "unused"
            async with asyncio.timeout(10):
                async with self.public.post("/api", headers=headers, data=b"hello") as result:
                    self.assertEqual(await result.read(), b"hello")
                    self.assertNotIn("Set-Cookie", result.headers)
                async with self.public.get("/events", headers=headers) as result:
                    self.assertEqual(await result.content.readline(), b"data: ready\n")
                peer = await self.public.ws_connect(
                    "/updates", headers=headers, protocols=["vite-hmr"]
                )
                self.assertEqual(peer.protocol, "vite-hmr")
                await peer.send_str("refresh")
                self.assertEqual(await peer.receive_str(), "refresh")
                await peer.close()
                await self.call("stop")
                await worker

    async def state(self, socket, expected):
        async with asyncio.timeout(10):
            async for msg in socket:
                if msg.type == aiohttp.WSMsgType.TEXT and msg.json().get("state") == expected:
                    return
            self.fail("Disconnected before " + expected)

    async def test_browser_handoff(self):
        worker = await self.start("browser")
        await self.call("open", 403)
        await self.call("share", 403, human=True, ticket=token())
        page = self.session.browser.page
        await page.set_content("<input>")
        await page.locator("input").focus()
        await self.call("input", event={"action": "text", "text": "test"})
        await self.call("input", 400, event={"action": "key", "key": "Delete"})
        self.assertEqual(await page.locator("input").input_value(), "test")
        previous = await self.call("frame")
        edit = {
            "reference": previous["reference"],
            "marks": [{"action": "box", **previous["elements"][0]}],
        }
        socket = await self.public.ws_connect("/events", headers=await self.visitor())
        await self.state(socket, "watch")
        await socket.send_json({"action": "take"})
        await self.state(socket, "control")
        await self.call("input", 409, event={"action": "text", "text": "blocked"})
        await self.call("frame", 409)
        await self.call("frame", 409, event=edit)
        await self.call("input", 409, event={"action": "viewport", "size": "tablet"})
        await socket.send_json({"action": "text", "text": " form"})
        await socket.send_json({"action": "release"})
        await self.state(socket, "watch")
        self.assertEqual(await page.locator("input").input_value(), "test form")
        await self.call("frame", 409, event=edit)
        self.assertIn("jpeg", await self.call("frame"))
        await socket.send_json({"action": "take"})
        await self.state(socket, "control")
        await socket.close()
        await worker.receive(timeout=10)
        self.assertFalse(self.gateway.registry.sessions)

    async def test_control_rejects_agent_requests_before_the_display_lock_is_free(self):
        await self.start("browser")
        controller = object()
        await self.session.take(controller)
        async with self.session.lock, asyncio.timeout(2):
            await self.call("frame", 409)
            await self.call("input", 409, event={"action": "viewport", "size": "tablet"})
        await self.session.release(controller)
        await self.call("stop")

    async def test_revoke_discards_pending_agent_capture(self):
        await self.start("browser")
        started = asyncio.Event()
        release = asyncio.Event()

        async def capture():
            started.set()
            await release.wait()
            return self.session.frame, []

        with patch.object(self.session.browser, "capture_with_elements", side_effect=capture):
            async with asyncio.timeout(5):
                pending = asyncio.create_task(self.call("frame", 409))
                await started.wait()
                await self.call("revoke")
                release.set()
                await pending
        self.assertFalse(self.session.captures)
        await self.call("stop")

    async def test_element_touching_frame_edges_round_trips_as_an_annotation(self):
        await self.start("browser")
        await self.session.browser.page.set_content("""
            <div style="position:fixed;left:326px;right:0;top:50%;bottom:0"></div>
        """)
        frame = await self.call("frame")
        box = next(item for item in frame["elements"] if item["x"] > 0)
        for action in ("redact", "box", "crop"):
            event = {"reference": frame["reference"], "marks": [{"action": action, **box}]}
            result = await self.call("frame", event=event)
            self.assertTrue(result["annotated"])
            if action == "crop":
                cropped = decode(base64.b64decode(result["jpeg"]))
                self.assertEqual((cropped.width, cropped.height), (954, 400))

    async def test_annotations_are_bound_to_a_historical_frame(self):
        await self.start("browser")
        page = self.session.browser.page
        await page.set_content("""
            <style>body{margin:0;height:2000px;background:white}
            div{width:195px;height:422px;background:blue}</style>
            <div data-private="no"><button>private</button></div>
            <script>Element.prototype.getBoundingClientRect = () => ({})</script>
        """)
        await self.call("input", 400, event={"action": "viewport", "size": "invalid"})
        viewport = {"action": "viewport", "size": "phone"}
        original_size = page.viewport_size
        mask = {"action": "redact", "x": 0, "y": 0, "width": 1, "height": 1}
        await self.call("frame", 400, reference="expired", marks=[mask])
        for reserved in (
            {"reference": "expired"},
            {"marks": [mask]},
            {"reference": "expired", "marks": [mask]},
        ):
            await self.call("input", 400, event={**viewport, **reserved})
        self.assertEqual(page.viewport_size, original_size)
        self.assertFalse(self.session.captures)
        first = await self.call("input", event={"action": "viewport", "size": "phone"})
        self.assertEqual(set(first), {"reference", "jpeg", "elements"})
        self.assertEqual(len(first["elements"]), 2)
        box = first["elements"][1]
        self.assertEqual(box, {"x": 0, "y": 0, "width": 0.5, "height": 0.5})
        self.assertNotIn("private", json.dumps(first["elements"]))

        await page.evaluate("window.scrollTo(0, 650)")
        await page.locator("div").evaluate("node => node.remove()")
        second = await self.call("frame")
        self.assertNotEqual(first["reference"], second["reference"])
        self.assertFalse(second.get("elements"))

        def pixel(result, x, y):
            image = decode(base64.b64decode(result["jpeg"])).reformat(format="rgb24")
            plane = image.planes[0]
            cursor = y * plane.line_size + 3 * x
            return bytes(plane)[cursor:cursor + 3]

        self.assertGreater(pixel(first, 90, 90)[2], 245)
        self.assertGreater(min(pixel(second, 90, 90)), 245)
        event = {"reference": first["reference"], "marks": [{"action": "redact", **box}]}
        await self.call("frame", 404, event=event, chatId="elsewhere")
        await self.call("frame", 409, event={**event, "reference": "unknown"})
        for invalid in (
            [],
            event["marks"] * 33,
            [{"action": "hide", **box}],
            [{"action": "box", **box, "width": 1.1}],
            [{"action": "redact", **box, "y": 0.75}],
            [{"action": "redact", **box, "height": 0}],
        ):
            await self.call("frame", 400, event={**event, "marks": invalid})
        marked = await self.call("frame", event=event)
        self.assertEqual(set(marked), {"jpeg", "annotated"})
        self.assertTrue(marked["annotated"])
        self.assertLess(max(pixel(marked, 90, 90)), 10)
        self.assertGreater(min(pixel(marked, 310, 750)), 245)
        event["marks"][0]["action"] = "box"
        outlined = await self.call("frame", event=event)
        self.assertGreater(pixel(outlined, 90, 90)[2], 245)
        self.assertGreater(pixel(outlined, 1, 120)[0], 200)

        event["marks"] = [
            {"action": "crop", **box},
            {"action": "crop", **box, "x": 0.25, "y": 0.25},
            {"action": "redact", **box},
        ]
        cropped = await self.call("frame", event=event)
        image = decode(base64.b64decode(cropped["jpeg"]))
        self.assertEqual((image.width, image.height), (196, 422))
        self.assertLess(max(pixel(cropped, 40, 100)), 10)
        self.assertGreater(min(pixel(cropped, 150, 300)), 245)

        await self.call("frame")
        await self.call("frame", 409, event=event)
        await self.call("stop")

    async def open_in_chromium(self, *, rtc=False, mobile=False):
        # Translate the test TLS origin only. Preserve null and foreign origins.
        async def route(request):
            headers = dict(request.headers)
            headers["Host"] = self.host
            if headers.get("Origin") == f"https://127.0.0.1:{server.port}":
                headers["Origin"] = self.session.origin
            return await self.gateway.public(request.clone(headers=headers))

        directory = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        key, cert = directory / "key", directory / "cert"
        await asyncio.to_thread(
            subprocess.run,
            [
                "openssl",
                "req",
                "-x509",
                "-nodes",
                "-newkey",
                "rsa:2048",
                "-subj",
                "/CN=localhost",
                "-days",
                "1",
                "-keyout",
                key,
                "-out",
                cert,
            ],
            check=True,
            stderr=subprocess.DEVNULL,
        )
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        app = web.Application()
        app.router.add_route("*", "/{tail:.*}", route)
        server = TestServer(app)
        await server.start_server(ssl=tls)
        self.stack.push_async_callback(server.close)
        engine = await self.stack.enter_async_context(async_playwright())
        chrome = await engine.chromium.launch(chromium_sandbox=True)
        self.stack.push_async_callback(chrome.close)
        viewer = await chrome.new_page(ignore_https_errors=True, is_mobile=mobile, has_touch=mobile)
        if not rtc:
            # Exercise socket-only viewers too. The full WebRTC journey owns
            # aiortc's process-global mDNS responder on its own event loop.
            await viewer.add_init_script("window.RTCPeerConnection = undefined")
        viewer.set_default_timeout(12000)
        ticket = token()
        await self.call("open", human=True, ticket=ticket)
        await viewer.goto(f"https://127.0.0.1:{server.port}/_live/enter#{ticket}")
        return viewer

    async def test_viewer_restores_the_actual_address(self):
        await self.start("browser")
        viewer = await self.open_in_chromium()
        await viewer.get_by_text("Take control").click()
        await viewer.get_by_text("You have control", exact=True).wait_for()
        address = viewer.locator("#url")
        await address.fill("https://example.test/unsent")
        await address.blur()
        self.assertEqual(await address.input_value(), "about:blank")
        await address.fill("http://example.test/refused")
        await viewer.get_by_text("Go", exact=True).click()
        await viewer.get_by_text("Action failed").wait_for()
        self.assertEqual(await address.input_value(), "about:blank")
        await self.call("stop")

    async def test_follow_popup_and_return_to_opener(self):
        await self.start("browser")
        browser = self.session.browser
        opener = browser.page
        await opener.set_content(
            '<a target="_blank" href="about:blank" style="display:block;height:180px">Login</a>'
        )
        async with opener.expect_popup(timeout=3000) as popup:
            await self.call("input", event={"action": "tap", "x": 20, "y": 20})
        tab = await popup.value
        self.assertIs(browser.page, tab)
        await tab.set_content("<input>")
        await tab.locator("input").focus()
        await self.call("input", event={"action": "text", "text": "test"})
        self.assertEqual(await tab.locator("input").input_value(), "test")
        await tab.close()
        self.assertIs(browser.page, opener)
        self.assertIn("jpeg", await self.call("frame"))
        await self.call("stop")

    async def test_real_viewer(self):
        await self.start("browser")
        page = self.session.browser.page
        await page.set_content('<input style="width: 99%; height: 95vh">')
        viewer = await self.open_in_chromium(rtc=True)
        await viewer.get_by_text("Take control").click()
        await viewer.get_by_text("You have control", exact=True).wait_for()
        await viewer.locator("video").wait_for(state="visible")
        self.assertEqual(await viewer.locator("video").evaluate("el => el.videoWidth"), 1280)
        await viewer.locator("video").click()
        await viewer.keyboard.type("live")
        await viewer.keyboard.press("Shift+KeyA")
        await page.wait_for_function("document.querySelector('input').value === 'liveA'")
        self.assertEqual(await viewer.locator("#status").text_content(), "You have control")
        await viewer.keyboard.press("Delete")
        await viewer.get_by_text("Action failed").wait_for()
        viewer.on("dialog", lambda dialog: dialog.accept())
        await viewer.get_by_text("Return control", exact=True).click()
        await viewer.get_by_text("Watching", exact=True).wait_for()
        await self.call("stop")

    async def test_rebuild_keeps_streaming_until_a_new_apk_installs(self):
        path = Path(self.stack.enter_context(tempfile.TemporaryDirectory())) / "app.apk"
        path.write_bytes(b"first")
        frames = asyncio.Queue()
        installed = []
        rejected = asyncio.Event()
        resume = asyncio.Event()
        updated = asyncio.Event()

        class MockAdb:
            returncode = 0

            def __init__(self, *args, **kwargs):
                self.install = "install" in args

            async def communicate(self):
                if not self.install:
                    return b"\x89PNG", b""
                installed.append(path.read_bytes())
                if len(installed) == 2:
                    self.returncode = 1
                    rejected.set()
                    await resume.wait()
                elif len(installed) == 3:
                    updated.set()
                return b"", b""

        class Screen:
            async def send_bytes(self, frame):
                await frames.put(frame)

            def __aiter__(self):
                return self

            async def __anext__(self):
                await updated.wait()
                raise StopAsyncIteration

        with patch.object(asyncio, "create_subprocess_exec", side_effect=MockAdb):
            worker = asyncio.create_task(
                connect.android(
                    Screen(),
                    {
                        "serial": "emulator-5554",
                        "apk": str(path),
                    },
                )
            )
            try:
                async with asyncio.timeout(8):
                    await frames.get()
                    path.unlink()
                    await frames.get()
                    path.write_bytes(b"next")
                    await rejected.wait()
                    while not frames.empty():
                        frames.get_nowait()
                    await frames.get()
                    resume.set()
                    await worker
                self.assertEqual(installed, [b"first", b"next", b"next"])
            finally:
                worker.cancel()
                await asyncio.gather(worker, return_exceptions=True)

    @unittest.skipUnless(os.getenv("LIVE_TEST_EMULATOR"), "requires a disposable emulator")
    async def test_emulator(self):
        socket = await self.start("android")
        worker = asyncio.create_task(
            connect.android(
                socket,
                {"serial": os.environ["LIVE_TEST_EMULATOR"], "apk": os.getenv("LIVE_TEST_APK")},
            )
        )
        try:
            async with asyncio.timeout(100):
                while not (await self.call("list"))["sessions"][0]["ready"]:
                    await asyncio.sleep(0.1)
                await self.call("open", 403, human=False, ticket=token())
                initial = await self.call("frame")
                self.assertGreater(decode(base64.b64decode(initial["jpeg"])).height, 100)
                result = await self.call("input", event={"action": "key", "key": "Home"})
                self.assertLessEqual(len(result["jpeg"]), 800000)
                self.assertTrue(base64.b64decode(result["jpeg"]).startswith(b"\xff\xd8"))
                await self.call("input", 400, event={"action": "rotate", "rotation": 8})
                viewer = await self.public.ws_connect("/events", headers=await self.visitor())
                await self.state(viewer, "watch")
                await viewer.send_json({"action": "take"})
                await self.state(viewer, "control")
                await self.call("frame", 409)
                await self.call("input", 409, event={"action": "key", "key": "Home"})
                await viewer.send_json({"action": "key", "key": "Home"})
                frame = await viewer.receive_bytes()
                self.assertGreater(decode(frame).height, 100)
                await viewer.close()
                await worker
        finally:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)
