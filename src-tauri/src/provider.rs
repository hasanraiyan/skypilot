use serde::Serialize;

/// Model-agnostic provider abstraction so SkyPilot is never locked to one vendor.
/// Gemini Live is the active voice+vision driver today; OpenAI, Anthropic, and
/// local OpenAI-compatible servers (Ollama / LM Studio / UI-TARS) share this catalog.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    GeminiLive,
    OpenAiRealtime,
    AnthropicComputerUse,
    LocalOpenAiCompat,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSpec {
    pub kind: ProviderKind,
    pub id: &'static str,
    pub label: &'static str,
    pub default_model: &'static str,
    pub supports_live_audio: bool,
    pub supports_multimodal_tool_parts: bool,
    pub local_only: bool,
}

#[allow(dead_code)]
pub fn catalog() -> Vec<ProviderSpec> {
    vec![
        ProviderSpec {
            kind: ProviderKind::GeminiLive,
            id: "gemini_live",
            label: "Google Gemini Live (Active)",
            default_model: "gemini-4-live",
            supports_live_audio: true,
            supports_multimodal_tool_parts: true,
            local_only: false,
        },
        ProviderSpec {
            kind: ProviderKind::OpenAiRealtime,
            id: "openai_realtime",
            label: "OpenAI Realtime (Planned)",
            default_model: "gpt-4o-realtime-preview",
            supports_live_audio: true,
            supports_multimodal_tool_parts: false,
            local_only: false,
        },
        ProviderSpec {
            kind: ProviderKind::AnthropicComputerUse,
            id: "anthropic_computer_use",
            label: "Anthropic Computer Use (Planned)",
            default_model: "claude-sonnet-4",
            supports_live_audio: false,
            supports_multimodal_tool_parts: true,
            local_only: false,
        },
        ProviderSpec {
            kind: ProviderKind::LocalOpenAiCompat,
            id: "local_openai_compat",
            label: "Local Model — Ollama / UI-TARS (Planned)",
            default_model: "ui-tars-7b",
            supports_live_audio: false,
            supports_multimodal_tool_parts: true,
            local_only: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_gemini_live_and_local_option() {
        let items = catalog();
        assert!(items.len() >= 4);
        assert!(items.iter().any(|p| p.kind == ProviderKind::GeminiLive && p.supports_live_audio));
        assert!(items.iter().any(|p| p.local_only));
    }
}
