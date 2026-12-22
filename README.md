# SkyPilot

A local-first, voice-first **Windows desktop AI computer-control agent** inspired by OpenAI Skydive and HeyClicky — built with **Tauri 2 + React/TypeScript + Rust**.

SkyPilot lives as a minimal floating pill at the top-center of your screen. Talk or type naturally to control Windows apps, browse the web, automate multi-step desktop workflows, and render animated SVG visual explanations directly over your screen.

---

## Architecture (Dual-Brain Async)

- **Voice Brain (`gemini-4-live`):** Persistent WebSocket live session for natural voice conversation (Hindi / Hinglish / English), barge-in, 16 kHz mic input (with AGC + silence gating + echo shield), and 24 kHz audio playback. Never guesses mouse coordinates directly.
- **Computer Agent (`src-tauri/src/computer_agent.rs`):** Dedicated async background loop (`taskId`, `check_task_status`, `cancel_task`, `wait_ms`) with a 4-tier flash-first fallback chain (`gemini-2.5-flash` → `gemini-3.5-flash-lite` → `gemini-4-hydrogen` → `gemini-4-helium`), `60s` cooldown circuit breaker, NOCA-style stale-UI fencing, and normalized `0–1000` coordinate grounding.
- **Visual Designer (`src-tauri/src/visual_designer.rs`):** Generates theme-adaptive frosted-glass animated HTML/CSS/SVG cards rendered inside a sandboxed click-through overlay (`overlay.html`).
- **Native Windows Engine (Rust, Medium Integrity):**
  - Windows Graphics Capture (`WGC`) with `WDA_EXCLUDEFROMCAPTURE` (pill & overlay stay invisible in screenshots).
  - Smooth ease-in-out cursor glide, click / native double-click (`55 ms`) / right-click, drag, scroll, clipboard-paste typing, and hotkeys via `SendInput`.
  - Click-through full-screen FX overlay (blue screen-edge glow, click ripple rings, dashed drag trails).

## Security & Privacy

- **Windows Credential Manager:** API keys are stored only in the OS vault (`SkyPilot/GeminiLiveApiKey`) and sent via the `x-goog-api-key` HTTP header — never written to disk, git, or URLs.
- **Local Password Redaction:** Focused password fields (`IsPassword`) are black-boxed locally in memory before any frame leaves the machine.
- **Emergency Stop:** Double-press `Esc` (`Esc×2`) immediately halts active sessions and cancels all background computer tasks.
- **Sandboxed Visuals:** `render_visual` strips `<script>` tags and renders inside `<iframe sandbox="">`.
- **Idle Auto-Stop:** Live sessions close automatically after `90s` of inactivity (unless a background task is running) to save tokens.

## Controls & Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+Space` | Show / Hide floating pill *(falls back to `Ctrl+Alt+Space` / `Alt+Shift+Space`)* |
| `Ctrl+,` or Right-click pill | Open / Close Settings panel (Model, Vault Key, Mic + Test Mic, Speaker, Vision, Mute) |
| `Esc × 2` | Emergency Stop (cancels active voice & background tasks immediately) |

## Tool Registry

All 27 tools are defined and grouped in `src-tauri/src/tool_registry.rs` (`vision`, `mouse`, `keyboard`, `window`, `apps`, `uia`, `system`). The active voice-brain toolset stays minimal (`6/27`):
- `capture_screen`
- `render_visual`
- `run_computer_task`
- `check_task_status`
- `cancel_task`
- `wait_ms`

## Debug Session Recording

Each session writes structured events and frames locally to:
```
%LOCALAPPDATA%\SkyPilot\sessions\<timestamp>_<model>\
  events.jsonl
  frames\*.jpg / visual_*.html
```

## Development & Build

Prerequisites: Windows 10/11, Node.js + `pnpm`, Rust toolchain, MSVC C++ Build Tools.

```powershell
# Run in dev mode
pnpm tauri dev

# Run Rust unit tests
cargo test --manifest-path src-tauri/Cargo.toml --lib

# Build standalone release EXE + MSI/NSIS installers
.\node_modules\.bin\tauri.cmd build
```

Release outputs:
- `src-tauri/target/release/skypilot.exe`
- `src-tauri/target/release/bundle/nsis/SkyPilot_0.1.0_x64-setup.exe`
- `src-tauri/target/release/bundle/msi/SkyPilot_0.1.0_x64_en-US.msi`
