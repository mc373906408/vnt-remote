import { remoteDisplay } from './remote';

export interface CodecSupport {
  h264: boolean;
  hevc: boolean;
  av1: boolean;
}

export async function probeCodecSupport(): Promise<CodecSupport> {
  const capabilities = await remoteDisplay.capabilities().catch(() => []);
  const supports = (codec: string) =>
    capabilities.some((c) => c.codec === codec && (c.hardware || c.software));
  return { h264: supports('h264'), hevc: supports('hevc'), av1: supports('av1') };
}
export async function supportedCodecList(): Promise<string[]> {
  const supported = await probeCodecSupport();
  return (['av1', 'hevc', 'h264'] as const).filter((codec) => supported[codec]);
}
export async function supportedHardwareCodecList(codecs: string[]): Promise<string[]> {
  if (!loadHwDecodePref()) return [];
  const caps = await remoteDisplay.capabilities();
  return codecs.filter((codec) => caps.some((c) => c.codec === codec && c.hardware));
}
const HW_DECODE_KEY = 'vnt.hwDecode';
export function loadHwDecodePref(): boolean {
  try {
    return localStorage.getItem(HW_DECODE_KEY) !== '0';
  } catch {
    return true;
  }
}
export function saveHwDecodePref(on: boolean) {
  try {
    localStorage.setItem(HW_DECODE_KEY, on ? '1' : '0');
  } catch {
    /* preference is session-only */
  }
}
