import init, { native_event } from './vnt_mobile_ui.js';
let ready = false;
const pending = [];
window.vntEvent = (event, payload) => {
  if (ready) native_event(event, payload);
  else {
    if (pending.length >= 256) pending.shift();
    pending.push([event, payload]);
  }
};
const post = (value) => {
  const text = JSON.stringify(value);
  if (window.VntNative) window.VntNative.postMessage(text);
  else window.webkit?.messageHandlers?.vnt?.postMessage(text);
};
let lastViewport = '';
let observedVideo = null;
const viewport = () => {
  const element = document.getElementById('native-video');
  if (!element) return;
  if (observedVideo !== element) {
    if (observedVideo) resize.unobserve(observedVideo);
    observedVideo = element;
    resize.observe(element);
  }
  const rect = element.getBoundingClientRect();
  const value = { op: 'uiViewport', x: rect.x, y: rect.y, width: rect.width, height: rect.height };
  const key = JSON.stringify(value);
  if (key !== lastViewport) {
    lastViewport = key;
    post(value);
  }
};
new MutationObserver(viewport).observe(document.getElementById('main'), {
  subtree: true,
  childList: true,
});
const resize = new ResizeObserver(viewport);
resize.observe(document.documentElement);
window.addEventListener('resize', viewport);
window.visualViewport?.addEventListener('resize', viewport);
const editing = () =>
  post({
    op: 'uiTextFocus',
    active: ['INPUT', 'TEXTAREA'].includes(document.activeElement?.tagName),
  });
document.addEventListener('focusin', editing);
document.addEventListener('focusout', () => queueMicrotask(editing));
const held = new Set();
document.addEventListener(
  'keydown',
  (event) => {
    const field = event.target;
    if (!(field instanceof HTMLInputElement) || field.dataset.keyRecording !== 'true') return;
    event.preventDefault();
    event.stopPropagation();
    held.add(event.code);
    const chord = [];
    for (const [active, left, right] of [
      [event.ctrlKey, 'ControlLeft', 'ControlRight'],
      [event.altKey, 'AltLeft', 'AltRight'],
      [event.shiftKey, 'ShiftLeft', 'ShiftRight'],
      [event.metaKey, 'MetaLeft', 'MetaRight'],
    ]) {
      if (active) chord.push(held.has(right) ? right : left);
    }
    if (!chord.includes(event.code)) chord.push(event.code);
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(
      field,
      chord.join('+'),
    );
    field.dispatchEvent(new Event('input', { bubbles: true }));
  },
  true,
);
document.addEventListener('keyup', (event) => held.delete(event.code), true);
window.addEventListener('blur', () => held.clear());
document.addEventListener('focusout', () => held.clear());
await init();
ready = true;
for (const [event, payload] of pending.splice(0)) native_event(event, payload);
viewport();
