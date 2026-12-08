import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";

const $ = (s) => document.querySelector(s);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
let sessions = [], cur = null, curAlive = true, shown = [], logHits = new Set(), editing = false, archOpen = false;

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
function ago(ts) {
  if (!ts) return "";
  const m = Math.floor((Date.now() - ts) / 60000);
  if (m < 1) return "たった今"; if (m < 60) return `${m}分前`;
  const h = Math.floor(m / 60); if (h < 24) return `${h}時間前`;
  return `${Math.floor(h / 24)}日前`;
}
// 日本語入力(IME)の変換を確定する Enter を「決定」と取り違えない
let imeOn = false, imeEnd = 0;
document.addEventListener("compositionstart", () => { imeOn = true; }, true);
document.addEventListener("compositionend", () => { imeOn = false; imeEnd = Date.now(); }, true);
const imeBusy = (e) => e.isComposing || imeOn || e.keyCode === 229 || Date.now() - imeEnd < 80;

const err = (e) => toast(String(e), true);
const byId = (id) => sessions.find((x) => x.id === id);

/* ---------- 一覧 ---------- */
async function refresh() {
  try { sessions = await invoke("list"); $("#dstat").textContent = "接続中"; if (!editing && !drag) render(); }
  catch { $("#dstat").textContent = "未接続"; }
}
const rank = (s) => (s.pinned ? 0 : 1);
const ord = (s) => (s.order > 0 ? s.order : 1e6 + (s.created || 0) / 1e9);
function visible(s, q) {
  if (!q) return true;
  return (s.name + " " + s.cwd).toLowerCase().includes(q) || logHits.has(s.id);
}
function item(s) {
  const sub = s.alive ? s.cwd : `${s.cwd} · ${ago(s.last_active || s.created)}`;
  const hit = logHits.has(s.id) && !(s.name + s.cwd).toLowerCase().includes($("#q").value.trim().toLowerCase()) ? '<span class="hit">出力内</span>' : "";
  return `<li role="option" tabindex="0" data-id="${s.id}" class="${s.id === cur ? "sel" : ""} ${s.alive ? "" : "dormant"} ${s.pinned ? "pinned" : ""}" aria-selected="${s.id === cur}">
    <span class="grip" aria-hidden="true" title="つかんで並べ替え">⋮⋮</span>
    <span class="dot ${s.alive ? "on" : ""}" title="${s.alive ? "実行中" : "休止中(再開できます)"}"></span>
    <span class="nm"><b>${s.pinned ? '<span class="pinmark">★</span>' : ""}<span data-name>${esc(s.name)}</span>${hit}</b><small class="sub">${esc(sub)}</small></span>
    <span class="acts">
      <button data-a="rename" title="名前を変更" aria-label="名前を変更">✎</button>
      <button data-a="pin" class="${s.pinned ? "on" : ""}" title="${s.pinned ? "ピン留めを外す" : "ピン留め ⌘P"}" aria-label="ピン留め">${s.pinned ? "★" : "☆"}</button>
      <button data-a="archive" title="${s.archived ? "アーカイブから戻す" : "アーカイブ"}" aria-label="アーカイブ">${s.archived ? "↩" : "▣"}</button>
      <button data-a="del" class="del" title="削除" aria-label="削除">✕</button>
    </span></li>`;
}
function render() {
  const q = $("#q").value.trim().toLowerCase();
  const all = sessions.filter((s) => visible(s, q));
  const main = all.filter((s) => !s.archived).sort((a, b) => rank(a) - rank(b) || ord(a) - ord(b));
  const arch = all.filter((s) => s.archived).sort((a, b) => (b.last_active || 0) - (a.last_active || 0));
  shown = main;
  $("#list").innerHTML = main.map(item).join("") || `<li style="cursor:default;color:var(--sub)">${q ? "一致するセッションがありません" : "セッションがありません"}</li>`;
  const tg = $("#arch-toggle");
  tg.hidden = !arch.length; tg.textContent = `${archOpen ? "▾" : "▸"} アーカイブ (${arch.length})`; tg.setAttribute("aria-expanded", archOpen);
  $("#arch").hidden = !(archOpen && arch.length);
  $("#arch").innerHTML = arch.map(item).join("");
  const c = byId(cur);
  $("#resume").hidden = !(c && !c.alive);
  resumeHint(c);
}
// 休止中のセッションを選んだとき、再開するとどうなるかを、先に見せる
function shortPath(p) { return String(p || "").replace(/^\/Users\/[^/]+/, "~"); }
function resumeHint(c) {
  const h = $("#resume-hint");
  if (!c || c.alive) { h.hidden = true; return; }
  const dir = shortPath(c.last_cwd || c.cwd);
  const cmd = c.cmd ? `起動コマンド <code>${esc(c.cmd)}</code> を実行します` : c.last_cmd ? `前回の最後のコマンド <code>${esc(c.last_cmd)}</code> を入力して待ちます(Enter で実行)` : "";
  h.innerHTML = `再開すると: <code>${esc(dir)}</code> に戻り、${cmd || "シェルを開きます"}`;
  h.title = h.textContent; h.hidden = false;
}

/* ---------- 接続 ---------- */
async function open(id) {
  if (cur === id) { term.focus(); return; }
  if (cur) await invoke("detach", { id: cur }).catch(() => {});
  cur = id;
  const s = byId(id);
  $("#cur-name").textContent = s ? s.name : id; $("#cur-cwd").textContent = s ? s.cwd : "";
  $("#empty").classList.add("hide");
  term.reset(); fit.fit();
  const ch = new Channel();
  ch.onmessage = (buf) => term.write(new Uint8Array(buf));
  try { curAlive = await invoke("attach", { id, cols: term.cols, rows: term.rows, onOut: ch }); }
  catch (e) { err(e); cur = null; }
  render(); term.focus(); artSig = ""; refreshArt();
}
term.onData((d) => { if (cur && curAlive) invoke("input", { id: cur, data: d }); });
new ResizeObserver(() => { fit.fit(); if (cur) invoke("resize", { id: cur, cols: term.cols, rows: term.rows }); }).observe($("#term"));
listen("term-exit", () => { if (curAlive) toast("プロセスが終了しました"); refresh(); });
// デーモン側に切り離されたとき(画面が追いつけないほどの大量出力など)は、いまの画面から繋ぎ直す。
// 短い間に何度も起きるときは、繋ぎ直しを続けず、知らせて止める(無限ループ防止)。
let lastRe = 0;
listen("term-detached", async (e) => {
  const id = e.payload; if (id !== cur) return;
  const now = Date.now();
  if (now - lastRe < 1500) { toast("出力が多すぎて接続が切れました。もう一度選んでください"); cur = null; render(); return; }
  lastRe = now; cur = null; await open(id);
});

async function doResume() {
  if (!cur) return;
  try {
    const id = await invoke("resume", { id: cur, cols: term.cols, rows: term.rows });
    await invoke("detach", { id: cur }).catch(() => {});
    cur = null; await refresh(); await open(id); toast("再開しました");
  } catch (e) { err(e); }
}
$("#resume").onclick = doResume;

/* ---------- 操作(名前変更・ピン・アーカイブ・削除) ---------- */
function startRename(li) {
  const span = li.querySelector("[data-name]"), s = byId(li.dataset.id); if (!span || editing || !s) return;
  editing = true;
  const input = document.createElement("input");
  input.className = "namein"; input.value = s.name; input.maxLength = 100; input.setAttribute("aria-label", "名前");
  span.replaceWith(input); input.focus(); input.select();
  let done = false;
  const finish = async (save) => {
    if (done) return; done = true; editing = false;
    const v = input.value.trim();
    if (save && v && v !== s.name) { try { await invoke("rename", { id: s.id, name: v }); if (cur === s.id) $("#cur-name").textContent = v; } catch (e) { err(e); } }
    refresh();
  };
  input.addEventListener("keydown", (e) => { if (imeBusy(e)) return; if (e.key === "Enter") { e.preventDefault(); finish(true); } if (e.key === "Escape") finish(false); e.stopPropagation(); });
  input.addEventListener("blur", () => finish(true));
  input.addEventListener("click", (e) => e.stopPropagation());
}
async function togglePin(id) { const s = byId(id); if (!s) return; try { await invoke("pin", { id, pinned: !s.pinned }); } catch (e) { err(e); } refresh(); }
async function toggleArchive(id) { const s = byId(id); if (!s) return; try { await invoke("archive", { id, archived: !s.archived }); toast(s.archived ? "アーカイブから戻しました" : "アーカイブしました"); } catch (e) { err(e); } refresh(); }

function onListClick(e) {
  const b = e.target.closest("button[data-a]"), li = e.target.closest("li[data-id]");
  if (!li) return;
  if (!b) { if (!e.target.closest("input")) open(li.dataset.id); return; }
  e.stopPropagation();
  const id = li.dataset.id;
  switch (b.dataset.a) {
    case "rename": startRename(li); break;
    case "pin": togglePin(id); break;
    case "archive": toggleArchive(id); break;
    case "del":
      if (b.dataset.arm !== "1") { b.dataset.arm = "1"; b.textContent = "削除?"; b.style.cssText = "opacity:1;color:#ff6b6b;width:auto"; setTimeout(() => { b.dataset.arm = ""; b.textContent = "✕"; b.style.cssText = ""; }, 2500); return; }
      invoke("delete", { id }).then(() => { if (cur === id) { cur = null; term.reset(); $("#empty").classList.remove("hide"); $("#cur-name").textContent = "セッションを選んでください"; $("#cur-cwd").textContent = ""; } toast("削除しました"); refresh(); }).catch(err);
      break;
  }
}
for (const sel of ["#list", "#arch"]) {
  $(sel).addEventListener("click", onListClick);
  $(sel).addEventListener("dblclick", (e) => { const li = e.target.closest("li[data-id]"); if (li && e.target.closest("[data-name]")) startRename(li); });
  $(sel).addEventListener("keydown", (e) => { if (e.key === "Enter" && !editing) { const li = e.target.closest("li[data-id]"); if (li) open(li.dataset.id); } });
}
$("#arch-toggle").onclick = () => { archOpen = !archOpen; render(); };

/* ---------- つかんで並べ替え ----------
   つかんだ項目はマウスに付いてきて、他の項目は滑って場所を空ける。離すと、空いた場所へ収まる。 */
let drag = null, justDragged = false;
const SLIDE_MS = 160;
const reduceMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
function rowsOf() { return [...$("#list").querySelectorAll("li[data-id]")]; }
$("#list").addEventListener("pointerdown", (e) => {
  if (e.button !== 0 || editing || drag || e.target.closest("button, input")) return;
  const li = e.target.closest("li[data-id]"); if (!li || $("#q").value.trim()) return;
  drag = { id: li.dataset.id, li, x: e.clientX, y: e.clientY, on: false, to: 0, ending: false };
});
function dragStart(e) {
  const rows = rowsOf(), list = $("#list"), li = drag.li;
  drag.on = true; drag.rows = rows; drag.i0 = rows.indexOf(li);
  // 位置は、すべて「一覧の中」の座標でそろえる(offsetTop は、一覧の外の基準になることがある)
  const lr0 = list.getBoundingClientRect();
  drag.tops = rows.map((r) => r.getBoundingClientRect().top - lr0.top + list.scrollTop);
  drag.hs = rows.map((r) => r.getBoundingClientRect().height);
  drag.h = drag.hs[drag.i0]; drag.to = drag.i0;
  drag.grab = drag.y - li.getBoundingClientRect().top;   // 掴んだ位置(項目の上端から)
  rows.forEach((r) => { if (r !== li) r.classList.add("shifting"); });
  li.classList.add("dragging"); document.body.classList.add("is-dragging");
}
function dragMove(e) {
  const list = $("#list"), lr = list.getBoundingClientRect(), { rows, tops, hs, i0, h } = drag;
  // 端に近づいたら一覧を自動でスクロール
  if (e.clientY < lr.top + 28) list.scrollTop -= 10; else if (e.clientY > lr.bottom - 28) list.scrollTop += 10;
  const minTop = tops[0], maxTop = tops[rows.length - 1] + hs[rows.length - 1] - h;
  let top = e.clientY - lr.top + list.scrollTop - drag.grab;
  top = Math.max(minTop, Math.min(maxTop, top));
  drag.li.style.transform = `translateY(${top - tops[i0]}px)`;
  // 進む向きの先頭の辺(上へなら上端、下へなら下端)が、他の項目の真ん中を越えた数だけ移る。
  // 高さが違う項目でも、一番上・一番下まで確実に届く。
  let t = i0, c = 0;
  if (top <= tops[i0]) { for (let j = 0; j < i0; j++) if (top < tops[j] + hs[j] / 2) c++; t = i0 - c; }
  else { const bottom = top + h; for (let j = i0 + 1; j < rows.length; j++) if (bottom > tops[j] + hs[j] / 2) c++; t = i0 + c; }
  drag.to = t;
  // 他の項目を、つかんだ項目の分だけ上下にずらして場所を空ける
  for (let j = 0; j < rows.length; j++) {
    if (j === i0) continue;
    const k = j < i0 ? j : j - 1;
    const dy = j < i0 ? (k >= t ? h : 0) : (k < t ? -h : 0);
    rows[j].style.transform = dy ? `translateY(${dy}px)` : "";
  }
}
window.addEventListener("pointermove", (e) => {
  if (!drag || drag.ending) return;
  if (!drag.on) { if (Math.abs(e.clientY - drag.y) < 6 && Math.abs(e.clientX - drag.x) < 6) return; dragStart(e); }
  dragMove(e);
});
async function endDrag(cancel) {
  const d = drag; if (!d || d.ending) return;
  if (!d.on) { drag = null; return; }
  d.ending = true;
  justDragged = true; setTimeout(() => (justDragged = false), 0);
  const { rows, tops, hs, i0, to } = d;
  const others = rows.filter((_, j) => j !== i0);
  const target = cancel ? i0 : to;
  // 離したら、空いている場所へ滑らかに収まる(取り消しなら元の場所へ戻る)
  let slot = tops[0]; for (let j = 0; j < target; j++) slot += hs[others[j] ? rows.indexOf(others[j]) : 0];
  const anim = !reduceMotion();
  if (cancel) rows.forEach((r) => { r.style.transform = ""; });
  d.li.style.transition = anim ? `transform ${SLIDE_MS}ms ease, box-shadow ${SLIDE_MS}ms ease` : "none";
  d.li.style.transform = `translateY(${slot - tops[i0]}px)`;
  d.li.classList.add("dropping");
  const ids = others.map((r) => r.dataset.id); ids.splice(target, 0, d.id);
  let saving = null;
  if (!cancel && target !== i0) {
    ids.forEach((id, i) => { const x = byId(id); if (x) x.order = i + 1; });   // 画面の並びを先に確定
    saving = invoke("reorder", { ids }).catch((er) => err(er));
  }
  await new Promise((r) => setTimeout(r, anim ? SLIDE_MS + 20 : 0));
  drag = null;
  document.body.classList.remove("is-dragging");
  render();                       // 一覧を作り直して、ずらした状態をすべて解除
  if (saving) { await saving; refresh(); }
}
window.addEventListener("pointerup", () => endDrag(false));
window.addEventListener("pointercancel", () => endDrag(true));
window.addEventListener("keydown", (e) => { if (e.key === "Escape" && drag?.on) endDrag(true); });
// つかんで離した直後のクリックで、セッションを開いてしまわない
$("#list").addEventListener("click", (e) => { if (justDragged) { e.stopImmediatePropagation(); e.preventDefault(); } }, true);

/* ---------- Project パネル(動いているページ / 作られたファイル) ---------- */
let artSig = "", artFor = null;
const sizeOf = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`);
function artHtml(a) {
  const urls = a.urls.map((u) => `<li class="url ${u.up ? "" : "down"}" tabindex="0" role="button" data-url="${esc(u.url)}" title="${esc(u.url)}">
      <span class="dot ${u.up ? "on" : ""}" title="${u.up ? "動いています" : "停止中"}"></span>
      <span class="u">${esc(u.url.replace(/^https?:\/\//, ""))}</span><span class="st">${u.up ? "動作中" : "停止中"}</span></li>`).join("");
  const files = a.files.map((f) => `<li class="file" tabindex="0" role="button" data-rel="${esc(f.rel)}" title="${esc(f.rel)}">
      <span class="tag ${f.kind === "created" ? "new" : "mod"}">${f.kind === "created" ? "新規" : "更新"}</span>
      <span class="f"><span class="nm2">${esc(f.rel.split("/").pop())}</span><span class="meta">${f.rel.includes("/") ? `<span class="dir">${esc(f.rel.slice(0, f.rel.lastIndexOf("/") + 1))}</span>` : ""}<span class="when">${ago(f.mtime)} · ${sizeOf(f.size)}</span></span></span>
      <button class="go" data-reveal="1" title="Finder で表示" aria-label="Finder で表示">Finder</button></li>`).join("");
  return `<h3>動いているページ <span class="n">${a.urls.length}</span></h3>${urls ? `<ul>${urls}</ul>` : '<p class="none">出力にローカルのURLが出ると、ここに表示します。</p>'}
    <h3>作られたファイル <span class="n">${a.files.length}</span></h3>${files ? `<ul>${files}</ul>` : '<p class="none">このセッションの開始後に作成・更新されたファイルは、まだありません。</p>'}
    ${a.truncated ? '<p class="more">ファイルが多いため、一部だけ表示しています。</p>' : ""}`;
}
async function refreshArt() {
  const id = cur;
  if (!id) { if (artFor) { artFor = null; artSig = ""; $("#art").innerHTML = '<p class="hint">セッションを選ぶと、ここに、そのセッションで動いているページと、作られたファイルが出ます。</p>'; } return; }
  try {
    const a = await invoke("artifacts", { id });
    if (id !== cur) return;                       // 取得中に別のセッションへ移った
    const sig = id + JSON.stringify([a.urls.map((u) => [u.url, u.up]), a.files.map((f) => [f.rel, f.mtime]), a.truncated, Math.floor(Date.now() / 60000)]);   // 1分ごとに、「3分前」などの表示も更新する
    if (sig === artSig) return;                   // 変化がなければ、描き直さない(ホバー中のちらつき防止)
    artSig = sig; artFor = id; $("#art").innerHTML = artHtml(a);
  } catch (e) { /* 一時的な失敗は次の更新で回復する */ }
}
$("#art").addEventListener("click", async (e) => {
  const li = e.target.closest("li[data-url], li[data-rel]"); if (!li || !cur) return;
  try {
    if (li.dataset.url) await invoke("open_url", { id: cur, url: li.dataset.url });
    else { const how = await invoke("open_path", { id: cur, rel: li.dataset.rel, reveal: !!e.target.closest("[data-reveal]") }); if (how === "revealed" && !e.target.closest("[data-reveal]")) toast("このファイルは開かず、Finder で表示しました"); }
  } catch (er) { err(er); }
});
$("#art").addEventListener("keydown", (e) => { if ((e.key === "Enter" || e.key === " ") && e.target.matches("li")) { e.preventDefault(); e.target.click(); } });
setInterval(refreshArt, 4000);

/* ---------- 検索(名前・フォルダは即時、出力ログは少し待って) ---------- */
let qTimer = null;
$("#q").addEventListener("input", () => {
  render(); clearTimeout(qTimer);
  const q = $("#q").value.trim();
  if (!q) { logHits = new Set(); render(); return; }
  qTimer = setTimeout(async () => { try { logHits = new Set(await invoke("search", { q })); render(); } catch {} }, 250);
});
$("#q").addEventListener("keydown", (e) => { if (e.key === "Escape") { $("#q").value = ""; logHits = new Set(); render(); term.focus(); } });

/* ---------- 新規 ---------- */
function newDlg() { $("#dlg").showModal(); $("#f-name").focus(); }
$("#new").onclick = newDlg;
$("#cancel").onclick = () => $("#dlg").close();
$("#form").addEventListener("keydown", (e) => { if (e.key === "Enter" && imeBusy(e)) e.preventDefault(); }, true);
$("#form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const id = await invoke("new_session", { cwd: $("#f-cwd").value.trim() || null, cmd: $("#f-cmd").value.trim() || null, name: $("#f-name").value.trim() || null, cols: term.cols, rows: term.rows });
    $("#dlg").close(); $("#f-name").value = ""; $("#f-cmd").value = "";
    await refresh(); open(id);
  } catch (er) { err(er); }
});

/* ---------- ショートカット ---------- */
window.addEventListener("keydown", (e) => {
  if (!e.metaKey) return;
  const go = (d) => { const i = shown.findIndex((s) => s.id === cur); const n = shown[(i + d + shown.length) % shown.length]; if (n) open(n.id); };
  if (e.key === "n") { e.preventDefault(); newDlg(); }
  else if (e.key === "k") { e.preventDefault(); $("#q").focus(); $("#q").select(); }
  else if (e.key === "p") { e.preventDefault(); if (cur) togglePin(cur); }
  else if (e.key === "]") { e.preventDefault(); go(1); }
  else if (e.key === "[") { e.preventDefault(); go(-1); }
  else if (/^[1-9]$/.test(e.key)) { const s = shown[Number(e.key) - 1]; if (s) { e.preventDefault(); open(s.id); } }
});

refresh(); setInterval(refresh, 3000);

/* ---------- 設定(除外ルール・スクロール・ログ上限) ---------- */
let cfg = null;
async function loadConfig() {
  try { cfg = await invoke("get_config"); term.options.scrollback = cfg.scrollback; } catch {}
}
$("#open-settings").onclick = async () => {
  await loadConfig(); if (!cfg) return err("設定を読み込めませんでした");
  $("#s-on").checked = cfg.redact_enabled; $("#s-rules").value = cfg.redact.join("\n");
  $("#s-scroll").value = cfg.scrollback; $("#s-log").value = cfg.log_max_mb;
  $("#s-err").hidden = true; $("#settings").showModal(); $("#s-rules").focus();
};
$("#s-cancel").onclick = () => $("#settings").close();
$("#s-default").onclick = async () => {
  // 既定のルールは、デーモンの既定値(設定をまっさらにした状態)から取る。保存はしない(「保存」を押すまで反映されない)
  try {
    const d = await invoke("default_config"); $("#s-rules").value = d.redact.join("\n"); $("#s-on").checked = true;
    $("#s-err").hidden = true;
  } catch (e) { err(e); }
};
$("#sform").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const next = {
    redact_enabled: $("#s-on").checked,
    redact: $("#s-rules").value.split("\n").map((x) => x.trim()).filter(Boolean),
    scrollback: Math.round(Number($("#s-scroll").value)) || 5000,
    log_max_mb: Math.round(Number($("#s-log").value)) || 50,
  };
  try {
    cfg = await invoke("set_config", { config: next });
    term.options.scrollback = cfg.scrollback;
    $("#settings").close(); toast("設定を保存しました。以後の出力に反映されます");
  } catch (e) { const m = $("#s-err"); m.textContent = String(e); m.hidden = false; }
});
$("#s-save").addEventListener("click", (e) => { if (imeBusy(e)) e.preventDefault(); });
$("#s-rules").addEventListener("keydown", (e) => { if (e.key === "Enter") e.stopPropagation(); });
loadConfig();
