"""Browser control and optional WebRTC video. Input always uses the revocable socket."""

import asyncio
import io
import math
from fractions import Fraction

import av
from aiortc import (
    RTCConfiguration,
    RTCPeerConnection,
    RTCSessionDescription,
    VideoStreamTrack,
)


def decode(data):
    with av.open(io.BytesIO(data), format="image2pipe") as stream:
        return next(stream.decode(video=0))


# Both MCP transports duplicate the base64 JPEG in text and structured data.
# Reserve headroom for the rest of the 1 MiB result envelope.
MAX_AGENT_JPEG = 360_000


def rectangle(value):
    if not isinstance(value, dict):
        raise ValueError("Expected rectangle")
    keys = ("x", "y", "width", "height")
    if not all(type(value.get(k)) in (int, float) and 0 <= value[k] <= 1 for k in keys):
        raise ValueError("Invalid coordinates")
    x, y, width, height = (value[k] for k in keys)
    if width <= 0 or height <= 0 or x + width > 1.000001 or y + height > 1.000001:
        raise ValueError("Rectangle outside frame")
    return {k: value[k] for k in keys}


def element_boxes(elements):
    """Keep only bounded screen geometry from the untrusted node."""
    if not isinstance(elements, list):
        raise ValueError("Invalid elements")
    boxes = []
    for item in elements[:160]:
        bounds = rectangle(item)
        # Quantize edges together. Rounding position and size independently
        # can move a flush edge outside the frame when a client reuses it.
        x = round(bounds["x"], 6)
        y = round(bounds["y"], 6)
        right = min(1, round(bounds["x"] + bounds["width"], 6))
        bottom = min(1, round(bounds["y"] + bounds["height"], 6))
        box = {"x": x, "y": y, "width": round(right - x, 6), "height": round(bottom - y, 6)}
        if box["width"] > 0 and box["height"] > 0:
            boxes.append(box)
    return sorted(boxes, key=lambda b: b["width"] * b["height"])


def copy_pixels(frame, left, top, width, height):
    rgb = av.VideoFrame(width, height, "rgb24")
    source = frame.reformat(format="rgb24").planes[0]
    original = memoryview(source)
    target = rgb.planes[0]
    pixels = memoryview(target)
    for row in range(height):
        start = row * target.line_size
        offset = (row + top) * source.line_size + left * 3
        pixels[start:start + width * 3] = original[offset:offset + width * 3]
    return rgb


def flatten(frame, marks):
    """Paint into fresh RGB pixels. No source metadata or editable layers survive."""
    if not isinstance(marks, list) or not 1 <= len(marks) <= 32:
        raise ValueError("Expected 1 to 32 annotations")
    width, height = frame.width, frame.height
    rgb = copy_pixels(frame, 0, 0, width, height)
    target = rgb.planes[0]
    pixels = memoryview(target)
    crop = None

    for mark in marks:
        bounds = rectangle(mark)
        if mark.get("action") not in ("box", "redact", "crop"):
            raise ValueError("Unsupported annotation")
        # Round outwards to cover every selected pixel.
        left = math.floor(bounds["x"] * width)
        top = math.floor(bounds["y"] * height)
        right = min(width, math.ceil((bounds["x"] + bounds["width"]) * width))
        bottom = min(height, math.ceil((bounds["y"] + bounds["height"]) * height))
        if right <= left or bottom <= top:
            raise ValueError("Empty annotation")
        if mark["action"] == "crop":
            # Keep all marks in original coordinates until the last crop.
            crop = (left, top, right - left, bottom - top)
            continue
        redact = mark["action"] == "redact"
        color = b"\x00\x00\x00" if redact else b"\xff\x25\x25"
        line = color * (right - left)
        for row in range(top, bottom):
            start = row * target.line_size + left * 3
            end = start + len(line)
            if redact or len(line) <= 18 or row < top + 3 or row >= bottom - 3:
                pixels[start:end] = line
            else:
                pixels[start:start + 9] = pixels[end - 9:end] = color * 3
    return copy_pixels(rgb, *crop) if crop else rgb


def agent_jpeg(data, marks=None):
    if marks is None and data.startswith(b"\xff\xd8") and len(data) <= MAX_AGENT_JPEG:
        return data
    with av.open(io.BytesIO(data), format="image2pipe") as stream:
        video = stream.streams.video[0]
        width, height = video.codec_context.width, video.codec_context.height
        if not (0 < width <= 8192 and 0 < height <= 8192 and width * height <= 8_388_608):
            raise ValueError("Unsupported screen resolution")
        frame = next(stream.decode(video=0))
    if marks is not None:
        frame = flatten(frame, marks)
        width, height = frame.width, frame.height

    # Never change tap coordinates. For very noisy screens smooth fine detail
    # before the last encode instead of returning a truncated image.
    for quality, divisor in ((4, 1), (14, 1), (31, 1), (25, 2), (31, 4), (31, 8)):
        source = frame
        if divisor > 1:
            source = frame.reformat(
                width=max(1, width // divisor), height=max(1, height // divisor)
            )
        codec = av.CodecContext.create("mjpeg", "w")
        codec.width = width
        codec.height = height
        codec.pix_fmt = "yuvj420p"
        codec.time_base = Fraction(1, 1)
        codec.qmin = codec.qmax = quality
        source = source.reformat(width=width, height=height, format=codec.pix_fmt)
        jpeg = bytes(codec.encode(source)[0])
        if len(jpeg) <= MAX_AGENT_JPEG:
            return jpeg
    raise ValueError("Snapshot exceeds the frame budget")


class ScreenTrack(VideoStreamTrack):
    def __init__(self, session):
        super().__init__()
        self.session = session
        self.last = None

    async def recv(self):
        while self.session.frame is self.last:
            await asyncio.sleep(0.04)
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
