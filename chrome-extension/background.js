const BRIDGE_URL = "ws://127.0.0.1:39420";
let ws = null;
let connected = false;
let reconnectTimer = null;

async function getProfileName() {
  const { profileName } = await chrome.storage.local.get({ profileName: "Default" });
  return (profileName || "Default").trim();
}

async function sendHello() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  const profile = await getProfileName();
  ws.send(JSON.stringify({ type: "hello", profile }));
}

function scheduleReconnect() {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connect();
  }, 3000);
}

function connect() {
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
    return;
  }
  try {
    ws = new WebSocket(BRIDGE_URL);
  } catch {
    connected = false;
    scheduleReconnect();
    return;
  }
  ws.onopen = async () => {
    connected = true;
    await sendHello();
  };
  ws.onmessage = async (event) => {
    let msg;
    try {
      msg = JSON.parse(event.data);
    } catch {
      return;
    }
    const { id, cmd } = msg;
    if (!id || !cmd) return;
    try {
      const result = await handleCommand(cmd, msg);
      ws.send(JSON.stringify({ id, ok: true, result }));
    } catch (err) {
      ws.send(JSON.stringify({ id, ok: false, error: String(err?.message || err) }));
    }
  };
  ws.onclose = () => {
    connected = false;
    ws = null;
    scheduleReconnect();
  };
  ws.onerror = () => {
    connected = false;
  };
}

async function getActiveTab() {
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab) throw new Error("No active tab found");
  return tab;
}

async function handleCommand(cmd, msg) {
  if (cmd === "list_tabs") {
    const tabs = await chrome.tabs.query({});
    return tabs.slice(0, 20).map((t) => ({
      id: t.id,
      active: Boolean(t.active),
      title: (t.title || "").slice(0, 60),
      url: (t.url || "").slice(0, 120),
    }));
  }

  if (cmd === "switch_tab") {
    const tabId = Number(msg.tabId);
    const tab = await chrome.tabs.update(tabId, { active: true });
    if (tab.windowId) await chrome.windows.update(tab.windowId, { focused: true });
    return { tabId: tab.id, title: tab.title, url: tab.url };
  }

  if (cmd === "navigate") {
    const url = String(msg.url || "").trim();
    if (!url.startsWith("http://") && !url.startsWith("https://")) {
      throw new Error("Only http/https URLs are allowed");
    }
    if (msg.new_tab) {
      const tab = await chrome.tabs.create({ url, active: true });
      return { tabId: tab.id, url };
    }
    const tab = await getActiveTab();
    await chrome.tabs.update(tab.id, { url });
    return { tabId: tab.id, url };
  }

  if (cmd === "read_page") {
    const tab = await getActiveTab();
    const [{ result }] = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: () => {
        const isVisible = (el) => {
          const r = el.getBoundingClientRect();
          return r.width > 6 && r.height > 6 && getComputedStyle(el).visibility !== "hidden" && r.bottom > 0 && r.right > 0;
        };
        const refMap = {};
        window.__skypilotRefs = refMap;
        const controls = [];
        const nodes = document.querySelectorAll(
          "button, a, input, textarea, select, [role='button'], [role='link'], [role='tab'], [contenteditable='true'], ytd-video-renderer a#video-title"
        );
        let nextId = 1;
        for (const el of nodes) {
          if (controls.length >= 40) break;
          if (!isVisible(el)) continue;
          const label = (
            el.innerText ||
            el.getAttribute("aria-label") ||
            el.getAttribute("title") ||
            el.getAttribute("placeholder") ||
            ""
          )
            .trim()
            .replace(/\s+/g, " ")
            .slice(0, 56);
          if (!label && el.tagName !== "INPUT" && el.tagName !== "TEXTAREA") continue;
          const ref = `e${nextId++}`;
          refMap[ref] = el;
          controls.push({
            ref,
            tag: el.tagName.toLowerCase(),
            text: label,
          });
        }
        const text = (document.body?.innerText || "").replace(/\s+/g, " ").trim().slice(0, 900);
        return { title: document.title, url: location.href, controls, text };
      },
    });
    return result;
  }

  if (cmd === "click") {
    const tab = await getActiveTab();
    const ref = String(msg.ref || "").trim();
    const targetText = String(msg.text || "").trim().toLowerCase();
    const selector = String(msg.selector || "").trim();
    const [{ result }] = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      args: [ref, targetText, selector],
      func: (refId, t, sel) => {
        const isVisible = (el) => {
          const r = el.getBoundingClientRect();
          return r.width > 4 && r.height > 4 && getComputedStyle(el).visibility !== "hidden";
        };
        let match = null;
        if (refId && window.__skypilotRefs && window.__skypilotRefs[refId]) {
          const el = window.__skypilotRefs[refId];
          if (el.isConnected && isVisible(el)) match = el;
        }
        if (!match && sel) {
          const el = document.querySelector(sel);
          if (el && isVisible(el)) match = el;
        }
        if (!match && t) {
          const cleanT = t.replace(/\.{2,}$/, "").trim();
          const nodes = [...document.querySelectorAll("button, a, [role='button'], [role='menuitem'], ytd-video-renderer a#video-title, [aria-label]")];
          match = nodes.find((el) => {
            if (!isVisible(el)) return false;
            const hay = `${el.innerText || ""} ${el.getAttribute("aria-label") || ""} ${el.getAttribute("title") || ""}`.toLowerCase();
            return cleanT && hay.includes(cleanT);
          });
        }
        if (!match) return { clicked: false, error: "Element not found (run browser_read_page to get fresh refs)" };
        match.scrollIntoView({ behavior: "instant", block: "center" });
        match.click();
        return {
          clicked: true,
          ref: refId || undefined,
          tag: match.tagName.toLowerCase(),
          text: (match.innerText || match.getAttribute("aria-label") || "").trim().slice(0, 60),
        };
      },
    });
    return result;
  }

  if (cmd === "type") {
    const tab = await getActiveTab();
    const ref = String(msg.ref || "").trim();
    const text = String(msg.text || "");
    const selector = String(msg.selector || "").trim();
    const submit = Boolean(msg.submit);
    const [{ result }] = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      args: [ref, text, selector, submit],
      func: (refId, val, sel, doSubmit) => {
        let el = null;
        if (refId && window.__skypilotRefs && window.__skypilotRefs[refId]) {
          const candidate = window.__skypilotRefs[refId];
          if (candidate.isConnected) el = candidate;
        }
        if (!el && sel) el = document.querySelector(sel);
        if (!el) {
          const ae = document.activeElement;
          if (ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.isContentEditable)) {
            el = ae;
          }
        }
        if (!el) {
          el = document.querySelector("textarea, [contenteditable='true'], input[type='search'], input[type='text'], input:not([type])");
        }
        if (!el) return { typed: false, error: "No input element found" };
        el.focus();
        if (el.isContentEditable) {
          document.execCommand("selectAll", false, null);
          document.execCommand("insertText", false, val);
        } else {
          const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")?.set;
          if (setter) setter.call(el, val);
          else el.value = val;
          el.dispatchEvent(new Event("input", { bubbles: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));
        }
        if (doSubmit) {
          el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, bubbles: true }));
          el.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", code: "Enter", keyCode: 13, bubbles: true }));
          if (el.form && el.form.requestSubmit) {
            try { el.form.requestSubmit(); } catch {}
          }
        }
        return { typed: true, ref: refId || undefined, tag: el.tagName.toLowerCase(), submitted: doSubmit };
      },
    });
    return result;
  }

  throw new Error(`Unknown command: ${cmd}`);
}

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg?.type === "status") {
    getProfileName().then((profile) => sendResponse({ connected, profile }));
    return true;
  }
  if (msg?.type === "set_profile") {
    chrome.storage.local.set({ profileName: String(msg.profile || "Default").trim() }).then(async () => {
      await sendHello();
      sendResponse({ ok: true, connected });
    });
    return true;
  }
  if (msg?.type === "reconnect") {
    connect();
    sendResponse({ ok: true });
    return true;
  }
});

// Keep MV3 service worker waking up periodically to reconnect if SkyPilot restarts.
chrome.alarms.create("skypilot-keepalive", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name === "skypilot-keepalive") connect();
});

connect();
