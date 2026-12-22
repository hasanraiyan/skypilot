import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isRegistered, register, unregister } from "@tauri-apps/plugin-global-shortcut";
import type {
  CaptureResult,
  SmokeTestResult,
  StateSnapshot,
  UiaSnapshot,
  WindowInfo,
} from "./types";

const HOTKEY_CANDIDATES = [
  { accel: "CommandOrControl+Shift+Space", label: "Ctrl+Shift+Space" },
  { accel: "CommandOrControl+Alt+Space", label: "Ctrl+Alt+Space" },
  { accel: "Alt+Shift+Space", label: "Alt+Shift+Space" },
];

type Tab = "control" | "windows" | "uia" | "settings" | "log";

export default function App() {
  const [state, setState] = useState<StateSnapshot>({
    status: "idle",
    reason: null,
    lastCaptureMs: null,
    lastStopLatencyMs: null,
    logs: [],
  });
  const [tab, setTab] = useState<Tab>("control");
  const [activeWin, setActiveWin] = useState<WindowInfo | null>(null);
  const [windows, setWindows] = useState<WindowInfo[]>([]);
  const [capture, setCapture] = useState<CaptureResult | null>(null);
  const [verifyNote, setVerifyNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [uiaSnap, setUiaSnap] = useState<UiaSnapshot | null>(null);
  const [hasKey, setHasKey] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [modelId, setModelId] = useState("gemini-live-1");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [hotkeyLabel, setHotkeyLabel] = useState<string>("Ctrl+Shift+Space");

  const refreshWindows = useCallback(async () => {
    try {
      const [active, list] = await Promise.all([
        invoke<WindowInfo | null>("get_active_window"),
        invoke<WindowInfo[]>("list_windows"),
      ]);
      setActiveWin(active);
      setWindows(list);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    invoke<StateSnapshot>("get_state").then(setState).catch(() => {});
    invoke<boolean>("has_gemini_api_key").then(setHasKey).catch(() => {});
    refreshWindows();

    const unlistenPromise = listen<StateSnapshot>("skypilot://state", (ev) => {
      setState(ev.payload);
    });

    const interval = window.setInterval(() => {
      invoke<WindowInfo | null>("get_active_window")
        .then(setActiveWin)
        .catch(() => {});
    }, 1500);

    let cancelled = false;
    let boundHotkey: string | null = null;
    (async () => {
      for (const candidate of HOTKEY_CANDIDATES) {
        if (cancelled) return;
        try {
          const already = await isRegistered(candidate.accel);
          if (already) await unregister(candidate.accel).catch(() => {});
          await register(candidate.accel, async (event) => {
            if (event.state !== "Pressed") return;
            const win = getCurrentWindow();
            const vis = await win.isVisible();
            if (vis) {
              await win.hide();
            } else {
              await win.show();
              await win.setFocus();
            }
          });
          if (cancelled) {
            unregister(candidate.accel).catch(() => {});
            return;
          }
          boundHotkey = candidate.accel;
          setHotkeyLabel(candidate.label);
          return;
        } catch {
          // Try next fallback shortcut
        }
      }
      if (!cancelled) {
        setHotkeyLabel("Tray icon");
      }
    })();

    return () => {
      cancelled = true;
      window.clearInterval(interval);
      unlistenPromise.then((fn) => fn());
      if (boundHotkey) unregister(boundHotkey).catch(() => {});
    };
  }, [refreshWindows]);

  const handleCapture = async (hwnd: number | null) => {
    setError(null);
    setBusy(true);
    try {
      const res = await invoke<CaptureResult>("capture_target", { hwnd });
      setCapture(res);
      setVerifyNote(null);
      setTab("control");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleInspectUia = async (hwnd: number) => {
    setError(null);
    setBusy(true);
    try {
      const snap = await invoke<UiaSnapshot>("inspect_window_uia", { hwnd });
      setUiaSnap(snap);
      setTab("uia");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSmokeTest = async () => {
    setError(null);
    setVerifyNote(null);
    setBusy(true);
    try {
      const res = await invoke<SmokeTestResult>("run_notepad_smoke_test");
      setCapture(res.capture);
      setVerifyNote({ ok: res.verified, text: res.verificationNote });
      await refreshWindows();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSaveKey = async () => {
    setError(null);
    try {
      await invoke("save_gemini_api_key", { apiKey: apiKeyInput });
      setApiKeyInput("");
      setHasKey(true);
    } catch (e) {
      setError(String(e));
    }
  };

  const handleDeleteKey = async () => {
    setError(null);
    try {
      await invoke("delete_gemini_api_key");
      setHasKey(false);
    } catch (e) {
      setError(String(e));
    }
  };

  const formatTime = (ms: number) =>
    new Date(ms).toLocaleTimeString([], {
      hour12: false,
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });

  return (
    <div className="shell">
      <div className="titlebar" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region>
          <span className="brand-dot" />
          <span className="brand-name">SkyPilot</span>
          <span className="brand-sub">Phase 2</span>
        </div>
        <div className="win-btns">
          <button
            className="icon-btn"
            title={`Hide to tray (${hotkeyLabel})`}
            onClick={() => getCurrentWindow().hide()}
          >
            —
          </button>
          <button
            className="icon-btn"
            title="Close"
            onClick={() => getCurrentWindow().close()}
          >
            ✕
          </button>
        </div>
      </div>

      <div className="status-bar">
        <span className={`pill ${state.status}`}>
          <span className="pill-dot" />
          {state.status}
        </span>
        <div className="controls">
          <button
            className="btn btn-primary"
            disabled={state.status === "active"}
            onClick={() => invoke<StateSnapshot>("start_session").then(setState)}
          >
            Start
          </button>
          <button
            className="btn btn-warn"
            disabled={state.status !== "active"}
            onClick={() => invoke<StateSnapshot>("pause_session").then(setState)}
          >
            Pause
          </button>
          <button
            className="btn btn-stop"
            onClick={() => invoke<StateSnapshot>("stop_session").then(setState)}
          >
            Stop
          </button>
        </div>
      </div>

      <div className="telemetry">
        <div className="metric">
          <div className="metric-label">WGC Capture</div>
          <div className="metric-val">
            {state.lastCaptureMs != null ? `${state.lastCaptureMs.toFixed(1)} ms` : "—"}
          </div>
        </div>
        <div className="metric">
          <div className="metric-label">Last Stop</div>
          <div className="metric-val">
            {state.lastStopLatencyMs != null ? `${state.lastStopLatencyMs.toFixed(2)} ms` : "—"}
          </div>
        </div>
        <div className="metric">
          <div className="metric-label">API Key</div>
          <div className="metric-val">{hasKey ? "Vault OK" : "Not set"}</div>
        </div>
      </div>

      {state.reason && <div className="reason">{state.reason}</div>}

      <div className="tabs">
        <button className={`tab ${tab === "control" ? "active" : ""}`} onClick={() => setTab("control")}>
          Control
        </button>
        <button
          className={`tab ${tab === "windows" ? "active" : ""}`}
          onClick={() => {
            setTab("windows");
            refreshWindows();
          }}
        >
          Win ({windows.length})
        </button>
        <button className={`tab ${tab === "uia" ? "active" : ""}`} onClick={() => setTab("uia")}>
          UIA
        </button>
        <button className={`tab ${tab === "settings" ? "active" : ""}`} onClick={() => setTab("settings")}>
          Live
        </button>
        <button className={`tab ${tab === "log" ? "active" : ""}`} onClick={() => setTab("log")}>
          Log
        </button>
      </div>

      <div className="body">
        {error && <div className="error-box">{error}</div>}

        {tab === "control" && (
          <>
            <div className="card">
              <div className="card-title">
                <span>Active Window</span>
                <button className="btn btn-xs" onClick={refreshWindows}>
                  Refresh
                </button>
              </div>
              {activeWin ? (
                <>
                  <div className="active-win-title">{activeWin.title}</div>
                  <div className="active-win-meta">
                    {activeWin.processName} · PID {activeWin.pid} · {activeWin.width}×{activeWin.height}
                  </div>
                </>
              ) : (
                <div className="active-win-meta">No readable foreground window</div>
              )}
              <div className="row">
                <button
                  className="btn btn-primary"
                  disabled={busy}
                  onClick={() => handleCapture(null)}
                >
                  Capture Monitor
                </button>
                <button
                  className="btn"
                  disabled={busy || !activeWin}
                  onClick={() => activeWin && handleCapture(activeWin.hwnd)}
                >
                  Capture Active
                </button>
                <button
                  className="btn"
                  disabled={busy || !activeWin}
                  onClick={() => activeWin && handleInspectUia(activeWin.hwnd)}
                >
                  Inspect UIA
                </button>
              </div>
            </div>

            <div className="card">
              <div className="card-title">
                <span>Verified Smoke Test</span>
                <span>Medium Integrity</span>
              </div>
              <div className="active-win-meta">
                Opens Notepad, pastes cleanly (fixes Win11 Unicode repeats), verifies exact text via UIA, and captures WGC proof.
              </div>
              <div className="row">
                <button className="btn btn-primary" disabled={busy} onClick={handleSmokeTest}>
                  {busy ? "Running…" : "Run Verified Notepad Test"}
                </button>
              </div>
              {verifyNote && (
                <div className={`verify-badge ${verifyNote.ok ? "ok" : "warn"}`}>
                  {verifyNote.ok ? "✓ " : "⚠ "}
                  {verifyNote.text}
                </div>
              )}
            </div>

            {capture && (
              <div className="card">
                <div className="card-title">
                  <span>{capture.method}</span>
                  <span>
                    {capture.width}×{capture.height} · {capture.captureMs.toFixed(1)} ms
                  </span>
                </div>
                <img className="preview" src={capture.imageDataUrl} alt="WGC capture preview" />
              </div>
            )}
          </>
        )}

        {tab === "windows" && (
          <>
            {windows.map((w) => (
              <div key={w.hwnd} className={`win-item ${w.isActive ? "is-active" : ""}`}>
                <div className="win-title">{w.title}</div>
                <div className="win-meta">
                  {w.processName} · {w.width}×{w.height}
                  {w.isMinimized ? " · minimized" : ""}
                </div>
                <div className="row">
                  <button
                    className="btn btn-xs btn-primary"
                    onClick={() => invoke("focus_window", { hwnd: w.hwnd }).then(refreshWindows)}
                  >
                    Focus
                  </button>
                  <button
                    className="btn btn-xs"
                    disabled={busy || w.isMinimized}
                    onClick={() => handleCapture(w.hwnd)}
                  >
                    Capture
                  </button>
                  <button
                    className="btn btn-xs"
                    disabled={busy || w.isMinimized}
                    onClick={() => handleInspectUia(w.hwnd)}
                  >
                    UIA
                  </button>
                  <button
                    className="btn btn-xs"
                    onClick={() =>
                      invoke("set_window_state", {
                        hwnd: w.hwnd,
                        action: w.isMinimized ? "restore" : "minimize",
                      }).then(refreshWindows)
                    }
                  >
                    {w.isMinimized ? "Restore" : "Min"}
                  </button>
                </div>
              </div>
            ))}
          </>
        )}

        {tab === "uia" && (
          <>
            {!uiaSnap ? (
              <div className="card">
                <div className="active-win-meta">
                  Pick any window in the <strong>Win</strong> tab and click <strong>UIA</strong> (or <strong>Inspect UIA</strong> on Control) to read real Windows accessibility controls.
                </div>
              </div>
            ) : (
              <>
                <div className="card">
                  <div className="card-title">
                    <span>
                      {uiaSnap.elementCount} controls · {uiaSnap.elapsedMs.toFixed(1)} ms
                      {uiaSnap.truncated ? " (capped)" : ""}
                    </span>
                    <button
                      className="btn btn-xs"
                      disabled={busy}
                      onClick={() => handleInspectUia(uiaSnap.hwnd)}
                    >
                      Refresh
                    </button>
                  </div>
                </div>
                {uiaSnap.elements.map((el) => (
                  <div key={`${el.index}-${el.name}`} className="uia-row">
                    <div className="uia-info">
                      <div className="uia-type">
                        {el.controlType} · {el.width}×{el.height}
                      </div>
                      <div className="uia-name" title={el.name}>
                        {el.name}
                      </div>
                    </div>
                    <button
                      className="btn btn-xs"
                      disabled={!el.isEnabled}
                      onClick={() =>
                        invoke<string>("uia_invoke_element", {
                          hwnd: uiaSnap.hwnd,
                          name: el.name,
                          controlType: el.controlType,
                          fallbackX: Math.round(el.x + el.width / 2),
                          fallbackY: Math.round(el.y + el.height / 2),
                        }).catch((e) => setError(String(e)))
                      }
                    >
                      Invoke
                    </button>
                  </div>
                ))}
              </>
            )}
          </>
        )}

        {tab === "settings" && (
          <div className="card">
            <div className="card-title">
              <span>Gemini Live Setup</span>
              <span>{hasKey ? "Stored in Vault" : "Not configured"}</span>
            </div>
            <div className="active-win-meta">
              Your API key is stored directly in <strong>Windows Credential Manager</strong> — never written to JSON files or logs.
            </div>
            <select
              className="input-field"
              value={modelId}
              onChange={(e) => setModelId(e.target.value)}
            >
              <option value="gemini-live-1">gemini-live-1 (GA / Stable)</option>
              <option value="gemini-live-duplex-1">gemini-live-duplex-1 (Full-duplex v1beta)</option>
            </select>
            <input
              className="input-field"
              type="password"
              placeholder={hasKey ? "Enter new key to replace stored key…" : "Paste Gemini API key…"}
              value={apiKeyInput}
              onChange={(e) => setApiKeyInput(e.target.value)}
            />
            <div className="row">
              <button
                className="btn btn-primary"
                disabled={!apiKeyInput.trim()}
                onClick={handleSaveKey}
              >
                Save to Credential Manager
              </button>
              {hasKey && (
                <button className="btn btn-stop" onClick={handleDeleteKey}>
                  Remove Key
                </button>
              )}
            </div>
          </div>
        )}

        {tab === "log" && (
          <div className="log-list">
            {[...state.logs].reverse().map((entry, idx) => (
              <div key={`${entry.timestampMs}-${idx}`} className={`log-row ${entry.level}`}>
                <span className="log-time">{formatTime(entry.timestampMs)}</span>
                {entry.message}
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="hint">{hotkeyLabel} toggle · Move mouse or type to pause · Esc×2 emergency stop</div>
    </div>
  );
}
