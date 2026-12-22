import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  currentMonitor,
  getCurrentWindow,
  LogicalSize,
  PhysicalPosition,
} from "@tauri-apps/api/window";
import { isRegistered, register, unregister } from "@tauri-apps/plugin-global-shortcut";
import type {
  CaptureResult,
  MicTestResult,
  SmokeTestResult,
  StateSnapshot,
  TraceSpan,
  UiaSnapshot,
  WindowInfo,
} from "./types";

const HOTKEY_CANDIDATES = [
  { accel: "CommandOrControl+Shift+Space", label: "Ctrl+Shift+Space" },
  { accel: "CommandOrControl+Alt+Space", label: "Ctrl+Alt+Space" },
  { accel: "Alt+Shift+Space", label: "Alt+Shift+Space" },
];

type DrawerTab = "live" | "tools" | "windows" | "uia" | "trace" | "log";

export default function App() {
  const [collapsed, setCollapsed] = useState(true);
  const [isFocused, setIsFocused] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const collapseTimer = useRef<number | null>(null);
  const [tab, setTab] = useState<DrawerTab>("live");
  const [prompt, setPrompt] = useState("");
  const [state, setState] = useState<StateSnapshot>({
    status: "idle",
    activity: "idle",
    micMuted: false,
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
  const [traces, setTraces] = useState<TraceSpan[]>([]);
  const [hasKey, setHasKey] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [modelId, setModelId] = useState("gemini-4-live");
  const [liveScreen, setLiveScreen] = useState(true);
  const [mics, setMics] = useState<string[]>([]);
  const [speakers, setSpeakers] = useState<string[]>([]);
  const [selectedMic, setSelectedMic] = useState<string>(
    () => window.localStorage.getItem("skypilot.mic") || "",
  );
  const [selectedSpeaker, setSelectedSpeaker] = useState<string>(
    () => window.localStorage.getItem("skypilot.speaker") || "",
  );
  const [micLevel, setMicLevel] = useState(0);
  const [micTesting, setMicTesting] = useState(false);
  const [micResult, setMicResult] = useState<MicTestResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [hotkeyLabel, setHotkeyLabel] = useState("Ctrl+Shift+Space");

  const PILL_W = 448;
  const PILL_H = 68;
  const PANEL_H = 460;

  const resizeForMode = useCallback(async (mode: "pill" | "panel", dockBottom = false) => {
    try {
      const win = getCurrentWindow();
      const [pos, mon] = await Promise.all([win.outerPosition(), currentMonitor()]);
      const scale = mon?.scaleFactor || 1;
      const targetH = mode === "panel" ? PANEL_H : PILL_H;

      // Dock cleanly at bottom-center above the taskbar on startup.
      if (dockBottom && mon) {
        const physW = Math.round(PILL_W * scale);
        const physH = Math.round(targetH * scale);
        const x = mon.position.x + Math.round((mon.size.width - physW) / 2);
        const y = mon.position.y + mon.size.height - Math.round(62 * scale) - physH;
        await win.setSize(new LogicalSize(PILL_W, targetH));
        await win.setPosition(new PhysicalPosition(x, y));
        return;
      }

      // Keep bottom edge pinned so toast/panel grow UPWARD above the pill
      // and never overlap the Windows taskbar.
      const prevSize = await win.outerSize();
      const prevLogicalH = Math.round(prevSize.height / scale);
      const deltaPhys = Math.round((targetH - prevLogicalH) * scale);
      let newY = pos.y - deltaPhys;
      if (mon) {
        const workBottom = mon.position.y + mon.size.height - Math.round(62 * scale);
        const physH = Math.round(targetH * scale);
        newY = Math.max(mon.position.y + 8, Math.min(newY, workBottom - physH));
      }
      await win.setSize(new LogicalSize(PILL_W, targetH));
      await win.setPosition(new PhysicalPosition(pos.x, newY));
    } catch {
      // Ignore if window resize unavailable
    }
  }, []);

  const clearCollapseTimer = useCallback(() => {
    if (collapseTimer.current !== null) {
      window.clearTimeout(collapseTimer.current);
      collapseTimer.current = null;
    }
  }, []);

  const expandToPill = useCallback(
    (forceClick = false) => {
      // Avoid accidental orb expansion when the agent's own cursor passes over it mid-task.
      if (
        !forceClick &&
        collapsed &&
        (state.activity === "working" || state.activity === "speaking")
      ) {
        return;
      }
      clearCollapseTimer();
      setCollapsed(false);
    },
    [clearCollapseTimer, collapsed, state.activity],
  );

  const scheduleCollapse = useCallback(() => {
    clearCollapseTimer();
    if (expanded || isFocused || prompt.trim().length > 0 || state.status === "active") {
      return;
    }
    collapseTimer.current = window.setTimeout(() => {
      setCollapsed(true);
    }, 650);
  }, [clearCollapseTimer, expanded, isFocused, prompt, state.status]);

  const toggleExpanded = useCallback(
    async (force?: boolean) => {
      clearCollapseTimer();
      const next = force ?? !expanded;
      setExpanded(next);
      if (next) {
        setCollapsed(false);
        await resizeForMode("panel");
        invoke<WindowInfo[]>("list_windows").then(setWindows).catch(() => {});
        invoke<WindowInfo | null>("get_active_window").then(setActiveWin).catch(() => {});
        invoke<string[]>("list_mics").then(setMics).catch(() => {});
    invoke<string[]>("list_speakers").then(setSpeakers).catch(() => {});
      } else {
        await resizeForMode("pill");
      }
    },
    [clearCollapseTimer, expanded, resizeForMode],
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
    invoke<string[]>("list_mics").then(setMics).catch(() => {});
    invoke<string[]>("list_speakers").then(setSpeakers).catch(() => {});
    resizeForMode("pill", true);

    const unlistenPromise = listen<StateSnapshot>("skypilot://state", (ev) => {
      setState(ev.payload);
    });
    const unlistenMicPromise = listen<number>("skypilot://mic-level", (ev) => {
      setMicLevel(ev.payload);
    });

    // Ctrl+, toggles settings/tools drawer cleanly (no extra buttons on the pill!)
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === ",") {
        e.preventDefault();
        clearCollapseTimer();
        setCollapsed(false);
        setExpanded((prev) => {
          const next = !prev;
          resizeForMode(next ? "panel" : "pill");
          if (next) {
            invoke<WindowInfo[]>("list_windows").then(setWindows).catch(() => {});
            invoke<WindowInfo | null>("get_active_window").then(setActiveWin).catch(() => {});
          }
          return next;
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);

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
          // Try next fallback
        }
      }
      if (!cancelled) setHotkeyLabel("Tray icon");
    })();

    return () => {
      cancelled = true;
      clearCollapseTimer();
      window.removeEventListener("keydown", onKeyDown);
      unlistenPromise.then((fn) => fn());
      unlistenMicPromise.then((fn) => fn());
      if (boundHotkey) unregister(boundHotkey).catch(() => {});
    };
  }, [clearCollapseTimer, resizeForMode]);

  const handleActionClick = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = prompt.trim();

    // If user typed a follow-up while Active, SEND it into the live session instead of stopping!
    if (state.status === "active" && text.length === 0) {
      const next = await invoke<StateSnapshot>("stop_session");
      setState(next);
      return;
    }

    setError(null);

    if (!hasKey) {
      setTab("live");
      await toggleExpanded(true);
      return;
    }

    setPrompt("");
    try {
      await invoke<boolean>("run_agent_prompt", {
        prompt: text.length > 0 ? text : null,
        modelId,
        liveScreen,
        micName: selectedMic || null,
        speakerName: selectedSpeaker || null,
      });
    } catch (err) {
      setError(String(err));
    }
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
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleTestMic = async () => {
    setError(null);
    setMicResult(null);
    setMicTesting(true);
    setMicLevel(0);
    try {
      const res = await invoke<MicTestResult>("test_microphone", {
        micName: selectedMic || null,
      });
      setMicResult(res);
    } catch (e) {
      setError(String(e));
    } finally {
      setMicTesting(false);
      setMicLevel(0);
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

  const isOpen = !collapsed || expanded;

  return (
    <div className="root">
      {expanded && (
        <div className="panel">
          <div className="panel-head">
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
              <button
                className={`tab ${tab === "trace" ? "active" : ""}`}
                onClick={() => {
                  setTab("trace");
                  invoke<TraceSpan[]>("get_traces").then(setTraces).catch(() => {});
                }}
              >
                Trace
              </button>
              <button className={`tab ${tab === "log" ? "active" : ""}`} onClick={() => setTab("log")}>
                Log
              </button>
            </div>
            <button className="close-panel" title="Collapse" onClick={() => toggleExpanded(false)}>
              ✕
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
                  Stored securely in Windows Credential Manager (never logged or saved on disk).
                </div>
                <select
                  className="input-field"
                  value={modelId}
                  onChange={(e) => setModelId(e.target.value)}
                >
                  <option value="gemini-4-live">gemini-4-live (Verified Live API)</option>
                  <option value="gemini-3.8-live">gemini-3.8-live (Verified Live API)</option>
                  <option value="gemini-3.1-flash-live-preview">gemini-3.1-flash-live-preview (Fast)</option>
                </select>
                <input
                  className="input-field"
                  type="password"
                  placeholder={hasKey ? "Enter new key to replace…" : "Paste Gemini API key…"}
                  value={apiKeyInput}
                  onChange={(e) => setApiKeyInput(e.target.value)}
                />
                <select
                  className="input-field"
                  value={selectedMic}
                  onChange={(e) => {
                    setSelectedMic(e.target.value);
                    window.localStorage.setItem("skypilot.mic", e.target.value);
                  }}
                >
                  <option value="">System default microphone</option>
                  {mics.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </select>
                <div className="row" style={{ alignItems: "center" }}>
                  <button className="btn btn-xs" disabled={micTesting} onClick={handleTestMic}>
                    {micTesting ? "Listening (3s)…" : "Test Mic (3s)"}
                  </button>
                  <div className="wf-track" style={{ flex: 1, height: 7 }}>
                    <div
                      className="wf-bar"
                      style={{
                        width: `${Math.min(100, micLevel * 800)}%`,
                        background: micLevel >= 0.006 ? "#10b981" : "#94a3b8",
                        transition: "width 60ms linear",
                      }}
                    />
                  </div>
                </div>
                {micResult && (
                  <div
                    className={`verify-badge ${micResult.verdict === "ok" ? "ok" : "warn"}`}
                  >
                    {micResult.verdict === "ok"
                      ? `✓ Strong mic (${micResult.peak.toFixed(3)} peak)`
                      : micResult.verdict === "quiet"
                        ? `⚠ Quiet (${micResult.peak.toFixed(3)} peak) — turn Windows mic volume to 100%`
                        : `✕ Silent (${micResult.peak.toFixed(4)} peak) — check headset mute / Sound Input level`}
                  </div>
                )}
                <select
                  className="input-field"
                  value={selectedSpeaker}
                  onChange={(e) => {
                    setSelectedSpeaker(e.target.value);
                    window.localStorage.setItem("skypilot.speaker", e.target.value);
                  }}
                >
                  <option value="">System default speaker</option>
                  {speakers.map((s) => (
                    <option key={s} value={s}>
                      {s}
                    </option>
                  ))}
                </select>
                <label className="meta" style={{ display: "flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={state.micMuted}
                    onChange={(e) =>
                      invoke<StateSnapshot>("set_mic_muted", { muted: e.target.checked })
                        .then(setState)
                        .catch(() => {})
                    }
                  />
                  <span>Mute microphone</span>
                </label>
                <label className="meta" style={{ display: "flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={liveScreen}
                    onChange={(e) => setLiveScreen(e.target.checked)}
                  />
                  <span>Adaptive vision (JPEG · 0 FPS idle · burst on task)</span>
                </label>
                <div className="row">
                  <button className="btn btn-dark" disabled={!apiKeyInput.trim()} onClick={handleSaveKey}>
                    Save Key
                  </button>
                  {hasKey && (
                    <button className="btn btn-danger" onClick={handleDeleteKey}>
                      Remove
                    </button>
                  )}
                </div>
                <div className="meta">
                  <strong>{hotkeyLabel}</strong> hide/show · <strong>Ctrl+,</strong> settings · <strong>Esc×2</strong> stop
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
                    <button className="btn btn-dark" disabled={busy} onClick={handleSmokeTest}>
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
                      className="btn btn-xs btn-dark"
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

            {tab === "trace" && (
              <>
                <div className="row" style={{ justifyContent: "space-between", alignItems: "center" }}>
                  <span className="meta">OTLP → localhost:4318 · {traces.length} spans</span>
                  <div className="row">
                    <button
                      className="btn btn-xs"
                      onClick={() => invoke<TraceSpan[]>("get_traces").then(setTraces).catch(() => {})}
                    >
                      Refresh
                    </button>
                    <button
                      className="btn btn-xs"
                      onClick={() => invoke("clear_traces").then(() => setTraces([])).catch(() => {})}
                    >
                      Clear
                    </button>
                  </div>
                </div>
                {traces.length === 0 ? (
                  <div className="card">
                    <div className="meta">
                      No spans yet. Send a command to see the live waterfall (also exported to{" "}
                      <strong>localhost:4318/v1/traces</strong> for Jaeger / Arize Phoenix / Langfuse).
                    </div>
                  </div>
                ) : (
                  (() => {
                    const maxDur = Math.max(50, ...traces.map((t) => t.durationMs));
                    return [...traces].reverse().map((s) => (
                      <div key={s.spanId} className="wf-item" title={s.detail}>
                        <div className="wf-top">
                          <span>{s.name}</span>
                          <span className="meta">{s.durationMs.toFixed(1)} ms</span>
                        </div>
                        <div className="wf-track">
                          <div
                            className={`wf-bar ${s.status === "ok" ? "" : "error"}`}
                            style={{ width: `${Math.max(4, (s.durationMs / maxDur) * 100)}%` }}
                          />
                        </div>
                        {s.status !== "ok" && <div className="meta">{s.detail}</div>}
                      </div>
                    ));
                  })()
                )}
              </>
            )}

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

      <form
        className={`morph-pill ${isOpen ? "open" : ""} ${state.status}`}
        onMouseEnter={() => expandToPill(false)}
        onMouseLeave={scheduleCollapse}
        onClick={() => {
          if (!isOpen) expandToPill(true);
        }}
        onSubmit={handleActionClick}
        onContextMenu={(e) => {
          e.preventDefault();
          toggleExpanded();
        }}
        data-tauri-drag-region
      >
        <div className="orb-logo">
          <svg width="21" height="21" viewBox="0 0 24 24" fill="currentColor">
            <path d="M21.4 2.6a1 1 0 0 0-1-.22L3.2 8.75a1 1 0 0 0-.04 1.87l7.17 2.87 2.87 7.17a1 1 0 0 0 1.87-.04l6.37-17.2a1 1 0 0 0-.04-.82Z" />
          </svg>
        </div>

        <div className="pill-content" data-tauri-drag-region>
          <input
            className="pill-input"
            type="text"
            placeholder="Control computer"
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            onFocus={() => {
              clearCollapseTimer();
              setIsFocused(true);
            }}
            onBlur={() => {
              setIsFocused(false);
              scheduleCollapse();
            }}
          />
          <div
            className={`dots ${state.activity}`}
            title={`State: ${state.activity} · Right-click or Ctrl+, for settings · ${hotkeyLabel} to hide`}
            onClick={(e) => {
              e.stopPropagation();
              toggleExpanded();
            }}
            style={{ cursor: "pointer" }}
          >
            <span />
            <span />
            <span />
            <span />
          </div>
          <button
            type="submit"
            className="action-btn"
            title={
              state.status === "active" && prompt.trim().length === 0
                ? "Stop (Esc × 2)"
                : "Send"
            }
          >
            {state.status === "active" && prompt.trim().length === 0 ? (
              <span className="stop-square" />
            ) : (
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round">
                <path d="M5 12h14" />
                <path d="m13 6 6 6-6 6" />
              </svg>
            )}
          </button>
        </div>
      </form>
    </div>
  );
}
