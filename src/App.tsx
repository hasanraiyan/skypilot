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
import { SkyPilotAvatar } from "./components/SkyPilotAvatar";
import { Onboarding } from "./components/Onboarding";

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
  const expandedRef = useRef(false);
  expandedRef.current = expanded;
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
  const [keyChecked, setKeyChecked] = useState(false);
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [assistantName, setAssistantName] = useState<string>(
    () => window.localStorage.getItem("skypilot.assistantName") || "SkyPilot",
  );
  const [nameSaved, setNameSaved] = useState(false);
  const [wakeEnabled, setWakeEnabled] = useState(true);
  const [wakePhrase, setWakePhrase] = useState("Friday");
  const [wakeSaved, setWakeSaved] = useState(false);
  const [wakeAwake, setWakeAwake] = useState(true);
  const wakeAwakeRef = useRef(true);
  const [memoryFiles, setMemoryFiles] = useState<Array<{ path: string; sizeBytes: number }>>([]);
  const [memoryPreview, setMemoryPreview] = useState<{ path: string; content: string } | null>(
    null,
  );
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [modelId, setModelId] = useState("gemini-4-live");
  const [liveScreen, setLiveScreen] = useState(true);
  const [showInRecording, setShowInRecording] = useState<boolean>(() => {
    const saved = window.localStorage.getItem("skypilot.showInRecording");
    return saved === null ? true : saved === "true";
  });
  const [recordVideo, setRecordVideo] = useState(true);
  const [avatarEnabled, setAvatarEnabled] = useState<boolean>(() => {
    const saved = window.localStorage.getItem("skypilot.avatarEnabled");
    return saved === null ? true : saved === "true";
  });
  const avatarEnabledRef = useRef(avatarEnabled);
  avatarEnabledRef.current = avatarEnabled;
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
  const [bridgeProfiles, setBridgeProfiles] = useState<string[]>([]);
  const [extensionPath, setExtensionPath] = useState("");
  const [pathCopied, setPathCopied] = useState(false);
  const [confirmReq, setConfirmReq] = useState<{
    id: string;
    summary: string;
    reason: string;
  } | null>(null);
  const [alwaysAllowSession, setAlwaysAllowSession] = useState(false);
  const [windowAnchor, setWindowAnchor] = useState<"top-center" | "bottom-right" | "custom">(() => {
    const saved = window.localStorage.getItem("skypilot.windowAnchor");
    if (saved === "bottom-right" || saved === "custom") return saved;
    return "top-center";
  });
  const [orbLayout, setOrbLayout] = useState<{
    hAlign: "left" | "center" | "right";
    vDir: "up" | "down";
  }>(() =>
    window.localStorage.getItem("skypilot.windowAnchor") === "bottom-right"
      ? { hAlign: "right", vDir: "up" }
      : { hAlign: "center", vDir: "down" },
  );
  const windowAnchorRef = useRef(windowAnchor);
  windowAnchorRef.current = windowAnchor;
  const showOnboardingRef = useRef(false);
  showOnboardingRef.current = showOnboarding;
  const isProgrammaticMoveRef = useRef(false);
  const didDragRef = useRef(false);
  const lastHeightRef = useRef<number>(96);
  const [error, setError] = useState<string | null>(null);
  const [hotkeyLabel, setHotkeyLabel] = useState("Ctrl+Shift+Space");

  const PILL_W = 448;
  const PILL_H = 68;
  const AVATAR_PILL_H = 96;
  const CONFIRM_H = 212;
  const PANEL_H = 560;
  const ONB_W = 420;
  const ONB_H = 336;

  const resizeForMode = useCallback(
    async (
      mode: "pill" | "confirm" | "panel" | "onboarding",
      anchorOverride?: "top-center" | "bottom-right" | "custom",
    ) => {
      try {
        const win = getCurrentWindow();
        const [pos, mon] = await Promise.all([win.outerPosition(), currentMonitor()]);
        const scale = mon?.scaleFactor || 1;
        isProgrammaticMoveRef.current = true;

        if (mode === "onboarding") {
          await win.setSize(new LogicalSize(ONB_W, ONB_H));
          lastHeightRef.current = ONB_H;
          if (mon) {
            const physW = Math.round(ONB_W * scale);
            const physH = Math.round(ONB_H * scale);
            const x = mon.position.x + Math.round((mon.size.width - physW) / 2);
            const y = mon.position.y + Math.round((mon.size.height - physH) / 2);
            await win.setPosition(new PhysicalPosition(x, y));
          }
          window.setTimeout(() => {
            isProgrammaticMoveRef.current = false;
          }, 250);
          return;
        }

        const collapsedH = avatarEnabledRef.current ? AVATAR_PILL_H : PILL_H;
        const targetH = mode === "panel" ? PANEL_H : mode === "confirm" ? CONFIRM_H : collapsedH;
        const prevH = lastHeightRef.current;
        const anchor = anchorOverride ?? windowAnchorRef.current;
        const physW = Math.round(PILL_W * scale);
        const physH = Math.round(targetH * scale);

        let newX = pos.x;
        let newY = pos.y;
        let nextHAlign: "left" | "center" | "right" = "center";
        let nextVDir: "up" | "down" = "down";

        if (mon) {
          const mx = mon.position.x;
          const my = mon.position.y;
          const mw = mon.size.width;
          const mh = mon.size.height;
          const workBottom = my + mh - Math.round(52 * scale);

          if (anchor === "top-center") {
            newX = mx + Math.round((mw - physW) / 2);
            newY = my + Math.round(12 * scale);
            nextHAlign = "center";
            nextVDir = "down";
          } else if (anchor === "bottom-right") {
            newX = mx + mw - physW - Math.round(16 * scale);
            newY = workBottom - physH;
            nextHAlign = "right";
            nextVDir = "up";
          } else {
            // Restore saved custom coords when explicitly re-anchoring (e.g. startup).
            let refX = pos.x;
            let refY = pos.y;
            if (anchorOverride === "custom") {
              try {
                const raw = window.localStorage.getItem("skypilot.windowPos");
                if (raw) {
                  const saved = JSON.parse(raw) as { x?: number; y?: number };
                  if (typeof saved.x === "number" && typeof saved.y === "number") {
                    refX = saved.x;
                    refY = saved.y;
                  }
                }
              } catch {
                // Ignore invalid saved position
              }
            }
            const prevPhysH = Math.round(prevH * scale);
            const cx = refX + physW / 2;
            const cy = refY + prevPhysH / 2;

            nextHAlign =
              cx < mx + mw * 0.33 ? "left" : cx > mx + mw * 0.67 ? "right" : "center";
            nextVDir = cy > my + mh * 0.55 ? "up" : "down";

            newX = refX;
            // Pin the orb's vertical edge: keep bottom fixed when growing up, top fixed when growing down.
            newY =
              anchorOverride === "custom"
                ? refY
                : nextVDir === "up"
                  ? refY + prevPhysH - physH
                  : refY;

            const minX = mx + Math.round(8 * scale);
            const maxX = mx + mw - physW - Math.round(8 * scale);
            newX = Math.max(minX, Math.min(newX, maxX));
            newY = Math.max(
              my + Math.round(8 * scale),
              Math.min(newY, workBottom - physH),
            );
          }
        }

        setOrbLayout({ hAlign: nextHAlign, vDir: nextVDir });
        lastHeightRef.current = targetH;
        await win.setSize(new LogicalSize(PILL_W, targetH));
        await win.setPosition(new PhysicalPosition(newX, newY));
        window.setTimeout(() => {
          isProgrammaticMoveRef.current = false;
        }, 250);
      } catch {
        isProgrammaticMoveRef.current = false;
      }
    },
    [],
  );

  const applyAnchor = useCallback(
    async (anchor: "top-center" | "bottom-right") => {
      setWindowAnchor(anchor);
      windowAnchorRef.current = anchor;
      window.localStorage.setItem("skypilot.windowAnchor", anchor);
      const mode = expandedRef.current ? "panel" : confirmReq ? "confirm" : "pill";
      await resizeForMode(mode, anchor);
    },
    [confirmReq, resizeForMode],
  );

  const handlePillPointerDown = useCallback((e: React.PointerEvent<HTMLFormElement>) => {
    const target = e.target as HTMLElement | null;
    if (
      !target ||
      e.button !== 0 ||
      target.closest("input, button, select, textarea, label, .dots")
    ) {
      return;
    }
    const startX = e.clientX;
    const startY = e.clientY;
    didDragRef.current = false;

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
    };
    const onMove = (me: PointerEvent) => {
      if (Math.hypot(me.clientX - startX, me.clientY - startY) > 5) {
        didDragRef.current = true;
        cleanup();
        void getCurrentWindow().startDragging();
        window.setTimeout(() => {
          didDragRef.current = false;
        }, 250);
      }
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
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
    if (expanded || confirmReq || isFocused || prompt.trim().length > 0) {
      return;
    }
    collapseTimer.current = window.setTimeout(() => {
      setCollapsed(true);
    }, 650);
  }, [clearCollapseTimer, confirmReq, expanded, isFocused, prompt]);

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
        invoke<string[]>("get_browser_bridge_status").then(setBridgeProfiles).catch(() => {});
        invoke<string>("get_chrome_extension_path").then(setExtensionPath).catch(() => {});
      } else {
        await resizeForMode(confirmReq ? "confirm" : "pill");
      }
    },
    [clearCollapseTimer, confirmReq, expanded, resizeForMode],
  );

  useEffect(() => {
    invoke<StateSnapshot>("get_state").then(setState).catch(() => {});
    invoke<boolean>("has_gemini_api_key")
      .then((exists) => {
        setHasKey(exists);
        const onboarded = window.localStorage.getItem("skypilot.onboarded") === "true";
        if (!exists || !onboarded) {
          setShowOnboarding(true);
          resizeForMode("onboarding");
        } else {
          resizeForMode("pill", windowAnchorRef.current);
        }
      })
      .catch(() => {
        resizeForMode("pill", windowAnchorRef.current);
      })
      .finally(() => setKeyChecked(true));
    invoke<string>("get_assistant_name")
      .then((n) => {
        if (n) {
          setAssistantName(n);
          window.localStorage.setItem("skypilot.assistantName", n);
        }
      })
      .catch(() => {});
    invoke<string>("get_user_context").then(setUserContext).catch(() => {});
    invoke<boolean>("get_video_recording_enabled").then(setRecordVideo).catch(() => {});
    invoke<{ enabled: boolean; phrase: string }>("get_wake_word_config")
      .then((cfg) => {
        setWakeEnabled(cfg.enabled);
        setWakePhrase(cfg.phrase);
      })
      .catch(() => {});
    if (window.localStorage.getItem("skypilot.showInRecording") === "false") {
      invoke<boolean>("set_capture_visibility", { visible: false }).catch(() => {});
    }
    invoke<string[]>("list_mics").then(setMics).catch(() => {});
    invoke<string[]>("list_speakers").then(setSpeakers).catch(() => {});
    invoke<string[]>("get_browser_bridge_status").then(setBridgeProfiles).catch(() => {});
    invoke<string>("get_chrome_extension_path").then(setExtensionPath).catch(() => {});
    invoke<{ ok: boolean; files?: Array<{ path: string; sizeBytes: number }> }>(
      "memory_list_files",
    )
      .then((res) => {
        if (res.ok && Array.isArray(res.files)) setMemoryFiles(res.files);
      })
      .catch(() => {});

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key === ",") {
        e.preventDefault();
        toggleExpanded();
      }
    };
    window.addEventListener("keydown", onKeyDown);

    // Persist user-dragged position (debounced), ignoring programmatic resize/onboarding moves.
    let moveSaveTimer: number | null = null;
    const unlistenMovedPromise = getCurrentWindow().onMoved((ev) => {
      if (isProgrammaticMoveRef.current || showOnboardingRef.current) return;
      const { x, y } = ev.payload;
      if (moveSaveTimer !== null) window.clearTimeout(moveSaveTimer);
      moveSaveTimer = window.setTimeout(async () => {
        window.localStorage.setItem("skypilot.windowPos", JSON.stringify({ x, y }));
        window.localStorage.setItem("skypilot.windowAnchor", "custom");
        setWindowAnchor("custom");
        windowAnchorRef.current = "custom";
        try {
          const mon = await currentMonitor();
          if (mon) {
            const scale = mon.scaleFactor || 1;
            const cx = x + (PILL_W * scale) / 2;
            const cy = y + (lastHeightRef.current * scale) / 2;
            const hAlign =
              cx < mon.position.x + mon.size.width * 0.33
                ? "left"
                : cx > mon.position.x + mon.size.width * 0.67
                  ? "right"
                  : "center";
            const vDir = cy > mon.position.y + mon.size.height * 0.55 ? "up" : "down";
            setOrbLayout({ hAlign, vDir });
          }
        } catch {
          // Ignore monitor query failure
        }
      }, 200);
    });

    return () => {
      window.removeEventListener("keydown", onKeyDown);
      if (moveSaveTimer !== null) window.clearTimeout(moveSaveTimer);
      unlistenMovedPromise.then((fn) => fn());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!expanded || panelTab !== "settings") return;
    const poll = () => {
      invoke<string[]>("get_browser_bridge_status").then(setBridgeProfiles).catch(() => {});
    };
    poll();
    const timer = window.setInterval(poll, 2000);
    return () => window.clearInterval(timer);
  }, [expanded, panelTab]);

  useEffect(() => {
    let cancelled = false;
    let boundHotkey: string | null = null;
    const unlistenPromise = listen<StateSnapshot>("skypilot://state", (event) => {
      setState(event.payload);
    });
    const unlistenMicPromise = listen<number>("skypilot://mic-level", (event) => {
      setMicLevel(event.payload);
    });
    const playWakeChime = () => {
      try {
        const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
        if (!AudioCtx) return;
        const ctx = new AudioCtx();
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        osc.type = "sine";
        osc.frequency.setValueAtTime(880, ctx.currentTime);
        osc.frequency.exponentialRampToValueAtTime(1174, ctx.currentTime + 0.06);
        gain.gain.setValueAtTime(0.05, ctx.currentTime);
        gain.gain.exponentialRampToValueAtTime(0.001, ctx.currentTime + 0.09);
        osc.connect(gain);
        gain.connect(ctx.destination);
        osc.start();
        osc.stop(ctx.currentTime + 0.095);
        window.setTimeout(() => void ctx.close(), 180);
      } catch {
        // Ignore audio context restriction
      }
    };
    const unlistenWakePromise = listen<{ awake: boolean; phrase?: string }>(
      "skypilot://wake",
      (event) => {
        const nextAwake = Boolean(event.payload?.awake);
        const prevAwake = wakeAwakeRef.current;
        wakeAwakeRef.current = nextAwake;
        setWakeAwake(nextAwake);
        if (!prevAwake && nextAwake) {
          playWakeChime();
        }
      },
    );
    const unlistenConfirmPromise = listen<{
      id: string;
      summary: string;
      reason: string;
    } | null>("skypilot://confirm", async (event) => {
      const req = event.payload;
      setConfirmReq(req);
      setAlwaysAllowSession(false);
      if (req) {
        clearCollapseTimer();
        setCollapsed(false);
        const win = getCurrentWindow();
        await win.show().catch(() => {});
        if (!expandedRef.current) {
          await resizeForMode("confirm");
        }
      } else if (!expandedRef.current) {
        await resizeForMode("pill");
      }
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
      unlistenWakePromise.then((fn) => fn());
      unlistenConfirmPromise.then((fn) => fn());
      if (boundHotkey) unregister(boundHotkey).catch(() => {});
    };
  }, [clearCollapseTimer, resizeForMode]);

  const handleConfirmDecision = async (allow: boolean) => {
    if (!confirmReq) return;
    const req = confirmReq;
    const always = allow && alwaysAllowSession;
    setConfirmReq(null);
    setAlwaysAllowSession(false);
    if (!expanded) {
      await resizeForMode("pill");
    }
    invoke<boolean>("resolve_confirmation", {
      id: req.id,
      allow,
      alwaysAllowSession: always,
    }).catch(() => {});
  };

  const handleCopyExtensionPath = async () => {
    if (!extensionPath) return;
    try {
      await navigator.clipboard.writeText(extensionPath);
      setPathCopied(true);
      window.setTimeout(() => setPathCopied(false), 1800);
    } catch {
      setError("Could not copy path to clipboard.");
    }
  };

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

  if (keyChecked && showOnboarding) {
    return (
      <div className="root">
        <Onboarding
          hasKey={hasKey}
          initialName={assistantName}
          initialAvatarEnabled={avatarEnabled}
          onComplete={({ hasKey: savedKey, assistantName: savedName, avatarEnabled: savedAvatar }) => {
            setHasKey(savedKey);
            setAssistantName(savedName);
            setAvatarEnabled(savedAvatar);
            avatarEnabledRef.current = savedAvatar;
            setShowOnboarding(false);
            setExpanded(false);
            setCollapsed(true);
            void resizeForMode("pill", windowAnchorRef.current);
          }}
        />
      </div>
    );
  }

  return (
    <div className={`root align-${orbLayout.hAlign} dir-${orbLayout.vDir}`}>
      {expanded && (
        <div className="panel oneui-panel">
          <div className="oneui-header" data-tauri-drag-region>
            <div className="oneui-title-wrap">
              <span className="oneui-title">{assistantName}</span>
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
              <div className="oneui-label">Position</div>
              <div className="oneui-tabs" style={{ padding: 3 }}>
                <button
                  type="button"
                  className={`oneui-tab ${windowAnchor === "top-center" ? "active" : ""}`}
                  onClick={() => void applyAnchor("top-center")}
                >
                  Top Center
                </button>
                <button
                  type="button"
                  className={`oneui-tab ${windowAnchor === "bottom-right" ? "active" : ""}`}
                  onClick={() => void applyAnchor("bottom-right")}
                >
                  Bottom Right
                </button>
                <button
                  type="button"
                  className={`oneui-tab ${windowAnchor === "custom" ? "active" : ""}`}
                  disabled
                  title="Drag the orb or panel header anywhere on screen"
                >
                  Custom
                </button>
              </div>
              <div className="oneui-hint">Drag the orb or header bar to place anywhere.</div>
            </div>

            <div className="oneui-group">
              <div className="oneui-label">Assistant name</div>
              <div className="oneui-key-row">
                <input
                  className="oneui-field"
                  type="text"
                  maxLength={32}
                  placeholder="e.g. Friday"
                  value={assistantName}
                  onChange={(e) => {
                    setAssistantName(e.target.value);
                    setNameSaved(false);
                  }}
                />
                <button
                  className="oneui-btn-primary"
                  onClick={() => {
                    invoke<string>("save_assistant_name", { name: assistantName })
                      .then((saved) => {
                        setAssistantName(saved);
                        window.localStorage.setItem("skypilot.assistantName", saved);
                        setNameSaved(true);
                        window.setTimeout(() => setNameSaved(false), 1800);
                      })
                      .catch((err) => setError(String(err)));
                  }}
                >
                  {nameSaved ? "Saved" : "Save"}
                </button>
              </div>
              <div className="oneui-hint">Used by Gemini Live &amp; pill placeholder.</div>
            </div>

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
              <div className="bridge-head">
                <div className="oneui-label">Chrome Extension Bridge</div>
                <span
                  className={`bridge-badge ${bridgeProfiles.length > 0 ? "connected" : "disconnected"}`}
                >
                  <span className="bridge-dot" />
                  {bridgeProfiles.length > 0
                    ? `Connected: ${bridgeProfiles.join(", ")}`
                    : "Disconnected"}
                </span>
              </div>
              <div className="bridge-path-row">
                <code className="bridge-path" title={extensionPath}>
                  {extensionPath || "%LOCALAPPDATA%\\SkyPilot\\chrome-extension"}
                </code>
                <button
                  className="oneui-btn-ghost"
                  disabled={!extensionPath}
                  onClick={handleCopyExtensionPath}
                >
                  {pathCopied ? "Copied" : "Copy Path"}
                </button>
              </div>
              <div className="bridge-actions">
                <button
                  className="oneui-btn-primary"
                  onClick={() =>
                    invoke("open_chrome_extensions_page").catch((err) => setError(String(err)))
                  }
                >
                  Open chrome://extensions
                </button>
                <button
                  className="oneui-btn-ghost"
                  onClick={() =>
                    invoke("open_chrome_extension_folder").catch((err) => setError(String(err)))
                  }
                >
                  Open Folder
                </button>
              </div>
              <div className="oneui-hint">
                Enable Developer Mode → Load unpacked → paste folder path above.
              </div>
            </div>

            <div className="oneui-group">
              <div className="bridge-head">
                <div className="oneui-label">Memory</div>
                <div className="bridge-actions">
                  <button
                    className="oneui-btn-ghost"
                    onClick={() =>
                      invoke("open_memory_folder").catch((err) => setError(String(err)))
                    }
                  >
                    Open Folder
                  </button>
                  <button
                    className="oneui-btn-ghost danger"
                    onClick={() =>
                      invoke<number>("memory_clear_episodes")
                        .then(() => {
                          setMemoryPreview(null);
                          return invoke<{ ok: boolean; files?: Array<{ path: string; sizeBytes: number }> }>(
                            "memory_list_files",
                          );
                        })
                        .then((res) => {
                          if (res?.ok && Array.isArray(res.files)) setMemoryFiles(res.files);
                        })
                        .catch((err) => setError(String(err)))
                    }
                  >
                    Clear Episodes
                  </button>
                </div>
              </div>
              {memoryFiles.length === 0 ? (
                <div className="oneui-hint">No memory files yet.</div>
              ) : (
                <div className="mem-list">
                  {memoryFiles.map((f) => (
                    <div key={f.path} className="mem-row">
                      <button
                        type="button"
                        className="mem-name"
                        title={`Preview ${f.path}`}
                        onClick={() =>
                          invoke<{ ok: boolean; content?: string; error?: string }>(
                            "memory_read_file",
                            { path: f.path },
                          )
                            .then((res) => {
                              if (res.ok) {
                                setMemoryPreview({ path: f.path, content: res.content || "(empty)" });
                              } else {
                                setError(res.error || "Read failed");
                              }
                            })
                            .catch((err) => setError(String(err)))
                        }
                      >
                        {f.path}
                        <span className="mem-size">{f.sizeBytes}B</span>
                      </button>
                      <button
                        type="button"
                        className="mem-del"
                        title={`Delete ${f.path}`}
                        onClick={() =>
                          invoke<{ ok: boolean; error?: string }>("memory_delete_file", {
                            path: f.path,
                          })
                            .then((res) => {
                              if (!res.ok) {
                                setError(res.error || "Delete failed");
                                return null;
                              }
                              if (memoryPreview?.path === f.path) setMemoryPreview(null);
                              return invoke<{
                                ok: boolean;
                                files?: Array<{ path: string; sizeBytes: number }>;
                              }>("memory_list_files");
                            })
                            .then((res) => {
                              if (res?.ok && Array.isArray(res.files)) setMemoryFiles(res.files);
                            })
                            .catch((err) => setError(String(err)))
                        }
                      >
                        ×
                      </button>
                    </div>
                  ))}
                </div>
              )}
              {memoryPreview && (
                <div className="mem-preview">
                  <div className="bridge-head">
                    <span className="oneui-hint">{memoryPreview.path}</span>
                    <button
                      type="button"
                      className="oneui-btn-ghost"
                      onClick={() => setMemoryPreview(null)}
                    >
                      Close
                    </button>
                  </div>
                  <pre className="mem-pre">{memoryPreview.content}</pre>
                </div>
              )}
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
                  <span>Wake word mode</span>
                  <small>Only stream audio after saying wake phrase</small>
                </div>
                <input
                  type="checkbox"
                  checked={wakeEnabled}
                  onChange={(e) => {
                    const next = e.target.checked;
                    setWakeEnabled(next);
                    invoke<{ enabled: boolean; phrase: string }>("set_wake_word_config", {
                      enabled: next,
                      phrase: wakePhrase,
                    })
                      .then((cfg) => {
                        setWakeEnabled(cfg.enabled);
                        setWakePhrase(cfg.phrase);
                      })
                      .catch((err) => setError(String(err)));
                  }}
                />
                <span className="oneui-switch" />
              </label>

              {wakeEnabled && (
                <div className="oneui-key-row" style={{ paddingTop: 4 }}>
                  <input
                    className="oneui-field"
                    type="text"
                    maxLength={24}
                    placeholder="Friday"
                    value={wakePhrase}
                    onChange={(e) => {
                      setWakePhrase(e.target.value);
                      setWakeSaved(false);
                    }}
                  />
                  <button
                    className="oneui-btn-primary"
                    onClick={() => {
                      invoke<{ enabled: boolean; phrase: string }>("set_wake_word_config", {
                        enabled: wakeEnabled,
                        phrase: wakePhrase,
                      })
                        .then((cfg) => {
                          setWakePhrase(cfg.phrase);
                          setWakeSaved(true);
                          window.setTimeout(() => setWakeSaved(false), 1800);
                        })
                        .catch((err) => setError(String(err)));
                    }}
                  >
                    {wakeSaved ? "Saved" : "Save"}
                  </button>
                </div>
              )}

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
                  <span>Sakura avatar orb</span>
                  <small>Animated SVG companion when collapsed</small>
                </div>
                <input
                  type="checkbox"
                  checked={avatarEnabled}
                  onChange={(e) => {
                    const next = e.target.checked;
                    setAvatarEnabled(next);
                    window.localStorage.setItem("skypilot.avatarEnabled", String(next));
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
                    window.localStorage.setItem("skypilot.showInRecording", String(next));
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

      {confirmReq && (
        <div className="confirm-pill" role="alertdialog" aria-label="Action confirmation">
          <div className="confirm-head">
            <span className="confirm-badge">Confirm risky action</span>
            <span className="confirm-reason">{confirmReq.reason}</span>
          </div>
          <div className="confirm-summary" title={confirmReq.summary}>
            {confirmReq.summary}
          </div>
          <div className="confirm-controls">
            <label className="confirm-check">
              <input
                type="checkbox"
                checked={alwaysAllowSession}
                onChange={(e) => setAlwaysAllowSession(e.target.checked)}
              />
              <span>Always allow this session</span>
            </label>
            <div className="confirm-btns">
              <button
                type="button"
                className="oneui-btn-ghost"
                onClick={() => handleConfirmDecision(false)}
              >
                Cancel
              </button>
              <button
                type="button"
                className="oneui-btn-primary"
                onClick={() => handleConfirmDecision(true)}
              >
                Allow
              </button>
            </div>
          </div>
        </div>
      )}

      <form
        className={`morph-pill ${isOpen ? "open" : ""} ${avatarEnabled ? "has-avatar" : ""} ${
          wakeEnabled && state.status === "active" ? (wakeAwake ? "wake-awake" : "wake-sleeping") : ""
        } ${state.status} ${state.activity}`}
        onMouseEnter={() => expandToPill(false)}
        onMouseLeave={scheduleCollapse}
        onPointerDown={handlePillPointerDown}
        onClick={() => {
          if (didDragRef.current) {
            didDragRef.current = false;
            return;
          }
          if (!isOpen) expandToPill(true);
        }}
        onSubmit={handleActionClick}
        onContextMenu={(e) => {
          e.preventDefault();
          toggleExpanded();
        }}
      >
        <div className="orb-logo">
          {avatarEnabled ? (
            <SkyPilotAvatar activity={state.activity} size={76} />
          ) : (
            <svg width="21" height="21" viewBox="0 0 24 24" fill="currentColor">
              <path d="M21.4 2.6a1 1 0 0 0-1-.22L3.2 8.75a1 1 0 0 0-.04 1.87l7.17 2.87 2.87 7.17a1 1 0 0 0 1.87-.04l6.37-17.2a1 1 0 0 0-.04-.82Z" />
            </svg>
          )}
        </div>

        <div className="pill-content" data-tauri-drag-region>
          <input
            className="pill-input"
            type="text"
            placeholder={`Ask ${assistantName}`}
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
