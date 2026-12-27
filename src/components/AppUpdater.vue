<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { updater } from '../services/updater';
import { edition, loadEdition } from '../services/edition';
import { api } from '../services/api';

onMounted(() => {
  void loadEdition().catch(() => undefined);
  void api
    .platformInfo()
    .then((info) => {
      platform.value = info.platform;
    })
    .catch(() => undefined);
});

defineProps<{ compact?: boolean }>();
const platform = ref<'windows' | 'macos'>();
const { state, percent, busy, checkForUpdates, downloadUpdate, installUpdate } = updater;
const status = computed(() => {
  switch (state.phase) {
    case 'checking':
      return '正在检查更新…';
    case 'available':
      return `发现新版本 v${state.version}`;
    case 'latest':
      return '当前已是最新版本';
    case 'downloading':
      return `正在下载 v${state.version}`;
    case 'ready':
      if (state.automatic && platform.value === 'windows' && !state.error)
        return 'v' + state.version + ' 已下载，等待空闲时安装';
      return `v${state.version} 已下载，等待安装`;
    case 'installing':
      return '正在启动安装程序…';
    default:
      return '检查并安装新版本';
  }
});
const visible = computed(() => ['downloading', 'ready', 'installing'].includes(state.phase));
function bytes(value: number) {
  return `${(value / 1024 / 1024).toFixed(1)} MB`;
}
</script>

<template>
  <div
    v-if="
      ((edition === 'installed' && platform === 'windows') || platform === 'macos') &&
      (!compact || visible)
    "
    class="app-updater"
    aria-live="polite"
  >
    <div class="st">{{ status }}</div>
    <template v-if="visible">
      <progress :value="percent" max="100" aria-label="更新下载进度"></progress>
      <div class="sd num">
        {{ bytes(state.downloaded)
        }}<template v-if="state.total"> / {{ bytes(state.total) }}</template> ·
        {{ percent === undefined ? '下载中' : `${percent}%` }}
      </div>
    </template>
    <template v-if="!compact">
      <p v-if="state.notes" class="release-notes sd">{{ state.notes }}</p>
      <template v-if="platform === 'windows'">
        <label class="automatic-update">
          <input
            type="checkbox"
            :checked="state.automatic"
            @change="updater.setAutomatic(($event.target as HTMLInputElement).checked)"
          />
          空闲时自动安装稳定版更新
        </label>
        <p class="sd">自动更新会等远控会话结束。安装时会重启应用和被控服务，可能需要管理员授权。</p>
      </template>
      <p v-else class="sd">安装时会退出应用并替换当前应用程序。</p>
      <p v-if="state.error" class="error-text" role="alert">{{ state.error }}</p>
      <button
        v-if="platform === 'macos' && state.error"
        type="button"
        @click="api.openReleasePage()"
      >
        打开发布页下载 DMG
      </button>
      <div class="update-actions">
        <button :disabled="busy || state.phase === 'ready'" @click="checkForUpdates">
          检查更新
        </button>
        <button v-if="state.phase === 'available'" @click="downloadUpdate">下载更新</button>
        <button v-if="state.phase === 'ready'" @click="installUpdate">安装更新</button>
      </div>
    </template>
  </div>
</template>

<style scoped>
.app-updater {
  min-width: 0;
}
.automatic-update {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: 8px;
}
progress {
  width: 100%;
  height: 8px;
  margin: 10px 0 4px;
  accent-color: var(--brand);
}
.update-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 12px;
}
.update-actions button {
  padding: 8px 12px;
  border-radius: 8px;
}
.release-notes {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  max-height: 180px;
  overflow: auto;
}
</style>
