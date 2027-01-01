import { afterEach, expect, it, vi } from 'vitest';
import { useInputs } from '../web/src/inputs';

// Root CI has no Web build. Vitest matches the unresolved import as written in inputs.ts.
vi.mock('./generated/vnt_keymap', () => ({}));
vi.mock('vue', () => ({ reactive: (value) => value, ref: (value) => ({ value }) }));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('ignores a touch started during a screen change even if the new frame arrives mid-gesture', () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', { setTimeout: globalThis.setTimeout });
  const state = { ready: false, readOnly: false };
  const send = vi.fn();
  const screen = {
    videoWidth: 100,
    videoHeight: 100,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 100, height: 100 }),
    focus() {},
    setPointerCapture() {},
  };
  const inputs = useInputs({ value: screen }, { state, send });
  const touch = (type, clientX = 20) =>
    inputs.pointer({
      type,
      pointerType: 'touch',
      pointerId: 1,
      currentTarget: screen,
      clientX,
      clientY: 40,
    });

  touch('pointerdown');
  state.ready = true;
  vi.advanceTimersByTime(400);
  touch('pointermove', 60);
  touch('pointerup', 60);
  expect(send).not.toHaveBeenCalled();

  touch('pointerdown');
  touch('pointerup');
  expect(send.mock.calls.map(([op, data]) => [op, data.down])).toEqual([
    ['button', true],
    ['button', false],
  ]);
});
