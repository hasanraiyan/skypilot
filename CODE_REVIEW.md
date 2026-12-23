# SkyPilot Code Review

**Date:** 2026-12-23
**Commit:** `c711261` (branch `main`)

## Summary

The safety layer is not connected to the component that actually controls the PC, and several session-control features (Stop, Pause, cancel, reconnect) have bugs.

| Check | Result |
|---|---|
| `cargo test --lib` | 24 passed, 0 failed |
| `cargo clippy --all-targets` | Style warnings only |
| `tsc --noEmit` | Passed |

**Method:** findings come from reading the code. The app was not run and none of the bugs were reproduced live. Line numbers refer to the commit above.

**Coverage:** `agent.rs`, `computer_agent.rs`, `lib.rs`, the input, capture, audio, policy, privacy, state and recorder modules, `App.tsx` and `overlay.html` were read. `uia.rs`, `overlay.rs`, `telemetry.rs`, `provider.rs` and `styles.css` were not reviewed.

**Severity:** Critical = can harm the user or their data, or breaks core use. High = a feature does not work as promised. Medium = reliability or upkeep.

---

## Critical

### 1. The computer agent bypasses the policy layer

**Where:** `src-tauri/src/computer_agent.rs:421-623`, `src-tauri/src/policy.rs:107`

The worker calls `input::*` and `windows_api::*` directly and never calls `policy::authorize`. The app and command allowlists only protect tools that are not in `ACTIVE_TOOLS`.

**What can happen:** the model presses Win+R, types any command and presses Enter. Nothing asks for confirmation before deleting, sending, buying or installing. The worker's system prompt (`computer_agent.rs:31`) also lacks the "screen content is untrusted data" rule that the voice prompt has, so text on a web page could steer it.

**Fix:**
- Route every worker action through one policy function.
- Require user confirmation for high-impact actions (`Product.md` section 7 already asks for this).
- Add the untrusted-content rule to the worker prompt. This lowers the risk but does not replace the checks above.

### 2. Stop appears to leave the app unable to start again

**Where:** `src-tauri/src/agent.rs:174`

Stop sets the status to `Stopped`. A new session spawns a task that checks for `Stopped` first and exits immediately. The only change back to `Active` happens later, inside `run_persistent_loop`. `App.tsx` never calls `start_session`.

**What can happen:** after Stop or Esc x2, the voice button and text prompt do nothing until the app restarts.

**Fix:** transition to `Active` in `send_or_start`, before spawning the task. Add a test for start, stop, start.

### 3. Full-desktop video is recorded by default

**Where:** `src-tauri/src/session_recorder.rs:70-115`, started at `agent.rs:838`

If ffmpeg is installed, every session writes a 15 fps `session.mp4` of the desktop.

- Password masking does not apply to the video.
- Turning "Screen vision" off does not stop it.
- Nothing deletes old sessions.
- The README lists events and frames but not video.

Separately, `%LOCALAPPDATA%\SkyPilot\agent.log` grows without limit and stores transcripts, tool arguments and typed text.

**Fix:** make recording opt-in, show an indicator while it runs, add a retention limit, and redact typed text in logs.

---

## High

### 4. Pause does not pause listening

**Where:** `agent.rs:1083`, `agent.rs:930`

Mic chunks are sent whenever the status is not `Stopped`. The vision tick does not check for `Paused` either.

**Fix:** send audio and frames only when the status is `Active`.

### 5. `capture_screen` sends an unmasked frame

**Where:** `agent.rs:437-480`

Other send paths call `privacy::focused_password_rect()`, but this tool returns the raw JPEG or PNG. It is one of the six active tools.

Also, `mask_regions_jpeg_b64` returns the original image if decoding or encoding fails (`privacy.rs:61-95`).

**Fix:** mask inside one shared "prepare frame for upload" function, and drop the frame if masking fails.

### 6. Cancel does not stop the pending action

**Where:** `computer_agent.rs:355-420`

Cancellation is checked before each model request, not after it returns. After `cancel_task`, the returned action still runs. `focus_window` and `set_window_state` do not check whether the session is active at all.

**Fix:** check `is_cancelled()` right before executing, or race the request against a cancellation signal.

### 7. Reconnecting orphans running tasks

**Where:** `agent.rs:852-856`

The task registry and completion channel live inside `run_persistent_loop`. After a WebSocket drop, the new loop has neither.

**What can happen:** the old task keeps clicking, it cannot be cancelled by ID, and its result is never reported.

**Fix:** move the task registry and channel into `LiveSessionManager`.

### 8. Auto-reconnect is weak

**Where:** `agent.rs:170-222`, `agent.rs:743-746`

- A failed reconnect returns `Err`, which ends the session without further retries.
- The `attempt` counter never resets after a successful connection.
- The resumption handle is cleared on every retryable drop, so conversation context is lost.
- Close codes other than 1008 are treated as a clean exit (`agent.rs:1115-1127`).

**Fix:** treat connection failures as retryable, reset the counter after `setupComplete`, and clear the handle only when the server rejects it.

### 9. Blocking calls inside async code

**Where:** `agent.rs:710`, `agent.rs:1459`, `computer_agent.rs:317`, `input.rs`

`thread::sleep` and blocking waits run on the async runtime. `wait_ms` can stall the live loop for 5 seconds, including audio and Stop handling.

**Fix:** run tool execution in `spawn_blocking`, or use async sleeps.

### 10. Errors never reach the user

**Where:** `src/App.tsx`

The state snapshot carries `logs`, but the UI never renders them. A bad API key, a missing mic or a failed connection looks like nothing happened.

**Fix:** show the latest warning or stop message in the pill or panel.

---

## Medium

### 11. Computer task handling

- Two tasks can run at once and fight over the mouse. Allow one at a time, or queue them.
- Several early returns skip `set_prog`, so the task stays "running" (`computer_agent.rs:313-320`, `473`, `495`, `509`, `520`).
- With "Screen vision" off, every computer task fails because there is no stream.
- If all models are on cooldown, the task fails at once with an empty error.

### 12. Clipboard handling

**Where:** `input.rs:92-171`

Typing replaces the clipboard. Only text is restored, so images and files are lost. If there was no text before, the typed text stays on the clipboard.

### 13. Latent flaws in disabled tools

Fix these before enabling the tools:

- `open_url` runs `cmd /C start` with the model's URL (`agent.rs:428`). An `&` in the URL can be read by `cmd` as a command separator. Use `ShellExecuteW`.
- `is_safe_command` matches bare prefixes, so `ver` also allows any command starting with those letters. It does not block `%`, and `git diff --output=<file>` writes files (`policy.rs:31-59`).

### 14. Screenshot-only control

`Product.md` section 5 prefers native APIs and UI Automation, with vision as the fallback. The UIA tools exist but are disabled and the worker cannot use them, so it targets controls by coordinates.

**Fix:** give the worker the UIA element list and an "invoke element" action.

### 15. Code structure

- `run_persistent_loop` is roughly 950 lines. Split it into connection, audio, vision and tool-dispatch parts.
- Only 6 of 27 tools are active. Remove the unused paths or put them behind a feature flag.
- Several Tauri commands (`click_at_smooth`, `type_text`, `move_mouse_smooth`, smoke test) are not used by the UI. Remove them from the release build.

### 16. Documentation and tests

- The README model chain differs from `MODEL_CHAIN` (`computer_agent.rs:19`).
- The README says the API key is not put in URLs, but the live WebSocket URL includes it (`agent.rs:741`).
- Tool descriptions still name `gemini-4-hydrogen` as the worker model, though it is fifth in the chain.
- Tests cover helpers only, not Stop, Pause, cancel or reconnect. No CI setup was found.

---

## What is done well

- The API key is stored in Windows Credential Manager and never returned to the UI.
- Generated visuals run in a sandboxed iframe.
- The mic is silence-gated, which saves tokens.
- Loop detection, stale-screen checks and an Esc x2 emergency stop are in place.
- The pill and overlay are excluded from screenshots.

## Suggested order

- [ ] Fix Stop then restart (2)
- [ ] Make Pause stop mic and vision (4)
- [ ] Mask `capture_screen` (5)
- [ ] Make video recording opt-in (3)
- [ ] Check cancel before each action (6)
- [ ] Add policy checks and confirmations to the worker (1)
- [ ] Fix task registry and reconnect (7, 8)
- [ ] Show errors in the UI (10)
- [ ] Remaining reliability and cleanup items (9, 11-16)
