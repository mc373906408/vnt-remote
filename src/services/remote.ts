// Composition root. The browser entry point can inject native WebCodecs/WebGPU
// implementations without importing the desktop adapter or native GPU resources.
import type { DisplayAdapter, RemoteSessionAdapter } from './remote-contracts';
export type {
  DecoderCapability,
  DisplayAdapter,
  RemoteSessionAdapter,
  VideoMessage,
  VideoViewport,
  RemoteSessionEvent,
} from './remote-contracts';
export let remoteDisplay: DisplayAdapter;
export let remoteSession: RemoteSessionAdapter;
export function configureRemoteAdapters(session: RemoteSessionAdapter, display: DisplayAdapter) {
  remoteSession = session;
  remoteDisplay = display;
}
