const dot = document.getElementById("dot");
const statusEl = document.getElementById("status");
const input = document.getElementById("profile");
const saveBtn = document.getElementById("save");

function refresh() {
  chrome.runtime.sendMessage({ type: "status" }, (res) => {
    if (!res) return;
    dot.classList.toggle("ok", Boolean(res.connected));
    statusEl.textContent = res.connected ? "Connected to SkyPilot" : "Waiting for SkyPilot...";
    if (!input.value) input.value = res.profile || "";
  });
}

saveBtn.addEventListener("click", () => {
  chrome.runtime.sendMessage({ type: "set_profile", profile: input.value.trim() || "Default" }, () => {
    chrome.runtime.sendMessage({ type: "reconnect" }, () => setTimeout(refresh, 400));
  });
});

refresh();
setInterval(refresh, 1500);
