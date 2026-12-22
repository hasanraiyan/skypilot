use serde::Serialize;
use serde_json::json;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

const MAX_SPANS: usize = 80;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceSpan {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub name: String,
    pub start_ms: u128,
    pub duration_ms: f64,
    pub status: String, // "ok" | "error"
    pub detail: String,
}

pub struct Telemetry {
    spans: Mutex<VecDeque<TraceSpan>>,
}

impl Telemetry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            spans: Mutex::new(VecDeque::with_capacity(MAX_SPANS)),
        })
    }

    pub fn new_trace_id() -> String {
        let nanos = now_nanos();
        format!("{nanos:032x}")
    }

    pub fn new_span_id() -> String {
        let nanos = now_nanos();
        format!("{:016x}", nanos & 0xFFFF_FFFF_FFFF_FFFF)
    }

    pub fn record(&self, span: TraceSpan) {
        // Persist redacted JSONL span for offline inspection.
        if let Some(path) = trace_log_path() {
            if let Ok(line) = serde_json::to_string(&span) {
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = writeln!(file, "{line}");
                }
            }
        }

        // Push to in-memory ring buffer for the embedded waterfall UI.
        if let Ok(mut q) = self.spans.lock() {
            if q.len() >= MAX_SPANS {
                q.pop_front();
            }
            q.push_back(span.clone());
        }

        // Best-effort non-blocking OTLP/HTTP JSON export to local collector
        // (Jaeger / Arize Phoenix / Langfuse at localhost:4318/v1/traces).
        let otlp_payload = build_otlp_json(&span);
        tauri::async_runtime::spawn(async move {
            let _ = post_otlp_local(otlp_payload).await;
        });
    }

    pub fn list(&self) -> Vec<TraceSpan> {
        self.spans
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.spans.lock() {
            q.clear();
        }
    }
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn trace_log_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("SkyPilot");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("traces.jsonl"))
}

fn build_otlp_json(span: &TraceSpan) -> String {
    let start_ns = span.start_ms.saturating_mul(1_000_000);
    let end_ns = start_ns.saturating_add((span.duration_ms * 1_000_000.0) as u128);
    let status_code = if span.status == "ok" { 1 } else { 2 };

    json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{
                    "key": "service.name",
                    "value": { "stringValue": "skypilot" }
                }]
            },
            "scopeSpans": [{
                "scope": { "name": "skypilot.agent" },
                "spans": [{
                    "traceId": span.trace_id,
                    "spanId": span.span_id,
                    "parentSpanId": span.parent_span_id.clone().unwrap_or_default(),
                    "name": span.name,
                    "kind": 1,
                    "startTimeUnixNano": start_ns.to_string(),
                    "endTimeUnixNano": end_ns.to_string(),
                    "attributes": [{
                        "key": "skypilot.detail",
                        "value": { "stringValue": span.detail }
                    }],
                    "status": { "code": status_code }
                }]
            }]
        }]
    })
    .to_string()
}

async fn post_otlp_local(body: String) -> std::io::Result<()> {
    let stream_res = tokio::time::timeout(
        std::time::Duration::from_millis(120),
        TcpStream::connect("127.0.0.1:4318"),
    )
    .await;
    let Ok(Ok(mut stream)) = stream_res else {
        // No local OTLP collector running — fail silently in zero time.
        return Ok(());
    };
    let req = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: 127.0.0.1:4318\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(req.as_bytes()).await?;
    let _ = stream.shutdown().await;
    Ok(())
}
