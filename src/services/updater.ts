import { computed, reactive, readonly, watch } from 'vue';
import { check, type Update } from '@tauri-apps/plugin-updater';
import { edition, loadEdition } from './edition';
import { api } from './api';
import { loadAutomaticUpdatesPref, saveAutomaticUpdatesPref } from './prefs';

type Phase = 'idle' | 'checking' | 'available' | 'latest' | 'downloading' | 'ready' | 'installing';

// Module lifetime owns both the native update resource and progress, independent of views.
const state = reactive({
  automatic: loadAutomaticUpdatesPref(),
  phase: 'idle' as Phase,
  version: '',
  notes: '',
  downloaded: 0,
  total: undefined as number | undefined,
  error: '',
});
let update: Update | null = null;
const busy = computed(() => ['checking', 'downloading', 'installing'].includes(state.phase));
const percent = computed(() =>
  ['ready', 'installing'].includes(state.phase)
    ? 100
    : state.total
      ? Math.min(100, Math.floor((state.downloaded / state.total) * 100))
      : undefined,
);

async function checkForUpdates() {
  try {
    await loadEdition();
    const platform = await api.platformInfo();
    if (edition.value !== 'installed' && platform.platform !== 'macos') return;
  } catch (error) {
    state.phase = 'idle';
    state.error = `检查更新失败：${String(error)}`;
    return;
  }
  if (busy.value || state.phase === 'ready') return;
  state.phase = 'checking';
  state.error = '';
  try {
    if (update) await update.close();
    update = null;
    state.version = '';
    state.notes = '';
    state.downloaded = 0;
    state.total = undefined;
    update = await check({ timeout: 30_000 });
    state.version = update?.version ?? '';
    state.notes = update?.body ?? '';
    state.phase = update ? 'available' : 'latest';
  } catch (error) {
    state.phase = 'idle';
    state.error = `检查更新失败：${String(error)}`;
  }
}

async function downloadUpdate() {
  if (!update || busy.value || state.phase !== 'available') return;
  state.phase = 'downloading';
  state.downloaded = 0;
  state.total = undefined;
  state.error = '';
  try {
    await update.download(
      (event) => {
        if (event.event === 'Started') state.total = event.data.contentLength;
        if (event.event === 'Progress') state.downloaded += event.data.chunkLength;
      },
      { timeout: 30 * 60_000 },
    );
    // download() resolves only after signature verification has succeeded.
    state.phase = 'ready';
  } catch (error) {
    state.phase = 'available';
    state.error = `下载更新失败，可重试：${String(error)}`;
  }
}

async function installUpdate(stillEnabled?: () => boolean) {
  if (!update || state.phase !== 'ready') return;
  state.phase = 'installing';
  state.error = '';
  let desktopHandoffPrepared = false;
  try {
    if ((await api.platformInfo()).platform === 'windows') {
      desktopHandoffPrepared = true;
      await api.desktopUpdateHandoff(true);
      // A session may have opened, or the user may have opted out, while
      // downloading or handing off to the Windows service.
      if (stillEnabled && (!(await api.desktopUpdateIdle()) || !stillEnabled())) {
        await api.desktopUpdateHandoff(false);
        state.phase = 'ready';
        return;
      }
    }
    await update.install();
  } catch (error) {
    if (desktopHandoffPrepared) await api.desktopUpdateHandoff(false).catch(() => {});
    state.phase = 'ready';
    state.error = `安装更新失败，可重试：${String(error)}`;
  }
}

function setAutomatic(enabled: boolean) {
  saveAutomaticUpdatesPref(enabled);
  state.automatic = enabled;
}

const CHECK_INTERVAL = 6 * 60 * 60_000;
const BUSY_RETRY = 60_000;
const ERROR_RETRY = 30 * 60_000;

async function automaticCycle(active: () => boolean) {
  if (busy.value || !(await api.desktopUpdateIdle())) return BUSY_RETRY;
  if (!active()) return CHECK_INTERVAL;
  if (state.phase !== 'ready') {
    await checkForUpdates();
    if (state.error) return ERROR_RETRY;
    if (!active() || !update) return CHECK_INTERVAL;
    await downloadUpdate();
    if (state.error) return ERROR_RETRY;
  }
  if (!active() || !(await api.desktopUpdateIdle())) return BUSY_RETRY;
  if (active()) await installUpdate(active);
  // Avoid repeating a failed installer or UAC prompt on the idle poll.
  return state.phase === 'ready' && !state.error ? BUSY_RETRY : CHECK_INTERVAL;
}

// Owned by the main window, independent of the settings and progress views.
function startAutomaticUpdates() {
  return watch(
    () => state.automatic,
    (enabled, _, onCleanup) => {
      if (!enabled) return;
      let stopped = false;
      let timer: ReturnType<typeof setTimeout>;
      onCleanup(() => {
        stopped = true;
        clearTimeout(timer);
      });
      async function run() {
        let delay = ERROR_RETRY;
        try {
          delay = await automaticCycle(() => !stopped);
        } catch (error) {
          if (!stopped) state.error = '自动更新检查失败：' + String(error);
        }
        if (!stopped) timer = setTimeout(run, delay);
      }
      void run();
    },
    { immediate: true, flush: 'sync' },
  );
}

export const updater = {
  state: readonly(state),
  busy,
  percent,
  checkForUpdates,
  downloadUpdate,
  installUpdate: () => installUpdate(),
  setAutomatic,
  startAutomaticUpdates,
};
