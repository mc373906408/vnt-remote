import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { nextTick, ref } from 'vue';
import { useNativeDisplay } from './useNativeDisplay';
import { remoteDisplay, type VideoMessage } from '../services/remote';
import type { ClientSessionInfo, RemoteScreen } from '../services/api';
vi.mock('../services/remote', () => ({
  remoteDisplay: {
    attach: vi.fn(),
    detach: vi.fn().mockResolvedValue(undefined),
    viewport: vi.fn().mockResolvedValue(undefined),
  },
  remoteSession: {
    selectScreen: vi.fn().mockResolvedValue(undefined),
    detachScreen: vi.fn().mockResolvedValue('child'),
  },
}));
const screen = (id: number, generation = 1): RemoteScreen => ({
  streamId: id,
  generation,
  name: `screen ${id}`,
  width: 1920,
  height: 1080,
  fps: 60,
  codec: 'hevc',
  hardware: true,
  available: true,
  reason: '',
});
describe('native display state', () => {
  let receive: (message: VideoMessage) => void;
  let display: ReturnType<typeof useNativeDisplay>;
  let fatal: ReturnType<typeof vi.fn<(reason: string) => void>>;
  beforeEach(async () => {
    vi.useFakeTimers();
    vi.clearAllMocks();
    vi.stubGlobal(
      'window',
      Object.assign(new EventTarget(), { devicePixelRatio: 2, innerWidth: 1000, innerHeight: 600 }),
    );
    vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible' }));
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        disconnect() {}
      },
    );
    vi.mocked(remoteDisplay.attach).mockImplementation(async (_, cb) => {
      receive = cb;
      cb({
        type: 'screensState',
        revision: 2,
        activeStreamId: 1,
        screens: [screen(1), screen(2)],
        detachedScreens: [],
      });
      return vi.fn<() => void>();
    });
    fatal = vi.fn<(reason: string) => void>();
    const element = ref({
      style: {},
      parentElement: { clientWidth: 1000, clientHeight: 540 },
      getBoundingClientRect: () => ({ x: 20, y: 50, width: 960, height: 540 }),
    } as unknown as HTMLElement);
    display = useNativeDisplay(
      element,
      { sessionId: 42, screens: [screen(1), screen(2)] } as ClientSessionInfo,
      fatal,
    );
    await display.connect();
    await nextTick();
  });
  afterEach(() => {
    display.close();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });
  it('tracks an embedded cursor only on the current presented stream', async () => {
    const presented = {
      type: 'rendererStats',
      streamId: 1,
      generation: 1,
      frameReady: true,
      cursorEmbedded: true,
      stats: {},
    } as const;
    receive(presented);
    expect(display.cursorEmbedded.value).toBe(true);
    receive({ ...presented, streamId: 2, cursorEmbedded: false });
    expect(display.cursorEmbedded.value).toBe(true);
    receive({ ...presented, cursorEmbedded: false });
    expect(display.cursorEmbedded.value).toBe(false);
    receive(presented);
    receive({ type: 'streamInfo', streamId: 1, generation: 2 });
    await nextTick();
    receive(presented);
    expect(display.cursorEmbedded.value).toBe(false);
  });
  it('shows runtime fallback only for the current stream generation and clears it on switch', async () => {
    const fallback = { name: 'MF HEVC', hardware: true, fallbackReason: '原生硬件编码不可用' };
    receive({ type: 'screenStats', streamId: 1, generation: 1, encoder: fallback });
    expect(display.screenStats.value?.encoder).toEqual(fallback);
    receive({ type: 'screenStats', streamId: 2, generation: 1, encoder: null });
    expect(display.screenStats.value?.encoder).toEqual(fallback);
    receive({ type: 'streamInfo', streamId: 1, generation: 2 });
    await nextTick();
    expect(display.screenStats.value).toBeNull();
    receive({ type: 'screenStats', streamId: 1, generation: 1, encoder: fallback });
    expect(display.screenStats.value).toBeNull();
    const native = { name: 'QSV / VPL D3D11', hardware: true, fallbackReason: '' };
    receive({ type: 'screenStats', streamId: 1, generation: 2, encoder: native });
    expect(display.screenStats.value?.encoder).toEqual(native);
    receive({
      type: 'screensState',
      revision: 3,
      activeStreamId: 2,
      screens: [screen(1, 2), screen(2)],
    });
    await nextTick();
    expect(display.screenStats.value).toBeNull();
  });
  it('uses physical viewport coordinates and rejects old stream statistics', async () => {
    expect(remoteDisplay.viewport).toHaveBeenLastCalledWith(
      42,
      { streamId: 1, generation: 1, revision: 2 },
      expect.objectContaining({ x: 40, y: 100, width: 1920, height: 1080 }),
    );
    receive({ type: 'streamInfo', streamId: 1, generation: 2, width: 1280, height: 720 });
    await nextTick();
    receive({
      type: 'rendererStats',
      streamId: 1,
      generation: 1,
      frameReady: true,
      stats: { decoderName: 'stale' },
    });
    expect(display.frameReady.value).toBe(false);
    receive({
      type: 'rendererStats',
      streamId: 1,
      generation: 2,
      frameReady: true,
      stats: { decoderName: 'D3D11VA' },
    });
    expect(display.frameReady.value).toBe(true);
    expect(display.stats.value.decoderName).toBe('D3D11VA');
  });
  it('waits for the authoritative screen revision and ownership before enabling input', async () => {
    await display.select(2);
    expect(display.busy.value).toBe(true);
    receive({
      type: 'screensState',
      revision: 3,
      activeStreamId: 2,
      screens: [screen(1), screen(2)],
      detachedScreens: [1],
    });
    await nextTick();
    expect(display.busy.value).toBe(false);
    expect(display.localScreens.value.map((s) => s.streamId)).toEqual([2]);
    receive({
      type: 'screensState',
      revision: 2,
      activeStreamId: 1,
      screens: [screen(1)],
      detachedScreens: [],
    });
    expect(display.activeStreamId.value).toBe(2);
  });
  it('ignores a viewport failure that completes after a newer screen snapshot', async () => {
    let reject!: (reason: string) => void;
    vi.mocked(remoteDisplay.viewport).mockImplementationOnce(
      () => new Promise((_, fail) => (reject = fail)),
    );
    receive({ type: 'streamInfo', streamId: 1, generation: 2, width: 1280, height: 720 });
    await nextTick();
    receive({
      type: 'screensState',
      revision: 3,
      activeStreamId: 1,
      screens: [screen(1, 2), screen(2)],
      detachedScreens: [],
    });
    reject('old viewport failed');
    await vi.advanceTimersByTimeAsync(0);
    expect(display.lastError.value).toBe('');
    expect(remoteDisplay.viewport).toHaveBeenLastCalledWith(
      42,
      { streamId: 1, generation: 2, revision: 3 },
      expect.anything(),
    );
    vi.mocked(remoteDisplay.viewport).mockRejectedValueOnce('current viewport failed');
    receive({ type: 'streamInfo', streamId: 1, generation: 3, width: 1280, height: 720 });
    await vi.advanceTimersByTimeAsync(0);
    expect(display.lastError.value).toBe('current viewport failed');
  });
  it('hides the native surface on desktop pause and ignores callbacks after close', async () => {
    receive({ type: 'desktopState', ready: false, reason: 'locked' });
    await nextTick();
    await Promise.resolve();
    expect(display.desktop.value.ready).toBe(false);
    expect(remoteDisplay.viewport).toHaveBeenLastCalledWith(
      42,
      expect.anything(),
      expect.objectContaining({ visible: false }),
    );
    display.close();
    receive({ type: 'rendererError', streamId: 1, generation: 1, reason: 'late' });
    expect(fatal).not.toHaveBeenCalled();
    expect(remoteDisplay.detach).toHaveBeenCalledTimes(1);
  });
  it('clears the waiting notice when the desktop resumes and preserves explicit reasons', () => {
    expect(display.desktop.value).toEqual({ ready: true, reason: '' });
    receive({ type: 'desktopState', ready: false, reason: 'locked' });
    expect(display.desktop.value).toEqual({ ready: false, reason: 'locked' });
    receive({ type: 'desktopState', ready: true, reason: 'scaled' });
    expect(display.desktop.value).toEqual({ ready: true, reason: 'scaled' });
    receive({ type: 'desktopState', ready: true });
    expect(display.desktop.value).toEqual({ ready: true, reason: '' });
    receive({ type: 'desktopState', streamId: 1, generation: 1, ready: false });
    expect(display.desktop.value).toEqual({ ready: false, reason: '等待画面' });
    receive({ type: 'desktopState', streamId: 1, generation: 1, ready: true });
    expect(display.desktop.value).toEqual({ ready: true, reason: '' });
  });
  it('ends a pending screen command with a visible timeout', async () => {
    await display.select(2);
    await vi.advanceTimersByTimeAsync(5000);
    expect(display.busy.value).toBe(false);
    expect(display.commandError.value).toContain('未确认');
  });
  it('does not acknowledge a switch from an unrelated screens snapshot', async () => {
    await display.select(2);
    receive({
      type: 'screensState',
      revision: 3,
      activeStreamId: 1,
      screens: [screen(1), screen(2)],
      detachedScreens: [],
    });
    expect(display.busy.value).toBe(true);
    receive({
      type: 'screensState',
      revision: 4,
      activeStreamId: 2,
      screens: [screen(1), screen(2)],
      detachedScreens: [],
    });
    expect(display.busy.value).toBe(false);
  });
  it('falls back to an owned screen if the active screen has disappeared', () => {
    receive({
      type: 'screensState',
      revision: 3,
      activeStreamId: 99,
      screens: [screen(1), screen(2)],
      detachedScreens: [1],
    });
    expect(display.activeStreamId.value).toBe(2);
    expect(display.inputTarget.value?.streamId).toBe(2);
  });
});
