import { computed, ref, shallowRef, watch, type Ref } from 'vue';
import type {
  ClientSessionInfo,
  ClientStats,
  RemoteScreen,
  ScreenInputTarget,
} from '../services/api';
import { remoteDisplay, remoteSession, type VideoMessage } from '../services/remote';
import type { InputStats, PipelineStats } from '../services/video-stats';

export function useNativeDisplay(
  element: Ref<HTMLElement | undefined>,
  session: ClientSessionInfo,
  onFatal: (reason: string) => void,
) {
  const screens = ref<RemoteScreen[]>(session.screens.map((s) => ({ ...s })));
  const detachedScreens = ref<number[]>([]);
  const activeStreamId = ref(
    session.windowStreamId ?? screens.value.find((s) => s.available)?.streamId ?? 0,
  );
  const revision = ref(0);
  const owns = (id: number) =>
    session.windowStreamId ? id === session.windowStreamId : !detachedScreens.value.includes(id);
  const localScreens = computed(() => screens.value.filter((s) => owns(s.streamId)));
  const selected = computed(() => screens.value.find((s) => s.streamId === activeStreamId.value));
  const inputTarget = computed<ScreenInputTarget | undefined>(() =>
    selected.value
      ? {
          streamId: selected.value.streamId,
          generation: selected.value.generation,
          revision: revision.value,
        }
      : undefined,
  );
  const streamInfo = computed(() => selected.value ?? null);
  const desktopReady = ref(true);
  const desktopReason = ref('');
  const desktop = computed(() => {
    const ready = desktopReady.value && (selected.value?.available ?? false);
    return {
      ready,
      reason: desktopReason.value || selected.value?.reason || (ready ? '' : '等待画面'),
    };
  });
  const busy = ref(false);
  const commandError = ref('');
  const lastError = ref('');
  const frameReady = ref(false);
  const cursorEmbedded = ref(false);
  const transport = ref({ control: true, files: true, media: true });
  const screenStats = shallowRef<ClientStats | null>(null);
  const stats = ref({
    pipeline: null as PipelineStats | null,
    input: null as InputStats | null,
    fps: 0,
    displayedFps: 0,
    bitrateKbps: 0,
    frames: 0,
    displayed: 0,
    droppedDecoded: 0,
    queueSize: 0,
    lagMs: 0,
    p95Ms: 0,
    decoderName: '',
    hardwareDecode: false,
    reason: '',
    decodeMs: 0,
    pendingMs: 0,
    submitMs: 0,
    gpuMs: null as number | null,
  });
  let disposed = false;
  let unsubscribe: (() => void) | undefined;
  let observer: ResizeObserver | undefined;
  let attached = false;
  let commandTimer: ReturnType<typeof setTimeout> | undefined;
  let pendingCommand: { id: number; close: boolean; revision: number } | undefined;
  let lastViewport = '';
  let sendingViewport = false;
  let viewportPending = false;
  function updateViewport() {
    const el = element.value,
      screen = selected.value,
      target = inputTarget.value;
    if (!el || !screen || !target || !attached || disposed) return;
    const parent = el.parentElement;
    if (!parent) return;
    const scale = Math.min(
      1,
      parent.clientWidth / screen.width,
      parent.clientHeight / screen.height,
    );
    el.style.width = `${Math.max(1, screen.width * scale)}px`;
    el.style.height = `${Math.max(1, screen.height * scale)}px`;
    const rect = el.getBoundingClientRect(),
      dpi = window.devicePixelRatio || 1;
    const viewport = {
      x: Math.max(0, Math.round(rect.x * dpi)),
      y: Math.max(0, Math.round(rect.y * dpi)),
      width: Math.round(rect.width * dpi),
      height: Math.round(rect.height * dpi),
      windowWidth: Math.round(window.innerWidth * dpi),
      windowHeight: Math.round(window.innerHeight * dpi),
      visible: document.visibilityState !== 'hidden' && desktop.value.ready,
    };
    const key = JSON.stringify([target, viewport]);
    if (lastViewport === key) return;
    if (sendingViewport) {
      viewportPending = true;
      return;
    }
    lastViewport = key;
    sendingViewport = true;
    void remoteDisplay
      .viewport(session.sessionId, target, viewport)
      .catch((e: unknown) => {
        lastViewport = '';
        const current = inputTarget.value;
        if (
          !disposed &&
          current?.streamId === target.streamId &&
          current.generation === target.generation &&
          current.revision === target.revision
        )
          lastError.value = String(e);
      })
      .finally(() => {
        sendingViewport = false;
        if (viewportPending) {
          viewportPending = false;
          updateViewport();
        }
      });
  }
  function receive(message: VideoMessage) {
    if (disposed) return;
    if (message.type === 'screensState') {
      if (Number(message.revision) < revision.value || !Array.isArray(message.screens)) return;
      screens.value = (message.screens as RemoteScreen[]).map((s) => ({ ...s }));
      detachedScreens.value = Array.isArray(message.detachedScreens)
        ? message.detachedScreens.map(Number)
        : detachedScreens.value;
      revision.value = Number(message.revision);
      const next = Number(message.activeStreamId);
      const exists = (id: number) => screens.value.some((screen) => screen.streamId === id);
      activeStreamId.value =
        session.windowStreamId ??
        (owns(next) && exists(next) ? next : (localScreens.value[0]?.streamId ?? 0));
      if (
        !pendingCommand ||
        (revision.value >= pendingCommand.revision &&
          (pendingCommand.close ? !exists(pendingCommand.id) : next === pendingCommand.id))
      ) {
        pendingCommand = undefined;
        busy.value = false;
        clearTimeout(commandTimer);
      }
      if (typeof message.desktopReady === 'boolean') {
        desktopReady.value = message.desktopReady;
        if (!message.desktopReady) frameReady.value = false;
      }
      if (typeof message.desktopReason === 'string') desktopReason.value = message.desktopReason;
      if (message.transportState) Object.assign(transport.value, message.transportState);
      const streams = message.streams as
        Record<string, { config?: VideoMessage; desktop?: VideoMessage }> | undefined;
      for (const stream of Object.values(streams ?? {})) {
        if (stream.config) receive(stream.config);
        if (stream.desktop) receive(stream.desktop);
      }
    } else if (message.type === 'streamInfo') {
      const screen = screens.value.find((s) => s.streamId === Number(message.streamId));
      if (screen && Number(message.generation) >= screen.generation) Object.assign(screen, message);
    } else if (message.type === 'desktopState') {
      if (message.streamId == null) {
        desktopReady.value = Boolean(message.ready);
        desktopReason.value = String(message.reason ?? '');
        if (!message.ready) frameReady.value = false;
      }
      const screen = screens.value.find((s) => s.streamId === Number(message.streamId));
      if (screen && Number(message.generation) === screen.generation) {
        screen.available = Boolean(message.ready);
        screen.reason = String(message.reason ?? '');
        if (screen.streamId === activeStreamId.value && !message.ready) frameReady.value = false;
      }
    } else if (message.type === 'transportState') {
      const kind = ['control', 'files', 'media'][
        Number(message.kind)
      ] as keyof typeof transport.value;
      if (kind) transport.value[kind] = Boolean(message.available);
    } else if (
      message.type === 'inputStats' &&
      Number(message.streamId) === activeStreamId.value &&
      Number(message.generation) === selected.value?.generation
    ) {
      stats.value.input = message.stats as InputStats;
    } else if (
      message.type === 'rendererStats' &&
      Number(message.streamId) === activeStreamId.value &&
      Number(message.generation) === selected.value?.generation
    ) {
      Object.assign(stats.value, message.stats);
      frameReady.value = Boolean(message.frameReady);
      cursorEmbedded.value = frameReady.value && message.cursorEmbedded === true;
      lastError.value = stats.value.reason;
    } else if (
      message.type === 'screenStats' &&
      Number(message.streamId) === activeStreamId.value &&
      (message.generation == null || Number(message.generation) === selected.value?.generation)
    ) {
      screenStats.value = message as unknown as ClientStats;
    } else if (message.type === 'videoReset') {
      if (
        message.streamId == null ||
        (Number(message.streamId) === activeStreamId.value &&
          Number(message.generation) === selected.value?.generation)
      )
        frameReady.value = false;
    } else if (message.type === 'rendererError') {
      if (
        message.streamId == null ||
        (Number(message.streamId) === activeStreamId.value &&
          Number(message.generation) === selected.value?.generation)
      )
        onFatal(String(message.reason));
    }
    if (message.type !== 'rendererStats' && message.type !== 'screenStats') updateViewport();
  }
  const stopWatch = watch(
    [activeStreamId, () => selected.value?.generation],
    () => {
      frameReady.value = false;
      cursorEmbedded.value = false;
      stats.value.pipeline = null;
      stats.value.input = null;
      screenStats.value = null;
      updateViewport();
    },
    { flush: 'post' },
  );
  async function connect() {
    try {
      const stop = await remoteDisplay.attach(session.sessionId, receive);
      if (disposed) {
        stop();
        await remoteDisplay.detach(session.sessionId);
        return;
      }
      unsubscribe = stop;
      attached = true;
      observer = new ResizeObserver(updateViewport);
      if (element.value?.parentElement) observer.observe(element.value.parentElement);
      window.addEventListener('resize', updateViewport);
      document.addEventListener('visibilitychange', updateViewport);
      updateViewport();
    } catch (error) {
      if (!disposed) onFatal(String(error));
    }
  }
  function close() {
    if (disposed) return;
    disposed = true;
    unsubscribe?.();
    observer?.disconnect();
    stopWatch();
    clearTimeout(commandTimer);
    window.removeEventListener('resize', updateViewport);
    document.removeEventListener('visibilitychange', updateViewport);
    if (attached) void remoteDisplay.detach(session.sessionId).catch(() => undefined);
  }
  async function select(id: number, closeScreen = false) {
    if (disposed || busy.value || session.windowStreamId || !transport.value.control) return;
    if (!owns(id)) {
      if (!closeScreen) await detach(id);
      return;
    }
    if (closeScreen && localScreens.value.length <= 1) return;
    busy.value = true;
    commandError.value = '';
    const oldRevision = revision.value;
    const pending = { id, close: closeScreen, revision: oldRevision };
    pendingCommand = pending;
    try {
      await remoteSession.selectScreen(session.sessionId, id, oldRevision, closeScreen);
      if (!disposed && pendingCommand === pending)
        commandTimer = setTimeout(() => {
          pendingCommand = undefined;
          busy.value = false;
          commandError.value = '屏幕切换未确认，请重试';
        }, 5000);
    } catch (e) {
      if (disposed || pendingCommand !== pending) return;
      pendingCommand = undefined;
      commandError.value = String(e);
      busy.value = false;
    }
  }
  async function detach(id: number) {
    if (disposed || busy.value || session.windowStreamId || !transport.value.control) return;
    if (owns(id) && localScreens.value.length <= 1) return;
    busy.value = true;
    commandError.value = '';
    try {
      await remoteSession.detachScreen(session.sessionId, id);
    } catch (e) {
      commandError.value = String(e);
    } finally {
      busy.value = false;
    }
  }
  return {
    screens,
    detachedScreens,
    localScreens,
    activeStreamId,
    revision,
    busy,
    commandError,
    screenStats,
    inputTarget,
    streamInfo,
    desktop,
    frameReady,
    cursorEmbedded,
    lastError,
    transport,
    stats,
    connect,
    close,
    select,
    closeScreen: (id: number) => select(id, true),
    detach,
  };
}
