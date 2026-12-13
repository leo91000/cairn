"""Browser control and optional WebRTC video. Input always uses the revocable socket."""

import asyncio
import io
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


def emulator_jpeg(data):
    # Preserve the input coordinate system when converting adb's PNG frames.
    if len(data) < 24 or data[12:16] != b"IHDR":
        raise ValueError("Invalid emulator image")
    width, height = (int.from_bytes(data[i : i + 4], "big") for i in (16, 20))
    if not (0 < width <= 8192 and 0 < height <= 8192 and width * height <= 8_388_608):
        raise ValueError("Unsupported emulator resolution")
    frame = decode(data)
    for quality in (4, 12, 24, 31):
        codec = av.CodecContext.create("mjpeg", "w")
        codec.width = width
        codec.height = height
        codec.pix_fmt = "yuvj420p"
        codec.time_base = Fraction(1, 1)
        codec.qmin = codec.qmax = quality
        jpeg = bytes(codec.encode(frame)[0])
        if len(jpeg) <= 600000:
            return jpeg
    raise ValueError("Emulator snapshot exceeds the frame budget")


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
