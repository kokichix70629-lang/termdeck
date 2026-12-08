import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";

const $ = (s) => document.querySelector(s);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
let sessions = [], cur = null, shown = [];

const term = new Terminal({
  fontFamily: 'ui-monospace, Menlo, "Hiragino Sans", monospace', fontSize: 13, cursorBlink: true,
  scrollback: 5000, allowProposedApi: true,
  theme: { background: "#0b0d11", foreground: "#e6e8ee", cursor: "#5b8cff", selectionBackground: "#2d3b5e" },
});
const fit = new FitAddon();
term.loadAddon(fit);
term.open($("#term"));
try { const gl = new WebglAddon(); gl.onContextLoss(() => gl.dispose()); term.loadAddon(gl); } catch {}
fit.fit();

function toast(msg, err) {
  const t = $("#toast"); t.textContent = msg; t.className = "show" + (err ? " err" : "");
  clearTimeout(toast.t); toast.t = setTimeout(() => (t.className = ""), 2600);
}

async function refresh() {
  try { sessions = await invoke("list"); $("#dstat").textContent = "接続中"; render(); }
  catch (e) { $("#dstat").textContent = "未接続"; }
}
function render() {
  const q = $("#q").value.trim().toLowerCase();
  shown = sessions.slice().reverse().filter((s) => !q || (s.name + " " + s.cwd).toLowerCase().includes(q));
  $("#list").innerHTML = shown.map((s) => `
    <li role="option" tabindex="0" data-id="${s.id}" class="${s.id === cur ? "sel" : ""}" aria-selected="${s.id === cur}">
      <span class="dot ${s.alive ? "on" : ""}" title="${s.alive ? "実行中" : "終了"}"></span>
      <span class="nm"><b>${esc(s.name)}</b><small>${esc(s.cwd)}</small></span>
      <button class="x" data-x="${s.id}" aria-label="終了">✕</button>
    </li>`).join("") || '<li style="cursor:default;color:var(--sub)">セッションがありません</li>';
}

async function open(id) {
  if (cur === id) { term.focus(); return; }
  if (cur) await invoke("detach", { id: cur }).catch(() => {});
  cur = id;
  const s = sessions.find((x) => x.id === id);
  $("#cur-name").textContent = s ? s.name : id; $("#cur-cwd").textContent = s ? s.cwd : "";
  $("#empty").classList.add("hide");
  term.reset(); fit.fit();
  const ch = new Channel();
  ch.onmessage = (buf) => term.write(new Uint8Array(buf));
  try { await invoke("attach", { id, cols: term.cols, rows: term.rows, onOut: ch }); }
  catch (e) { toast(String(e), true); cur = null; }
  render(); term.focus();
}

term.onData((d) => { if (cur) invoke("input", { id: cur, data: d }); });
new ResizeObserver(() => { fit.fit(); if (cur) invoke("resize", { id: cur, cols: term.cols, rows: term.rows }); }).observe($("#term"));
listen("term-exit", () => { toast("プロセスが終了しました"); refresh(); });

$("#list").addEventListener("click", async (e) => {
  const x = e.target.closest("[data-x]");
  if (x) {
    e.stopPropagation();
    if (x.dataset.arm !== "1") { x.dataset.arm = "1"; x.textContent = "終了?"; x.style.opacity = 1; x.style.color = "var(--danger)"; setTimeout(() => { x.dataset.arm = ""; x.textContent = "✕"; x.style.color = ""; }, 2500); return; }
    await invoke("kill", { id: x.dataset.x }).catch((er) => toast(String(er), true)); refresh(); return;
  }
  const li = e.target.closest("li[data-id]"); if (li) open(li.dataset.id);
});
$("#list").addEventListener("keydown", (e) => { if (e.key === "Enter") { const li = e.target.closest("li[data-id]"); if (li) open(li.dataset.id); } });
$("#q").addEventListener("input", render);

function newDlg() { $("#dlg").showModal(); $("#f-name").focus(); }
$("#new").onclick = newDlg;
$("#cancel").onclick = () => $("#dlg").close();
$("#form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const id = await invoke("new_session", { cwd: $("#f-cwd").value.trim() || null, cmd: $("#f-cmd").value.trim() || null, name: $("#f-name").value.trim() || null, cols: term.cols, rows: term.rows });
    $("#dlg").close(); $("#f-name").value = ""; $("#f-cmd").value = "";
    await refresh(); open(id);
  } catch (er) { toast(String(er), true); }
});

window.addEventListener("keydown", (e) => {
  if (!e.metaKey) return;
  if (e.key === "n") { e.preventDefault(); newDlg(); }
  else if (e.key === "k") { e.preventDefault(); $("#q").focus(); $("#q").select(); }
  else if (/^[1-9]$/.test(e.key)) { const s = shown[Number(e.key) - 1]; if (s) { e.preventDefault(); open(s.id); } }
});

refresh(); setInterval(refresh, 3000);
