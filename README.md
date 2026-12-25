# SkyPilot

A local-first, voice-first **Windows desktop AI computer-control agent** inspired by OpenAI Skydive and HeyClicky — built with **Tauri 2 + React/TypeScript + Rust**.

SkyPilot lives as a minimal floating pill at the top-center of your screen (collapsing to a **54px pulsing orb** while working). Talk or type naturally to control Windows apps, browse the web, automate multi-step desktop workflows, and render animated SVG visual explanations directly over your screen.

---

## Architecture (Dual-Brain Async Micro-Step)

- **Live Brain (`gemini-4-live`):** Persistent WebSocket session for real-time voice (Hindi / Hinglish / English), barge-in, 16 kHz silence-gated mic input, 24 kHz audio playback, and **step-by-step micro-planning**. Receives a fresh masked screenshot after each micro-step completes and adapts to what is actually on screen.
- **Vision Hands (`src-tauri/src/computer_agent.rs`):** Dedicated async executor (strictly **1 active task at a time**) owned by `LiveSessionManager` so tasks survive WebSocket reconnects:
  - Model fallback chain: `gemini-3-flash-preview` → `3.5-flash-lite` → `2.5-flash` → `3.1-flash-lite` → `4-hydrogen` → `4-helium` (with `20s`/`60s` cooldown circuit breakers).
  - Hybrid **Vision + UI Automation (`uia.rs`)**: sends an `896px` q68 live JPEG (WGC FIFO drained + `capture_fresh()`), compact `UI_CONTROLS` bounding coordinates, and a **red crosshair** marking the previous click for instant pixel self-correction.
  - Fast policy-checked native actions: `focus_window` / `set_window_state` (by `hwnd`, `[min]`/`[max]` aware), `open_url` (`rundll32`), and `launch_app` (allowlisted).
  - Built-in loop breaker (`LoopGuard`), stale-UI fencing, and AI-controlled `wait_ms` settle delays.
- **Visual Designer (`src-tauri/src/visual_designer.rs`):** Generates theme-adaptive frosted-glass animated HTML/CSS/SVG cards inside a strict `<iframe sandbox="">` click-through overlay (`overlay.html`).
- **Native Media & Recording (`src-tauri/src/video_mf.rs`):** Opt-in, hardware-accelerated **H.264 `.mp4`** recording using **native Windows Media Foundation (`IMFSinkWriter`)** with live cursor capture — zero external binaries.

## Security & Privacy

- **Windows Credential Manager:** API key is stored only in the OS vault (`SkyPilot/GeminiLiveApiKey`) and never returned to the frontend or logs.
- **Fail-Closed Password Masking:** Focused password fields (`IsPassword`) are black-boxed locally in memory; frames are dropped if masking fails.
- **Offline Domain Blocklist (`src-tauri/src/policy.rs`):** Bundles **76,843** unique adult domains (`StevenBlack/hosts`) checked locally in O(1) (`< 1 ms`) before any browser navigation or screenshot upload.
- **Untrusted Screen-Content Guard:** Protects against prompt injection from web pages/documents while still allowing normal user-requested chat messages.
- **Safe Session Controls:** **`Esc × 2`** instant emergency stop, true Pause (halts both mic & vision), Stop → restart recovery, rotating `agent.log` (2 MB cap, typed text redacted), and Medium Integrity / UIPI compliance.

## Controls & Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+Space` | Show / Hide floating pill *(falls back to `Ctrl+Alt+Space` / `Alt+Shift+Space`)* |
| `Ctrl+,` or Right-click pill | Open / Close Settings & **Sessions** waterfall timeline |
| `Esc × 2` | Emergency Stop (cancels active voice & background tasks immediately) |

## Tool Registry

All 27 tools are grouped in `src-tauri/src/tool_registry.rs`. The active voice-brain toolset stays minimal (`6/27`):
`capture_screen`, `render_visual`, `run_computer_task`, `check_task_status`, `cancel_task`, `wait_ms`.

## Sessions & Waterfall Debugger

Open **`Ctrl+,` → Sessions** to:
- **Play** opt-in native MP4 recordings (`session.mp4`)
- **Details** — inspect the step-by-step **waterfall timeline** (model, think/wait latency bars, `CHANGED / NO CHANGE` diff badge, active window `[min]`/`[max]` state)
- **Folder** — open `%LOCALAPPDATA%\SkyPilot\sessions\<timestamp>_<model>\` (auto-pruned to latest 25 sessions)

## Development & Build

Prerequisites: Windows 10/11, Node.js + `pnpm`, Rust toolchain, MSVC C++ Build Tools.

```powershell
# Run in dev mode
pnpm tauri dev

# Frontend typecheck & build
pnpm build

# Run Rust unit tests (25/25)
cargo test --manifest-path src-tauri/Cargo.toml --lib

# Build standalone release EXE + MSI/NSIS installers (~3.30 MiB)
.\node_modules\.bin\tauri.cmd build
```

Release outputs:
- `src-tauri/target/release/skypilot.exe`
- `src-tauri/target/release/bundle/nsis/SkyPilot_0.1.0_x64-setup.exe`
- `src-tauri/target/release/bundle/msi/SkyPilot_0.1.0_x64_en-US.msi`
