const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const win = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

let st = null;            // last status from Rust
const armed = {};         // id -> timeout for "confirm uninstall"
let draft = null;         // arrange › panels being edited
let layout = null;
let canArrange = true;   // macOS Accessibility permission (always true elsewhere)

// ───────────── helpers ─────────────
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
function mb(b) {
  if (!b) return "";
  return b >= 1e9 ? (b / 1e9).toFixed(1) + " GB" : (b / 1e6).toFixed(1) + " MB";
}
function ago(t) {
  if (!t) return "";
  const s = Math.max(0, Date.now() / 1000 - t);
  if (s < 50) return "just now";
  if (s < 3600) return Math.round(s / 60) + " min ago";
  if (s < 86400) return Math.round(s / 3600) + " h ago";
  return Math.round(s / 86400) + " d ago";
}
// Windows starts apps from a Run key and calls it "startup"; macOS uses a login item and
// calls it "Open at Login" in System Settings. Same switch, different words for it.
const onMac = () => !!(st && st.mac);
const startupLabel = () => (onMac() ? "Open at login" : "Start with Windows");
const startupHint = (inst) => (inst ? (onMac() ? "Open it when you log in" : "Start it when you sign in to Windows") : "Install it first");
const startupToast = (on) => (onMac() ? (on ? "will open at login" : "won't open at login") : on ? "will start with Windows" : "won't start with Windows");

let toastT;
function toast(msg, bad = false) {
  const t = $("toast");
  t.textContent = msg;
  t.classList.toggle("bad", bad);
  t.classList.add("show");
  clearTimeout(toastT);
  toastT = setTimeout(() => t.classList.remove("show"), 3600);
}
const app = (id) => st?.apps.find((a) => a.id === id);
const icon = (id) => `assets/apps/${id}.png`;

// ───────────── status ─────────────
async function load() {
  st = await invoke("get_status");
  renderHeader();
  renderCards();
  if ($("v-arrange").classList.contains("on")) renderArrange();
}

function renderHeader() {
  const n = st.apps.filter((a) => a.installed).length;
  const up = st.apps.filter((a) => a.update).length;
  $("checked").textContent = st.checking
    ? "Checking GitHub for new releases…"
    : `${n} of ${st.apps.length} installed${up ? ` · ${up} update${up > 1 ? "s" : ""} ready` : ""}${st.checked ? ` · checked ${ago(st.checked)}` : ""}`;
  $("refresh").disabled = st.checking;
  $("desktop-links").checked = st.desktop_links;
  // macOS puts nothing on the desktop, so the installer never makes a shortcut there and
  // this switch would save a preference that never does anything.
  $("desktop-links").closest("label").classList.toggle("hidden", onMac());
  const missing = st.apps.filter((a) => !a.installed && a.latest && !a.busy);
  const updates = st.apps.filter((a) => a.update && !a.busy);
  $("install-all").classList.toggle("hidden", missing.length < 2);
  $("install-all").textContent = `Install all (${missing.length})`;
  $("update-all").classList.toggle("hidden", updates.length < 2);
  $("update-all").textContent = `Update all (${updates.length})`;
}

const STAGE = {
  queued: "Waiting…",
  check: "Checking the release…",
  download: "Downloading",
  install: "Installing…",
  open: "Opening…",
  close: "Closing the app…",
  remove: "Removing…",
};

function progHtml(a) {
  const b = a.busy;
  const pct = b.total ? Math.min(100, (b.got / b.total) * 100) : 0;
  const det = b.stage === "download" && b.total;
  const right = det ? `${mb(b.got)} / ${mb(b.total)}` : "";
  return `<div class="prog ${b.op === "uninstall" ? "un" : ""}">
    <div class="p-txt"><span>${esc(STAGE[b.stage] || b.stage)}</span><span>${right}</span></div>
    <div class="p-bar ${det ? "" : "indet"}"><i style="width:${pct.toFixed(1)}%"></i></div>
  </div>`;
}

function verHtml(a) {
  const l = a.latest;
  if (a.installed) {
    let s = `<b>v${esc(a.installed.version)}</b> installed`;
    if (a.update && l) s += ` · <span class="up">${l.version !== a.installed.version ? `v${esc(l.version)} available` : "new build available"}</span>`;
    else if (l) s += " · up to date";
    return s;
  }
  if (l) return `v${esc(l.version)} · ${mb(l.size)} download`;
  if (a.latest_error) return `<span class="err">${esc(a.latest_error)}</span>`;
  return "checking…";
}

function cardHtml(a) {
  const inst = !!a.installed;
  let acts = "";
  if (!a.busy) {
    if (!inst) {
      acts += `<button class="btn pad primary" data-act="install" ${a.latest ? "" : "disabled"}>⤓ Install</button>`;
    } else {
      acts += `<button class="btn pad primary" data-act="open" title="${a.running ? "Bring it to the front" : "Start it"}">${a.running ? "▸ Show" : "▸ Open"}</button>`;
      if (a.update) acts += `<button class="btn pad" data-act="install" style="color:var(--amber)">⟳ Update</button>`;
      if (a.running) acts += `<button class="btn sm" data-act="close" title="Quit the app">Close</button>`;
      acts += `<button class="btn sm danger ${armed[a.id] ? "armed" : ""}" data-act="uninstall">${armed[a.id] ? "Confirm?" : "Uninstall"}</button>`;
    }
    acts += `<label class="switch-row" title="${esc(startupHint(inst))}"><span class="switch"><input type="checkbox" data-act="startup" ${a.startup ? "checked" : ""} ${inst ? "" : "disabled"} /><i></i></span>${esc(startupLabel())}</label>`;
  }
  const chips = [];
  if (a.running) chips.push(`<span class="chip k-green"><span class="dot k-green"></span> ${a.visible ? "running" : "in tray"}</span>`);
  if (a.update && !a.busy) chips.push(`<span class="chip k-amber">update</span>`);
  return `<div class="box card ${inst ? "inst" : ""} ${a.running ? "run" : ""}" data-id="${a.id}">
    <div class="c-top">
      <img class="c-icon" src="${icon(a.id)}" alt="" />
      <div class="grow">
        <div class="c-name">${esc(a.name)} ${chips.join("")}</div>
        <div class="c-tag">${esc(a.tagline)}</div>
      </div>
    </div>
    <div class="c-ver">${verHtml(a)}</div>
    ${a.busy ? progHtml(a) : ""}
    ${a.error && !a.busy ? `<div class="c-err">✖ ${esc(a.error)}</div>` : ""}
    <div class="c-acts">${acts}</div>
  </div>`;
}

let lastCards = "";
function renderCards() {
  const html = st.apps.map(cardHtml).join("");
  if (html === lastCards) return;
  lastCards = html;
  $("cards").innerHTML = html;
}

$("cards").addEventListener("click", async (e) => {
  const b = e.target.closest("[data-act]");
  if (!b || b.tagName === "INPUT") return;
  const id = b.closest(".card").dataset.id;
  const a = app(id);
  const act = b.dataset.act;
  try {
    if (act === "install") await invoke("install_app", { id });
    else if (act === "open") await invoke("open_app", { id });
    else if (act === "close") await invoke("close_app", { id });
    else if (act === "uninstall") {
      if (!armed[id]) {
        armed[id] = setTimeout(() => { delete armed[id]; renderCards(); }, 3500);
        lastCards = "";
        renderCards();
        return;
      }
      clearTimeout(armed[id]);
      delete armed[id];
      await invoke("uninstall_app", { id });
    }
  } catch (err) {
    toast(`${a?.name}: ${err}`, true);
  }
  load();
});

$("cards").addEventListener("change", async (e) => {
  const i = e.target.closest("input[data-act=startup]");
  if (!i) return;
  const id = i.closest(".card").dataset.id;
  try {
    await invoke("set_startup", { id, on: i.checked });
    toast(`${app(id).name} ${startupToast(i.checked)}`);
  } catch (err) {
    toast(String(err), true);
  }
  load();
});

$("install-all").onclick = async () => {
  for (const a of st.apps.filter((a) => !a.installed && a.latest && !a.busy)) await invoke("install_app", { id: a.id }).catch((e) => toast(String(e), true));
  load();
};
$("update-all").onclick = async () => {
  for (const a of st.apps.filter((a) => a.update && !a.busy)) await invoke("install_app", { id: a.id }).catch((e) => toast(String(e), true));
  load();
};
$("refresh").onclick = () => invoke("refresh", { force: true });
$("desktop-links").onchange = (e) => invoke("set_desktop_links", { on: e.target.checked });

listen("status", load);
listen("progress", (e) => {
  const p = e.payload;
  const a = app(p.id);
  if (!a) return;
  a.busy = { op: p.op, stage: p.stage, got: p.got, total: p.total };
  const card = document.querySelector(`.card[data-id="${p.id}"]`);
  const old = card?.querySelector(".prog");
  if (old) {
    old.outerHTML = progHtml(a);
    lastCards = "";
  } else {
    lastCards = "";
    renderCards();
  }
});

// ───────────── tabs ─────────────
for (const b of $("tabs").querySelectorAll("button")) {
  b.onclick = () => {
    for (const x of $("tabs").querySelectorAll("button")) x.classList.toggle("on", x === b);
    for (const v of ["apps", "arrange"]) $("v-" + v).classList.toggle("on", v === b.dataset.tab);
    if (b.dataset.tab === "arrange") {
      draft = null;
      renderArrange();
    }
  };
}

// ───────────── arrange ─────────────
function freshDraft() {
  return { stack: [...st.stack], cap_right: st.cap_right, clip_anchor: st.clip_anchor };
}
const same = (x, y) => JSON.stringify(x) === JSON.stringify(y);

async function renderArrange() {
  if (!st) return;
  if (!draft) draft = freshDraft();
  layout = await invoke("get_layout");
  // macOS won't let one app move another's windows without this; elsewhere it is always true.
  canArrange = await invoke("arrange_allowed");
  renderScreen();
  renderPanels();
  renderWins();
}

function kindOf(e) {
  if (e.app === "neontools") return "self";
  if (e.kind === "window") return "window";
  if (e.kind === "edge" && e.edge === "corner") return "corner";
  return "edge";
}

function renderScreen() {
  const area = $("screen-area");
  if (!layout) {
    area.innerHTML = "";
    return;
  }
  const [mx, my, mw, mh] = layout.monitor;
  const box = $("screen").getBoundingClientRect();
  const k = Math.min((box.width - 4) / mw, (box.height - 4) / mh);
  area.style.width = mw * k + "px";
  area.style.height = mh * k + "px";
  const R = (r) => `left:${(r[0] - mx) * k}px;top:${(r[1] - my) * k}px;width:${r[2] * k}px;height:${r[3] * k}px`;
  const [, wy, , wh] = layout.work;
  const parts = [];
  const tbTop = wy + wh - my;
  if (tbTop < mh) parts.push(`<div class="taskbar" style="top:${tbTop * k}px;height:${(mh - tbTop) * k}px"></div>`);
  parts.push(`<div class="win free" style="${R(layout.free)}"><span>FREE</span></div>`);
  const order = { self: 0, window: 1, edge: 2, corner: 3 };
  const es = [...layout.entries].sort((a, b) => order[kindOf(a)] - order[kindOf(b)]);
  for (const e of es) {
    const tall = e.rect[3] > e.rect[2] * 1.6;
    const label = e.name.replace(/^NEON/, "");
    parts.push(`<div class="win k-${kindOf(e)} ${tall ? "tall" : ""} ${e.visible ? "" : "hid"}" style="${R(e.rect)}" title="${esc(e.name)}${e.visible ? "" : " (hidden)"}"><span>${esc(label)}</span></div>`);
  }
  area.innerHTML = parts.join("");
  const n = layout.entries.filter((e) => e.app !== "neontools").length;
  $("screen-sub").textContent = n ? `${n} Neon app${n > 1 ? "s" : ""} on this screen` : "No other Neon apps are open on this screen";
}

function renderPanels() {
  const capCorner = draft.cap_right;
  const items = draft.stack.map((id, i) => {
    const a = app(id);
    const off = (id === "neoncap" && !capCorner) || !a?.installed;
    const pos = i === 0 ? "BOTTOM" : i === draft.stack.length - 1 ? "TOP" : "";
    return `<div class="st-item ${off ? "off" : ""}" data-id="${id}">
      <img src="${icon(id)}" alt="" /> ${esc(a?.name || id)}
      <span class="pos">${off ? (a?.installed ? "ON THE LEFT EDGE" : "NOT INSTALLED") : pos}</span>
      <button class="x" data-mv="1" title="Move up" ${i === draft.stack.length - 1 ? "disabled" : ""}>▲</button>
      <button class="x" data-mv="-1" title="Move down" ${i === 0 ? "disabled" : ""}>▼</button>
    </div>`;
  });
  $("stack").innerHTML = items.join("");
  for (const b of $("cap-side").querySelectorAll("button")) b.classList.toggle("on", (b.dataset.v === "corner") === draft.cap_right);
  for (const b of $("clip-anchor").querySelectorAll("button")) b.classList.toggle("on", b.dataset.v === draft.clip_anchor);
  const dirty = !same(draft, freshDraft());
  $("panels-apply").disabled = !dirty;
  const running = ["neoncap", "neonremember", "neonclipboard"].filter((id) => app(id)?.running).map((id) => app(id).name);
  $("panels-msg").textContent = dirty ? (running.length ? `Running panels restart to move (${running.join(", ")}).` : "Takes effect the next time they open.") : "";
}

$("stack").addEventListener("click", (e) => {
  const b = e.target.closest("[data-mv]");
  if (!b) return;
  const id = b.closest(".st-item").dataset.id;
  const i = draft.stack.indexOf(id);
  const j = i + +b.dataset.mv;
  if (j < 0 || j >= draft.stack.length) return;
  [draft.stack[i], draft.stack[j]] = [draft.stack[j], draft.stack[i]];
  renderPanels();
});
$("cap-side").onclick = (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  draft.cap_right = b.dataset.v === "corner";
  renderPanels();
};
$("clip-anchor").onclick = (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  draft.clip_anchor = b.dataset.v;
  renderPanels();
};
$("panels-apply").onclick = async () => {
  $("panels-apply").disabled = true;
  $("panels-msg").textContent = "Applying…";
  try {
    const restarted = await invoke("set_panels", { panels: draft });
    toast(restarted.length ? `Moved: ${restarted.join(", ")}` : "Saved. The panels use it the next time they open.");
  } catch (err) {
    toast(String(err), true);
  }
  st = await invoke("get_status");
  draft = freshDraft();
  renderArrange();
};

const BIG = ["neontasks", "neonworkspace", "neondisk"];
function renderWins() {
  const rows = BIG.map((id) => {
    const a = app(id);
    if (!a?.installed) return "";
    const e = layout?.entries.find((x) => x.app === id);
    const open = e && e.visible;
    return `<div class="w-item" data-id="${id}">
      <img src="${icon(id)}" alt="" /><span class="grow">${esc(a.name)}${e && !e.visible ? ' <span class="dim small">in tray</span>' : ""}</span>
      ${open
        ? `<button class="btn sm" data-mode="left">◧ Left</button><button class="btn sm" data-mode="right">◨ Right</button><button class="btn sm" data-mode="fill">▣ Fill</button>`
        : `<button class="btn sm" data-open="1">▸ Open</button>`}
    </div>`;
  }).join("");
  const gate = canArrange
    ? ""
    : `<div class="w-gate"><span class="grow">NEONTOOLS needs Accessibility permission to move other apps’ windows.</span><button class="btn sm" data-grant="1">Grant…</button></div>`;
  $("wins").innerHTML = gate + (rows || `<div class="w-empty">Install NEONTASKS, NEONWORKSPACE or NEONDISK to arrange big windows.</div>`);
  const openN = BIG.filter((id) => layout?.entries.find((x) => x.app === id && x.visible)).length;
  $("tile").disabled = openN < 2 || !canArrange;
  $("tile").title = openN < 2 ? "Open two or more big windows first" : "Put every open big window side by side in the free space";
}

$("wins").addEventListener("click", async (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.grant) {
    await invoke("request_arrange_permission");
    // The prompt is answered in System Settings, so poll briefly rather than asking once.
    for (let i = 0; i < 20 && !(await invoke("arrange_allowed")); i++) await new Promise((r) => setTimeout(r, 1000));
    renderArrange();
    return;
  }
  const item = b.closest(".w-item");
  if (!item) return;
  const id = item.dataset.id;
  try {
    if (b.dataset.open) await invoke("open_app", { id });
    else await invoke("arrange_windows", { mode: b.dataset.mode, ids: [id] });
  } catch (err) {
    toast(String(err), true);
  }
  setTimeout(renderArrange, 500);
});
$("tile").onclick = async () => {
  try {
    const n = await invoke("arrange_windows", { mode: "tile", ids: [] });
    toast(`${n} windows side by side`);
  } catch (err) {
    toast(String(err), true);
  }
  setTimeout(renderArrange, 500);
};

// ───────────── window ─────────────
$("w-min").onclick = () => win.minimize();
$("w-max").onclick = () => invoke("toggle_max");
$("w-close").onclick = () => invoke("quit");
addEventListener("resize", () => layout && renderScreen());

load();
setInterval(async () => {
  st = await invoke("get_status");
  renderHeader();
  renderCards();
  if ($("v-arrange").classList.contains("on")) {
    layout = await invoke("get_layout");
    renderScreen();
    renderWins();
    renderPanels();
  }
}, 1500);
