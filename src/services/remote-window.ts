// Desktop window chrome is separate from the session/video contracts. A future
// browser entry can supply its own full-screen controls without a native handle.
import { getCurrentWindow } from '@tauri-apps/api/window';
import { isTauri } from '@tauri-apps/api/core';

export function getRemoteWindow() {
  return isTauri() ? getCurrentWindow() : null;
}
