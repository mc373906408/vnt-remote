import { afterEach, expect, it, vi } from 'vitest';
import { useConnection } from '../web/src/connection';

vi.mock('vue', () => ({
  nextTick: async () => {},
  reactive: (value) => value,
  ref: (value) => ({ value }),
}));
vi.mock('../web/src/cursor', () => ({ useRemoteCursor: () => ({ clear() {} }) }));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function startSession() {
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('isSecureContext', true);
  vi.stubGlobal('location', { href: 'https://localhost/' });
  vi.stubGlobal('document', { hasFocus: () => true });
  const Socket = vi.fn(function () {
    this.readyState = 1;
    this.send = vi.fn();
    this.close = vi.fn();
  });
  vi.stubGlobal('WebSocket', Object.assign(Socket, { OPEN: 1 }));
  vi.stubGlobal('RTCRtpReceiver', {
    getCapabilities: () => ({ codecs: [{ mimeType: 'video/H265' }, { mimeType: 'video/H264' }] }),
  });
  vi.stubGlobal(
    'MediaStream',
    class {
      tracks = [];
      addTrack(track) {
        this.tracks.push(track);
      }
    },
  );
  const peers = [];
  vi.stubGlobal(
    'RTCPeerConnection',
    class {
      iceGatheringState = 'complete';
      signalingState = 'have-local-offer';
      channels = {};
      constructor() {
        peers.push(this);
      }
      addTransceiver() {
        return {};
      }
      createDataChannel(label) {
        const channel = { readyState: 'open', send: vi.fn() };
        this.channels[label] = channel;
        return channel;
      }
      async getStats() {
        return new Map();
      }
      createOffer() {}
      setLocalDescription() {}
      close() {}
    },
  );

  const video = {
    play: vi.fn().mockResolvedValue(undefined),
    requestVideoFrameCallback: vi.fn().mockReturnValue(1),
  };
  const options = { codec: 'auto', size: '1920x1080', audio: true };
  const connection = useConnection({ value: video }, options, () => {});
  connection.connect('test', '');
  const socket = globalThis.WebSocket.mock.instances[0];
  const signal = (op, data = {}) => socket.onmessage({ data: JSON.stringify({ op, ...data }) });
  await signal('grant', { ice: [], resume: 'test-resume' });
  const track = Object.assign(new globalThis.EventTarget(), { kind: 'video', muted: true });
  peers[0].ontrack({ track, receiver: {} });
  peers[0].ontrack({ track: { kind: 'audio' }, receiver: {} });
  const receive = () => track.dispatchEvent(new globalThis.Event('unmute'));
  async function fallback() {
    await signal('fallback');
    peers[1].ontrack({ track: { kind: 'video', muted: false }, receiver: {} });
    return video.srcObject;
  }
  function present(screens = []) {
    receive();
    const initial = { op: 'screens', revision: 1, active: 1, screens, timestamp: 42 };
    peers[0].channels.control.onmessage({ data: JSON.stringify(initial) });
    const [render] = video.requestVideoFrameCallback.mock.lastCall;
    render(0, { presentedFrames: 1, rtpTimestamp: 42 });
  }
  return { video, connection, receive, fallback, signal, peer: peers[0], present };
}

it('ignores a late answer error from the peer replaced by codec fallback', async () => {
  const { video, connection, peer, signal, fallback } = await startSession();
  const answer = Promise.withResolvers();
  peer.setRemoteDescription = () => answer.promise;
  const pending = signal('answer', { codec: 'h265' });
  const stream = await fallback();
  answer.reject(new Error('old peer closed'));
  await pending;
  expect(connection.state.online).toBe(true);
  expect(video.srcObject).toBe(stream);
});

it('does not arm a new timeout after the first frame has already arrived', async () => {
  const { connection, peer, signal, present } = await startSession();
  const answer = Promise.withResolvers();
  peer.setRemoteDescription = () => answer.promise;
  const pending = signal('answer', { codec: 'h265' });
  present();
  expect(connection.state.ready).toBe(true);
  answer.resolve();
  await pending;
  await vi.advanceTimersByTimeAsync(27000);
  expect(connection.state.ready).toBe(true);
  expect(connection.state.notice).toBe('');
});

async function startSwitch() {
  const session = await startSession();
  const { connection, peer, present, video } = session;
  const { control } = peer.channels;
  const screens = [
    { id: 1, name: 'Desktop', available: true, width: 1920, height: 1080 },
    { id: 2, name: 'Region', available: true, width: 320, height: 240 },
  ];
  present(screens);
  control.send.mockClear();
  function update(revision, changes = {}) {
    const message = { op: 'screens', revision, active: 1, screens, ...changes };
    control.onmessage({ data: JSON.stringify(message) });
  }
  function render(revision, timestamp) {
    control.onmessage({ data: JSON.stringify({ op: 'frame', revision, timestamp }) });
    const [callback] = video.requestVideoFrameCallback.mock.lastCall;
    callback(0, { presentedFrames: revision, rtpTimestamp: timestamp });
  }
  function sent(op) {
    return control.send.mock.calls.map(([raw]) => JSON.parse(raw)).filter((msg) => msg.op === op);
  }
  return { ...session, screens, update, render, sent };
}

it('reissues a selection across encoder resets and only unlocks on the selected frame', async () => {
  const { connection, update, render, sent } = await startSwitch();
  connection.change('select', { id: 2 });
  update(2, { changed: true });
  render(2, 60);
  update(2, { timestamp: 60 });
  update(3, { timestamp: 60 });
  expect(sent('select')).toEqual([1, 2, 3].map((revision) => ({ op: 'select', revision, id: 2 })));
  expect(sent('presented')).toEqual([]);
  expect(connection.state.ready).toBe(false);
  update(4, { active: 2, changed: true });
  render(3, 70);
  expect(connection.state.ready).toBe(false);
  render(4, 80);
  expect(connection.state.ready).toBe(true);
  expect(sent('presented')).toEqual([{ op: 'presented', revision: 4, timestamp: 80 }]);
  update(5, { active: 1, changed: true });
  expect(sent('select')).toHaveLength(3);
});

it('cancels a selection if a different display takes the same slot', async () => {
  const { connection, screens, update, sent } = await startSwitch();
  connection.change('select', { id: 2 });
  update(2, { screens: [screens[0], { ...screens[1], name: 'Replacement' }], timestamp: 42 });
  expect(connection.state.error).toContain('重新选择');
  update(3, { timestamp: 42 });
  expect(sent('select')).toHaveLength(1);
});

it('bounds selection retries and never repeats a virtual display request', async () => {
  const { connection, update, sent } = await startSwitch();
  connection.change('select', { id: 2 });
  for (let revision = 2; revision <= 4; revision++) update(revision, { changed: true });
  expect(connection.state.error).toContain('重新选择');
  expect(sent('select')).toHaveLength(3);
  connection.change('display', { options: { mode: 'off' } });
  update(5, { changed: true });
  expect(sent('display')).toHaveLength(1);
});

it.each(['move', 'control'])('resumes once if %s closes mid-switch', async (label) => {
  const { connection, peer, present } = await startSession();
  present();
  connection.change('select', { id: 2 });
  expect(connection.state.ready).toBe(false);
  peer.channels[label].readyState = 'closed';
  peer.channels[label].onclose?.();
  expect(connection.state.notice).toBe('正在重新连接…');
  peer.channels.control.onclose();
  await vi.advanceTimersByTimeAsync(3000);
  expect(globalThis.WebSocket).toHaveBeenCalledTimes(2);
  const next = globalThis.WebSocket.mock.instances[1];
  next.onopen();
  expect(JSON.parse(next.send.mock.lastCall[0]).kind).toBe('resume');
});

it('resumes when only the movement channel closes during playback', async () => {
  const { connection, peer, present } = await startSession();
  present();
  expect(connection.state.ready).toBe(true);
  peer.channels.move.readyState = 'closed';
  peer.channels.move.onclose?.();
  expect(connection.state.ready).toBe(false);
  await vi.advanceTimersByTimeAsync(1000);
  expect(globalThis.WebSocket).toHaveBeenCalledTimes(2);
});

it('acknowledges an early frame when the movement channel opens', async () => {
  const { connection, peer, present } = await startSession();
  const { control, move } = peer.channels;
  move.readyState = 'connecting';
  present();
  expect(connection.state.ready).toBe(false);
  move.readyState = 'open';
  move.onopen();
  expect(connection.state.ready).toBe(true);
  const frame = JSON.parse(control.send.mock.lastCall[0]);
  expect(frame).toEqual({ op: 'presented', revision: 1, timestamp: 42 });
});

it('keeps the signaling socket for codec fallback before the first frame', async () => {
  const { connection, peer, fallback } = await startSession();
  peer.channels.move.onclose?.();
  peer.channels.control.onclose();
  await fallback();
  await vi.advanceTimersByTimeAsync(1500);
  expect(globalThis.WebSocket).toHaveBeenCalledTimes(1);
  expect(connection.state.online).toBe(true);
  expect(connection.state.fallback).toContain('H.264');
});

it('ignores late media from a peer replaced before its first frame', async () => {
  const { video, receive, fallback } = await startSession();
  expect(video.play).not.toHaveBeenCalled();
  const current = await fallback();
  receive();
  expect(video.srcObject).toBe(current);
  expect(video.play).toHaveBeenCalledTimes(1);
});

it('ignores a cancelled play after codec fallback', async () => {
  const { video, connection, receive, fallback } = await startSession();
  const cancelled = Promise.withResolvers();
  video.play.mockReturnValueOnce(cancelled.promise);
  receive();
  expect(video.srcObject.tracks).toHaveLength(2);

  const current = await fallback();
  cancelled.reject(new Error('play interrupted by a new stream'));
  await vi.advanceTimersByTimeAsync(0);
  expect(video.srcObject).toBe(current);
  expect(video.play).toHaveBeenCalledTimes(2);
  expect(video.muted).toBe(false);
  expect(connection.state.needsPlay).toBe(false);
});

it('keeps the sound prompt when autoplay is denied on the current stream', async () => {
  const { video, connection, receive } = await startSession();
  video.play.mockRejectedValueOnce(new Error('autoplay blocked'));
  receive();
  await vi.advanceTimersByTimeAsync(0);
  expect(video.play).toHaveBeenCalledTimes(2);
  expect(video.muted).toBe(true);
  expect(connection.state.needsPlay).toBe(true);

  video.muted = false;
  await connection.play();
  expect(connection.state.needsPlay).toBe(false);
});

it('reports clean receipt windows with the current ICE round trip', async () => {
  const { peer, present, connection } = await startSession();
  present();
  const pair = {
    type: 'candidate-pair',
    id: 'route',
    state: 'succeeded',
    currentRoundTripTime: 0.003,
  };
  const inbound = {
    type: 'inbound-rtp',
    kind: 'video',
    id: 'video',
    packetsLost: 0,
    packetsReceived: 0,
    framesReceived: 0,
    bytesReceived: 0,
    timestamp: 0,
  };
  peer.getStats = async () =>
    new Map([
      ['transport', { type: 'transport', selectedCandidatePairId: pair.id }],
      [pair.id, { ...pair }],
      ['video', { ...inbound }],
    ]);
  async function sample() {
    inbound.timestamp += 1000;
    inbound.packetsReceived += 5000;
    inbound.framesReceived += 60;
    inbound.bytesReceived += 1300000;
    await vi.advanceTimersByTimeAsync(1000);
    return peer.channels.control.send.mock.calls
      .map(([raw]) => JSON.parse(raw))
      .filter((msg) => msg.op === 'network')
      .at(-1);
  }
  expect(await sample()).toBeUndefined();
  expect(await sample()).toEqual({
    op: 'network',
    revision: 1,
    loss: 0,
    frames: 60,
    bytes: 1300000,
    intervalMs: 1000,
    rttMs: 3,
  });
  inbound.packetsLost++;
  expect(await sample()).not.toHaveProperty('frames');
  pair.id = 'next';
  expect(await sample()).not.toHaveProperty('frames');
  pair.currentRoundTripTime = undefined;
  expect(await sample()).not.toHaveProperty('frames');
  pair.currentRoundTripTime = 0.002;
  inbound.timestamp += 1000;
  expect(await sample()).not.toHaveProperty('frames');
  expect(await sample()).toHaveProperty('rttMs', 2);
  connection.change('select', { id: 2 });
  expect(await sample()).not.toHaveProperty('frames');
});
