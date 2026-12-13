"""Embedded in a supervised job. No inbound listener or manager credentials."""
import asyncio
import base64
import json
import os
import re
import sys

import aiohttp
from yarl import URL


async def android(ws, config):
    # Never select an attached phone, or an arbitrary adb target.
    serial = config["serial"]
    if not re.fullmatch(r"emulator-[0-9]{4,5}", serial):
        raise ValueError("Expected an emulator serial")

    async def adb(*args, timeout=6):
        proc = await asyncio.create_subprocess_exec(
            "adb", "-s", serial, *args, stdout=-1, stderr=-3)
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

    async def screen():
        revision = None
        while True:
            if apk := config.get("apk"):
                modified = os.stat(apk).st_mtime_ns
                if modified != revision:
                    await adb("install", "-r", os.path.abspath(apk), timeout=90)
                    revision = modified
            data = await adb("exec-out", "screencap", "-p")
            if not data.startswith(b"\x89PNG") or len(data) > 8_000_000:
                raise RuntimeError("Invalid emulator frame")
            await ws.send_bytes(data)
            await asyncio.sleep(.15)

    async def input_events():
        async for message in ws:
            event = message.json()
            action = event["action"]
            if action == "tap":
                await adb("shell", "input", "tap", str(int(event["x"])), str(int(event["y"])))
            elif action == "swipe":
                await adb("shell", "input", "swipe",
                          *(str(int(event[k])) for k in ("x", "y", "endX", "endY")), "280")
            elif action == "text" and re.fullmatch(r"[a-zA-Z0-9 ._@+-]{1,256}", event["text"]):
                await adb("shell", "input", "text", event["text"].replace(" ", "%s"))
            elif action == "key":
                key = {"Back": "4", "Home": "3", "Enter": "66", "Backspace": "67",
                       "Tab": "61", "Recents": "187"}.get(event["key"])
                if key:
                    await adb("shell", "input", "keyevent", key)
            elif action == "rotate":
                await adb("shell", "settings", "put", "system", "accelerometer_rotation", "0")
                await adb("shell", "settings", "put", "system", "user_rotation", str(int(event["rotation"]) % 4))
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

    async with asyncio.TaskGroup() as group:
        frames = group.create_task(screen())
        await input_events()
        frames.cancel()


async def proxy(ws, client, port):
    # The origin never comes from an HTTP request or a redirect.
    base = f"http://127.0.0.1:{port}"
    requests = {}

    async def exchange(item, queue):
        key = item["id"]

        async def send(**fields):
            await ws.send_json(dict(id=key, **fields))

        try:
            path = item["path"]
            if not path.startswith("/") or path.startswith("//") or "\\" in path:
                raise ValueError("Invalid path")
            target = URL(base + path, encoded=True)
            headers = item["headers"]
            if item["method"] == "WS":
                async with client.ws_connect(target, headers=headers,
                                             protocols=item["protocols"],
                                             max_msg_size=2**20) as peer:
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
            async with client.request(item["method"], target, headers=headers,
                                      data=base64.b64decode(item["body"]),
                                      allow_redirects=False) as response:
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
                requests[key] = (group.create_task(exchange(item, queue)), queue)
            elif key in requests:
                task, queue = requests[key]
                if "end" in item or queue.full():
                    task.cancel()
                else:
                    queue.put_nowait(item)
        for task, _ in requests.values():
            task.cancel()


async def node_browser(ws, browser_factory):
    async with browser_factory(allow_local=True) as browser:
        address = None
        pending = asyncio.create_task(ws.receive())
        try:
            while not ws.closed:
                done, _ = await asyncio.wait([pending], timeout=.2)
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
                        await browser.dispatch(command["event"])
                    except Exception:
                        failed = True

                await ws.send_bytes(await browser.capture())
                if address != browser.page.url or reference:
                    address = browser.page.url
                    await ws.send_json(dict(address=address, reference=reference, failed=failed))
        finally:
            pending.cancel()
            await asyncio.gather(pending, return_exceptions=True)


async def main(config):
    timeout = aiohttp.ClientTimeout(total=None, sock_connect=10)
    async with aiohttp.ClientSession(cookie_jar=aiohttp.DummyCookieJar(), timeout=timeout,
                                     auto_decompress=False) as client:
        async with client.ws_connect(config["endpoint"], heartbeat=20, max_msg_size=8_000_000,
                                     headers={"Authorization": "Bearer " + config["ticket"]}) as ws:
            if config["kind"] == "web":
                await proxy(ws, client, int(config["port"]))
            elif config["kind"] == "android":
                await android(ws, config)
            elif config["kind"] == "nodeBrowser":
                # The manager prepends the same browser implementation used by Live.
                await node_browser(ws, Browser)
            else:
                # The private browser runs on the isolated Live host. Its lifetime
                # is still coupled to this job and the originating environment.
                async for _ in ws:
                    pass


if __name__ == "__main__":
    try:
        asyncio.run(main(json.loads(base64.b64decode(sys.stdin.read()))))
    except Exception:
        sys.exit("Live disconnected. Check the target, adb or gateway configuration.")
