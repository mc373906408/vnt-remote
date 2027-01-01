<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue';
import {
  Activity,
  ArrowRight,
  Check,
  Clipboard,
  Copy,
  Eye,
  EyeOff,
  Keyboard as Keys,
  KeyRound,
  LockKeyhole,
  Maximize,
  Monitor,
  MonitorCog,
  MousePointer2,
  Power,
  RotateCcw,
  Settings2,
  Touchpad,
  Trash2,
  Volume2,
  VolumeX,
  X,
} from 'lucide-vue-next';
import { dimensions, resolutions, useConnection, type Display, type Options } from './connection';
import { defaults, mapping, save, useInputs } from './inputs';
import logo from '../../desktop/icons/64x64.png';

const options = reactive<Options>({
  codec: 'auto',
  size: 'auto',
  fps: 60,
  mbps: 15,
  audio: true,
  viewOnly: false,
});
const video = ref<HTMLVideoElement | null>(null),
  stage = ref<HTMLElement | null>(null),
  shell = ref<HTMLElement | null>(null);
const password = ref(''),
  reveal = ref(false),
  invite = ref(''),
  advanced = ref(false),
  panel = ref(''),
  muted = ref(false);
const session = useConnection(video, options, () => inputs.clear());
const { state, code, stop, change, send } = session;
const { image: cursorImage, mask: cursorMask, style: cursorStyle } = session.cursor;
const inputs = useInputs(video, session);
const { transform, pad } = inputs;
const active = computed(() => state.screens.find((s) => s.id === state.active));
const stats = computed(() => {
  const s = state.stats;
  return [
    ['连接路径', s.route],
    ['实际编码', s.codec],
    ['画面尺寸', s.resolution],
    ['接收帧率', s.received + ' fps'],
    ['解码帧率', s.decoded + ' fps'],
    ['呈现帧率', s.shown + ' fps'],
    ['实际码率', s.mbps + ' Mbps'],
    ['往返延迟', s.rtt + ' ms'],
    ['丢包率', s.loss + ' %'],
    ['单帧解码', s.decodeMs + ' ms'],
  ];
});
function join() {
  if (!code.value.trim() || (!invite.value && !password.value.trim())) return;
  session.connect(password.value, invite.value);
  password.value = '';
  reveal.value = false;
}
function closePanel() {
  panel.value = '';
  nextTick(() => stage.value?.focus({ preventScroll: true }));
}
function toggle(name: string) {
  session.reset();
  state.error = '';
  if (panel.value === name) {
    closePanel();
    return;
  }
  if (name === '键盘映射') editMap(false);
  if (name === '虚拟屏') {
    const current = state.screens.find((s) => s.virtualDisplay)?.virtualDisplay;
    if (current) {
      Object.assign(display, current);
      displaySize.value = 'custom';
    } else {
      Object.assign(display, { mode: 'extend', hz: 60, hiDpi: false });
      setSize('auto');
    }
  }
  panel.value = name;
}
function select(id: number) {
  if (state.active !== id) change('select', { id });
  closePanel();
}
const display = reactive<Display>({
    mode: 'extend',
    width: 1920,
    height: 1080,
    hz: 60,
    hiDpi: false,
  }),
  displaySize = ref('auto');
function setSize(value: string) {
  displaySize.value = value;
  if (value !== 'custom') [display.width, display.height] = dimensions(value);
}
function applyDisplay(mode: string) {
  change('display', { options: { ...display, mode } });
  closePanel();
}
const deviceOnly = ref(true),
  draft = ref(defaults()),
  stored = ref(false);
const scope = () => (deviceOnly.value ? code.value : 'global');
function editMap(global: boolean) {
  deviceOnly.value = !global;
  const value = mapping(scope());
  stored.value = !!value;
  draft.value = value || mapping('global') || defaults();
}
function persist(remove = false) {
  try {
    save(scope(), remove ? undefined : draft.value);
    inputs.load();
    closePanel();
  } catch (e) {
    state.error = String(e);
  }
}
const recordedKeys = new Set<string>();
const keyboardText = ref('');
const composingText = ref(false);
const canTypeText = computed(
  () => state.ready && !state.readOnly && !composingText.value && keyboardText.value.length > 0,
);
function record(e: KeyboardEvent, rule: { from: string; to: string }, field: 'from' | 'to') {
  if (!e.code || e.repeat || e.isComposing) return;
  recordedKeys.add(e.code);
  rule[field] = Array.from(recordedKeys).join('+');
}
function sendText(text: string) {
  if (!text || !state.ready || state.readOnly || !state.clipboard) return false;
  if (new TextEncoder().encode(JSON.stringify(text)).length > 60000) {
    state.error = '请分段发送，每次最多 60 KB';
    return false;
  }
  return send('paste', { text });
}
function paste() {
  if (sendText(state.text)) {
    state.text = '';
    closePanel();
  }
}
function typeText() {
  if (!canTypeText.value) return;
  const text = keyboardText.value;
  if (/^[a-zA-Z0-9 ]+$/.test(text)) {
    for (const char of text) {
      if (char === ' ') inputs.shortcut('Space');
      else if (/[A-Z]/.test(char)) inputs.shortcut('Shift+' + char);
      else inputs.shortcut(char);
    }
  } else if (!state.clipboard) {
    state.error = '输入中文或符号需要被控端允许文本剪贴板';
    return;
  } else if (!sendText(text)) return;
  keyboardText.value = '';
}
async function copy() {
  try {
    await navigator.clipboard.writeText(state.text);
    closePanel();
  } catch {
    state.error = '浏览器未授权，请手动复制文本';
  }
}
async function fullscreen() {
  if (document.fullscreenElement) {
    await document.exitFullscreen();
    return;
  }
  if (shell.value?.requestFullscreen) await shell.value.requestFullscreen();
  else shell.value?.classList.toggle('immersive');
}
function audio() {
  if (video.value) {
    video.value.muted = !video.value.muted;
    void session.play();
  }
}
function blur() {
  recordedKeys.clear();
  if (state.online) session.reset();
}
function visibility() {
  if (document.hidden) blur();
  else if (state.online) send('keyframe');
}
function leave() {
  stop();
}
watch(
  () => state.remote,
  (remote) => {
    if (remote) {
      inputs.load();
      invite.value = '';
    }
  },
);
watch(
  () => state.online,
  () => {
    panel.value = '';
    inputs.restore();
  },
);
watch(
  () => state.ready,
  (ready) => {
    if (ready && !panel.value) closePanel();
  },
);
watch(
  () => state.active,
  () => inputs.restore(),
);
watch([panel, () => state.active, () => state.ready], () => {
  keyboardText.value = '';
  composingText.value = false;
});
onMounted(() => {
  const parts = location.hash.match(/^#([A-F0-9]{12}):([a-f0-9]{64})$/i);
  if (parts) {
    code.value = parts[1];
    invite.value = parts[2];
    history.replaceState(null, '', location.pathname);
  }
  window.addEventListener('blur', blur);
  window.addEventListener('pagehide', leave);
  document.addEventListener('visibilitychange', visibility);
});
onBeforeUnmount(() => {
  window.removeEventListener('blur', blur);
  window.removeEventListener('pagehide', leave);
  document.removeEventListener('visibilitychange', visibility);
  stop();
  inputs.dispose();
});
</script>

<template>
  <main v-if="!state.online" class="entrance">
    <form class="join" @submit.prevent="join">
      <header class="brand"><img :src="logo" alt="" width="38" height="38" />VNT Remote</header>
      <h1>{{ invite ? '加入远程邀请' : '连接远程桌面' }}</h1>
      <fieldset :disabled="state.busy">
        <label
          >设备码
          <div class="field">
            <Monitor /><input
              v-model="code"
              :readonly="!!invite"
              placeholder="输入 12 位设备码"
              autocapitalize="characters"
              minlength="12"
              maxlength="16"
              pattern="[a-fA-F0-9](?:[ \-]?[a-fA-F0-9]){11}"
              required
            /></div
        ></label>
        <label v-if="!invite"
          >访问密码
          <div class="field">
            <LockKeyhole /><input
              v-model="password"
              placeholder="输入被控端访问密码"
              autocomplete="current-password"
              :type="reveal ? 'text' : 'password'"
              required
            /><button type="button" aria-label="显示或隐藏密码" @click="reveal = !reveal">
              <EyeOff v-if="reveal" /><Eye v-else />
            </button></div
        ></label>
        <button
          v-else
          type="button"
          class="subtle"
          @click="
            invite = '';
            code = '';
          "
        >
          使用设备码和密码
        </button>
        <div class="inline">
          <label class="tick"><input v-model="options.viewOnly" type="checkbox" />仅观看</label
          ><button
            type="button"
            class="plain"
            :aria-expanded="advanced"
            @click="advanced = !advanced"
          >
            <Settings2 />连接设置
          </button>
        </div>
        <div v-if="advanced" class="fields">
          <label
            >视频编码<select v-model="options.codec">
              <option value="auto">自动 · 优先 H.265</option>
              <option value="h265">H.265</option>
              <option value="h264">H.264</option>
            </select></label
          >
          <label
            >目标分辨率<select v-model="options.size">
              <option v-for="[value, name] in resolutions" :key="value" :value="value">
                {{ name }}
              </option>
            </select></label
          >
          <label
            >帧率 (fps)<select v-model.number="options.fps">
              <option v-for="n in [30, 60, 90, 120, 144]" :key="n">{{ n }}</option>
            </select></label
          >
          <label
            >码率 (Mbps)<input
              v-model.number="options.mbps"
              type="number"
              min="1"
              max="500"
              required
          /></label>
          <label class="tick"><input type="checkbox" v-model="options.audio" />系统声音</label>
        </div>
      </fieldset>
      <p v-if="state.error" class="error" role="alert">{{ state.error }}</p>
      <button class="primary connect" v-if="!state.busy">
        {{ invite ? '接受邀请' : '连接' }}<ArrowRight />
      </button>
      <button v-else class="connect" type="button" @click="stop()">{{ state.notice }} 取消</button>
    </form>
  </main>
  <main v-else ref="shell" class="session">
    <nav aria-label="远控工具栏">
      <strong><img :src="logo" width="28" height="28" alt="VNT Remote" />{{ code }}</strong>
      <span v-if="state.readOnly" class="readonly">只读</span>
      <div class="tools">
        <button title="选择屏幕" @click="toggle('屏幕')">
          <Monitor /><span>{{ active?.name || '屏幕' }}</span>
        </button>
        <button v-if="state.capabilities & 32" title="虚拟屏" @click="toggle('虚拟屏')">
          <MonitorCog /><span>虚拟屏</span>
        </button>
        <template v-if="!state.readOnly">
          <button title="键盘与快捷键" @click="toggle('快捷键')"><Keys /><span>键盘</span></button>
          <button title="键盘映射" @click="toggle('键盘映射')">
            <KeyRound /><span>映射</span>
          </button>
          <button v-if="state.clipboard" title="剪贴板与文本输入" @click="toggle('剪贴板')">
            <Clipboard /><span>文本</span>
          </button>
          <button
            :title="pad ? '切换为直接触控' : '切换为触控板'"
            :aria-pressed="pad"
            @click="pad = !pad"
          >
            <Touchpad v-if="pad" /><MousePointer2 v-else /><span>{{
              pad ? '触控板' : '触控'
            }}</span>
          </button>
        </template>
        <button v-if="options.audio" title="系统声音" @click="audio">
          <VolumeX v-if="muted" /><Volume2 v-else />
        </button>
        <button title="网络统计" @click="toggle('网络统计')">
          <Activity /><span>{{ state.stats.route }}</span>
        </button>
        <button v-if="transform.zoom > 1" title="重置缩放" @click="inputs.restore">
          <RotateCcw />
        </button>
        <button title="全屏" @click="fullscreen"><Maximize /></button>
      </div>
      <button class="disconnect" title="断开连接" @click="stop()">
        <Power /><span>断开</span>
      </button>
    </nav>
    <section
      ref="stage"
      class="stage"
      tabindex="0"
      aria-label="远程桌面"
      @blur="blur"
      @contextmenu.prevent
      @wheel="inputs.wheel"
      @keydown="inputs.physical"
      @keyup="inputs.physical"
      @pointerdown="inputs.pointer"
      @pointermove="inputs.pointer"
      @pointerup="inputs.pointer"
      @pointercancel="inputs.pointer"
      @lostpointercapture="inputs.pointer"
    >
      <div
        class="picture"
        :style="{
          transform:
            'translate(' + transform.x + 'px,' + transform.y + 'px) scale(' + transform.zoom + ')',
        }"
      >
        <video ref="video" playsinline autoplay @volumechange="muted = !!video?.muted" />
        <canvas
          v-show="state.ready && cursorStyle"
          ref="cursorMask"
          class="cursor-mask"
          :style="cursorStyle"
          aria-hidden="true"
        />
        <canvas
          v-show="state.ready && cursorStyle"
          ref="cursorImage"
          :style="cursorStyle"
          aria-hidden="true"
        />
      </div>
      <div v-if="!state.ready" class="loading" role="status">
        {{ active?.reason || state.notice || '等待关键帧…' }}
      </div>
    </section>
    <button
      v-if="state.error || state.needsPlay"
      class="notice"
      @click="state.error ? (state.error = '') : audio()"
    >
      {{ state.error || '点击启用声音' }} <X />
    </button>
    <aside v-if="panel" @keydown.esc="closePanel">
      <header>
        <h2>{{ panel }}</h2>
        <button title="关闭" @click="closePanel"><X /></button>
      </header>
      <template v-if="panel === '屏幕'">
        <button
          v-for="s in state.screens"
          class="screen"
          :key="s.id"
          :disabled="!s.available"
          @click="select(s.id)"
        >
          {{ s.name }} · {{ s.width }} × {{ s.height }}
          {{ s.virtualDisplay ? s.virtualDisplay.hz + ' Hz' : '' }} {{ s.reason }}
          <Check v-if="s.id === state.active" />
        </button>
      </template>
      <form v-if="panel === '虚拟屏'" @submit.prevent="applyDisplay(display.mode)">
        <div class="fields">
          <label
            >模式<select v-model="display.mode">
              <option value="extend">扩展</option>
              <option v-if="state.capabilities & 64" value="exclusive">独占</option>
              <option v-if="display.mode === 'auto'" value="auto">无头</option>
            </select></label
          >
          <label
            >刷新率<select v-model="display.hz">
              <option v-for="n in [60, 90, 120, 144]" :key="n" :value="n">{{ n }} Hz</option>
            </select></label
          >
          <label
            >尺寸<select v-model="displaySize" @change="setSize(displaySize)">
              <option v-for="[value, name] in resolutions" :key="value" :value="value">
                {{ name }}
              </option>
              <option value="custom">自定义</option>
            </select></label
          >
          <button
            type="button"
            @click="[display.width, display.height] = [display.height, display.width]"
          >
            旋转方向
          </button>
          <label
            >宽度<input
              v-model.number="display.width"
              type="number"
              min="240"
              max="8192"
              step="2"
              required
              @input="displaySize = 'custom'"
          /></label>
          <label
            >高度<input
              v-model.number="display.height"
              type="number"
              min="240"
              max="8192"
              step="2"
              required
              @input="displaySize = 'custom'"
          /></label>
          <label v-if="['windows', 'macos', 'linux'].includes(state.remote)" class="tick"
            ><input type="checkbox" v-model="display.hiDpi" />HiDPI</label
          >
        </div>
        <footer>
          <button
            type="button"
            v-if="state.screens.some((s) => s.virtualDisplay)"
            @click="applyDisplay('off')"
          >
            关闭虚拟屏</button
          ><button class="primary">应用</button>
        </footer>
      </form>
      <template v-if="panel === '快捷键'">
        <form class="inline" @submit.prevent="typeText">
          <input
            v-model="keyboardText"
            aria-label="键盘输入"
            :placeholder="state.clipboard ? '输入文字，支持中文' : '输入英文字母、数字或空格'"
            @compositionstart="composingText = true"
            @compositionend="composingText = false"
            @change="composingText = false"
            autocomplete="off"
            autocapitalize="off"
            autocorrect="off"
            enterkeyhint="send"
            :disabled="!state.ready"
          />
          <button class="primary" :disabled="!canTypeText">发送</button>
        </form>
        <div class="shortcuts">
          <button
            v-for="key in [
              'Esc',
              'Tab',
              'Enter',
              'Backspace',
              'Delete',
              'Win',
              'Ctrl+C',
              'Ctrl+V',
              'Ctrl+Z',
              'Ctrl+A',
              'Alt+Tab',
              'Ctrl+Shift+Esc',
              'Win+D',
              'Win+R',
              'Win+Tab',
              'Alt+F4',
              'ArrowLeft',
              'ArrowUp',
              'ArrowDown',
              'ArrowRight',
            ]"
            :key="key"
            @click="inputs.shortcut(key)"
          >
            {{ key }}
          </button>
        </div>
      </template>
      <template v-if="panel === '键盘映射'">
        <div class="fields">
          <label
            >适用范围<select
              :value="deviceOnly ? 'device' : 'global'"
              @change="editMap(deviceOnly)"
            >
              <option value="device">此设备</option>
              <option value="global">全部设备</option>
            </select></label
          >
          <label
            >预设<select v-model="draft.preset">
              <option value="raw">原始键位</option>
              <option value="auto">跨系统自动</option>
              <option value="macToPc">Mac → PC</option>
              <option value="pcToMac">PC → Mac</option>
            </select></label
          >
        </div>
        <p>选中输入框后按键录制，可粘贴组合键名称。</p>
        <div class="rule" v-for="(rule, i) in draft.rules" :key="i">
          <input type="checkbox" v-model="rule.enabled" aria-label="启用规则" />
          <input
            aria-label="原按键"
            v-model="rule.from"
            placeholder="CapsLock"
            @keydown.stop.prevent="record($event, rule, 'from')"
            @keyup="recordedKeys.delete($event.code)"
            @blur="recordedKeys.clear()"
          /><ArrowRight />
          <input
            aria-label="目标键"
            v-model="rule.to"
            placeholder="Esc"
            @keydown.stop.prevent="record($event, rule, 'to')"
            @keyup="recordedKeys.delete($event.code)"
            @blur="recordedKeys.clear()"
          />
          <button title="删除" @click="draft.rules.splice(i, 1)"><Trash2 /></button>
        </div>
        <button @click="draft.rules.push({ from: '', to: '', enabled: true })">添加规则</button>
        <footer>
          <button :disabled="!stored" @click="persist(true)">
            {{ deviceOnly ? '跟随全局' : '恢复默认' }}</button
          ><button class="primary" @click="persist()">保存</button>
        </footer>
      </template>
      <template v-if="panel === '剪贴板'">
        <textarea
          v-model="state.text"
          placeholder="输入或粘贴文本，可使用中文输入法"
          rows="6"
          aria-label="剪贴板文本"
        />
        <footer>
          <button @click="copy"><Copy />复制到本机</button
          ><button class="primary" @click="paste">粘贴到远端</button>
        </footer>
      </template>
      <template v-if="panel === '网络统计'">
        <p v-if="state.fallback">{{ state.fallback }}</p>
        <dl>
          <template v-for="[name, value] in stats" :key="name"
            ><dt>{{ name }}</dt>
            <dd>{{ value }}</dd></template
          >
        </dl>
      </template>
    </aside>
  </main>
</template>
