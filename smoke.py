"""Integration test for a disposable deployment with two ordinary users."""
from getpass import getpass
import asyncio
import secrets
import sys
import requests
from aiortc import (AudioStreamTrack, VideoStreamTrack, RTCPeerConnection,
                    RTCConfiguration, RTCIceServer, RTCSessionDescription)

base = (sys.argv[1] if len(sys.argv) > 1 else '').rstrip('/') + '/_matrix/'
client = base + 'client/v3/'

def request(method, url, **kwargs):
    response = method(url, timeout=15, **kwargs)
    response.raise_for_status()
    return response.json()

def login(name, password):
    session = requests.Session()
    data = request(session.post, client+'login', json={
        'type':'m.login.password', 'identifier':{'type':'m.id.user','user':name},
        'password':password})
    session.headers['Authorization'] = 'Bearer '+data['access_token']
    return session, data['user_id']

async def call(a, b, exchange):
    peers = []
    try:
        for user in (a,b):
            turn = request(user.get, client+'voip/turnServer')
            ice = RTCIceServer(turn['uris'][0], turn['username'], turn['password'])
            pc = RTCPeerConnection(RTCConfiguration([ice]))
            peers.append(pc)
            pc.addTrack(AudioStreamTrack())
            pc.addTrack(VideoStreamTrack())
        first, second = peers
        for sender, receiver, kind, event in [
            (first,second,'offer','invite'), (second,first,'answer','answer')]:
            desc = await (sender.createOffer() if kind=='offer' else sender.createAnswer())
            await sender.setLocalDescription(desc)
            lines = sender.localDescription.sdp.split('\r\n')
            sdp = '\r\n'.join(line for line in lines if not line.startswith('a=candidate:')
                              or ' typ relay ' in line)
            assert ' typ relay ' in sdp
            content = {'version':0,'call_id':'test','lifetime':60000,
                       kind:{'type':kind,'sdp':sdp}}
            remote = exchange(a if sender is first else b,'m.call.'+event,content)
            await receiver.setRemoteDescription(RTCSessionDescription(**remote[kind]))
        async def receive(track):
            for _ in range(3):
                await track.recv()
            return track.kind
        for pc in peers:
            kinds = await asyncio.wait_for(asyncio.gather(
                *(receive(r.track) for r in pc.getReceivers())), 15)
            assert sorted(kinds) == ['audio','video']
        print('PASS bidirectional TURN audio and video')
    finally:
        for pc in peers:
            await pc.close()

def main():
    versions = request(requests.get, base+'client/versions')
    assert versions['versions'], "Expected Matrix API versions from the proxy"
    a, _ = login(sys.argv[2], getpass('First password: '))
    b, bob = login(sys.argv[3], getpass('Second password: '))
    room = request(a.post, client+'createRoom', json={'invite':[bob]})['room_id']
    url = client+'rooms/'+room+'/'
    request(b.post,url+'join',json={})
    def exchange(user, event, content):
        result = request(user.put,url+'send/'+event+'/'+secrets.token_hex(8),json=content)
        other = b if user is a else a
        received = request(other.get,url+'event/'+result['event_id'])['content']
        assert received == content
        return received
    exchange(a,'m.room.message',{'msgtype':'m.text','body':'hello'})
    data = secrets.token_bytes(4096)
    uri = request(a.post,base+'media/v3/upload',data=data,
                  headers={'Content-Type':'application/octet-stream'})['content_uri']
    exchange(a,'m.room.message',{'msgtype':'m.file','body':'test.bin','url':uri})
    response = b.get(base+'client/v1/media/download/'+uri[6:],timeout=15)
    response.raise_for_status()
    assert response.content == data
    print('PASS messaging and authenticated file transfer')
    asyncio.run(call(a,b,exchange))

if __name__ == '__main__':
    if len(sys.argv) != 4:
        sys.exit('Usage: python smoke.py BASE_URL USER1 USER2')
    main()
