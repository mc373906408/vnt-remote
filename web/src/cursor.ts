import { computed, ref, shallowRef, watchPostEffect, type Ref } from 'vue';

type Shape = { width: number; height: number; hotX: number; hotY: number; invert: boolean };
export type CursorUpdate = {
  x: number;
  y: number;
  width: number;
  height: number;
  visible: boolean;
  id: string;
  shape?: Shape;
};
type Bitmap = Shape & { id: string; data: Uint8ClampedArray<ArrayBuffer> };

// A shape header and its binary fragments are contiguous on the ordered channel.
export function useRemoteCursor(video: Ref<HTMLVideoElement | null>) {
  const position = shallowRef<CursorUpdate>();
  const bitmap = shallowRef<Bitmap>();
  const embedded = ref(true);
  const image = ref<HTMLCanvasElement | null>(null),
    mask = ref<HTMLCanvasElement | null>(null);
  const bounds = shallowRef({ left: 0, top: 0, width: 0, height: 0 });
  let pending: Bitmap | undefined,
    offset = 0;

  function clear() {
    pending = undefined;
    bitmap.value = undefined;
    position.value = undefined;
    embedded.value = true;
  }
  function update(message: CursorUpdate) {
    pending = undefined;
    position.value = message;
    const s = message.shape;
    if (!s) return;
    if (
      !Number.isInteger(s.width) ||
      !Number.isInteger(s.height) ||
      s.width < 1 ||
      s.height < 1 ||
      s.width > 256 ||
      s.height > 256
    )
      return;
    offset = 0;
    pending = {
      ...s,
      id: message.id,
      data: new Uint8ClampedArray(s.width * s.height * (s.invert ? 8 : 4)),
    };
  }
  function append(chunk: ArrayBuffer) {
    if (!pending || offset + chunk.byteLength > pending.data.length) {
      pending = undefined;
      return;
    }
    pending.data.set(new Uint8Array(chunk), offset);
    offset += chunk.byteLength;
    if (offset === pending.data.length) {
      bitmap.value = pending;
      pending = undefined;
    }
  }
  watchPostEffect((cleanup) => {
    const v = video.value;
    if (!v || typeof ResizeObserver === 'undefined') return;
    function measure() {
      if (!v?.videoWidth || !v.videoHeight) return;
      const scale = Math.min(v.clientWidth / v.videoWidth, v.clientHeight / v.videoHeight);
      const width = v.videoWidth * scale,
        height = v.videoHeight * scale;
      bounds.value = {
        width,
        height,
        left: (v.clientWidth - width) / 2,
        top: (v.clientHeight - height) / 2,
      };
    }
    const observer = new ResizeObserver(measure);
    observer.observe(v);
    v.addEventListener('resize', measure);
    measure();
    cleanup(() => {
      observer.disconnect();
      v.removeEventListener('resize', measure);
    });
  });
  watchPostEffect(() => {
    const b = bitmap.value;
    if (!b || !image.value || !mask.value) return;
    const size = b.width * b.height * 4;
    for (const canvas of [image.value, mask.value]) {
      canvas.width = b.width;
      canvas.height = b.height;
    }
    image.value
      .getContext('2d')
      ?.putImageData(new ImageData(b.data.subarray(0, size), b.width), 0, 0);
    if (b.invert) {
      const xor = b.data.slice(size);
      for (let i = 3; i < xor.length; i += 4) xor[i] = 255;
      mask.value.getContext('2d')?.putImageData(new ImageData(xor, b.width), 0, 0);
    }
  });
  const style = computed(() => {
    const p = position.value,
      b = bitmap.value,
      r = bounds.value;
    if (embedded.value || !p?.visible || !p.width || !p.height || !b || p.id !== b.id || !r.width)
      return;
    const sx = r.width / p.width,
      sy = r.height / p.height;
    return {
      left: r.left + (p.x - b.hotX) * sx + 'px',
      top: r.top + (p.y - b.hotY) * sy + 'px',
      width: b.width * sx + 'px',
      height: b.height * sy + 'px',
    };
  });
  return { clear, update, append, embedded, image, mask, style };
}
