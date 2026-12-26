import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { SkyPilotAvatar } from "./SkyPilotAvatar";

interface OnboardingProps {
  hasKey: boolean;
  initialName: string;
  initialAvatarEnabled: boolean;
  onComplete: (opts: {
    hasKey: boolean;
    assistantName: string;
    avatarEnabled: boolean;
  }) => void;
}

const NAME_SUGGESTIONS = ["Friday", "Nova", "Jarvis", "SkyPilot"];

export function Onboarding({
  hasKey,
  initialName,
  initialAvatarEnabled,
  onComplete,
}: OnboardingProps) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [keySaved, setKeySaved] = useState(hasKey);
  const [assistantName, setAssistantName] = useState(
    initialName === "SkyPilot" ? "" : initialName,
  );
  const [avatarEnabled, setAvatarEnabled] = useState(initialAvatarEnabled);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const displayName = assistantName.trim() || "SkyPilot";

  const handleOpenApiKeys = async () => {
    setError(null);
    try {
      await invoke("open_api_keys_page");
    } catch (e) {
      setError(String(e));
    }
  };

  const handleStep1Next = async () => {
    setError(null);
    const trimmed = apiKeyInput.trim();
    if (trimmed.length > 0) {
      setBusy(true);
      try {
        await invoke("save_gemini_api_key", { apiKey: trimmed });
        setApiKeyInput("");
        setKeySaved(true);
      } catch (e) {
        setError(String(e));
        setBusy(false);
        return;
      } finally {
        setBusy(false);
      }
    } else if (!keySaved) {
      setError("Paste your Gemini API key to continue.");
      return;
    }
    setStep(2);
  };

  const handleFinish = async () => {
    setError(null);
    setBusy(true);
    try {
      const savedName = await invoke<string>("save_assistant_name", {
        name: displayName,
      });
      window.localStorage.setItem("skypilot.assistantName", savedName);
      window.localStorage.setItem("skypilot.avatarEnabled", String(avatarEnabled));
      window.localStorage.setItem("skypilot.onboarded", "true");
      onComplete({
        hasKey: keySaved,
        assistantName: savedName,
        avatarEnabled,
      });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="panel oneui-panel onboarding-panel">
      <div className="oneui-header" data-tauri-drag-region>
        <div className="oneui-title-wrap">
          <span className="oneui-title">
            {step === 1 ? "Welcome" : `Meet ${displayName}`}
          </span>
          <span className="oneui-status-chip ok">Setup {step}/3</span>
        </div>
        <div className="onb-dots" aria-label={`Step ${step} of 3`}>
          <span className={step === 1 ? "active" : step > 1 ? "done" : ""} />
          <span className={step === 2 ? "active" : step > 2 ? "done" : ""} />
          <span className={step === 3 ? "active" : ""} />
        </div>
      </div>

      <div className="oneui-body onb-body">
        {error && <div className="error-box">{error}</div>}

        {step === 1 && (
          <div className="oneui-group onb-card">
            <div className="onb-heading">Connect Gemini API key</div>
            <p className="onb-sub">
              Your key stays locally in Windows Credential Manager and is never
              shared or logged.
            </p>
            {keySaved && !apiKeyInput && (
              <div className="oneui-verdict ok">API key saved and ready</div>
            )}
            <input
              className="oneui-field"
              type="password"
              autoFocus
              placeholder={
                keySaved ? "Paste a new key to replace…" : "Paste Gemini API key…"
              }
              value={apiKeyInput}
              onChange={(e) => {
                setApiKeyInput(e.target.value);
                setError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleStep1Next();
              }}
            />
            <button
              type="button"
              className="onb-link-btn"
              onClick={handleOpenApiKeys}
            >
              <span>Get API key from Google AI Studio</span>
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.3"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <path d="M7 17 17 7" />
                <path d="M8 7h9v9" />
              </svg>
            </button>
          </div>
        )}

        {step === 2 && (
          <div className="oneui-group onb-card">
            <div className="onb-heading">Name your assistant</div>
            <p className="onb-sub">
              Pick any name you like — your assistant will remember it and use
              it when talking with you.
            </p>
            <input
              className="oneui-field"
              type="text"
              autoFocus
              maxLength={32}
              placeholder="e.g. Friday"
              value={assistantName}
              onChange={(e) => setAssistantName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") setStep(3);
              }}
            />
            <div className="onb-chips">
              {NAME_SUGGESTIONS.map((name) => (
                <button
                  key={name}
                  type="button"
                  className={`onb-chip ${
                    assistantName.trim().toLowerCase() === name.toLowerCase()
                      ? "active"
                      : ""
                  }`}
                  onClick={() => setAssistantName(name)}
                >
                  {name}
                </button>
              ))}
            </div>
          </div>
        )}

        {step === 3 && (
          <div className="oneui-group onb-card">
            <div className="onb-heading">Choose your orb style</div>
            <p className="onb-sub">
              You can switch this anytime later in Settings.
            </p>
            <div className="onb-avatar-grid">
              <button
                type="button"
                className={`onb-avatar-option ${avatarEnabled ? "selected" : ""}`}
                onClick={() => setAvatarEnabled(true)}
              >
                <div className="onb-avatar-preview">
                  <SkyPilotAvatar activity="idle" size={62} />
                </div>
                <span className="onb-avatar-title">Sakura</span>
                <span className="onb-avatar-desc">
                  Animated companion with voice lip-sync
                </span>
              </button>

              <button
                type="button"
                className={`onb-avatar-option ${!avatarEnabled ? "selected" : ""}`}
                onClick={() => setAvatarEnabled(false)}
              >
                <div className="onb-avatar-preview minimal">
                  <svg
                    width="24"
                    height="24"
                    viewBox="0 0 24 24"
                    fill="currentColor"
                  >
                    <path d="M21.4 2.6a1 1 0 0 0-1-.22L3.2 8.75a1 1 0 0 0-.04 1.87l7.17 2.87 2.87 7.17a1 1 0 0 0 1.87-.04l6.37-17.2a1 1 0 0 0-.04-.82Z" />
                  </svg>
                </div>
                <span className="onb-avatar-title">None</span>
                <span className="onb-avatar-desc">
                  Classic minimal icon orb
                </span>
              </button>
            </div>
          </div>
        )}
      </div>

      <div className="onb-footer">
        {step > 1 ? (
          <button
            type="button"
            className="oneui-btn-ghost"
            disabled={busy}
            onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
          >
            Back
          </button>
        ) : (
          <span className="oneui-hint">aistudio.google.com/api-keys</span>
        )}

        {step === 1 && (
          <button
            type="button"
            className="oneui-btn-primary"
            disabled={busy}
            onClick={handleStep1Next}
          >
            {busy ? "Saving…" : "Next"}
          </button>
        )}
        {step === 2 && (
          <button
            type="button"
            className="oneui-btn-primary"
            onClick={() => setStep(3)}
          >
            Next
          </button>
        )}
        {step === 3 && (
          <button
            type="button"
            className="oneui-btn-primary"
            disabled={busy}
            onClick={handleFinish}
          >
            {busy ? "Finishing…" : `Start ${displayName}`}
          </button>
        )}
      </div>
    </div>
  );
}
