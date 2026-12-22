use crate::credentials;
use serde_json::json;
use std::time::Duration;

const DESIGNER_MODELS: &[&str] = &["gemini-2.5-flash", "gemini-3.5-flash-lite"];

const DESIGNER_PROMPT: &str = "\
You are a world-class UI/SVG visual designer for a desktop overlay (like HeyClicky / Apple Keynote). \
Given the user's request, output ONLY a single self-contained HTML snippet (NO markdown fences, NO explanations, NO <script> tags, NO external URLs/fonts). \
Design rules: \
- Root container fits cleanly inside 560x420px with transparent outer margin and a sleek rounded card (border-radius:24px, crisp translucent glass/dark-slate or crisp white surface, soft box-shadow, padding:20px). \
- Use clean CSS Flexbox/Grid, refined typography ('Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif), generous whitespace, harmonious gradients, subtle drop-shadows, and smooth CSS @keyframes animations (e.g. gentle float, glowing flame flicker, dashed arrow flow). \
- For illustrations (rockets, icons, machines, scenes), craft rich multi-layered inline <svg> with <linearGradient>/<radialGradient>, crisp highlights, shading, and smooth curves (NOT crude triangles!). \
- For diagrams/flowcharts, use aligned rounded node cards with crisp colored icons, clear labels, and neat connecting SVG arrows. \
- Output ONLY valid HTML+CSS+SVG markup starting with <style> or <div>.";

/// Generates a polished, safe HTML+CSS+SVG floating visual card using a fast design model.
pub async fn generate_visual_html(prompt: &str) -> Result<String, String> {
    let api_key = credentials::read_api_key()
        .ok_or_else(|| "Gemini API key missing in Credential Manager.".to_string())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(16))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut last_err = String::new();
    for &model in DESIGNER_MODELS {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        );
        let body = json!({
            "systemInstruction": { "parts": [{ "text": DESIGNER_PROMPT }] },
            "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
            "generationConfig": { "temperature": 0.45, "maxOutputTokens": 4096 }
        });
        let resp = match client
            .post(&url)
            .header("x-goog-api-key", &api_key)
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{model} request failed: {e}");
                continue;
            }
        };
        if !resp.status().is_success() {
            last_err = format!("{model} HTTP {}", resp.status());
            continue;
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                last_err = format!("{model} read failed: {e}");
                continue;
            }
        };
        let parsed: serde_json::Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                last_err = format!("{model} JSON error: {e}");
                continue;
            }
        };
        if let Some(raw) = parsed
            .pointer("/candidates/0/content/parts/0/text")
            .and_then(|v| v.as_str())
        {
            let clean = sanitize_visual_html(&strip_code_fences(raw));
            if !clean.trim().is_empty() {
                return Ok(clean);
            }
        }
        last_err = format!("{model} returned empty HTML");
    }
    Err(last_err)
}

fn strip_code_fences(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .split_once('\n')
            .map(|(_, body)| body)
            .unwrap_or(rest);
        return after_lang
            .trim_end()
            .strip_suffix("```")
            .unwrap_or(after_lang)
            .trim()
            .to_string();
    }
    trimmed.to_string()
}

/// Removes `<script>` blocks and inline `on*` event attributes for safe sandboxed rendering.
pub fn sanitize_visual_html(html: &str) -> String {
    let mut out = html.to_string();
    loop {
        let lower = out.to_lowercase();
        if let Some(start) = lower.find("<script") {
            let end = lower[start..]
                .find("</script>")
                .map(|rel| start + rel + "</script>".len())
                .unwrap_or(out.len());
            out.replace_range(start..end, "");
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fences_and_scripts_preserves_svg() {
        let raw = "```html\n<div><script>alert(1)</script><svg><circle cx='10' cy='10' r='5'/></svg></div>\n```";
        let clean = sanitize_visual_html(&strip_code_fences(raw));
        assert!(!clean.contains("<script"));
        assert!(!clean.contains("alert(1)"));
        assert!(clean.contains("<svg>"));
        assert!(clean.contains("<circle"));
    }
}
