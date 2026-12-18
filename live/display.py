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


# Both MCP transports duplicate the base64 JPEG in text and structured data.
# Reserve headroom for the rest of the 1 MiB result envelope.
MAX_AGENT_JPEG = 360_000


def agent_jpeg(data):
    if data.startswith(b"\xff\xd8") and len(data) <= MAX_AGENT_JPEG:
        return data
    with av.open(io.BytesIO(data), format="image2pipe") as stream:
        video = stream.streams.video[0]
        width, height = video.width, video.height
        if not (0 < width <= 8192 and 0 < height <= 8192 and width * height <= 8_388_608):
            raise ValueError("Unsupported screen resolution")
        frame = next(stream.decode(video=0))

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
