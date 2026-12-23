"""Test MatrixRTC access control and three simultaneous LiveKit participants."""
import asyncio
import secrets
import sys
from getpass import getpass

from livekit import rtc
from smoke import base, client, login, request


def authorize(accounts):
    (first, _), (second, bob), (third, charlie) = accounts
    room = request(first.post, client+"createRoom", json={"invite": [bob, charlie]})["room_id"]
    join = client+"rooms/"+room+"/join"
    request(second.post, join, json={})
    endpoint = base+"client/v1/rtc/"
    transports = request(first.get, endpoint+"transports")["transports"]
    url = next(t["url"] for t in transports if t["type"] == "m.livekit")

    def token(session):
        return session.post(endpoint+"livekit/get_token", timeout=30, json={
            "url": url, "room_id": room, "slot_id": "m.call#ROOM",
            "member_id": secrets.token_hex(12)
        })

    denied = token(third)
    assert denied.status_code == 403, (denied.status_code, denied.text[:200])
    request(third.post, join, json={})
    tokens = []
    for session, _ in accounts:
        result = token(session)
        if not result.ok:
            raise RuntimeError((result.status_code, result.text[:250]))
        tokens.append(result.json()["jwt"])
    print("PASS membership gate and three MatrixRTC tokens")
    return url, tokens


async def conference(url, tokens):
    rooms = [rtc.Room() for _ in tokens]
    received = set()
    tasks = []
    sources = []

    async def consume(index, track, participant):
        stream = (rtc.AudioStream if track.kind == rtc.TrackKind.KIND_AUDIO
                  else rtc.VideoStream)(track)
        try:
            async for event in stream:
                if event.frame:
                    received.add((index, participant.identity, track.kind))
                    return
        finally:
            await stream.aclose()

    def subscribe(index):
        def handler(track, publication, participant):
            tasks.append(asyncio.create_task(consume(index, track, participant)))
        return handler

    try:
        for i, (room, jwt) in enumerate(zip(rooms, tokens)):
            room.on("track_subscribed", subscribe(i))
            await room.connect(url, jwt)
        for room in rooms:
            audio = rtc.AudioSource(48000, 1)
            video = rtc.VideoSource(160, 120)
            sources.append((audio, video))
            await room.local_participant.publish_track(
                rtc.LocalAudioTrack.create_audio_track("audio", audio))
            await room.local_participant.publish_track(
                rtc.LocalVideoTrack.create_video_track("video", video))
        for _ in range(400):
            for audio, video in sources:
                await audio.capture_frame(rtc.AudioFrame.create(48000, 1, 960))
                video.capture_frame(rtc.VideoFrame(160, 120, rtc.VideoBufferType.RGBA,
                                                    bytes(160*120*4)))
            if len(received) == 12:
                print("PASS all three participants received both other audio and video streams")
                return
            await asyncio.sleep(0.025)
        raise RuntimeError(f"Received {len(received)}/12 remote streams")
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        for room in rooms:
            await room.disconnect()


def main():
    if len(sys.argv) != 5:
        sys.exit("Usage: python group_smoke.py BASE_URL USER1 USER2 USER3")
    accounts = [login(name, getpass(name+" password: ")) for name in sys.argv[2:]]
    asyncio.run(asyncio.wait_for(conference(*authorize(accounts)), 90))


if __name__ == "__main__":
    main()
