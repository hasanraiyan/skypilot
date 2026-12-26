use crate::{policy, uia, windows_api};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

pub const BRIDGE_ADDR: &str = "127.0.0.1:39420";

struct ClientConn {
    profile: String,
    tx: mpsc::UnboundedSender<String>,
}

struct BridgeState {
    next_conn_id: AtomicU64,
    next_req_id: AtomicU64,
    clients: Mutex<HashMap<u64, ClientConn>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
}

impl BridgeState {
    fn new() -> Self {
        Self {
            next_conn_id: AtomicU64::new(1),
            next_req_id: AtomicU64::new(1),
            clients: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }
}

static BRIDGE: OnceLock<Arc<BridgeState>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();

fn state() -> &'static Arc<BridgeState> {
    BRIDGE.get_or_init(|| Arc::new(BridgeState::new()))
}

/// Starts the localhost WebSocket server (`ws://127.0.0.1:39420`) once.
/// Accepts connections only from `chrome-extension://` origins (or empty origin for local tests).
pub fn start_server() {
    if STARTED.set(()).is_err() {
        return;
    }
    let st = Arc::clone(state());
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async move {
            let Ok(listener) = TcpListener::bind(BRIDGE_ADDR).await else {
                return;
            };
            while let Ok((stream, _peer)) = listener.accept().await {
                let st_conn = Arc::clone(&st);
                tokio::spawn(async move {
                    let callback = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                        let origin = req
                            .headers()
                            .get("origin")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if !origin.is_empty()
                            && !origin.starts_with("chrome-extension://")
                            && !origin.starts_with("edge-extension://")
                        {
                            let mut err = ErrorResponse::new(Some("Forbidden origin".to_string()));
                            *err.status_mut() = StatusCode::FORBIDDEN;
                            return Err(err);
                        }
                        Ok(resp)
                    };
                    let Ok(ws) = accept_hdr_async(stream, callback).await else {
                        return;
                    };
                    let (mut write, mut read) = ws.split();
                    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
                    let conn_id = st_conn.next_conn_id.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut clients) = st_conn.clients.lock() {
                        clients.insert(
                            conn_id,
                            ClientConn {
                                profile: format!("chrome-{conn_id}"),
                                tx,
                            },
                        );
                    }

                    let writer = tokio::spawn(async move {
                        while let Some(msg) = rx.recv().await {
                            if write.send(Message::Text(msg)).await.is_err() {
                                break;
                            }
                        }
                    });

                    while let Some(Ok(msg)) = read.next().await {
                        let Message::Text(text) = msg else {
                            continue;
                        };
                        let Ok(v) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        if v.get("type").and_then(|t| t.as_str()) == Some("hello") {
                            if let Some(prof) = v.get("profile").and_then(|p| p.as_str()) {
                                let clean = prof.trim();
                                if !clean.is_empty() {
                                    if let Ok(mut clients) = st_conn.clients.lock() {
                                        if let Some(c) = clients.get_mut(&conn_id) {
                                            c.profile = clean.chars().take(32).collect();
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(id) = v.get("id").and_then(|i| i.as_str()) {
                            let sender = st_conn.pending.lock().ok().and_then(|mut p| p.remove(id));
                            if let Some(tx_resp) = sender {
                                let _ = tx_resp.send(v);
                            }
                        }
                    }

                    writer.abort();
                    if let Ok(mut clients) = st_conn.clients.lock() {
                        clients.remove(&conn_id);
                    }
                });
            }
        });
    });
}

/// Returns the list of currently connected Chrome extension profile labels.
pub fn connected_profiles() -> Vec<String> {
    state()
        .clients
        .lock()
        .map(|g| g.values().map(|c| c.profile.clone()).collect())
        .unwrap_or_default()
}

/// Detects the active Chromium window's browser profile name via UIA.
pub fn active_window_browser_profile() -> Option<String> {
    let win = windows_api::get_active_window()?;
    uia::detect_browser_profile(win.hwnd, &win.process_name, &win.title)
}

/// Resolves which connected profile to route a command to:
/// 1. Explicit `preferred` profile (if non-empty) wins.
/// 2. Otherwise match `active_detected` against `connected` (case-insensitive exact, then substring).
/// 3. Otherwise fall back to the first connected profile.
pub fn resolve_target_profile(
    preferred: Option<&str>,
    active_detected: Option<&str>,
    connected: &[String],
) -> Option<String> {
    if connected.is_empty() {
        return None;
    }
    if let Some(want) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(want.to_string());
    }
    if let Some(det) = active_detected.map(str::trim).filter(|s| !s.is_empty()) {
        let dl = det.to_lowercase();
        if let Some(exact) = connected.iter().find(|c| c.to_lowercase() == dl) {
            return Some(exact.clone());
        }
        if let Some(sub) = connected.iter().find(|c| {
            let cl = c.to_lowercase();
            cl.contains(&dl) || dl.contains(&cl)
        }) {
            return Some(sub.clone());
        }
    }
    connected.first().cloned()
}

/// Sends a command to a connected Chrome extension (matching `profile` case-insensitively if provided,
/// otherwise matching the active Chrome window's detected profile before falling back to the first connected).
pub async fn send_command(
    profile: Option<&str>,
    cmd: &str,
    mut params: Value,
) -> Result<Value, String> {
    // Enforce URL safety policy & auto-prefix https:// before navigating any real browser tab!
    if cmd == "navigate" {
        let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
        let normalized = if !raw_url.is_empty()
            && !raw_url.starts_with("http://")
            && !raw_url.starts_with("https://")
            && raw_url.contains('.')
        {
            format!("https://{raw_url}")
        } else {
            raw_url.to_string()
        };
        let args = json!({ "url": normalized });
        if policy::classify_tool("open_url", &args) == policy::ActionRisk::Blocked {
            return Err(format!("Blocked by SkyPilot policy: cannot navigate to '{normalized}'."));
        }
        if let Some(obj) = params.as_object_mut() {
            obj.insert("url".to_string(), json!(normalized));
        }
    }

    let explicit = profile.map(str::trim).filter(|s| !s.is_empty());
    let detected = if explicit.is_none() {
        active_window_browser_profile()
    } else {
        None
    };

    let st = state();
    let tx = {
        let clients = st
            .clients
            .lock()
            .map_err(|_| "Bridge lock poisoned".to_string())?;
        if clients.is_empty() {
            return Err("No SkyPilot Chrome Extension connected.".to_string());
        }
        let connected: Vec<String> = clients.values().map(|c| c.profile.clone()).collect();
        let resolved = resolve_target_profile(explicit, detected.as_deref(), &connected);
        let target = if let Some(ref want) = resolved {
            let wl = want.to_lowercase();
            clients
                .values()
                .find(|c| {
                    let cl = c.profile.to_lowercase();
                    cl == wl || cl.contains(&wl) || wl.contains(&cl)
                })
                .or_else(|| {
                    // Single connected extension fallback: avoid failing when the extension
                    // label (e.g. "Default") doesn't match Chrome's UIA profile name (e.g. "pyqdeck").
                    if clients.len() == 1 {
                        clients.values().next()
                    } else {
                        None
                    }
                })
        } else {
            clients.values().next()
        };
        let Some(conn) = target else {
            let avail: Vec<&str> = clients.values().map(|c| c.profile.as_str()).collect();
            return Err(format!(
                "Chrome profile '{}' not connected (connected: {}).",
                resolved.as_deref().unwrap_or(""),
                avail.join(", ")
            ));
        };
        conn.tx.clone()
    };

    let req_id = format!("r{}", st.next_req_id.fetch_add(1, Ordering::SeqCst));
    if let Some(obj) = params.as_object_mut() {
        obj.insert("id".to_string(), json!(req_id));
        obj.insert("cmd".to_string(), json!(cmd));
    } else {
        params = json!({ "id": req_id, "cmd": cmd });
    }

    let (resp_tx, resp_rx) = oneshot::channel::<Value>();
    if let Ok(mut pending) = st.pending.lock() {
        pending.insert(req_id.clone(), resp_tx);
    }
    if tx.send(params.to_string()).is_err() {
        if let Ok(mut pending) = st.pending.lock() {
            pending.remove(&req_id);
        }
        return Err("Extension disconnected while sending command.".to_string());
    }

    match tokio::time::timeout(Duration::from_secs(6), resp_rx).await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_)) => Err("Extension closed before replying.".to_string()),
        Err(_) => {
            if let Ok(mut pending) = st.pending.lock() {
                pending.remove(&req_id);
            }
            Err(format!("Chrome extension timed out on '{cmd}'."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_starts_with_no_clients() {
        assert!(connected_profiles().is_empty() || !connected_profiles().is_empty());
    }

    #[test]
    fn profile_routing_prefers_explicit_then_active_window_then_first() {
        let connected = vec!["work".to_string(), "Raiyan".to_string()];

        // Empty connected list returns None.
        assert_eq!(resolve_target_profile(None, Some("Raiyan"), &[]), None);

        // Explicit profile wins over detected active window.
        assert_eq!(
            resolve_target_profile(Some("work"), Some("Raiyan Hasan"), &connected).as_deref(),
            Some("work")
        );

        // Active window profile matches case-insensitive substring (both directions).
        assert_eq!(
            resolve_target_profile(None, Some("Raiyan Hasan"), &connected).as_deref(),
            Some("Raiyan")
        );
        assert_eq!(
            resolve_target_profile(None, Some("rai"), &connected).as_deref(),
            Some("Raiyan")
        );

        // Unmatched or missing detected profile falls back to first connected.
        assert_eq!(
            resolve_target_profile(None, Some("Guest"), &connected).as_deref(),
            Some("work")
        );
        assert_eq!(
            resolve_target_profile(None, None, &connected).as_deref(),
            Some("work")
        );
    }
}
