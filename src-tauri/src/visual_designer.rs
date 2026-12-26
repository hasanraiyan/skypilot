use crate::credentials;
use serde_json::json;
use std::time::Duration;

const DESIGNER_MODELS: &[&str] = &["gemini-3.5-flash-lite", "gemini-2.5-flash"];

fn build_designer_prompt(dark_bg: bool) -> String {
    let (card_theme, text_hex, muted_hex, surface_hex, border_hex) = if dark_bg {
        (
            "DARK FROSTED GLASS",
            "#f8fafc",
            "#94a3b8",
            "rgba(15, 23, 42, 0.94)",
            "rgba(255, 255, 255, 0.14)",
        )
    } else {
        (
            "LIGHT FROSTED GLASS",
            "#0f172a",
            "#475569",
            "rgba(255, 255, 255, 0.95)",
            "rgba(15, 23, 42, 0.10)",
        )
    };

    format!(
        "You are a world-class UI/SVG visual designer for a desktop overlay (like HeyClicky / Apple Keynote). \
         Output ONLY a single self-contained HTML snippet (NO markdown fences, NO explanations, NO <script> tags, NO external URLs/fonts). \
         THEME (MANDATORY for legibility): {card_theme} \
         - Card background: {surface_hex} with border: 1px solid {border_hex}, border-radius: 22px, padding: 18px 22px. \
         - Primary text color: {text_hex} (HIGH CONTRAST, never dark-on-dark or light-on-light!). \
         - Secondary/muted text color: {muted_hex}. \
         LAYOUT & QUALITY RULES: \
         - Everything MUST fit cleanly inside 600x430px with ZERO scrollbars (overflow:hidden everywhere). \
         - Use clean CSS Flexbox/Grid with gap, crisp system sans-serif ('Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif). \
         - Put titles above the SVG and bullet summaries below the SVG in separate flex sections (NEVER float text over dark edges!). \
         - Inside inline <svg>, give every label a solid pill background <rect> AND position labels in clear empty space so text NEVER overlaps rockets, arrows, or shapes. \
         - Use rich <linearGradient>/<radialGradient>, soft drop-shadows, smooth curves, and subtle CSS @keyframes animations (gentle float, glowing flame flicker, dashed flow). \
         - Always set width:100%; height:auto; max-height:280px; display:block; on the <svg> so it never clips or scrolls. \
         - Start directly with <style> or <div>."
    )
}

/// Generates a polished, theme-adaptive HTML+CSS+SVG floating visual card using a fast design model.
pub async fn generate_visual_html(prompt: &str, dark_bg: bool) -> Result<String, String> {
    let api_key = credentials::read_api_key()
        .ok_or_else(|| "Gemini API key missing in Credential Manager.".to_string())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(16))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let sys_prompt = build_designer_prompt(dark_bg);
    let mut last_err = String::new();
    for &model in DESIGNER_MODELS {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        );
        let body = json!({
            "systemInstruction": { "parts": [{ "text": sys_prompt }] },
            "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
            "generationConfig": { "temperature": 0.35, "maxOutputTokens": 3072 }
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

pub fn strip_code_fences(s: &str) -> String {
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

/// Strips inline `on*=` event handlers and `javascript:` URLs inside HTML tags.
fn strip_dangerous_attrs(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let chars: Vec<char> = html.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '<' {
            result.push(chars[i]);
            i += 1;
            continue;
        }
        // Copy opening '<' and tag name.
        let tag_start = i;
        while i < chars.len() && chars[i] != '>' {
            i += 1;
        }
        let tag_end = if i < chars.len() { i + 1 } else { i };
        let tag: String = chars[tag_start..tag_end].iter().collect();
        i = tag_end;

        // Fast-path closing tags and comments.
        if tag.starts_with("</") || tag.starts_with("<!--") || tag.starts_with("<!") {
            result.push_str(&tag);
            continue;
        }

        // Parse tag header + attributes.
        let inner = tag.trim_start_matches('<').trim_end_matches('>');
        let self_closing = inner.ends_with('/');
        let inner = if self_closing { &inner[..inner.len() - 1] } else { inner };
        let mut iter = inner.char_indices().peekable();
        let mut name_end = inner.len();
        while let Some(&(idx, c)) = iter.peek() {
            if c.is_whitespace() {
                name_end = idx;
                break;
            }
            iter.next();
        }
        result.push('<');
        result.push_str(&inner[..name_end]);

        let bytes = inner.as_bytes();
        let mut p = name_end;
        while p < bytes.len() {
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= bytes.len() {
                break;
            }
            let attr_start = p;
            while p < bytes.len() && bytes[p] != b'=' && !bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            let attr_name = &inner[attr_start..p];
            let mut q = p;
            while q < bytes.len() && bytes[q].is_ascii_whitespace() {
                q += 1;
            }
            let (raw_attr, val_slice) = if q < bytes.len() && bytes[q] == b'=' {
                q += 1;
                while q < bytes.len() && bytes[q].is_ascii_whitespace() {
                    q += 1;
                }
                let val_start = q;
                if q < bytes.len() && (bytes[q] == b'"' || bytes[q] == b'\'') {
                    let quote = bytes[q];
                    q += 1;
                    let content_start = q;
                    while q < bytes.len() && bytes[q] != quote {
                        q += 1;
                    }
                    let content_end = q;
                    if q < bytes.len() {
                        q += 1;
                    }
                    p = q;
                    (&inner[attr_start..p], &inner[content_start..content_end])
                } else {
                    while q < bytes.len() && !bytes[q].is_ascii_whitespace() {
                        q += 1;
                    }
                    p = q;
                    (&inner[attr_start..p], &inner[val_start..q])
                }
            } else {
                p = q;
                (attr_name, "")
            };

            let name_lower = attr_name.to_ascii_lowercase();
            let val_lower = val_slice.trim().to_ascii_lowercase();
            if name_lower.starts_with("on") || val_lower.starts_with("javascript:") {
                continue;
            }
            result.push(' ');
            result.push_str(raw_attr);
        }
        if self_closing {
            result.push('/');
        }
        result.push('>');
    }
    result
}

/// Removes `<script>` blocks, inline `on*=` handlers, and `javascript:` URLs for safe sandboxed rendering.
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
    strip_dangerous_attrs(&out)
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

    #[test]
    fn strips_inline_handlers_and_javascript_urls() {
        let raw = "```html\n<div onclick=\"evil()\" onmouseover='bad()'><img src=x onerror=alert(1) /><a href=\"javascript:alert(2)\">hi</a><svg viewBox=\"0 0 100 100\"><rect width=\"50\" height=\"50\"/></svg></div>\n```";
        let clean = sanitize_visual_html(&strip_code_fences(raw));
        assert!(!clean.contains("onclick"));
        assert!(!clean.contains("onmouseover"));
        assert!(!clean.contains("onerror"));
        assert!(!clean.contains("javascript:"));
        assert!(clean.contains("<svg"));
        assert!(clean.contains("<rect"));
        assert!(clean.contains(">hi</a>"));
    }

    #[test]
    fn designer_prompt_adapts_contrast_to_background() {
        assert!(build_designer_prompt(true).contains("DARK FROSTED GLASS"));
        assert!(build_designer_prompt(true).contains("#f8fafc"));
        assert!(build_designer_prompt(false).contains("LIGHT FROSTED GLASS"));
        assert!(build_designer_prompt(false).contains("#0f172a"));
    }
}
