use crate::credentials;
use serde_json::{json, Value};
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

/// Escapes HTML special characters for safe template insertion.
fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn pick_accent(color: Option<&str>) -> &'static str {
    match color.unwrap_or("blue").trim().to_ascii_lowercase().as_str() {
        "green" | "emerald" => "#10b981",
        "amber" | "yellow" | "orange" => "#f59e0b",
        "red" | "rose" => "#ef4444",
        "purple" | "violet" => "#8b5cf6",
        "cyan" | "teal" => "#06b6d4",
        _ => "#3b82f6",
    }
}

fn node_label_sub(v: &Value) -> (String, String, Option<&str>) {
    if let Some(s) = v.as_str() {
        (s.trim().to_string(), String::new(), None)
    } else if let Some(obj) = v.as_object() {
        let label = obj
            .get("label")
            .or_else(|| obj.get("title"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let sub = obj
            .get("sub")
            .or_else(|| obj.get("detail"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let color = obj.get("color").and_then(|x| x.as_str());
        (label, sub, color)
    } else {
        (String::new(), String::new(), None)
    }
}

/// Renders a compact structured JSON diagram into a polished HTML+CSS card with ZERO LLM calls.
/// Supported types: `flowchart`, `steps`, `comparison`, `callout`.
pub fn render_diagram_template(diagram: &Value, dark_bg: bool) -> Result<String, String> {
    let kind = diagram
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let title = diagram
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (fg, muted, card_bg, card_border) = if dark_bg {
        (
            "#f8fafc",
            "#94a3b8",
            "rgba(30, 41, 59, 0.85)",
            "rgba(255, 255, 255, 0.12)",
        )
    } else {
        (
            "#0f172a",
            "#475569",
            "rgba(241, 245, 249, 0.92)",
            "rgba(15, 23, 42, 0.10)",
        )
    };

    let title_html = title
        .map(|t| format!("<div class='t-title'>{}</div>", escape_html(t)))
        .unwrap_or_default();

    let style = format!(
        "<style>\
         .t-wrap{{display:flex;flex-direction:column;gap:14px;width:100%;color:{fg};}}\
         .t-title{{font-size:19px;font-weight:750;letter-spacing:-0.02em;}}\
         .t-flow{{display:flex;flex-wrap:wrap;align-items:center;justify-content:center;gap:10px;}}\
         .t-node{{padding:12px 16px;border-radius:14px;background:{card_bg};border:1.5px solid {card_border};min-width:96px;max-width:165px;text-align:center;box-shadow:0 4px 14px rgba(0,0,0,0.12);}}\
         .t-node-l{{font-size:13.5px;font-weight:700;line-height:1.25;}}\
         .t-node-s{{font-size:11px;color:{muted};margin-top:3px;line-height:1.25;}}\
         .t-arrow{{color:#3b82f6;font-size:18px;font-weight:800;animation:tp 1.4s ease-in-out infinite;}}\
         @keyframes tp{{0%,100%{{opacity:0.55;transform:translateX(0)}}50%{{opacity:1;transform:translateX(2px)}}}}\
         .t-steps{{display:flex;flex-direction:column;gap:9px;}}\
         .t-step{{display:flex;align-items:flex-start;gap:12px;padding:10px 14px;border-radius:14px;background:{card_bg};border:1px solid {card_border};}}\
         .t-num{{width:24px;height:24px;border-radius:999px;background:#3b82f6;color:#fff;font-size:12px;font-weight:800;display:grid;place-items:center;flex-shrink:0;}}\
         .t-cols{{display:grid;grid-template-columns:1fr 1fr;gap:12px;}}\
         .t-col{{padding:14px 16px;border-radius:16px;background:{card_bg};border:1px solid {card_border};display:flex;flex-direction:column;gap:8px;}}\
         .t-col-h{{font-size:14px;font-weight:750;}}\
         .t-list{{display:flex;flex-direction:column;gap:5px;padding-left:16px;font-size:12.5px;color:{muted};line-height:1.35;}}\
         .t-callout{{padding:16px 18px;border-radius:16px;background:{card_bg};border-left:4px solid #3b82f6;font-size:14px;line-height:1.5;}}\
         .t-badge{{display:inline-block;margin-bottom:8px;padding:3px 9px;border-radius:999px;background:rgba(59,130,246,0.18);color:#60a5fa;font-size:11px;font-weight:700;}}\
         </style>"
    );

    let body = match kind.as_str() {
        "flowchart" => {
            let nodes = diagram
                .get("nodes")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "flowchart requires a 'nodes' array.".to_string())?;
            if nodes.is_empty() {
                return Err("flowchart 'nodes' cannot be empty.".to_string());
            }
            let mut parts = Vec::new();
            for (idx, n) in nodes.iter().take(6).enumerate() {
                let (label, sub, color) = node_label_sub(n);
                if label.is_empty() {
                    continue;
                }
                let accent = pick_accent(color);
                if idx > 0 {
                    parts.push("<span class='t-arrow'>→</span>".to_string());
                }
                let sub_html = if sub.is_empty() {
                    String::new()
                } else {
                    format!("<div class='t-node-s'>{}</div>", escape_html(&sub))
                };
                parts.push(format!(
                    "<div class='t-node' style='border-color:{accent}'><div class='t-node-l'>{}</div>{sub_html}</div>",
                    escape_html(&label)
                ));
            }
            format!("<div class='t-flow'>{}</div>", parts.join(""))
        }
        "steps" => {
            let items = diagram
                .get("items")
                .or_else(|| diagram.get("steps"))
                .and_then(|v| v.as_array())
                .ok_or_else(|| "steps requires an 'items' array.".to_string())?;
            if items.is_empty() {
                return Err("steps 'items' cannot be empty.".to_string());
            }
            let mut rows = Vec::new();
            for (idx, item) in items.iter().take(6).enumerate() {
                let (label, sub, _) = node_label_sub(item);
                if label.is_empty() {
                    continue;
                }
                let sub_html = if sub.is_empty() {
                    String::new()
                } else {
                    format!("<div class='t-node-s'>{}</div>", escape_html(&sub))
                };
                rows.push(format!(
                    "<div class='t-step'><span class='t-num'>{}</span><div><div class='t-node-l'>{}</div>{sub_html}</div></div>",
                    idx + 1,
                    escape_html(&label)
                ));
            }
            format!("<div class='t-steps'>{}</div>", rows.join(""))
        }
        "comparison" => {
            let render_col = |side: Option<&Value>, accent: &str| -> String {
                let heading = side
                    .and_then(|s| s.get("heading").or_else(|| s.get("title")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let points = side
                    .and_then(|s| s.get("points").or_else(|| s.get("items")))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .take(5)
                            .filter_map(|p| p.as_str())
                            .map(|p| format!("<li>{}</li>", escape_html(p.trim())))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                format!(
                    "<div class='t-col' style='border-top:3px solid {accent}'><div class='t-col-h'>{}</div><ul class='t-list'>{points}</ul></div>",
                    escape_html(heading)
                )
            };
            format!(
                "<div class='t-cols'>{}{}</div>",
                render_col(diagram.get("left"), "#3b82f6"),
                render_col(diagram.get("right"), "#10b981")
            )
        }
        "callout" => {
            let text = diagram
                .get("body")
                .or_else(|| diagram.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                return Err("callout requires a 'body' string.".to_string());
            }
            let badge = diagram
                .get("badge")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|b| format!("<div class='t-badge'>{}</div>", escape_html(b)))
                .unwrap_or_default();
            format!(
                "<div class='t-callout'>{badge}<div>{}</div></div>",
                escape_html(text)
            )
        }
        other => return Err(format!("Unsupported diagram type: '{other}'")),
    };

    Ok(format!("{style}<div class='t-wrap'>{title_html}{body}</div>"))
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

    #[test]
    fn renders_low_token_templates_and_escapes_html() {
        let fc = render_diagram_template(
            &json!({
                "type": "flowchart",
                "title": "Auth <Flow>",
                "nodes": ["Client", { "label": "API", "sub": "JWT", "color": "green" }, "DB"]
            }),
            true,
        )
        .unwrap();
        assert!(fc.contains("Auth &lt;Flow&gt;"));
        assert!(fc.contains("t-arrow"));
        assert!(fc.contains("#10b981"));

        let steps = render_diagram_template(
            &json!({ "type": "steps", "items": ["<script>x</script>", "Run"] }),
            false,
        )
        .unwrap();
        assert!(!steps.contains("<script>"));
        assert!(steps.contains("&lt;script&gt;"));

        let cmp = render_diagram_template(
            &json!({
                "type": "comparison",
                "left": { "heading": "A", "points": ["Fast"] },
                "right": { "heading": "B", "points": ["Simple"] }
            }),
            true,
        )
        .unwrap();
        assert!(cmp.contains("Fast") && cmp.contains("Simple"));

        let callout = render_diagram_template(
            &json!({ "type": "callout", "badge": "Tip", "body": "Press Esc x2 to stop" }),
            true,
        )
        .unwrap();
        assert!(callout.contains("Press Esc x2 to stop"));
    }
}
