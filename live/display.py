"""Browser control and optional WebRTC video. Input always uses the revocable socket."""

import asyncio
import io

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
