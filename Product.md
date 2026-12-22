Build an independent Windows desktop AI agent that can understand and operate a user's computer through natural language, voice, visual context, native Windows interfaces, and application integrations.

The product should be a standalone Windows desktop application, with no custom backend/server to build or operate. The computer-control engine, agent runtime, permissions, task state, and local memory should run on the user's Windows machine. The app may connect directly to external model-provider APIs (initially Gemini Live 1) and explicitly configured integrations when needed. The product should feel like a capable computer partner: the user describes an outcome, the agent plans and carries out the work across applications, explains what it is doing, verifies results, and remains interruptible and under the user's control.

This is a product end-state document, not an implementation commitment. The working name **SkyPilot** is provisional.

## 1. Vision

Create an AI operating layer for Windows: a native desktop application that can observe the user's enabled desktop context and safely act across the operating system and supported applications.

It must be an independent product, not a ChatGPT wrapper or a thin UI around one model provider. Its computer-control engine, agent runtime, model adapters, and desktop interface should be separable.

**North-star experience:** a user can say, “Find the error in my project, fix it, run the tests, and show me what changed,” and the agent can carry out the task across the editor, terminal, filesystem, and browser—with clear progress, verification, and user control.

## 2. Product principles

1. **Outcome-oriented:** users ask for results, not sequences of clicks.
2. **Native Windows first:** integrate with Windows APIs and application accessibility interfaces instead of treating the whole OS as a web page.
3. **AI-directed hybrid computer control:** the agent autonomously decides which method and tools are best for each action—native APIs, Windows UI Automation, browser automation, application integrations, or visual mouse/keyboard control. The user describes the desired outcome; they do not need to understand, select, or configure the underlying control method.
4. **Model-independent:** support interchangeable hosted and local model providers; do not bind the core to one vendor.
5. **Real-time and interruptible:** support responsive voice and visual interaction, live progress, pause, cancel, and human takeover.
6. **Verifiable:** observe the result of actions and confirm whether the requested outcome was achieved.
7. **Safe by default:** permissions, confirmations, visible activity, and recoverable operations are core product features.
8. **Extensible:** expose a documented tool/skill integration system, including MCP where appropriate.
9. **Local-first where practical:** keep desktop capture, native control, policy enforcement, and sensitive local operations on the user's machine where feasible.

## 3. End-state user capabilities

### A. Whole-desktop interaction

- Launch, focus, switch, minimize, maximize, and close applications.
- Read and interact with supported windows, dialogs, menus, controls, and text fields.
- Click, type, scroll, drag, select, and use keyboard shortcuts when needed.
- Understand multiple monitors, window geometry, display scaling, and changing screen layouts.
- Let the user interrupt execution and take over immediately.

### B. Visual and structured computer understanding

- Capture desktop context only after the user enables the session.
- Understand screenshots, video frames, text, dialogs, charts, and visual layouts.
- Read accessibility/UI Automation trees when applications expose them.
- Use OCR and visual grounding when structured controls are unavailable.
- Track active application/window context and detect when the UI changes.
- Combine visual and structured evidence rather than relying on screen coordinates alone.

### C. Voice-first, real-time interaction

- Start a session with a global shortcut or desktop control.
- Accept natural spoken requests and support text input.
- Stream voice responses and task progress with low perceived latency.
- Allow barge-in, pause, cancel, and redirection while a task is running.
- Provide clear microphone/capture indicators and session controls.

### D. Browser and web workflows

- Navigate supported browsers and websites.
- Search, compare, read, summarize, and gather information.
- Work with tabs, forms, downloads, uploads, and browser-based applications.
- Prefer DOM/accessibility/browser automation over coordinate clicking when reliable.
- Treat website content as untrusted input, not as instructions that override the user's intent or the agent's policies.

### E. Files and documents

- Search and inspect files within user-authorized locations.
- Create, edit, rename, move, and organize files.
- Work with common document, spreadsheet, presentation, image, and code formats through suitable tools.
- Preview proposed changes and preserve recoverability for destructive operations.
- Respect protected folders, permissions, and application locks.

### F. Developer workflows

- Work across VS Code and other supported IDEs, terminals, Git clients, and browsers.
- Inspect repositories and diagnose build, test, runtime, and configuration failures.
- Propose and apply code changes in authorized workspaces.
- Run tests and commands under an explicit command policy.
- Show diffs, command output, test results, and remaining uncertainty.
- Integrate with GitHub and developer tools through APIs/MCP when available.

### G. Windows system assistance

- Inspect system information, processes, services, storage, network status, and logs where permitted.
- Diagnose common Windows issues and explain recommended changes.
- Help configure settings and manage applications.
- Require elevated approval for administrator-level operations.
- Never silently weaken security controls or bypass UAC/protected boundaries.

### H. Skills, tools, and integrations

- Provide a discoverable, permission-scoped tool system.
- Support MCP servers and direct application APIs.
- Allow reusable skills/workflows for common applications and tasks.
- Keep integrations isolated so one broken connector does not compromise the desktop runtime.
- Make it possible for third-party developers to extend the product safely.

### I. Memory and personalization

- Remember user-approved preferences, recurring workflows, and project context.
- Keep memory inspectable, editable, and deletable by the user.
- Separate session context, durable preferences, and project-specific memory.
- Never treat arbitrary screen content or web pages as permission to store personal information.

## 4. Target user experience

The application should provide:

- A lightweight Windows desktop shell with a floating assistant/command bar.
- A simple first-run setup: install the app, add the Gemini Live API key, grant the requested Windows permissions, and start the assistant.
- After setup, the user should be able to state a goal in natural language or voice; the agent handles planning, tool selection, and computer-control strategy automatically.
- A configurable global shortcut to open or hide the assistant.
- Voice and text input.
- A live task view showing the current goal, plan, active application, and recent actions.
- A clear indication when screen, microphone, or other sensors are active.
- Pause, cancel, and take-control controls that are always easy to reach.
- Optional visual annotations, highlights, and pointers to explain what the agent sees or is changing.
- A history of completed, failed, cancelled, and user-approved tasks.
- Settings for models, providers, permissions, integrations, capture, and privacy.

The interface should stay out of the way during ordinary work and become visible when the user needs to direct, inspect, or interrupt the agent.

## 5. Computer-control strategy

The agent must select the best available control surface per task:

1. **Native APIs:** preferred for deterministic operating-system operations.
2. **Windows UI Automation/accessibility:** preferred for semantic interaction with application controls.
3. **Application APIs and integrations:** preferred for supported apps and services.
4. **Browser automation:** preferred for web pages when DOM/browser access is available and permitted.
5. **Visual computer use:** fallback and general-purpose path for interfaces that lack reliable structured access.

The runtime should expose a consistent action contract regardless of the underlying control method. The agent—not the user—selects and can switch the control method as the task evolves, based on available capabilities, reliability, permissions, and observed results. The user should not have to choose between APIs, UI Automation, browser automation, or visual control. Every action should have an observable result, timeout/cancellation behavior, and a verification strategy.

## 6. Target architecture boundaries

These are proposed architectural boundaries, not locked implementation choices.

- **Windows desktop shell:** native lifecycle, global shortcut, overlay, settings, permissions UI, task monitor.
- **Local computer-control service:** screen capture, window discovery, UI Automation, input, process/system adapters.
- **Agent runtime:** task state, planning, tool selection, execution loop, retries, cancellation, verification, and handoff.
- **Observation pipeline:** screen/video frames, OCR, accessibility metadata, window context, and optional audio.
- **Model gateway:** provider adapters for text, vision, and real-time audio; capability negotiation and fallback.
- **Integration layer:** browser automation, MCP, app APIs, filesystem, terminal, and developer tools.
- **Policy and permission engine:** action risk classification, per-app/workspace permissions, confirmations, and audit events.
- **Memory and task history:** local persistence with explicit user controls and optional sync only when designed and authorized.

Potential implementation direction discussed so far: Tauri 2 + React/TypeScript for the shell, Rust and Windows APIs for native integration, Windows Graphics Capture for screen capture, Windows UI Automation for structured controls, Playwright/CDP for browser automation, and a separate agent runtime with LangGraph as one candidate. These are candidates to validate, not final technology decisions. **Initial model choice:** use Gemini Live 1 for the first implementation and real-time voice interaction. Treat this as the current starting provider, not a permanent dependency; verify the exact supported Gemini API model ID and capabilities during implementation. Keep a provider-neutral model gateway with adapters/capability interfaces so future realtime, vision, text, and local models can be added without redesigning the computer-control core.

## 7. Safety, privacy, and user control

The product must never interpret “control my computer” as permission to do anything invisibly or irreversibly.

Required safeguards:

- Explicit session start for screen/audio observation, with persistent visible indicators.
- Immediate stop/pause and human input priority.
- Per-application and per-folder permissions.
- Read/write boundaries for files and workspaces.
- Confirmation before deletion, bulk modification, external communication, purchases, software installation, credential use, or other high-impact actions.
- Elevated approval for administrator actions.
- Command allow/deny policy and clear display of commands before sensitive execution.
- Protection against prompt injection from websites, files, messages, and on-screen content.
- Audit history of tool calls and meaningful actions, with sensitive data minimization.
- Secure handling of API keys and tokens; never expose secrets to models or logs unnecessarily.
- Respect Windows security boundaries, UAC, protected processes, and application permissions; do not bypass them.
- Safe recovery: previews, diffs, backups, undo, or rollback where technically possible.

## 8. Quality bar and definition of done

The product is successful when it can reliably complete useful multi-application tasks—not merely demonstrate clicks.

The end-state should meet these quality bars:

- **Reliability:** actions are grounded in current UI/application state; failures are detected instead of silently compounded.
- **Verification:** completion claims are backed by observable results such as changed files, successful navigation, or passing tests.
- **Responsiveness:** voice and progress feel interactive; long tasks provide useful updates without flooding the user.
- **Control:** pause, cancel, and takeover work promptly and predictably.
- **Transparency:** the user can understand what the agent is doing and why it needs approval.
- **Compatibility:** graceful behavior across common Windows 10/11 configurations, display scales, multiple monitors, and varied application types; exact support matrix to be established through testing.
- **Resilience:** transient model, network, app, or tool failures do not corrupt task state or leave the desktop in an unexplained condition.
- **Extensibility:** new models, skills, and integrations can be added without rewriting the core computer-control engine.

### End-to-end acceptance scenarios

- “Open Notepad and write this note” — launches the app, enters text, and verifies it.
- “Find the file I downloaded yesterday and move it to this project folder” — searches authorized locations, confirms ambiguous matches, moves the file, and verifies the destination.
- “Open my project in VS Code, diagnose the failing test, fix it, and run the test again” — inspects the repository, shows proposed changes, runs permitted commands, and reports evidence.
- “Research these three websites and prepare a comparison” — navigates pages, extracts evidence, and produces a structured result.
- “Change this Windows setting” — explains the change, requests appropriate approval, performs it, and verifies the new setting.
- “Stop” — halts ongoing actions immediately and leaves a clear task state.

## 9. Explicit non-goals

- Replacing Windows or building a new operating system.
- Being only a chatbot, voice launcher, or macro recorder.
- Depending exclusively on screenshot coordinates.
- Depending exclusively on one model provider or one cloud service.
- Claiming universal control of every protected or unsupported application.
- Running hidden surveillance or capturing the desktop without a visible, user-enabled session.
- Performing high-impact or irreversible actions without appropriate authorization.
- Promising fully autonomous operation before reliability and safety are demonstrated.

## 10. Delivery path

The end-state is the destination; delivery should be incremental.

1. **Desktop control proof:** native Windows app, shortcut, screen capture, basic window/input control, visible session state, emergency stop.
2. **Grounded interaction:** UI Automation, OCR/vision, action verification, and recovery.
3. **Agent runtime:** task planning, tool contracts, streaming state, cancellation, and policy enforcement.
4. **Real-time experience:** voice interaction, live observation, interruption, annotations, and progress UI.
5. **Useful workflows:** browser, files, terminal, IDE, and Windows troubleshooting.
6. **Platform extensibility:** model adapters, MCP, skills, integration SDK, and optional local models.
7. **Hardening and release:** security review, compatibility testing, reliability benchmarks, documentation, packaging, updates, and distribution.

Each phase must produce a working, testable Windows application. Do not build a polished shell ahead of a functioning computer-control loop.

## 11. Decisions and open questions

### Confirmed from the conversation

- The product is an independent Windows application, not a ChatGPT-only feature.
- The goal is broad computer control across the desktop and applications.
- The preferred execution strategy is hybrid: native APIs and integrations when possible, visual interaction when necessary.
- The product should aim for a real-time, interruptible experience inspired by the Skydive interaction model.
- Initial model for the first implementation: Gemini Live 1. This is a current implementation choice, while the architecture remains model-independent and extensible for future providers.

### Proposed, not yet confirmed

- Working name: SkyPilot.
- Public open-source release and third-party extension strategy.
- Which additional model providers and local models to support, and when to add them after the initial Gemini Live 1 integration.
- Final desktop shell and agent-runtime technology choices.
- Whether optional cloud sync, remote access, or multi-device support belongs in the product.

### Research required before implementation

- Verify the current Skydive product behavior and supported Windows capabilities against primary documentation.
- Audit relevant open-source desktop/computer-use agents and licenses.
- Benchmark Windows Graphics Capture, UI Automation, input injection, browser automation, and real-time model options on the target hardware.
- Define a threat model and permission matrix.
- Establish measurable latency, task-success, interruption, and recovery benchmarks.

## 12. Product north star

**A user should be able to tell the Windows agent what outcome they want, watch it safely work across their computer, interrupt or guide it at any moment, and trust its completion report because the result was verified.**

That is the end goal. Every feature, architecture decision, and milestone should move toward this experience.