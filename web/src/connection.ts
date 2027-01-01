import { nextTick, reactive, ref, type Ref } from 'vue';
import { useRemoteCursor, type CursorUpdate } from './cursor';

export type Codec = 'auto' | 'h265' | 'h264';
export type Display = { mode: string; width: number; height: number; hz: number; hiDpi: boolean };
export type Screen = {
  id: number;
  name: string;
  available: boolean;
  reason: string;
  width: number;
  height: number;
  virtualDisplay?: Display;
};
export type Options = {
  codec: Codec;
  size: string;
  fps: number;
  mbps: number;
  audio: boolean;
  viewOnly: boolean;
};
export const resolutions = [
  ['auto', '跟随主控'],
  ['1920x1080', '1080p'],
  ['2560x1440', '2K'],
  ['3840x2160', '4K'],
  ['3440x1440', '21:9'],
  ['5120x1440', '32:9'],
];
export function dimensions(value: string) {
  if (value !== 'auto') return value.split('x').map(Number);
  const even = (v: number) => Math.round((v * (devicePixelRatio || 1)) / 2) * 2;
  const w = even(screen.width),
    h = even(screen.height);
  return w >= 240 && h >= 240 && w * h <= 33177600 ? [w, h] : [1920, 1080];
}

async function proof(token: string, sid: string, nonce: string) {
  const encoder = new TextEncoder();
  const key = await crypto.subtle.importKey(
    'raw',
    encoder.encode(token),
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  );
  const message = encoder.encode('vnt-web-1/' + sid + '/' + nonce);
  return Array.from(new Uint8Array(await crypto.subtle.sign('HMAC', key, message)));
}

function gather(pc: RTCPeerConnection) {
  if (pc.iceGatheringState === 'complete') return Promise.resolve();
  return new Promise<void>((resolve) => {
    function finish() {
      clearTimeout(timer);
      pc.removeEventListener('icegatheringstatechange', check);
      resolve();
    }
    function check() {
      if (pc.iceGatheringState === 'complete') finish();
    }
    const timer = setTimeout(finish, 8000);
    pc.addEventListener('icegatheringstatechange', check);
  });
}

function initialStats() {
  return {
    codec: '—',
    route: '—',
    resolution: '—',
    received: 0,
    decoded: 0,
    shown: 0,
    mbps: '—',
    rtt: '—',
    loss: '—',
    decodeMs: '—',
  };
}

export function useConnection(
  video: Ref<HTMLVideoElement | null>,
  options: Options,
  resetLocal: () => void,
) {
  const cursor = useRemoteCursor(video);
  const state = reactive({
    busy: false,
    online: false,
    ready: false,
    notice: '',
    error: '',
    remote: '',
    readOnly: true,
    clipboard: false,
    capabilities: 0,
    screens: [] as Screen[],
    active: 0,
    revision: 0,
    text: '',
    stats: initialStats(),
    fallback: '',
    needsPlay: false,
  });
  const code = ref('');
  let socket: WebSocket | undefined,
    peer: RTCPeerConnection | undefined,
    control: RTCDataChannel | undefined,
    motion: RTCDataChannel | undefined;
  let servers: RTCIceServer[] = [],
    resume = '',
    expires = 0,
    current: Codec = 'auto',
    restarting = false;
  let timeout = 0,
    monitor = 0,
    reconnect = 0,
    recovery = 0,
    callbacks = 0,
    frame = 0,
    attempts = 0;
  let expected: number | undefined,
    displayed: number | undefined,
    lastFrame = 0,
    fallbackFrame = 0;
  let hasPresented = false;
  let selection: { id: number; screens: string; retries: number } | undefined;
  let settings = { ...options };
  function send(op: string, data: Record<string, unknown> = {}) {
    const dc = op === 'move' ? motion : control;
    if (dc?.readyState !== 'open' || (dc === motion && dc.bufferedAmount > 16384)) return false;
    dc.send(JSON.stringify({ op, revision: state.revision, ...data }));
    return true;
  }
  function reset() {
    resetLocal();
    send('reset');
  }
  function lock() {
    reset();
    state.ready = false;
    expected = undefined;
    fallbackFrame = frame;
  }
  function releasePeer() {
    selection = undefined;
    clearTimeout(timeout);
    clearTimeout(recovery);
    clearInterval(monitor);
    if (callbacks) video.value?.cancelVideoFrameCallback?.(callbacks);
    callbacks = 0;
    cursor.clear();
    lock();
    const old = peer;
    peer = undefined;
    control = motion = undefined;
    old?.close();
    if (video.value) video.value.srcObject = null;
    state.needsPlay = false;
    displayed = undefined;
    frame = lastFrame = fallbackFrame = 0;
    restarting = false;
    hasPresented = false;
    state.stats = initialStats();
    state.revision = 0;
    state.screens = [];
    state.active = 0;
    state.clipboard = false;
    state.text = '';
    state.capabilities = 0;
    state.readOnly = true;
  }
  function closeSocket(explicit: boolean) {
    clearTimeout(reconnect);
    const old = socket;
    socket = undefined;
    if (explicit && old?.readyState === WebSocket.OPEN) old.send(JSON.stringify({ op: 'bye' }));
    old?.close();
    releasePeer();
  }
  function stop(error = '') {
    closeSocket(true);
    resume = '';
    expires = 0;
    attempts = 0;
    Object.assign(state, {
      error,
      notice: '',
      online: false,
      busy: false,
      remote: '',
      fallback: '',
    });
  }
  function retry() {
    closeSocket(false);
    if (!resume || Date.now() > expires || ++attempts > 4) {
      stop('连接已中断，请重新连接');
      return;
    }
    state.notice = '正在重新连接…';
    reconnect = window.setTimeout(() => open('resume', resume), Math.min(attempts * 1000, 3000));
  }
  function deadline(ms: number, reason: string) {
    clearTimeout(timeout);
    timeout = window.setTimeout(() => failed(reason), ms);
  }
  function failed(reason: string) {
    if (restarting) {
      retry();
      return;
    }
    if (settings.codec === 'auto' && current === 'h265') {
      state.fallback = 'H.265 不可用，已切换到 H.264';
      void startPeer('h264');
      return;
    }
    stop(reason);
  }
  function connect(password: string, invite: string) {
    if (!window.isSecureContext || !crypto.subtle) {
      state.error = '请通过 HTTPS 打开网页远控';
      return;
    }
    if (!window.RTCPeerConnection) {
      state.error = '当前浏览器缺少 WebRTC 支持';
      return;
    }
    stop();
    settings = { ...options };
    code.value = code.value.replace(/[ -]/g, '').toUpperCase();
    state.busy = true;
    state.notice = '正在验证设备…';
    open(invite ? 'invite' : 'password', invite || password);
  }
  function open(kind: string, token: string) {
    const url = new URL('ws', location.href);
    url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = (socket = new WebSocket(url));
    const signal = (data: object) => ws.send(JSON.stringify(data));
    timeout = window.setTimeout(() => {
      if (socket === ws) retry();
    }, 26000);
    ws.onopen = () => signal({ op: 'connect', code: code.value, kind });
    ws.onclose = () => {
      if (ws === socket) retry();
    };
    ws.onmessage = async (event) => {
      if (socket !== ws) return;
      const pc = peer;
      try {
        const m = JSON.parse(event.data);
        switch (m.op) {
          case 'challenge': {
            const signature = await proof(token, m.sid, m.nonce);
            if (socket === ws)
              signal({
                op: 'proof',
                proof: signature,
                resume: kind === 'resume' ? token : undefined,
                viewOnly: settings.viewOnly,
              });
            token = '';
            break;
          }
          case 'grant': {
            clearTimeout(timeout);
            servers = m.ice;
            resume = m.resume;
            expires = Date.now() + 55000;
            state.remote = m.system;
            state.online = true;
            state.busy = false;
            // The session's video element is mounted by v-if after the grant.
            await nextTick();
            if (socket !== ws) return;
            if (!video.value) {
              stop('无法初始化远程画面');
              return;
            }
            const codecs = RTCRtpReceiver.getCapabilities?.('video')?.codecs;
            const hevc = codecs?.some((c) => c.mimeType.toLowerCase() === 'video/h265');
            if (settings.codec === 'h265' && !hevc) {
              stop('当前浏览器未提供 WebRTC H.265 解码能力');
              return;
            }
            await startPeer(settings.codec === 'auto' ? (hevc ? 'h265' : 'h264') : settings.codec);
            break;
          }
          case 'answer': {
            if (!pc || pc.signalingState !== 'have-local-offer' || m.codec !== current) return;
            await pc.setRemoteDescription(m.sdp);
            if (pc !== peer || state.ready) return;
            state.notice = '等待远端画面…';
            deadline(26000, '无法建立媒体连接，请检查 ICE 和 TURN 配置');
            break;
          }
          case 'fallback':
            if (current === 'h265') failed(m.reason);
            break;
          case 'error':
            stop(m.reason || '连接失败');
            break;
        }
      } catch (e) {
        if (socket === ws && pc === peer) failed(String(e));
      }
    };
  }
  async function negotiate(pc: RTCPeerConnection, restart = false) {
    if (restart) pc.restartIce?.();
    const offer = await pc.createOffer({ iceRestart: restart });
    await pc.setLocalDescription(offer);
    await gather(pc);
    if (pc !== peer || socket?.readyState !== WebSocket.OPEN) return;
    const [width, height] = dimensions(settings.size);
    socket.send(
      JSON.stringify({
        op: 'offer',
        sdp: pc.localDescription,
        codec: current,
        auto: settings.codec === 'auto',
        restart,
        width,
        height,
        mbps: settings.mbps,
        fps: settings.fps,
        audio: settings.audio,
        cursor: typeof ResizeObserver !== 'undefined',
      }),
    );
    deadline(22000, '媒体协商超时');
  }
  function restart(pc: RTCPeerConnection) {
    if (pc !== peer || restarting) return;
    if (pc.signalingState !== 'stable') {
      retry();
      return;
    }
    selection = undefined;
    restarting = true;
    lock();
    displayed = undefined;
    state.notice = '正在恢复媒体连接…';
    negotiate(pc, true).catch(() => {
      if (pc === peer) retry();
    });
  }
  async function play() {
    const element = video.value;
    const stream = element?.srcObject;
    if (!element || !stream) return;
    try {
      await element.play();
      if (element.srcObject === stream) state.needsPlay = false;
    } catch {
      // Switching codecs aborts the previous play request on this same element.
      if (element.srcObject !== stream) return;
      element.muted = true;
      state.needsPlay = true;
      await element.play().catch(() => {});
    }
  }
  async function startPeer(codec: Codec) {
    releasePeer();
    current = codec;
    state.notice = '正在协商 ' + (codec === 'h265' ? 'H.265' : 'H.264') + '…';
    let pc: RTCPeerConnection | undefined;
    try {
      const active =
        (pc =
        peer =
          new RTCPeerConnection({ iceServers: servers, bundlePolicy: 'max-bundle' }));
      const receiver = active.addTransceiver('video', { direction: 'recvonly' });
      const caps = RTCRtpReceiver.getCapabilities?.('video')?.codecs;
      const allowed = caps?.filter((c) =>
        ['video/' + codec, 'video/rtx', 'video/red', 'video/ulpfec', 'video/flexfec-03'].includes(
          c.mimeType.toLowerCase(),
        ),
      );
      if (allowed && !allowed.some((c) => c.mimeType.toLowerCase() === 'video/' + codec))
        throw Error(codec + ' 解码不可用');
      if (allowed && receiver.setCodecPreferences) receiver.setCodecPreferences(allowed);
      if (settings.audio) active.addTransceiver('audio', { direction: 'recvonly' });
      control = active.createDataChannel('control', { ordered: true });
      motion = active.createDataChannel('move', { ordered: false, maxRetransmits: 0 });
      control.binaryType = 'arraybuffer';
      control.onmessage = (e) => {
        if (peer !== active) return;
        if (e.data instanceof ArrayBuffer) cursor.append(e.data);
        else receive(JSON.parse(e.data));
      };
      // A startup rejection can close SCTP before the codec fallback arrives.
      // Once presented, either channel is needed even while switching screens.
      const channelClosed = () => {
        if (peer === active && hasPresented) retry();
      };
      control.onclose = channelClosed;
      motion.onclose = channelClosed;
      motion.onopen = () => {
        if (peer === active) confirmFrame();
      };
      const stream = new MediaStream();
      function attach() {
        const element = video.value;
        if (active !== peer || !element || element.srcObject === stream) return;
        element.muted = !settings.audio;
        element.srcObject = stream;
        void play();
      }
      active.ontrack = (e) => {
        if (active !== peer || !video.value) return;
        // Ask for interactive playout on both tracks so audio doesn't add a second delay.
        if ('jitterBufferTarget' in e.receiver) e.receiver.jitterBufferTarget = 0;
        stream.addTrack(e.track);
        // The answer can announce tracks before the host has a working encoder.
        if (e.track.kind !== 'video') return;
        if (e.track.muted) e.track.addEventListener('unmute', attach, { once: true });
        else attach();
      };
      active.oniceconnectionstatechange = () => {
        if (active !== peer) return;
        clearTimeout(recovery);
        if (active.iceConnectionState === 'failed') restart(active);
        if (active.iceConnectionState === 'disconnected')
          recovery = window.setTimeout(() => restart(active), 2500);
        if (restarting && ['connected', 'completed'].includes(active.iceConnectionState))
          send('keyframe');
      };
      observe(active);
      await negotiate(active);
    } catch (e) {
      if (pc === peer) failed(String(e));
    }
  }
  function receive(m: Record<string, any>) {
    switch (m.op) {
      case 'welcome':
        Object.assign(state, {
          readOnly: m.viewOnly,
          clipboard: m.clipboard,
          capabilities: m.capabilities,
          remote: m.system,
        });
        break;
      case 'screens': {
        const previousRevision = state.revision;
        if (m.changed) {
          lock();
          cursor.clear();
        }
        Object.assign(state, {
          screens: m.screens,
          active: m.active,
          revision: m.revision,
          error: m.error || '',
        });
        if (waitingForSelection(previousRevision)) break;
        if (m.timestamp != null) acceptTimestamp(m.timestamp);
        else if (!state.ready) deadline(12000, '等待远端关键帧超时');
        break;
      }
      case 'frame':
        if (!selection && m.revision === state.revision) acceptTimestamp(m.timestamp);
        break;
      case 'cursor':
        cursor.update(m as CursorUpdate);
        break;
      case 'cursorMode':
        cursor.embedded.value = m.embedded;
        break;
      case 'text':
        state.text = m.text;
        break;
    }
  }
  function acceptTimestamp(timestamp: number) {
    // Another monitor can advance the revision while our acknowledgement is in flight.
    if (state.ready && expected === timestamp) {
      send('presented', { timestamp });
      return;
    }
    if (state.ready) lock();
    expected = timestamp;
    confirmFrame();
    if (!state.ready) deadline(12000, '等待远端关键帧超时');
  }
  function confirmFrame() {
    if (expected === undefined || state.ready || !frame || motion?.readyState !== 'open') return;
    // RTP and the reliable channel arrive independently. Compare in the 32-bit clock domain.
    if (
      displayed === undefined ? frame <= fallbackFrame : (displayed - expected) >>> 0 >= 0x80000000
    )
      return;
    if (!send('presented', { timestamp: expected })) return;
    hasPresented = true;
    clearTimeout(timeout);
    state.ready = true;
    state.notice = '';
    restarting = false;
    attempts = 0;
  }
  function observe(pc: RTCPeerConnection) {
    const v = video.value!;
    if (v.requestVideoFrameCallback) {
      const update: VideoFrameRequestCallback = (_, data) => {
        if (pc !== peer) return;
        frame = data.presentedFrames;
        displayed = data.rtpTimestamp;
        confirmFrame();
        callbacks = v.requestVideoFrameCallback(update);
      };
      callbacks = v.requestVideoFrameCallback(update);
    }
    let previous: RTCInboundRtpStreamStats | undefined;
    let previousRevision = 0,
      previousPair: string | undefined;
    let sampled = performance.now(),
      lastPing = 0,
      reading = false;
    monitor = window.setInterval(async () => {
      if (pc !== peer) return;
      if (state.ready && !state.readOnly && document.hasFocus()) send('heartbeat');
      const now = performance.now();
      if (now - lastPing > 12000 && socket?.readyState === WebSocket.OPEN) {
        socket.send(JSON.stringify({ op: 'ping' }));
        lastPing = now;
      }
      if (reading || now - sampled < 950) return;
      reading = true;
      try {
        const revision = state.ready ? state.revision : 0;
        const reports = await pc.getStats();
        if (pc !== peer) return;
        const stats = state.stats,
          seconds = (now - sampled) / 1000;
        sampled = now;
        if (!callbacks) {
          const quality = v.getVideoPlaybackQuality();
          frame = quality.totalVideoFrames - quality.droppedVideoFrames;
          confirmFrame();
        }
        stats.shown = Math.round((frame - lastFrame) / seconds);
        lastFrame = frame;
        // During ICE restart a nominated pair can remain in the report after handover.
        const rows = Array.from(reports.values());
        const transport = rows.find(
          (row) => row.type === 'transport' && row.selectedCandidatePairId,
        );
        const pair = transport
          ? reports.get(transport.selectedCandidatePairId)
          : rows.find(
              (row) =>
                row.type === 'candidate-pair' &&
                row.state === 'succeeded' &&
                (row.selected || row.nominated),
            );
        stats.route = '—';
        stats.rtt = '—';
        if (pair?.state === 'succeeded') {
          const relay = [pair.localCandidateId, pair.remoteCandidateId].some(
            (id) => reports.get(id)?.candidateType === 'relay',
          );
          stats.route = relay ? 'TURN' : 'P2P';
          if (pair.currentRoundTripTime != null)
            stats.rtt = (pair.currentRoundTripTime * 1000).toFixed(1);
        }
        reports.forEach((row) => {
          if (row.type !== 'inbound-rtp' || (row.kind || row.mediaType) !== 'video') return;
          const mime = reports.get(row.codecId)?.mimeType;
          if (mime) stats.codec = mime.split('/')[1]?.replace(/^H(26[45])$/, 'H.$1');
          stats.resolution = v.videoWidth + ' × ' + v.videoHeight;
          if (previous && previous.id === row.id) {
            const count = row.framesDecoded - (previous.framesDecoded || 0);
            stats.received =
              Math.round((row.framesReceived - (previous.framesReceived || 0)) / seconds) || 0;
            stats.decoded = Math.round(count / seconds) || 0;
            stats.mbps = (
              ((row.bytesReceived - (previous.bytesReceived || 0)) * 8) /
              seconds /
              1e6
            ).toFixed(2);
            const lost = Math.max(0, row.packetsLost - (previous.packetsLost || 0));
            const loss =
              lost / Math.max(1, lost + row.packetsReceived - (previous.packetsReceived || 0));
            stats.loss = (loss * 100).toFixed(2);
            stats.decodeMs =
              count && row.totalDecodeTime != null
                ? (
                    ((row.totalDecodeTime - (previous.totalDecodeTime || 0)) * 1000) /
                    count
                  ).toFixed(2)
                : '—';
            const frames = row.framesReceived - Number(previous.framesReceived);
            const bytes = row.bytesReceived - Number(previous.bytesReceived);
            const intervalMs = Math.round(row.timestamp - previous.timestamp);
            const rttMs = Math.round(pair?.currentRoundTripTime * 1000);
            // A packet count cannot tell us how many frames were lost. Only
            // report complete frames from a clean window on the same route.
            const clean =
              state.ready &&
              revision === state.revision &&
              revision === previousRevision &&
              pair?.state === 'succeeded' &&
              pair.id === previousPair &&
              pair.currentRoundTripTime != null &&
              Number.isFinite(rttMs) &&
              row.packetsLost === previous.packetsLost &&
              row.packetsReceived > Number(previous.packetsReceived) &&
              intervalMs >= 500 &&
              intervalMs <= 1500 &&
              frames > 0 &&
              bytes > 0;
            send('network', {
              loss: Math.round(loss * 1000),
              ...(clean ? { frames, bytes, intervalMs, rttMs } : {}),
            });
          }
          previousRevision = revision;
          previousPair = pair?.id;
          previous = row;
        });
        if (!state.ready) send('keyframe');
        if (state.ready) expires = Date.now() + 55000;
      } finally {
        reading = false;
      }
    }, 250);
  }
  // An encoder reset advances the revision even if every screen is unchanged.
  // The host drops stale commands. Only reissue a selection for the same list.
  function waitingForSelection(previousRevision: number) {
    if (!selection) return false;
    if (state.active === selection.id || state.error) {
      selection = undefined;
      return false;
    }
    if (selection.screens === JSON.stringify(state.screens)) {
      if (state.revision <= previousRevision) return true;
      if (selection.retries < 2 && send('select', { id: selection.id })) {
        selection.retries++;
        return true;
      }
    }
    selection = undefined;
    state.error = '切换屏幕未完成，请重新选择';
    return false;
  }
  function change(op: 'display' | 'select', payload: { id?: number; options?: Display }) {
    if (!send(op, { ...payload })) return;
    selection =
      op === 'select' && payload.id != null
        ? { id: payload.id, screens: JSON.stringify(state.screens), retries: 0 }
        : undefined;
    lock();
    state.notice = '正在切换屏幕…';
    deadline(22000, '切换屏幕超时');
  }
  return { state, code, connect, stop, send, reset, change, play, cursor };
}
