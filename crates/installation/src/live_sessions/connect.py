"""Embedded in a supervised job. No inbound listener or manager credentials."""

import asyncio
import base64
import json
import os
import re
import sys

import aiohttp
from yarl import URL


def apk_revision(path):
    try:
        info = os.stat(path)
    except FileNotFoundError:
        return None
    return info.st_ino, info.st_size, info.st_mtime_ns


async def watch_apk(path, adb, installed):
    # Gradle may remove the file and write its replacement in several steps.
    # Require two identical observations. A failed revision gets three tries.
    previous = applied = None
    attempts = 0
    while True:
        revision = apk_revision(path)
        if revision != previous:
            attempts = 0
        elif revision and revision != applied and attempts < 3:
            attempts += 1
            try:
                await adb("install", "-r", path, timeout=90)
            except (RuntimeError, TimeoutError):
                if attempts == 3:
                    if not installed.is_set():
                        raise
                    print("Live APK update failed. Waiting for the next build.", file=sys.stderr)
            else:
                installed.set()
                applied = revision
        previous = revision
        await asyncio.sleep(0.5)


async def android(ws, config):
    # Never select an attached phone, or an arbitrary adb target.
    serial = config["serial"]
    if not re.fullmatch(r"emulator-[0-9]{4,5}", serial):
        raise ValueError("Expected an emulator serial")

    async def adb(*args, timeout=6):
        proc = await asyncio.create_subprocess_exec(
            "adb", "-s", serial, *args, stdout=-1, stderr=-3
        )
        try:
            async with asyncio.timeout(timeout):
                result, _ = await proc.communicate()
                if proc.returncode:
                    raise RuntimeError("Emulator command failed")
                return result
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()

    frame_lock = asyncio.Lock()

    async def capture():
        data = await adb("exec-out", "screencap", "-p")
        if not data.startswith(b"\x89PNG") or len(data) > 8_000_000:
            raise RuntimeError("Invalid emulator frame")
        await ws.send_bytes(data)

    async def screen():
        while True:
            async with frame_lock:
                await capture()
            await asyncio.sleep(0.15)

    async def dispatch(event):
        action = event["action"]
        if action == "tap":
            await adb("shell", "input", "tap", str(int(event["x"])), str(int(event["y"])))
        elif action == "swipe":
            await adb(
                "shell",
                "input",
                "swipe",
                *(str(int(event[k])) for k in ("x", "y", "endX", "endY")),
                "280",
            )
        elif action == "text" and re.fullmatch(r"[a-zA-Z0-9 ._@+-]{1,256}", event["text"]):
            await adb("shell", "input", "text", event["text"].replace(" ", "%s"))
        elif action == "key":
            key = {
                "Back": "4",
                "Home": "3",
                "Enter": "66",
                "Backspace": "67",
                "Tab": "61",
                "Recents": "187",
            }.get(event["key"])
            if key:
                await adb("shell", "input", "keyevent", key)
        elif action == "rotate":
            await adb("shell", "settings", "put", "system", "accelerometer_rotation", "0")
            await adb(
                "shell",
                "settings",
                "put",
                "system",
                "user_rotation",
                str(int(event["rotation"]) % 4),
            )
        elif action == "resolution":
            size = event["size"]
            if size in ("720x1280", "1080x1920", "reset"):
                await adb("shell", "wm", "size", size)
        elif action == "location":
            lat, lon = float(event["lat"]), float(event["lon"])
            if -90 <= lat <= 90 and -180 <= lon <= 180:
                await adb("emu", "geo", "fix", str(lon), str(lat))
        elif action == "dark":
            await adb("shell", "cmd", "uimode", "night", "yes" if event["enabled"] else "no")

    async def input_events():
        async for message in ws:
            command = message.json()
            failed = False
            async with frame_lock:
                try:
                    await dispatch(command["event"])
                    await capture()
                except (RuntimeError, TimeoutError, ValueError, KeyError):
                    failed = True
                await ws.send_json({"reference": command["reference"], "failed": failed})

    async with asyncio.TaskGroup() as group:
        tasks = []
        installed = asyncio.Event()
        if apk := config.get("apk"):
            tasks.append(group.create_task(watch_apk(os.path.abspath(apk), adb, installed)))
        else:
            installed.set()

        async def stream():
            async with asyncio.timeout(100):
                await installed.wait()
            await screen()

        tasks.append(group.create_task(stream()))
        await input_events()
        for task in tasks:
            task.cancel()


def fixed_client():
    # aiohttp follows redirects even during a WebSocket handshake. Neither
    # a project nor the public ingress can choose another destination.
    async def reject_redirect(session, context, params):
        raise aiohttp.ClientError("Live endpoints must not redirect")

    trace = aiohttp.TraceConfig()
    trace.on_request_redirect.append(reject_redirect)
    return aiohttp.ClientSession(
        cookie_jar=aiohttp.DummyCookieJar(),
        auto_decompress=False,
        timeout=aiohttp.ClientTimeout(total=None, sock_connect=10),
        trace_configs=[trace],
    )


async def proxy(ws, client, port):
    # The origin never comes from an HTTP request or a redirect.
    base = f"http://127.0.0.1:{port}"
    requests = {}

    async def exchange(item, queue, window):
        key = item["id"]

        async def send(**fields):
            # Credit is per request. A stalled mobile download must not fill
            # the shared worker socket or block other requests.
            if "data" in fields or "text" in fields:
                await window.acquire()
            await ws.send_json(dict(id=key, **fields))

        try:
            path = item["path"]
            if not path.startswith("/") or path.startswith("//") or "\\" in path:
                raise ValueError("Invalid path")
            target = URL(base + path, encoded=True)
            headers = item["headers"]
            if item["method"] == "WS":
                async with client.ws_connect(
                    target, headers=headers, protocols=item["protocols"], max_msg_size=2**20
                ) as peer:
                    await send(status=101, protocol=peer.protocol)

                    async def forward():
                        while True:
                            msg = await queue.get()
                            if "text" in msg:
                                await peer.send_str(msg["text"])
                            else:
                                await peer.send_bytes(base64.b64decode(msg["data"]))

                    async with asyncio.TaskGroup() as group:
                        relay = group.create_task(forward())
                        async for msg in peer:
                            if msg.type == aiohttp.WSMsgType.TEXT:
                                await send(text=msg.data)
                            elif msg.type == aiohttp.WSMsgType.BINARY:
                                await send(data=base64.b64encode(msg.data).decode())
                        relay.cancel()
                return
            async with client.request(
                item["method"],
                target,
                headers=headers,
                data=base64.b64decode(item["body"]),
                allow_redirects=False,
            ) as response:
                await send(status=response.status, headers=list(response.headers.items()))
                async for chunk in response.content.iter_chunked(65536):
                    await send(data=base64.b64encode(chunk).decode())
        except (ValueError, KeyError, TimeoutError, aiohttp.ClientError, ExceptionGroup):
            await send(error=True)
        finally:
            requests.pop(key, None)
            if not ws.closed:
                await send(end=True)

    async with asyncio.TaskGroup() as group:
        async for message in ws:
            item = message.json()
            key = item["id"]
            if "method" in item and len(requests) < 32:
                queue = asyncio.Queue(16)
                window = asyncio.BoundedSemaphore(4 if item["method"] == "WS" else 16)
                requests[key] = (group.create_task(exchange(item, queue, window)), queue, window)
            elif key in requests:
                task, queue, window = requests[key]
                if item.get("credit"):
                    window.release()
                elif "end" in item or queue.full():
                    task.cancel()
                else:
                    queue.put_nowait(item)
        for task, _, _ in requests.values():
            task.cancel()


async def node_browser(ws, browser_factory):
    from playwright.async_api import Error as BrowserError
    from playwright.async_api import TimeoutError as BrowserTimeout

    async with browser_factory(allow_local=True) as browser:
        address = None
        pending = asyncio.create_task(ws.receive())
        try:
            while not ws.closed:
                done, _ = await asyncio.wait([pending], timeout=0.2)
                reference = None
                failed = False
                if done:
                    message = pending.result()
                    if message.type != aiohttp.WSMsgType.TEXT:
                        return
                    pending = asyncio.create_task(ws.receive())
                    command = message.json()
                    reference = command["reference"]
                    try:
                        if command["event"]["action"] != "snapshot":
                            await browser.dispatch(command["event"])
                    except (BrowserTimeout, TimeoutError):
                        # A late commit can still change the page. Never send
                        # a normal acknowledgement, even to an older relay.
                        await ws.send_json({"timedOut": reference})
                        return
                    except (BrowserError, KeyError, TypeError, ValueError):
                        failed = True

                # Only collect geometry for an explicit snapshot request. Keep
                # it paired with the image immediately preceding the acknowledgement.
                if reference and command.get("includeElements") and not failed:
                    frame, elements = await browser.capture_with_elements()
                else:
                    frame, elements = await browser.capture(), []
                await ws.send_bytes(frame)
                if address != browser.page.url or reference:
                    address = browser.page.url
                    await ws.send_json(
                        {
                            "address": address,
                            "reference": reference,
                            "failed": failed,
                            "settled": True,
                            "supportsElements": True,
                            "elements": elements,
                        }
                    )
        finally:
            pending.cancel()
            await asyncio.gather(pending, return_exceptions=True)


async def main(config, browser_factory):
    async with (
        fixed_client() as client,
        client.ws_connect(
            config["endpoint"],
            heartbeat=20,
            max_msg_size=8_000_000,
            headers={"Authorization": "Bearer " + config["ticket"]},
        ) as ws,
    ):
        if config["kind"] == "web":
            await proxy(ws, client, int(config["port"]))
        elif config["kind"] == "android":
            await android(ws, config)
        elif config["kind"] == "nodeBrowser":
            await node_browser(ws, browser_factory)
        else:
            # The private browser runs on the isolated Live host. Its lifetime
            # is still coupled to this job and the originating environment.
            async for _ in ws:
                pass


def run(browser_factory=None):
    try:
        config = json.loads(base64.b64decode(sys.stdin.read()))
        asyncio.run(main(config, browser_factory))
    # This process boundary must redact even unexpected third-party errors.
    except Exception as error:  # noqa: BLE001
        raise SystemExit(
            f"Live disconnected ({type(error).__name__}). Check the target, adb or gateway."
        ) from None
