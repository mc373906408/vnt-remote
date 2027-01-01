import { reactive, ref, type Ref } from 'vue';
import { Keyboard } from './generated/vnt_keymap';
import type { useConnection } from './connection';

export type Mapping = { preset: string; rules: { from: string; to: string; enabled: boolean }[] };
export const defaults = (): Mapping => ({ preset: 'raw', rules: [] });
export function mapping(key: string): Mapping | undefined {
  try {
    return JSON.parse(localStorage.getItem('vnt/keymap/' + key) || 'null') || undefined;
  } catch {
    return undefined;
  }
}
export function save(key: string, config?: Mapping) {
  if (config) {
    const check = new Keyboard(JSON.stringify(config), 'windows', 'macos');
    check.free();
    localStorage.setItem('vnt/keymap/' + key, JSON.stringify(config));
  } else localStorage.removeItem('vnt/keymap/' + key);
}
export function useInputs(
  video: Ref<HTMLVideoElement | null>,
  session: ReturnType<typeof useConnection>,
) {
  const { state, send, reset } = session;
  const pad = ref(false),
    transform = reactive({ zoom: 1, x: 0, y: 0 });
  let mapper: Keyboard | undefined,
    seq = 0,
    hold = 0,
    drag = false,
    multi = false,
    moved = false;
  let cursor = { x: 0.5, y: 0.5 },
    origin = cursor,
    span = 0,
    midpoint = cursor;
  const touches = new Map<number, { x: number; y: number }>();
  const heldButtons = new Map<number, number>();
  const allowed = () => state.ready && !state.readOnly;
  function load() {
    const config = mapping(session.code.value) || mapping('global') || defaults();
    const local = /Mac|iPhone|iPad/.test(navigator.platform) ? 'macos' : 'windows';
    const next = new Keyboard(JSON.stringify(config), local, state.remote);
    reset();
    mapper?.free();
    mapper = next;
  }
  function clear() {
    clearTimeout(hold);
    touches.clear();
    heldButtons.clear();
    drag = multi = false;
    mapper?.clear();
  }
  function key(id: string, down: boolean) {
    if (!allowed() || !mapper) return;
    const events: [number, boolean][] = JSON.parse(mapper.event(id, down));
    for (const [key, pressed] of events) send('key', { key, down: pressed });
  }
  function physical(e: KeyboardEvent) {
    if (!allowed() || e.isComposing || e.keyCode === 229 || !e.code || e.code === 'F11') return;
    e.preventDefault();
    key(e.code, e.type === 'keydown');
  }
  function shortcut(chord: string) {
    const keys = chord.split('+');
    for (const name of keys) key(name, true);
    for (const name of keys.reverse()) key(name, false);
  }
  function restore() {
    transform.zoom = 1;
    transform.x = transform.y = 0;
  }
  function clamp(v: number, limit = 1) {
    return Math.min(limit, Math.max(0, v));
  }
  function locate(point: { x: number; y: number }) {
    const v = video.value!,
      r = v.getBoundingClientRect();
    const ratio = Math.min(r.width / v.videoWidth, r.height / v.videoHeight);
    const width = ratio * v.videoWidth,
      height = ratio * v.videoHeight;
    if (width && height)
      cursor = {
        x: clamp((point.x - r.left - (r.width - width) / 2) / width),
        y: clamp((point.y - r.top - (r.height - height) / 2) / height),
      };
  }
  function mouse(op: string, data: object = {}) {
    if (!allowed()) return;
    if (op !== 'move') key('', false);
    send(op, { ...cursor, seq: ++seq, ...data });
  }
  function button(down: boolean, id = 1) {
    mouse('button', { button: id, down });
  }
  function wheel(e: WheelEvent) {
    e.preventDefault();
    if (!allowed()) return;
    locate({ x: e.clientX, y: e.clientY });
    const divisor = e.deltaMode === 0 ? 100 : 3;
    mouse('wheel', { dx: e.deltaX / divisor, dy: -e.deltaY / divisor });
  }
  function twoFingers() {
    const [a, b] = Array.from(touches.values());
    const distance = Math.max(1, Math.hypot(a.x - b.x, a.y - b.y));
    const mid = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
    if (span) {
      const dx = mid.x - midpoint.x,
        dy = mid.y - midpoint.y;
      if (pad.value && Math.abs(distance - span) < 3) mouse('wheel', { dx: -dx / 45, dy: dy / 45 });
      else {
        const z = (transform.zoom = Math.max(1, clamp((transform.zoom * distance) / span, 5)));
        const v = video.value!;
        const pan = (offset: number, size: number) =>
          clamp(offset + (size * (z - 1)) / 2, size * (z - 1)) - (size * (z - 1)) / 2;
        transform.x = pan(transform.x + dx, v.clientWidth);
        transform.y = pan(transform.y + dy, v.clientHeight);
      }
    }
    midpoint = mid;
    span = distance;
  }
  function pointer(e: PointerEvent) {
    // A touch started before the first frame must not become a tap or drag after it.
    if (!state.ready) return;
    const el = e.currentTarget as HTMLElement;
    const p = { x: e.clientX, y: e.clientY },
      down = e.type === 'pointerdown',
      up = e.type === 'pointerup';
    if (e.type === 'pointercancel') {
      reset();
      return;
    }
    if (e.type === 'lostpointercapture') {
      if (heldButtons.has(e.pointerId) || touches.has(e.pointerId)) reset();
      return;
    }
    if (down) {
      el.focus({ preventScroll: true });
      el.setPointerCapture(e.pointerId);
    }
    if (e.pointerType !== 'touch') {
      locate(p);
      if (!allowed()) return;
      // Only the first press and last release are down/up. Chord changes arrive as moves.
      const previous = heldButtons.get(e.pointerId) ?? 0;
      const buttons = e.buttons & 0b11111;
      const changed = buttons ^ previous;
      if ((!down && !previous) || !changed) {
        if (!up) mouse('move');
        return;
      }
      if (buttons) heldButtons.set(e.pointerId, buttons);
      else heldButtons.delete(e.pointerId);
      // The low five bits match the protocol order: left, right, middle, X1, X2.
      for (let id = 1; id <= 5; id++) {
        const bit = 1 << (id - 1);
        if (changed & bit) button(Boolean(buttons & bit), id);
      }
      return;
    }
    const old = touches.get(e.pointerId);
    if (!old && !down) return;
    touches.set(e.pointerId, p);
    if (touches.size > 1) {
      clearTimeout(hold);
      multi = true;
      if (drag) {
        button(false);
        drag = false;
      }
      if (touches.size === 2) twoFingers();
    }
    if (multi) {
      if (up) touches.delete(e.pointerId);
      multi = touches.size > 0;
      return;
    }
    if (down) {
      origin = p;
      span = 0;
      moved = false;
      if (!pad.value) locate(p);
      hold = window.setTimeout(() => {
        drag = true;
        button(true);
      }, 350);
    } else if (up) {
      clearTimeout(hold);
      touches.delete(e.pointerId);
      if (!drag && !moved) button(true);
      if (drag || !moved) button(false);
      drag = false;
    } else if (old) {
      if (!moved && Math.hypot(p.x - origin.x, p.y - origin.y) < 4) return;
      clearTimeout(hold);
      moved = true;
      if (pad.value)
        cursor = {
          x: clamp(cursor.x + (p.x - old.x) / el.clientWidth),
          y: clamp(cursor.y + (p.y - old.y) / el.clientHeight),
        };
      else {
        if (!drag) {
          drag = true;
          button(true);
        }
        locate(p);
      }
      mouse('move');
    }
  }
  return {
    clear,
    load,
    physical,
    shortcut,
    pointer,
    wheel,
    pad,
    transform,
    restore,
    dispose: () => {
      clear();
      mapper?.free();
    },
  };
}
