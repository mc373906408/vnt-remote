import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { api } from './api';
import type {
  DecoderCapability,
  DisplayAdapter,
  RemoteSessionAdapter,
  VideoMessage,
  RemoteSessionEvent,
} from './remote-contracts';

function subscribeVideo(sessionId: number, receive: (message: VideoMessage) => void) {
  return listen<{ sessionId: number; message: VideoMessage }>('video://message', (event) => {
    if (event.payload.sessionId === sessionId) receive(event.payload.message);
  });
}
export const desktopSession: RemoteSessionAdapter = {
  connect: (params) =>
    api.clientConnect(
      params.host,
      params.port,
      params.password,
      params.codecs,
      params.fps,
      params.bitrateKbps,
      params.transport,
      params.audioEnabled,
      params.audioDeviceId,
      params.resolutionMode,
      params.targetWidth,
      params.targetHeight,
      params.fecEnabled ?? false,
      params.showWallpaper ?? true,
      params.dragFullWindows ?? false,
      params.colorDepth ?? 24,
      params.hardwareCodecs,
      params.serverNodeId,
      params.serverNetworkCode,
      params.serverConfigId,
      params.clipboardEnabled,
      params.mouseMode,
      params.chromaSampling,
      params.hdr,
    ),
  async subscribe(sessionId, receive) {
    const registrations = await Promise.allSettled(
      (['stats', 'fec', 'traffic', 'audio', 'closed'] as const).map((type) =>
        listen<RemoteSessionEvent['value']>(`client://${type}`, (event) => {
          if (event.payload.sessionId === sessionId)
            receive({ type, value: event.payload } as RemoteSessionEvent);
        }),
      ),
    );
    const stop = () =>
      registrations.forEach((item) => {
        if (item.status === 'fulfilled') item.value();
      });
    const failed = registrations.find((item) => item.status === 'rejected');
    if (failed?.status === 'rejected') {
      stop();
      throw failed.reason;
    }
    return stop;
  },
  canCaptureSystemKeys: isTauri,
  canCaptureRelativeMouse: () =>
    isTauri() && typeof navigator !== 'undefined' && /Windows/i.test(navigator.userAgent),
  sendSecureAttention: (id) => api.clientSendSas(id),
  reportVisibleScreen: (id, stream, generation) => api.clientViewScreen(id, stream, generation),
  sendInput: (events, id, target) =>
    target ? api.clientSendInputBatch(events, id, target) : api.clientSendInputBatch(events, id),
  disconnect: (id) => api.clientDisconnect(id),
  selectScreen: (id, stream, revision, close) =>
    api.clientScreenCommand(id, stream, revision, close),
  detachScreen: (id, stream) => api.detachScreen(id, stream),
  setKeyboardCapture: (id, enabled, area, target) =>
    target
      ? api.clientSetKeyboardCapture(id, enabled, area, target)
      : api.clientSetKeyboardCapture(id, enabled, area),
};
export const desktopDisplay: DisplayAdapter = {
  capabilities: () => invoke<DecoderCapability[]>('video_capabilities'),
  async attach(sessionId, receive) {
    // Subscribe before obtaining the snapshot so early stream resets aren't lost.
    const stop = await subscribeVideo(sessionId, receive);
    try {
      const initial = await invoke<VideoMessage[]>('video_attach', { sessionId });
      initial.forEach(receive);
      return stop;
    } catch (error) {
      stop();
      throw error;
    }
  },
  viewport: (sessionId, target, viewport) =>
    invoke<void>('video_viewport', { sessionId, target, viewport }),
  pause: (sessionId, target) =>
    invoke<void>('video_viewport', {
      sessionId,
      target,
      viewport: {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        windowWidth: 0,
        windowHeight: 0,
        visible: false,
      },
    }),
  detach: (sessionId) => invoke<void>('video_detach', { sessionId }),
};
