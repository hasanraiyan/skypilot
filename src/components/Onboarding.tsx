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
      setError("Paste your API key.");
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

  const titles: Record<1 | 2 | 3, string> = {
    1: "API Key",
    2: "Assistant Name",
    3: "Orb Style",
  };

  return (
    <div className="onb-shell">
      <div className="onb-top" data-tauri-drag-region>
        <div className="onb-brand">
          <div className="onb-brand-icon">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
              <path d="M21.4 2.6a1 1 0 0 0-1-.22L3.2 8.75a1 1 0 0 0-.04 1.87l7.17 2.87 2.87 7.17a1 1 0 0 0 1.87-.04l6.37-17.2a1 1 0 0 0-.04-.82Z" />
            </svg>
          </div>
          <span className="onb-brand-name">Setup</span>
        </div>
        <div className="onb-progress" aria-label={`Step ${step} of 3`}>
          <span className={step >= 1 ? "filled" : ""} />
          <span className={step >= 2 ? "filled" : ""} />
          <span className={step >= 3 ? "filled" : ""} />
        </div>
      </div>

      <div className="onb-hero">
        <h1 className="onb-title">{titles[step]}</h1>
      </div>

      <div className="onb-content">
        {error && <div className="onb-error">{error}</div>}

        {step === 1 && (
          <div className="onb-surface">
            <div className="onb-field-head">
              <label className="onb-field-label" htmlFor="onb-api-key">
                Gemini
              </label>
              <button
                type="button"
                className="onb-inline-link"
                onClick={handleOpenApiKeys}
              >
                Get API key
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <path d="M7 17 17 7" />
                  <path d="M8 7h9v9" />
                </svg>
              </button>
            </div>
            <input
              id="onb-api-key"
              className="onb-input"
              type="password"
              autoFocus
              placeholder={keySaved ? "Saved" : "Paste key"}
              value={apiKeyInput}
              onChange={(e) => {
                setApiKeyInput(e.target.value);
                setError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleStep1Next();
              }}
            />
            <div className="onb-note">Stored locally</div>
          </div>
        )}

        {step === 2 && (
          <div className="onb-surface">
            <input
              id="onb-name"
              className="onb-input"
              type="text"
              autoFocus
              maxLength={32}
              placeholder="Friday"
              value={assistantName}
              onChange={(e) => setAssistantName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") setStep(3);
              }}
            />
          </div>
        )}

        {step === 3 && (
          <div className="onb-avatar-grid">
            <button
              type="button"
              className={`onb-choice ${avatarEnabled ? "selected" : ""}`}
              onClick={() => setAvatarEnabled(true)}
            >
              <span className="onb-check" aria-hidden="true">
                {avatarEnabled ? "✓" : ""}
              </span>
              <div className="onb-orb-wrap">
                <SkyPilotAvatar activity="idle" size={68} />
              </div>
              <span className="onb-choice-title">Sakura</span>
            </button>

            <button
              type="button"
              className={`onb-choice ${!avatarEnabled ? "selected" : ""}`}
              onClick={() => setAvatarEnabled(false)}
            >
              <span className="onb-check" aria-hidden="true">
                {!avatarEnabled ? "✓" : ""}
              </span>
              <div className="onb-orb-wrap minimal">
                <svg
                  width="26"
                  height="26"
                  viewBox="0 0 24 24"
                  fill="currentColor"
                >
                  <path d="M21.4 2.6a1 1 0 0 0-1-.22L3.2 8.75a1 1 0 0 0-.04 1.87l7.17 2.87 2.87 7.17a1 1 0 0 0 1.87-.04l6.37-17.2a1 1 0 0 0-.04-.82Z" />
                </svg>
              </div>
              <span className="onb-choice-title">None</span>
            </button>
          </div>
        )}
      </div>

      <div className="onb-actions">
        {step > 1 ? (
          <button
            type="button"
            className="onb-btn-secondary"
            disabled={busy}
            onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
          >
            Back
          </button>
        ) : (
          <div />
        )}

        {step === 1 && (
          <button
            type="button"
            className="onb-btn-primary"
            disabled={busy}
            onClick={handleStep1Next}
          >
            {busy ? "Saving…" : "Next"}
          </button>
        )}
        {step === 2 && (
          <button
            type="button"
            className="onb-btn-primary"
            onClick={() => setStep(3)}
          >
            Next
          </button>
        )}
        {step === 3 && (
          <button
            type="button"
            className="onb-btn-primary"
            disabled={busy}
            onClick={handleFinish}
          >
            {busy ? "Starting…" : "Done"}
          </button>
        )}
      </div>
    </div>
  );
}
