//! Lightweight fire-and-forget OTLP/HTTP JSON trace exporter (`http://127.0.0.1:4318/v1/traces`).
//! Zero extra crates, never blocks SkyPilot if no local OTLP collector/viewer (e.g. Jaeger) is running.

use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_OTLP_ENDPOINT: &str = "http://127.0.0.1:4318/v1/traces";

static OTLP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static TRACE_ID_BASE: OnceLock<String> = OnceLock::new();

fn client() -> &'static reqwest::Client {
    OTLP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_millis(800))
            .build()
            .unwrap_or_default()
    })
}

fn endpoint() -> String {
    std::env::var("SKYPILOT_OTLP_ENDPOINT").unwrap_or_else(|_| DEFAULT_OTLP_ENDPOINT.to_string())
}

fn new_hex_id(bytes: usize) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut out = format!("{nanos:032x}");
    out.truncate(bytes * 2);
    while out.len() < bytes * 2 {
        out.push('0');
    }
    out
}

pub fn session_trace_id() -> &'static str {
    TRACE_ID_BASE.get_or_init(|| new_hex_id(16)).as_str()
}

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn to_otlp_attr(key: &str, val: &Value) -> Value {
    let v = match val {
        Value::Bool(b) => json!({ "boolValue": b }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                json!({ "intValue": i.to_string() })
            } else {
                json!({ "doubleValue": n.as_f64().unwrap_or(0.0) })
            }
        }
        Value::String(s) => {
            // Privacy guard: never export secrets/API keys.
            let safe = if s.contains("AIza") || s.contains("AQ.") || key.to_lowercase().contains("apikey") {
                "[REDACTED]".to_string()
            } else {
                s.chars().take(500).collect()
            };
            json!({ "stringValue": safe })
        }
        other => {
            let text: String = other.to_string().chars().take(500).collect();
            json!({ "stringValue": text })
        }
    };
    json!({ "key": key, "value": v })
}

/// Emits one span asynchronously to the local OTLP/HTTP JSON endpoint (`127.0.0.1:4318/v1/traces`).
pub fn emit_event_span(kind: &str, seq: u64, data: &Value) {
    let end_ns = now_ns();
    let dur_ms = data
        .get("latencyMs")
        .or_else(|| data.get("durationMs"))
        .or_else(|| data.get("settleMs"))
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0)
        .max(1.0);
    let start_ns = end_ns.saturating_sub((dur_ms * 1_000_000.0) as u128);

    let mut attrs = vec![
        json!({ "key": "skypilot.seq", "value": { "intValue": seq.to_string() } }),
        json!({ "key": "skypilot.kind", "value": { "stringValue": kind } }),
    ];
    if let Some(obj) = data.as_object() {
        for (k, v) in obj {
            // Skip raw base64 blobs / secrets
            if k == "data" || k == "jpegB64" || k == "html" || k.to_lowercase().contains("apikey") {
                continue;
            }
            // Avoid leaking raw typed text in traces
            if kind == "cu.action" && k == "action" {
                if let Some(act_obj) = v.as_object() {
                    if let Some(act_name) = act_obj.get("action").and_then(|x| x.as_str()) {
                        attrs.push(json!({ "key": "cu.action", "value": { "stringValue": act_name } }));
                    }
                    if let Some(reason) = act_obj.get("reason").and_then(|x| x.as_str()) {
                        attrs.push(to_otlp_attr("cu.reason", &Value::String(reason.to_string())));
                    }
                    continue;
                }
            }
            attrs.push(to_otlp_attr(k, v));
        }
    }

    let is_error = kind.contains("error") || kind.contains("fail") || kind.contains("blocked");
    let status = if is_error {
        json!({ "code": 2 })
    } else {
        json!({ "code": 1 })
    };

    let payload = json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": "skypilot" } },
                    { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } }
                ]
            },
            "scopeSpans": [{
                "scope": { "name": "skypilot.session" },
                "spans": [{
                    "traceId": session_trace_id(),
                    "spanId": format!("{seq:016x}"),
                    "name": kind,
                    "kind": 1,
                    "startTimeUnixNano": start_ns.to_string(),
                    "endTimeUnixNano": end_ns.to_string(),
                    "attributes": attrs,
                    "status": status
                }]
            }]
        }]
    });

    let url = endpoint();
    // Fire-and-forget on a detached OS/tokio thread so it works from both sync and async callers.
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let _ = client().post(&url).json(&payload).send().await;
        });
    } else {
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(async move {
                    let _ = client().post(&url).json(&payload).send().await;
                });
            }
        });
    }
}
