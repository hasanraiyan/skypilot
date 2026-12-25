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
import type { MicTestResult, StateSnapshot } from "./types";

const HOTKEY_CANDIDATES = [
  { accel: "CommandOrControl+Shift+Space", label: "Ctrl+Shift+Space" },
  { accel: "CommandOrControl+Alt+Space", label: "Ctrl+Alt+Space" },
  { accel: "Alt+Shift+Space", label: "Alt+Shift+Space" },
];

export default function App() {
  const [collapsed, setCollapsed] = useState(true);
  const [isFocused, setIsFocused] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const collapseTimer = useRef<number | null>(null);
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
  const [hasKey, setHasKey] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [modelId, setModelId] = useState("gemini-4-live");
  const [liveScreen, setLiveScreen] = useState(true);
  const [showInRecording, setShowInRecording] = useState(false);
  const [recordVideo, setRecordVideo] = useState(false);
  const [userContext, setUserContext] = useState("");
  const [ctxSaved, setCtxSaved] = useState(false);
  const [panelTab, setPanelTab] = useState<"settings" | "sessions">("settings");
  const [sessions, setSessions] = useState<
    Array<{
      id: string;
      dir: string;
      startedMs: number;
      hasVideo: boolean;
      videoPath: string | null;
      frameCount: number;
      eventCount: number;
    }>
  >([]);
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(null);
  const [sessionEvents, setSessionEvents] = useState<
    Array<{ seq: number; tsMs: number; kind: string; data: Record<string, any> }>
  >([]);
  const [previewFrame, setPreviewFrame] = useState<{ label: string; src: string } | null>(null);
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
  const [error, setError] = useState<string | null>(null);
  const [hotkeyLabel, setHotkeyLabel] = useState("Ctrl+Shift+Space");

  const PILL_W = 448;
  const PILL_H = 68;
  const PANEL_H = 560;

  const resizeForMode = useCallback(async (mode: "pill" | "panel", dockTop = false) => {
    try {
      const win = getCurrentWindow();
      const [pos, mon] = await Promise.all([win.outerPosition(), currentMonitor()]);
      const scale = mon?.scaleFactor || 1;
      const targetH = mode === "panel" ? PANEL_H : PILL_H;

      if (dockTop && mon) {
        const physW = Math.round(PILL_W * scale);
        const x = mon.position.x + Math.round((mon.size.width - physW) / 2);
        const y = mon.position.y + Math.round(12 * scale);
        await win.setSize(new LogicalSize(PILL_W, targetH));
        await win.setPosition(new PhysicalPosition(x, y));
        return;
      }

      let newY = pos.y;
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
    if (expanded || isFocused || prompt.trim().length > 0) {
      return;
    }
    collapseTimer.current = window.setTimeout(() => {
      setCollapsed(true);
    }, 650);
  }, [clearCollapseTimer, expanded, isFocused, prompt]);

  const toggleExpanded = useCallback(
    async (force?: boolean) => {
      clearCollapseTimer();
      const next = force ?? !expanded;
      setExpanded(next);
      if (next) {
        setCollapsed(false);
        await resizeForMode("panel");
        invoke<string[]>("list_mics").then(setMics).catch(() => {});
        invoke<string[]>("list_speakers").then(setSpeakers).catch(() => {});
        invoke<typeof sessions>("list_sessions").then(setSessions).catch(() => {});
      } else {
        await resizeForMode("pill");
      }
    },
    [clearCollapseTimer, expanded, resizeForMode],
  );

  useEffect(() => {
    invoke<StateSnapshot>("get_state").then(setState).catch(() => {});
    invoke<boolean>("has_gemini_api_key").then(setHasKey).catch(() => {});
    invoke<string>("get_user_context").then(setUserContext).catch(() => {});
    invoke<boolean>("get_video_recording_enabled").then(setRecordVideo).catch(() => {});
    invoke<string[]>("list_mics").then(setMics).catch(() => {});
    invoke<string[]>("list_speakers").then(setSpeakers).catch(() => {});
    resizeForMode("pill", true);

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key === ",") {
        e.preventDefault();
        toggleExpanded();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    let cancelled = false;
    let boundHotkey: string | null = null;
    const unlistenPromise = listen<StateSnapshot>("skypilot://state", (event) => {
      setState(event.payload);
    });
    const unlistenMicPromise = listen<number>("skypilot://mic-level", (event) => {
      setMicLevel(event.payload);
    });

    (async () => {
      for (const candidate of HOTKEY_CANDIDATES) {
        if (cancelled) return;
        try {
          const already = await isRegistered(candidate.accel);
          if (already) await unregister(candidate.accel);
          await register(candidate.accel, async (event) => {
            if (event.state === "Pressed") {
              const win = getCurrentWindow();
              const visible = await win.isVisible();
              if (visible) {
                await win.hide();
              } else {
                await win.show();
                await win.setFocus();
                setCollapsed(false);
              }
            }
          });
          if (!cancelled) {
            boundHotkey = candidate.accel;
            setHotkeyLabel(candidate.label);
          } else {
            await unregister(candidate.accel).catch(() => {});
          }
          return;
        } catch {
          // Try next fallback hotkey
        }
      }
    })();

    return () => {
      cancelled = true;
      clearCollapseTimer();
      unlistenPromise.then((fn) => fn());
      unlistenMicPromise.then((fn) => fn());
      if (boundHotkey) unregister(boundHotkey).catch(() => {});
    };
  }, [clearCollapseTimer, resizeForMode]);

  const handleActionClick = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = prompt.trim();

    if (state.status === "active" && text.length === 0) {
      const next = await invoke<StateSnapshot>("stop_session");
      setState(next);
      return;
    }

    setError(null);

    if (!hasKey) {
      await toggleExpanded(true);
      return;
    }

    setPrompt("");
    setIsFocused(false);
    setCollapsed(true);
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

  useEffect(() => {
    if (
      state.activity === "working" &&
      !expanded &&
      prompt.trim().length === 0
    ) {
      clearCollapseTimer();
      setIsFocused(false);
      setCollapsed(true);
    }
  }, [clearCollapseTimer, expanded, prompt, state.activity]);

  const isOpen = !collapsed || expanded;

  return (
    <div className="root">
      {expanded && (
        <div className="panel oneui-panel">
          <div className="oneui-header">
            <div className="oneui-title-wrap">
              <span className="oneui-title">SkyPilot</span>
              <span className={`oneui-status-chip ${hasKey ? "ok" : "warn"}`}>
                {hasKey ? "Ready" : "Key needed"}
              </span>
            </div>
            <button
              className="oneui-close"
              title="Close settings"
              onClick={() => toggleExpanded(false)}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round">
                <path d="M18 6 6 18M6 6l12 12" />
              </svg>
            </button>
          </div>

          <div className="oneui-tabs">
            <button
              className={`oneui-tab ${panelTab === "settings" ? "active" : ""}`}
              onClick={() => setPanelTab("settings")}
            >
              Settings
            </button>
            <button
              className={`oneui-tab ${panelTab === "sessions" ? "active" : ""}`}
              onClick={() => {
                setPanelTab("sessions");
                invoke<typeof sessions>("list_sessions").then(setSessions).catch(() => {});
              }}
            >
              Sessions{sessions.length > 0 ? ` (${sessions.length})` : ""}
            </button>
          </div>

          <div className="oneui-body">
            {error && <div className="error-box">{error}</div>}
            {!error && (() => {
              const lastAlert = [...state.logs].reverse().find((l) => l.level === "warn" || l.level === "stop");
              return lastAlert ? <div className="error-box">{lastAlert.message}</div> : null;
            })()}

            {panelTab === "sessions" ? (
              selectedSessionId ? (
                <div className="waterfall-wrap">
                  <div className="waterfall-head">
                    <button
                      className="oneui-btn-ghost"
                      onClick={() => {
                        setSelectedSessionId(null);
                        setSessionEvents([]);
                        setPreviewFrame(null);
                      }}
                    >
                      ← Back
                    </button>
                    <span className="waterfall-title">{selectedSessionId.split("_")[0]}</span>
                    <button
                      className="oneui-btn-ghost"
                      onClick={() =>
                        invoke<typeof sessionEvents>("get_session_events", { id: selectedSessionId })
                          .then(setSessionEvents)
                          .catch((err) => setError(String(err)))
                      }
                    >
                      ↻
                    </button>
                  </div>
                  {previewFrame && (
                    <div className="wf-preview-box" onClick={() => setPreviewFrame(null)} title="Click to close">
                      <img src={previewFrame.src} alt={previewFrame.label} />
                      <span>{previewFrame.label} · click to close</span>
                    </div>
                  )}
                  <div className="waterfall-list">
                    {(() => {
                      const feedbackByStep = new Map<number, Record<string, any>>();
                      const inFrameByStep = new Map<number, string>();
                      const clickFrameByStep = new Map<number, string>();
                      for (const ev of sessionEvents) {
                        if (ev.kind === "cu.feedback" && typeof ev.data?.step === "number") {
                          feedbackByStep.set(ev.data.step, ev.data);
                        } else if (ev.kind === "vision.sent" && typeof ev.data?.imageFile === "string") {
                          const s = ev.data?.step;
                          if (typeof s === "number") {
                            if (ev.data?.source === "computer_agent_in") inFrameByStep.set(s, ev.data.imageFile);
                            if (ev.data?.source === "computer_agent_mark") clickFrameByStep.set(s, ev.data.imageFile);
                          }
                        }
                      }
                      const rows = sessionEvents.filter((ev) =>
                        ["cu.action", "cu.loop_blocked", "cu.done", "cu.fail", "cu.error", "cu.cancelled", "ai.reply"].includes(ev.kind),
                      );
                      const maxMs = Math.max(
                        1500,
                        ...rows.map((ev) => Number(ev.data?.latencyMs || 0)),
                      );
                      if (rows.length === 0) {
                        return <div className="session-empty">No action events recorded.</div>;
                      }
                      return rows.map((ev) => {
                        if (ev.kind === "ai.reply") {
                          return (
                            <div key={ev.seq} className="wf-card reply">
                              <span className="wf-badge info">Live</span>
                              <span className="wf-desc">{String(ev.data?.text || "")}</span>
                            </div>
                          );
                        }
                        if (ev.kind === "cu.loop_blocked") {
                          return (
                            <div key={ev.seq} className="wf-card warn">
                              <div className="wf-card-top">
                                <span className="wf-badge warn">#{ev.data?.step} LOOP</span>
                                <span className="wf-model">{String(ev.data?.action?.action || "")}</span>
                              </div>
                              <span className="wf-desc">Blocked repeated action</span>
                            </div>
                          );
                        }
                        if (ev.kind === "cu.done" || ev.kind === "cu.fail" || ev.kind === "cu.error" || ev.kind === "cu.cancelled") {
                          const ok = ev.kind === "cu.done";
                          return (
                            <div key={ev.seq} className={`wf-card ${ok ? "done" : "warn"}`}>
                              <div className="wf-card-top">
                                <span className={`wf-badge ${ok ? "ok" : "warn"}`}>
                                  {ev.kind.replace("cu.", "").toUpperCase()}
                                </span>
                                <span className="wf-model">{ev.data?.steps ?? ev.data?.step ?? ""} steps</span>
                              </div>
                              <span className="wf-desc">{String(ev.data?.summary || ev.data?.errors?.join?.(" | ") || "")}</span>
                            </div>
                          );
                        }
                        const step = Number(ev.data?.step || 0);
                        const act = (ev.data?.action || {}) as Record<string, any>;
                        const latencyMs = Number(ev.data?.latencyMs || 0);
                        const fb = feedbackByStep.get(step);
                        const inFrame = inFrameByStep.get(step);
                        const clickFrame = clickFrameByStep.get(step);
                        const settleMs = Number(fb?.settleMs || 0);
                        const pct = Math.min(100, Math.round((latencyMs / maxMs) * 100));
                        const settlePct = Math.min(100 - pct, Math.round((settleMs / maxMs) * 100));
                        const coord =
                          typeof act.x === "number" && typeof act.y === "number"
                            ? ` (${act.x},${act.y})`
                            : act.hwnd
                              ? ` hwnd=${act.hwnd}`
                              : act.text
                                ? ` "${String(act.text).slice(0, 22)}"`
                                : Array.isArray(act.keys)
                                  ? ` [${act.keys.join("+")}]`
                                  : act.key
                                    ? ` ${act.key}`
                                    : "";
                        return (
                          <div key={ev.seq} className="wf-card">
                            <div className="wf-card-top">
                              <span className="wf-badge step">#{step} {String(act.action || "")}{coord}</span>
                              <span className="wf-model">{latencyMs}ms</span>
                            </div>
                            <div className="wf-bar-track">
                              <div className="wf-bar-think" style={{ width: `${Math.max(4, pct)}%` }} />
                              {settleMs > 0 && (
                                <div className="wf-bar-settle" style={{ width: `${Math.max(2, settlePct)}%` }} />
                              )}
                            </div>
                            <div className="wf-meta-row">
                              <span>{String(ev.data?.model || "")}</span>
                              {settleMs > 0 && <span>wait {settleMs}ms</span>}
                            </div>
                            {fb && (
                              <div className="wf-fb-row">
                                <span className={`wf-fb-chip ${fb.screenChanged ? "ok" : "warn"}`}>
                                  {fb.screenChanged ? `CHANGED diff=${fb.diff}` : `NO CHANGE diff=${fb.diff}`}
                                </span>
                                <span className="wf-fb-win">
                                  {fb.isMinimized ? "[min] " : fb.isMaximized ? "[max] " : ""}
                                  {String(fb.activeWindow || "")}
                                </span>
                              </div>
                            )}
                            {act.reason && <div className="wf-reason">{String(act.reason)}</div>}
                            {(inFrame || clickFrame) && selectedSessionId && (
                              <div className="wf-fb-row">
                                {inFrame && (
                                  <button
                                    className="wf-frame-btn"
                                    onClick={() =>
                                      invoke<string>("get_session_frame_data_url", { id: selectedSessionId, imageFile: inFrame })
                                        .then((src) => setPreviewFrame({ label: `Step #${step} input`, src }))
                                        .catch((err) => setError(String(err)))
                                    }
                                  >
                                    Input img
                                  </button>
                                )}
                                {clickFrame && (
                                  <button
                                    className="wf-frame-btn"
                                    onClick={() =>
                                      invoke<string>("get_session_frame_data_url", { id: selectedSessionId, imageFile: clickFrame })
                                        .then((src) => setPreviewFrame({ label: `Step #${step} click mark`, src }))
                                        .catch((err) => setError(String(err)))
                                    }
                                  >
                                    Click mark
                                  </button>
                                )}
                              </div>
                            )}
                          </div>
                        );
                      });
                    })()}
                  </div>
                </div>
              ) : (
                <div className="session-list">
                  {sessions.length === 0 ? (
                    <div className="session-empty">
                      No recorded sessions yet. Start a session to capture video &amp; events.
                    </div>
                  ) : (
                    sessions.map((s) => (
                      <div key={s.id} className="session-row">
                        <div className="session-meta">
                          <span className="session-time">
                            {s.startedMs
                              ? new Date(s.startedMs).toLocaleString(undefined, {
                                  month: "short",
                                  day: "numeric",
                                  hour: "2-digit",
                                  minute: "2-digit",
                                })
                              : s.id}
                          </span>
                          <span className="session-sub">
                            {s.hasVideo ? "MP4 · " : ""}
                            {s.frameCount} frames · {s.eventCount} events
                          </span>
                        </div>
                        <div className="session-actions">
                          {s.hasVideo && s.videoPath && (
                            <button
                              className="oneui-btn-primary"
                              onClick={() =>
                                invoke("open_session_path", { path: s.videoPath }).catch((err) =>
                                  setError(String(err)),
                                )
                              }
                            >
                              Play
                            </button>
                          )}
                          <button
                            className="oneui-btn-ghost"
                            onClick={() => {
                              setSelectedSessionId(s.id);
                              invoke<typeof sessionEvents>("get_session_events", { id: s.id })
                                .then(setSessionEvents)
                                .catch((err) => setError(String(err)));
                            }}
                          >
                            Details
                          </button>
                          <button
                            className="oneui-btn-ghost"
                            onClick={() =>
                              invoke("open_session_path", { path: s.dir }).catch((err) =>
                                setError(String(err)),
                              )
                            }
                          >
                            Folder
                          </button>
                        </div>
                      </div>
                    ))
                  )}
                </div>
              )
            ) : (
              <>

            <div className="oneui-group">
              <div className="oneui-label">Model &amp; API Key</div>
              <select
                className="oneui-field"
                value={modelId}
                onChange={(e) => setModelId(e.target.value)}
              >
                <option value="gemini-4-live">Gemini 4 Live (Recommended)</option>
                <option value="gemini-3.8-live">Gemini 3.8 Live</option>
                <option value="gemini-3.1-flash-live-preview">Gemini 3.1 Flash Live (Fast)</option>
              </select>
              <div className="oneui-key-row">
                <input
                  className="oneui-field"
                  type="password"
                  placeholder={hasKey ? "Replace stored API key…" : "Paste Gemini API key…"}
                  value={apiKeyInput}
                  onChange={(e) => setApiKeyInput(e.target.value)}
                />
                <button
                  className="oneui-btn-primary"
                  disabled={!apiKeyInput.trim()}
                  onClick={handleSaveKey}
                >
                  Save
                </button>
                {hasKey && (
                  <button
                    className="oneui-btn-ghost danger"
                    title="Remove API key from Windows Credential Manager"
                    onClick={handleDeleteKey}
                  >
                    Remove
                  </button>
                )}
              </div>
              <div className="oneui-hint">Stored securely in Windows Credential Manager.</div>
            </div>

            <div className="oneui-group">
              <div className="oneui-label">Audio</div>
              <select
                className="oneui-field"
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
              <div className="oneui-mic-row">
                <button
                  className="oneui-btn-ghost"
                  disabled={micTesting}
                  onClick={handleTestMic}
                >
                  {micTesting ? "Listening…" : "Test Mic"}
                </button>
                <div className="oneui-meter">
                  <div
                    className="oneui-meter-fill"
                    style={{
                      width: `${Math.min(100, micLevel * 800)}%`,
                      background: micLevel >= 0.006 ? "#10b981" : "#94a3b8",
                    }}
                  />
                </div>
              </div>
              {micResult && (
                <div className={`oneui-verdict ${micResult.verdict === "ok" ? "ok" : "warn"}`}>
                  {micResult.verdict === "ok"
                    ? `Strong signal (${micResult.peak.toFixed(3)} peak)`
                    : micResult.verdict === "quiet"
                      ? `Quiet (${micResult.peak.toFixed(3)}) — set Windows mic volume to 100%`
                      : `No signal (${micResult.peak.toFixed(4)}) — check headset mute`}
                </div>
              )}
              <select
                className="oneui-field"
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
            </div>

            <div className="oneui-group">
              <div className="oneui-label">About you</div>
              <textarea
                className="oneui-field"
                rows={2}
                maxLength={400}
                placeholder="e.g. Name: Raiyan Hasan (pick Raiyan Chrome profile). Prefer Chrome, short Hinglish replies."
                value={userContext}
                onChange={(e) => {
                  setUserContext(e.target.value);
                  setCtxSaved(false);
                }}
                style={{ resize: "none", fontFamily: "inherit", lineHeight: 1.35 }}
              />
              <div className="oneui-key-row">
                <span className="oneui-hint" style={{ flex: 1 }}>
                  Local only · No passwords or API keys.
                </span>
                <button
                  className="oneui-btn-primary"
                  onClick={() => {
                    invoke<string>("save_user_context", { text: userContext })
                      .then((saved) => {
                        setUserContext(saved);
                        setCtxSaved(true);
                        window.setTimeout(() => setCtxSaved(false), 1800);
                      })
                      .catch((err) => setError(String(err)));
                  }}
                >
                  {ctxSaved ? "Saved" : "Save"}
                </button>
              </div>
            </div>

            <div className="oneui-group oneui-toggles">
              <label className="oneui-toggle-row">
                <div className="oneui-toggle-text">
                  <span>Screen vision</span>
                  <small>Adaptive capture · pauses when idle</small>
                </div>
                <input
                  type="checkbox"
                  checked={liveScreen}
                  onChange={(e) => setLiveScreen(e.target.checked)}
                />
                <span className="oneui-switch" />
              </label>

              <label className="oneui-toggle-row">
                <div className="oneui-toggle-text">
                  <span>Mute microphone</span>
                  <small>Disable voice input during session</small>
                </div>
                <input
                  type="checkbox"
                  checked={state.micMuted}
                  onChange={(e) =>
                    invoke<StateSnapshot>("set_mic_muted", { muted: e.target.checked })
                      .then(setState)
                      .catch(() => {})
                  }
                />
                <span className="oneui-switch" />
              </label>

              <label className="oneui-toggle-row">
                <div className="oneui-toggle-text">
                  <span>Record session video (MP4)</span>
                  <small>Opt-in · native Windows Media Foundation</small>
                </div>
                <input
                  type="checkbox"
                  checked={recordVideo}
                  onChange={(e) => {
                    const next = e.target.checked;
                    invoke<boolean>("set_video_recording_enabled", { enabled: next })
                      .then(setRecordVideo)
                      .catch((err) => setError(String(err)));
                  }}
                />
                <span className="oneui-switch" />
              </label>

              <label className="oneui-toggle-row">
                <div className="oneui-toggle-text">
                  <span>Show in screen recordings</span>
                  <small>Reveal pill &amp; FX in OBS / Snipping Tool</small>
                </div>
                <input
                  type="checkbox"
                  checked={showInRecording}
                  onChange={(e) => {
                    const next = e.target.checked;
                    invoke<boolean>("set_capture_visibility", { visible: next })
                      .then(setShowInRecording)
                      .catch((err) => setError(String(err)));
                  }}
                />
                <span className="oneui-switch" />
              </label>
            </div>

            <div className="oneui-footer">
              <span>{hotkeyLabel}</span> toggle · <span>Ctrl+,</span> settings · <span>Esc×2</span> stop
            </div>
              </>
            )}
          </div>
        </div>
      )}

      <form
        className={`morph-pill ${isOpen ? "open" : ""} ${state.status} ${state.activity}`}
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
            className={`action-btn ${
              state.status === "active" && prompt.trim().length === 0 ? "is-stop" : ""
            }`}
            title={
              state.status === "active" && prompt.trim().length === 0
                ? "Stop (Esc × 2)"
                : prompt.trim().length > 0
                  ? "Send"
                  : "Start Voice Mode"
            }
          >
            {state.status === "active" && prompt.trim().length === 0 ? (
              <span className="stop-square" />
            ) : prompt.trim().length > 0 ? (
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round">
                <path d="M5 12h14" />
                <path d="m13 6 6 6-6 6" />
              </svg>
            ) : (
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.3" strokeLinecap="round">
                <path d="M4 10v4" />
                <path d="M8 7v10" />
                <path d="M12 4v16" />
                <path d="M16 7v10" />
                <path d="M20 10v4" />
              </svg>
            )}
          </button>
        </div>
      </form>
    </div>
  );
}
