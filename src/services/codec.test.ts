import { afterEach, describe, expect, it, vi } from 'vitest';
import { remoteDisplay } from './remote';
import { probeCodecSupport, supportedHardwareCodecList } from './codec';
vi.mock('./remote', () => ({ remoteDisplay: { capabilities: vi.fn() } }));
afterEach(() => vi.unstubAllGlobals());
describe('native decoder negotiation', () => {
  it('advertises actual hardware and software capabilities separately', async () => {
    vi.mocked(remoteDisplay.capabilities).mockResolvedValue([
      { codec: 'h264', hardware: true, software: true },
      { codec: 'hevc', hardware: false, software: true },
      { codec: 'av1', hardware: false, software: false },
    ]);
    expect(await probeCodecSupport()).toEqual({ h264: true, hevc: true, av1: false });
    expect(await supportedHardwareCodecList(['h264', 'hevc', 'av1'])).toEqual(['h264']);
  });
  it('preserves the hardware-decoding preference', async () => {
    vi.stubGlobal('localStorage', { getItem: () => '0' });
    expect(await supportedHardwareCodecList(['h264'])).toEqual([]);
  });
});
