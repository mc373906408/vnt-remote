// Shared browser/desktop contracts contain only ordinary values. Adapters own
// FFmpeg frames, GPU handles and browser VideoFrames privately.
import type {
  ClientSessionInfo,
  ConnectionParams,
  InputEventArg,
  ScreenInputTarget,
  ClientStats,
  ClientFecStatus,
  ClientTraffic,
  ClientAudioStatus,
} from './api';

export interface DecoderCapability {
  hevc444?: boolean;
  hevcHdr?: boolean;
  hevcHdr444?: boolean;
  hevcHdr444Reason?: string | null;
  codec: string;
  hardware: boolean;
  software: boolean;
  hardwareReason?: string | null;
  softwareReason?: string | null;
}
export interface VideoViewport {
  x: number;
  y: number;
  width: number;
  height: number;
  windowWidth: number;
  windowHeight: number;
  visible: boolean;
}
export type VideoMessage = Record<string, unknown>;
export type RemoteSessionEvent =
  | { type: 'stats'; value: ClientStats }
  | { type: 'fec'; value: ClientFecStatus }
  | { type: 'traffic'; value: ClientTraffic }
  | { type: 'audio'; value: ClientAudioStatus }
  | { type: 'closed'; value: { sessionId: number; reason: string } };
export interface DisplayAdapter {
  capabilities(): Promise<DecoderCapability[]>;
  attach(sessionId: number, receive: (message: VideoMessage) => void): Promise<() => void>;
  viewport(sessionId: number, target: ScreenInputTarget, viewport: VideoViewport): Promise<void>;
  pause(sessionId: number, target: ScreenInputTarget): Promise<void>;
  detach(sessionId: number): Promise<void>;
}
export interface RemoteSessionAdapter {
  connect(params: ConnectionParams): Promise<ClientSessionInfo>;
  subscribe(sessionId: number, receive: (message: RemoteSessionEvent) => void): Promise<() => void>;
  canCaptureSystemKeys(): boolean;
  canCaptureRelativeMouse?(): boolean;
  sendSecureAttention(sessionId: number): Promise<void>;
  reportVisibleScreen(sessionId: number, streamId: number, generation: number): Promise<void>;
  sendInput(events: InputEventArg[], sessionId: number, target?: ScreenInputTarget): Promise<void>;
  disconnect(sessionId: number): Promise<void>;
  selectScreen(
    sessionId: number,
    streamId: number,
    revision: number,
    close?: boolean,
  ): Promise<void>;
  detachScreen(sessionId: number, streamId: number): Promise<string>;
  setKeyboardCapture(
    sessionId: number,
    enabled: boolean,
    area?: { left: number; top: number; right: number; bottom: number; relative?: boolean },
    target?: ScreenInputTarget,
  ): Promise<boolean>;
}
