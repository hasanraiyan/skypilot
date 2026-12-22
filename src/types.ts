export type SessionStatus = "idle" | "active" | "paused" | "stopped";
export type AgentActivity = "idle" | "listening" | "working" | "speaking" | "paused" | "stopped";

export interface ActionLogEntry {
  timestampMs: number;
  level: "info" | "ok" | "warn" | "stop" | string;
  message: string;
}

export interface StateSnapshot {
  status: SessionStatus;
  activity: AgentActivity;
  micMuted: boolean;
  reason: string | null;
  lastCaptureMs: number | null;
  lastStopLatencyMs: number | null;
  logs: ActionLogEntry[];
}

export interface WindowInfo {
  hwnd: number;
  title: string;
  processName: string;
  pid: number;
  x: number;
  y: number;
  width: number;
  height: number;
  isMinimized: boolean;
  isActive: boolean;
}

export interface CaptureResult {
  width: number;
  height: number;
  captureMs: number;
  encodeMs: number;
  method: string;
  imageDataUrl: string;
}

export interface SmokeTestResult {
  capture: CaptureResult;
  verified: boolean;
  verificationNote: string;
}

export interface UiaElementInfo {
  index: number;
  name: string;
  controlType: string;
  x: number;
  y: number;
  width: number;
  height: number;
  isEnabled: boolean;
  supportsInvoke: boolean;
  supportsValue: boolean;
}

export interface UiaSnapshot {
  hwnd: number;
  elementCount: number;
  elapsedMs: number;
  truncated: boolean;
  elements: UiaElementInfo[];
}

export interface TraceSpan {
  traceId: string;
  spanId: string;
  parentSpanId: string | null;
  name: string;
  startMs: number;
  durationMs: number;
  status: "ok" | "error" | string;
  detail: string;
}

export interface MicTestResult {
  deviceName: string;
  sampleRate: number;
  callbacks: number;
  peak: number;
  avgRms: number;
  verdict: "ok" | "quiet" | "silent" | string;
}
