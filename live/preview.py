"""One fixed loopback origin per supervised job. No shared HTTP cookie jar."""

import asyncio
import base64
import secrets

from aiohttp import WSMsgType, web

# Keep credentials, hop headers and gateway cookies out of the application.
REQUEST = {
    "accept",
    "accept-language",
    "content-type",
    "range",
    "if-none-match",
    "if-modified-since",
    "last-event-id",
    "user-agent",
    "origin",
}
RESPONSE = {
    "content-type",
    "content-range",
    "accept-ranges",
    "etag",
    "last-modified",
    "content-encoding",
    "content-disposition",
    "location",
    "vary",
}


async def websocket(request, first, receive, send):
    protocol = first.get("protocol")
    socket = web.WebSocketResponse(protocols=[protocol] if protocol else [], max_msg_size=2**20)

    await socket.prepare(request)

    async def upload():
        async for message in socket:
            if message.type == WSMsgType.TEXT:
                await send(text=message.data)
            elif message.type == WSMsgType.BINARY:
                await send(data=base64.b64encode(message.data).decode())

    async def download():
        while True:
            message = await receive()
            if "text" in message:
                await socket.send_str(message["text"])
            elif "data" in message:
                await socket.send_bytes(base64.b64decode(message["data"]))
            else:
                return
            await send(credit=True)

    tasks = [asyncio.create_task(action()) for action in (upload, download)]
    try:
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        await socket.close()
    return socket


async def preview(request, session, expiry):
    protocols = [
        x.strip() for x in request.headers.get("Sec-WebSocket-Protocol", "").split(",") if x
    ]
    upgrade = web.WebSocketResponse(protocols=protocols).can_prepare(request).ok
    origin = request.headers.get("Origin")
    if (
        upgrade or request.method not in {"GET", "HEAD", "OPTIONS"} or origin
    ) and origin != session.origin:
        raise web.HTTPForbidden()
    if request.headers.get("Sec-Fetch-Site") not in {None, "same-origin", "none"}:
        raise web.HTTPForbidden()
    if request.method not in {"GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"}:
        raise web.HTTPForbidden()
    if len(session.streams) >= 24:
        raise web.HTTPTooManyRequests()

    key = secrets.token_hex(12)
    queue = asyncio.Queue(32)
    task = asyncio.current_task()
    session.streams[key] = (task, queue)

    async def send(**fields):
        await session.worker.send_json(dict(id=key, **fields))

    async def receive():
        item = await queue.get()
        if item.get("error"):
            raise web.HTTPBadGateway()
        return item

    try:
        async with asyncio.timeout_at(expiry):
            await send(
                method="WS" if upgrade else request.method,
                path=request.raw_path,
                headers={k: v for k, v in request.headers.items() if k.lower() in REQUEST},
                protocols=protocols,
                body=base64.b64encode(await request.read()).decode(),
            )
            first = await asyncio.wait_for(receive(), 30)
            if upgrade:
                if first.get("status") != 101:
                    raise web.HTTPBadGateway()
                return await websocket(request, first, receive, send)

            if not 200 <= first.get("status", 0) <= 599:
                raise web.HTTPBadGateway()
            response = web.StreamResponse(status=first["status"])
            for name, value in first["headers"]:
                if name.lower() in RESPONSE and "\n" not in value and "\r" not in value:
                    response.headers[name] = value
            response.headers["Cache-Control"] = "no-store"
            # Chromium needs the same-origin referrer policy to retain the
            # Origin on HTML form POSTs. Foreign destinations get no referrer.
            response.headers["Referrer-Policy"] = "same-origin"
            response.headers["X-Content-Type-Options"] = "nosniff"
            response.headers["Content-Security-Policy"] = (
                "frame-ancestors 'none'; worker-src 'none'"
            )
            response.headers["X-Accel-Buffering"] = "no"
            await response.prepare(request)
            while True:
                chunk = await receive()
                if chunk.get("end"):
                    return response
                await response.write(base64.b64decode(chunk["data"]))
                await send(credit=True)
    finally:
        session.streams.pop(key, None)
        if session.worker and not session.worker.closed:
            await send(end=True)
