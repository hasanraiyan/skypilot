import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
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

type DrawerTab = "live" | "tools" | "windows" | "uia" | "log";

export default function App() {
  const [expanded, setExpanded] = useState(false);
  const [tab, setTab] = useState<DrawerTab>("live");
  const [prompt, setPrompt] = useState("");
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [state, setState] = useState<StateSnapshot>({
    status: "idle",
    reason: null,
    lastCaptureMs: null,
    lastStopLatencyMs: null,
    logs: [],
  });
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
  const [hotkeyLabel, setHotkeyLabel] = useState("Ctrl+Shift+Space");

  const resizeForMode = useCallback(async (open: boolean, showHint: boolean) => {
    try {
      const win = getCurrentWindow();
      const targetHeight = open ? 520 : showHint ? 96 : 70;
      await win.setSize(new LogicalSize(520, targetHeight));
    } catch {
      // Ignore if window resize is unsupported
    }
  }, []);

  const toggleExpanded = useCallback(
    async (force?: boolean) => {
      const next = force ?? !expanded;
      setExpanded(next);
      await resizeForMode(next, Boolean(statusNote || error));
      if (next) {
        invoke<WindowInfo[]>("list_windows").then(setWindows).catch(() => {});
        invoke<WindowInfo | null>("get_active_window").then(setActiveWin).catch(() => {});
      }
    },
    [expanded, statusNote, error, resizeForMode],
  );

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
    resizeForMode(false, false);

    const unlistenPromise = listen<StateSnapshot>("skypilot://state", (ev) => {
      setState(ev.payload);
      if (ev.payload.status === "paused" || ev.payload.status === "stopped") {
        setStatusNote(ev.payload.reason);
      }
    });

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
          // Try fallback
        }
      }
      if (!cancelled) setHotkeyLabel("Tray icon");
    })();

    return () => {
      cancelled = true;
      unlistenPromise.then((fn) => fn());
      if (boundHotkey) unregister(boundHotkey).catch(() => {});
    };
  }, [resizeForMode]);

  useEffect(() => {
    if (!expanded) {
      resizeForMode(false, Boolean(statusNote || error));
    }
  }, [expanded, statusNote, error, resizeForMode]);

  const handlePromptSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = prompt.trim();
    if (!text) return;
    setError(null);

    if (!hasKey) {
      setStatusNote("Add your Gemini API key in Settings (⚙) first");
      setTab("live");
      await toggleExpanded(true);
      return;
    }

    // Until Phase 3 Live WebSocket is wired, give clear feedback
    setPrompt("");
    setStatusNote(`Queued: "${text}" — Phase 3 Gemini Live wiring next`);
  };

  const handleCapture = async (hwnd: number | null) => {
    setError(null);
    setBusy(true);
    try {
      const res = await invoke<CaptureResult>("capture_target", { hwnd });
      setCapture(res);
      setVerifyNote(null);
      setTab("tools");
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
      setStatusNote(res.verified ? "✓ Notepad test verified" : res.verificationNote);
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
      setStatusNote("API key saved in Windows Credential Manager");
    } catch (e) {
      setError(String(e));
    }
  };

  const handleDeleteKey = async () => {
    setError(null);
    try {
      await invoke("delete_gemini_api_key");
      setHasKey(false);
      setStatusNote("API key removed");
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
      <form className="bar" onSubmit={handlePromptSubmit} data-tauri-drag-region>
        <span
          className={`orb ${state.status}`}
          title={`SkyPilot (${state.status}) — drag to move`}
          data-tauri-drag-region
        />
        <input
          className="prompt-input"
          type="text"
          autoFocus
          placeholder="Ask SkyPilot to do anything…"
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
        />
        <div className="bar-actions">
          {state.status === "active" ? (
            <button
              type="button"
              className="bar-btn stop"
              title="Stop (Esc × 2)"
              onClick={() => invoke<StateSnapshot>("stop_session").then(setState)}
            >
              Stop
            </button>
          ) : (
            <button type="submit" className="bar-btn send" title="Run">
              →
            </button>
          )}
          <button
            type="button"
            className="bar-btn ghost"
            title={expanded ? "Compact mode" : "Settings & debug tools"}
            onClick={() => toggleExpanded()}
          >
            {expanded ? "▾" : "⚙"}
          </button>
          <button
            type="button"
            className="bar-btn ghost"
            title={`Hide (${hotkeyLabel})`}
            onClick={() => getCurrentWindow().hide()}
          >
            ✕
          </button>
        </div>
      </form>

      {!expanded && (statusNote || error) && (
        <div className="mini-status">
          <span style={{ color: error ? "#fecaca" : undefined }}>{error || statusNote}</span>
          <span style={{ opacity: 0.6 }}>{hotkeyLabel}</span>
        </div>
      )}

      {expanded && (
        <div className="drawer">
          <div className="tabs">
            <button className={`tab ${tab === "live" ? "active" : ""}`} onClick={() => setTab("live")}>
              Live
            </button>
            <button className={`tab ${tab === "tools" ? "active" : ""}`} onClick={() => setTab("tools")}>
              Tools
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
            <button className={`tab ${tab === "log" ? "active" : ""}`} onClick={() => setTab("log")}>
              Log
            </button>
          </div>

          <div className="body">
            {error && <div className="error-box">{error}</div>}

            {tab === "live" && (
              <div className="card">
                <div className="card-title">
                  <span>Gemini Live API</span>
                  <span>{hasKey ? "Vault OK" : "Not set"}</span>
                </div>
                <div className="meta">
                  Stored securely in Windows Credential Manager (never logged or saved in plain files).
                </div>
                <select
                  className="input-field"
                  value={modelId}
                  onChange={(e) => setModelId(e.target.value)}
                >
                  <option value="gemini-live-1">gemini-live-1 (GA / Stable)</option>
                  <option value="gemini-live-duplex-1">gemini-live-duplex-1 (Full-duplex)</option>
                </select>
                <input
                  className="input-field"
                  type="password"
                  placeholder={hasKey ? "Enter new key to replace…" : "Paste Gemini API key…"}
                  value={apiKeyInput}
                  onChange={(e) => setApiKeyInput(e.target.value)}
                />
                <div className="row">
                  <button
                    className="btn btn-primary"
                    disabled={!apiKeyInput.trim()}
                    onClick={handleSaveKey}
                  >
                    Save Key
                  </button>
                  {hasKey && (
                    <button className="btn btn-stop" onClick={handleDeleteKey}>
                      Remove
                    </button>
                  )}
                </div>
                <div className="meta">
                  Shortcut: <strong>{hotkeyLabel}</strong> · Move mouse or type to pause ·{" "}
                  <strong>Esc × 2</strong> emergency stop
                </div>
              </div>
            )}

            {tab === "tools" && (
              <>
                <div className="card">
                  <div className="card-title">
                    <span>Diagnostics</span>
                    <span>
                      {state.lastCaptureMs != null ? `WGC ${state.lastCaptureMs.toFixed(1)} ms` : "Ready"}
                    </span>
                  </div>
                  <div className="row">
                    <button className="btn btn-primary" disabled={busy} onClick={handleSmokeTest}>
                      {busy ? "Running…" : "Notepad Smoke Test"}
                    </button>
                    <button className="btn" disabled={busy} onClick={() => handleCapture(null)}>
                      Capture Monitor
                    </button>
                    <button
                      className="btn"
                      disabled={busy || !activeWin}
                      onClick={() => activeWin && handleInspectUia(activeWin.hwnd)}
                    >
                      Inspect UIA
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
                    <img className="preview" src={capture.imageDataUrl} alt="WGC preview" />
                  </div>
                )}
              </>
            )}

            {tab === "windows" &&
              windows.map((w) => (
                <div key={w.hwnd} className="win-item">
                  <div className="win-title">{w.title}</div>
                  <div className="meta">
                    {w.processName} · {w.width}×{w.height}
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
                  </div>
                </div>
              ))}

            {tab === "uia" &&
              (!uiaSnap ? (
                <div className="card">
                  <div className="meta">
                    Pick a window in <strong>Win</strong> and click <strong>UIA</strong> to inspect controls.
                  </div>
                </div>
              ) : (
                <>
                  <div className="meta">
                    {uiaSnap.elementCount} controls · {uiaSnap.elapsedMs.toFixed(1)} ms
                  </div>
                  {uiaSnap.elements.map((el) => (
                    <div key={`${el.index}-${el.name}`} className="uia-row">
                      <div className="uia-info">
                        <div className="uia-type">{el.controlType}</div>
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
              ))}

            {tab === "log" &&
              [...state.logs].reverse().map((entry, idx) => (
                <div key={`${entry.timestampMs}-${idx}`} className={`log-row ${entry.level}`}>
                  <span className="log-time">{formatTime(entry.timestampMs)}</span>
                  {entry.message}
                </div>
              ))}
          </div>
        </div>
      )}
    </div>
  );
}
