// ---------------------------------------------------------------- themes
function setTheme(name) {
  document.body.dataset.theme = name;
  localStorage.setItem("theme", name);
}
const THEMES = ["win98", "wood", "portable", "hifi", "dark"];
setTheme(THEMES.includes(localStorage.getItem("theme")) ? localStorage.getItem("theme") : "win98");

const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const collapsed = {};
let sortKey = "n", sortDir = 1;          // click a column header to sort; again to reverse
const STATUS_ORDER = { Downloading: 0, Searching: 1, Queued: 2, Failed: 3, Cancelled: 4, Skipped: 5, Done: 6 };
const SORTERS = {
  n: (i) => i.n, artist: (i) => i.artist.toLowerCase(), title: (i) => i.title.toLowerCase(),
  source: (i) => i.source, quality: (i) => i.quality, size: (i) => i.size || 0,
  status: (i) => STATUS_ORDER[i.status] ?? 9, progress: (i) => i.progress, speed: (i) => i.speed || 0,
  eta: (i) => (i.eta == null ? Infinity : i.eta), playlist: (i) => (i.playlist || "").toLowerCase(),
};
let singleList = localStorage.getItem("singleList") === "1";
function toggleSingle() {
  singleList = !singleList;
  localStorage.setItem("singleList", singleList ? "1" : "");
  refresh();
}
function sortItems(items) {
  const f = SORTERS[sortKey] || SORTERS.n;
  return items.slice().sort((a, b) => {
    const x = f(a), y = f(b);
    return (x < y ? -1 : x > y ? 1 : a.n - b.n) * sortDir;
  });
}
function sortBy(key) {
  if (sortKey === key) sortDir = -sortDir; else { sortKey = key; sortDir = 1; }
  refresh();
}
function th(key, label, cls = "") {
  const arrow = sortKey === key ? (sortDir > 0 ? " &#9650;" : " &#9660;") : "";
  return `<th class="${cls} sortable" onclick="sortBy('${key}')">${label}${arrow}</th>`;
}
let ready = false;

function api(name, ...args) {
  if (!window.pywebview || !window.pywebview.api) return Promise.resolve(null);
  return window.pywebview.api[name](...args);
}

function tab(name) {
  document.querySelectorAll("[role=tab]").forEach((t) => t.setAttribute("aria-selected", t.dataset.tab === name));
  document.querySelectorAll(".tab-pane").forEach((p) => (p.hidden = p.id !== "tab-" + name));
  if (name === "settings") loadSettings();
  if (name === "history") loadHistory();
  if (name === "playlists" && !$("my-spotify").dataset.loaded) mySpotify();
  if (name === "discover" && !window._disc) api("discover_cached").then(renderDiscover);
  if (name === "library") api("get_settings").then((st) => st && ($("s-ipod_delete_extra").checked = !!st.ipod_delete_extra));
  if (name === "downloads" || name === "log") refresh();
}
document.querySelectorAll("[role=tab]").forEach((t) => (t.onclick = () => tab(t.dataset.tab)));

function fmtSize(b) {
  if (!b) return "";
  if (b < 1024 * 1024) return (b / 1024).toFixed(0) + " KB";
  return (b / 1048576).toFixed(1) + " MB";
}
function fmtSpeed(b) {
  if (!b) return "";
  return b < 1048576 ? (b / 1024).toFixed(0) + " KB/s" : (b / 1048576).toFixed(1) + " MB/s";
}
function fmtEta(s) {
  if (s == null || !isFinite(s)) return "";
  s = Math.round(s);
  return s >= 3600 ? Math.floor(s / 3600) + "h " + Math.floor((s % 3600) / 60) + "m" : Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
}
// ---------------------------------------------------------------- downloads
async function go() {
  const url = $("url").value.trim();
  if (!url) return;
  $("url").value = "";
  await api("add", url);
  tab("downloads");
  refresh();
}
$("go").onclick = go;
$("url").addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });

// Rendering: the list is only rebuilt when its shape changes (songs added/removed, sorting, folding).
// Otherwise only the rows and playlist headers whose text changed are swapped, which keeps CPU low.
const HEAD_COLS = () => `${th("n", "#", "c-n")}${th("artist", "Artist", "c-ar")}${th("title", "Title", "c-ti")}`;
const TAIL_COLS = () => `${th("source", "Source", "c-src")}${th("quality", "Quality", "c-q")}${th("size", "Size", "c-size")}${th("status", "Status", "c-st")}${th("progress", "Progress", "c-bar")}${th("speed", "Speed", "c-spd")}${th("eta", "Time left", "c-eta")}<th class="c-act"></th>`;
let shownShape = "", shownParts = {};

function renderJobs(jobs) {
  const box = $("jobs");
  $("single-btn").textContent = singleList ? "Group by playlist" : "Show as one list";
  if (!jobs.length) {
    if (shownShape !== "empty") box.innerHTML = '<div class="empty">No downloads yet.<br><br>Paste a Spotify or YouTube Music link above and click Download.</div>';
    shownShape = "empty";
    return;
  }
  const parts = {};            // element id -> html
  let shape, html;
  if (singleList) {
    const all = sortItems(jobs.flatMap((j) => j.items.map((i) => Object.assign({}, i, { playlist: j.name }))));
    all.forEach((i) => (parts["r" + i.id] = rowHtml(i, true)));
    shape = "one|" + sortKey + sortDir + "|" + all.map((i) => i.id).join(",");
    html = () => `<table class="list single"><thead><tr>${HEAD_COLS()}${th("playlist", "Playlist", "c-pl")}${TAIL_COLS()}</tr></thead><tbody>${all.map((i) => parts["r" + i.id]).join("")}</tbody></table>`;
  } else {
    const blocks = jobs.map((j) => {
      parts["h" + j.id] = headHtml(j);
      const items = collapsed[j.id] ? [] : sortItems(j.items);
      items.forEach((i) => (parts["r" + i.id] = rowHtml(i, false)));
      return { j, items };
    });
    shape = "grp|" + sortKey + sortDir + "|" + blocks.map((b) => b.j.id + (b.j.error ? "e" : "") + ":" + b.items.map((i) => i.id).join(",")).join("|");
    html = () => blocks.map(({ j, items }) => `<div class="job">${parts["h" + j.id]}
      ${j.error ? `<div class="err">${esc(j.error)}</div>` : ""}
      ${items.length ? `<table class="list"><thead><tr>${HEAD_COLS()}${TAIL_COLS()}</tr></thead><tbody>${items.map((i) => parts["r" + i.id]).join("")}</tbody></table>` : ""}
    </div>`).join("");
  }
  if (shape !== shownShape) {
    const scroll = box.scrollTop;
    box.innerHTML = html();
    box.scrollTop = scroll;
  } else {
    for (const id in parts) {
      if (parts[id] !== shownParts[id]) {
        const el = document.getElementById(id);
        if (el) el.outerHTML = parts[id];
      }
    }
  }
  shownShape = shape;
  shownParts = parts;
}

function headHtml(j) {
  const n = j.items.length;
  const done = (j.counts.Done || 0) + (j.counts.Skipped || 0);
  const failed = j.counts.Failed || 0;
  const active = n - done - failed - (j.counts.Cancelled || 0);
  const pct = n ? Math.round(((done + failed) / n) * 100) : 0;
  const counts = j.error ? "" : j.waiting ? `<span class="hint">waiting in queue (${n} songs)</span>` : j.report ? `<span class="${failed ? "bad" : "good"}">${esc(j.report)}</span>`
    : n ? `${done}/${n} done${failed ? `, <span class="bad">${failed} failed</span>` : ""}` : "reading...";
  return `<div class="job-head" id="h${j.id}">
        <button class="small" onclick="collapsed[${j.id}]=!collapsed[${j.id}];refresh()">${collapsed[j.id] ? "+" : "&minus;"}</button>
        <span class="name" title="${esc(j.url)}">${esc(j.name)}${j.kind ? ` <span class="hint">(${esc(j.source)} ${esc(j.kind)})</span>` : ""}</span>
        <span class="counts">${counts}</span>
        ${n ? `<div class="progress job-bar"><div style="width:${pct}%"></div></div>` : ""}
        ${j.folder ? `<button class="small" onclick="api('open_folder', ${esc(JSON.stringify(j.folder))})">Open folder</button>` : ""}
        ${(failed || j.counts.Cancelled) && !active ? `<button class="small" onclick="api('retry', ${j.id}).then(refresh)">Retry failed/skipped</button>` : ""}
        ${active && !j.cancelled ? `<button class="small" onclick="api('pause', ${j.id}, ${!j.paused}).then(refresh)">${j.paused ? "Resume" : "Pause"}</button>` : ""}
        ${active && !j.cancelled ? `<button class="small" onclick="api('cancel', ${j.id}).then(refresh)">Stop</button>` : ""}
        <button class="small" title="Stop and remove from the list (downloaded files are kept)" onclick="api('remove', ${j.id}).then(refresh)">Remove</button>
      </div>`;
}

function rowHtml(i, withPlaylist) {
  return `
      <tr id="r${i.id}" title="${esc(i.message || i.file)}" ondblclick="api('show_file', ${esc(JSON.stringify(i.file))})">
        <td class="c-n">${i.n}</td><td>${esc(i.artist)}</td><td>${esc(i.title)}</td>${withPlaylist ? `<td class="c-pl">${esc(i.playlist)}</td>` : ""}
        <td class="c-src">${esc(i.source)}</td>
        <td class="c-q" title="${esc(i.quality)}">${esc(i.quality)}</td>
        <td class="c-size">${fmtSize(i.size)}</td>
        <td class="c-st st-${i.status}">${esc(i.status === "Downloading" || i.status === "Searching" ? i.message || i.status : i.status === "Failed" ? "Failed: " + i.message : i.status)}</td>
        <td class="c-bar">${i.status === "Downloading" || i.status === "Done" || i.status === "Skipped" ? `<div class="progress"><div style="width:${Math.round(i.progress * 100)}%"></div></div>` : ""}</td>
        <td class="c-spd">${fmtSpeed(i.speed)}</td>
        <td class="c-eta">${fmtEta(i.eta)}</td>
        <td class="c-act">${["Done", "Skipped", "Cancelled"].includes(i.status) ? "" : `<button class="tiny" title="Skip this song" onclick="event.stopPropagation();api('skip_item', ${i.id}).then(refresh)">Skip</button>`}<button class="tiny" title="Remove this song from the list and the playlist" onclick="event.stopPropagation();api('remove_item', ${i.id}).then(refresh)">&#10005;</button></td>
      </tr>`;
}

let logSeen = 0, logLines = [];
let maxSpeed = 1;
let busyNow = false;
async function refresh() {
  const s = await api("status", logSeen);
  if (!s) return;
  if (!$("tab-downloads").hidden) renderJobs(s.jobs);
  else shownShape = "";                       // rebuild when the tab is shown again
  $("sb-slsk").textContent = "Soulseek: " + s.soulseek;
  let total = 0, done = 0, busy = 0;
  s.jobs.forEach((j) => j.items.forEach((i) => {
    total++;
    if (i.status === "Done" || i.status === "Skipped") done++;
    if (i.status === "Downloading" || i.status === "Searching") busy++;
  }));
  $("sb-main").textContent = total ? `${done} of ${total} songs done, ${busy} in progress` : "Ready";
  busyNow = busy > 0 || (s.speed || 0) > 0;
  maxSpeed = Math.max(maxSpeed * 0.999, s.speed || 0, 1);
  $("sb-speed-text").textContent = s.paused ? "Paused" : s.speed ? fmtSpeed(s.speed) : "Idle";
  $("pause-all").textContent = s.paused ? "Resume all" : "Pause all";
  $("pause-all").dataset.on = s.paused ? "1" : "";
  $("sb-speed-bar").style.width = Math.round(((s.speed || 0) / maxSpeed) * 100) + "%";
  if (s.log.length) {                          // only new log lines come over
    logLines = logLines.concat(s.log).slice(-500);
    logSeen = s.log_total;
  }
  const pre = $("log");
  const sel = window.getSelection();
  const selecting = sel && !sel.isCollapsed && pre.contains(sel.anchorNode);   // don't wipe a selection
  if (!$("tab-log").hidden && !selecting && pre.dataset.n != logSeen) {
    const atBottom = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 5;
    pre.textContent = logLines.join("\n");
    pre.dataset.n = logSeen;
    if (atBottom) pre.scrollTop = pre.scrollHeight;
  }
}

// Poll faster while something is downloading, slower when idle, rarely when the window is hidden.
async function pollLoop() {
  try { await refresh(); } catch (e) {}
  setTimeout(pollLoop, document.hidden ? 5000 : busyNow ? 1000 : 2500);
}

// ---------------------------------------------------------------- history
async function loadHistory() {
  const h = await api("history");
  if (!h) return;
  $("upgrade-btn").textContent = `Upgrade MP3s to FLAC (${h.upgradable})`;
  $("upgrade-mp3-btn").textContent = `Upgrade to real 320 kbps MP3s (${h.upgradable_mp3})`;
  if (!h.entries.length) {
    $("history").innerHTML = '<div class="empty">Finished downloads will be listed here. Add playlists in the Playlists tab.</div>';
    return;
  }
  $("history").innerHTML = `<table class="list"><thead><tr><th>Name</th><th style="width:90px">Type</th>
    <th style="width:120px">Last run</th><th style="width:200px">Result</th><th style="width:290px"></th></tr></thead><tbody>` +
    h.entries.map((e) => {
      const miss = e.missing.length;
      const res = (e.running ? '<span class="hint">not finished:</span> ' : "") + `${e.ok} of ${e.total} OK` + (miss ? `, <span class="st-Failed">${miss} missing</span>` : "");
      const url = esc(JSON.stringify(e.url));
      const sync = e.kind === "playlist" || e.kind === "album";
      return `<tr title="${esc(miss ? "Missing: " + e.missing.join("; ") : e.url)}">
        <td>${esc(e.name)}</td><td>${esc(e.source)} ${esc(e.kind)}</td><td>${esc(e.when)}</td><td>${res}</td>
        <td style="text-align:right">
          <button class="small" onclick="api('sync', ${url}).then(() => tab('downloads'))">${sync ? "Sync / retry missing" : "Retry"}</button>
          ${e.playlist ? `<button class="small" onclick="api('open_file', ${esc(JSON.stringify(e.playlist))})">Playlist</button>` : ""}
          <button class="small" onclick="api('history_remove', ${url}).then(loadHistory)">Forget</button>
        </td></tr>`;
    }).join("") + "</tbody></table>";
}

async function syncAll() {
  const n = await api("sync_all");
  if (!n) {
    alert("There are no saved playlists to sync yet. A playlist or album is saved in the History tab once its link has been read.");
    tab("history");
    return;
  }
  tab("downloads");
  $("sb-main").textContent = `Syncing ${n} saved playlist(s): songs you already have are skipped, only new or missing ones download.`;
}

async function upgrade(mode) {
  const n = await api("start_upgrade", mode);
  $("sb-main").textContent = n ? `Looking for better versions of ${n} MP3(s)...` : "No MP3s to upgrade.";
  tab("downloads");
}

// ---------------------------------------------------------------- settings
const FIELDS = ["output_dir", "quality_pref", "slsk_max_connections", "slsk_new_per_second", "wishlist_days", "smart_playlists", "follow_enabled", "follow_artists", "auto_sync_hours", "replaygain", "lyrics", "slsk_min_mp3_kbps", "flac_to_mp3", "flac_mp3_kbps", "write_playlists", "playlist_dir", "sync_on_start", "use_soulseek", "use_youtube", "use_frostwire", "parallel_downloads", "youtube_parallel", "youtube_mp3_kbps", "max_download_kbps", "slsk_start_seconds", "slsk_max_queued",
  "slsk_username", "slsk_password", "slsk_listen_port", "slsk_share_downloads", "slsk_upload_kbps", "slsk_upload_slots", "slsk_min_speed_kbps", "spotify_client_id", "spotify_client_secret",
  "aria2c_path", "ffmpeg_path", "telluride_path"];

async function loadSettings() {
  const s = await api("get_settings");
  if (!s) return;
  for (const k of FIELDS) {
    const el = $("s-" + k);
    if (!el) continue;
    if (el.type === "checkbox") el.checked = !!s[k];
    else if (el.type === "password") { el.value = ""; el.placeholder = s[k + "_set"] ? "(saved - type to change)" : ""; }
    else el.value = s[k] ?? "";
  }
  $("sp-state").textContent = s._spotify_logged_in ? "Logged in." : s.spotify_client_id ? "Not logged in." : "";
  const f = s._found;
  $("helpers-row").hidden = !!(f.ffmpeg && f.deno);
  if (!(f.ffmpeg && f.deno) && !sessionStorage.helpersAsked) { sessionStorage.helpersAsked = 1; setTimeout(() => tab("settings"), 500); }
  $("found").innerHTML = `Found: aria2c ${f.aria2c ? "&#10003;" : "&#10007; missing"} &nbsp; ffmpeg ${f.ffmpeg ? "&#10003;" : "&#10007; missing"} &nbsp; FrostWire ${f.telluride ? "&#10003;" : "&#10007; missing"} &nbsp; Deno (YouTube helper) ${f.deno ? "&#10003;" : "&#10007; missing"}`;
}

function collect() {
  const v = {};
  for (const k of FIELDS) {
    const el = $("s-" + k);
    if (!el) continue;
    v[k] = el.type === "checkbox" ? el.checked : el.type === "number" ? Number(el.value) : el.value.trim();
  }
  return v;
}

async function saveSettings() {
  await api("save_settings", collect());
  await loadSettings();
  $("sb-main").textContent = "Settings saved.";
}

async function browse() {
  const p = await api("browse_folder");
  if (p) $("s-output_dir").value = p;
}

async function slskConnect() {
  await api("save_settings", collect());
  $("slsk-state").textContent = "Connecting...";
  const r = await api("slsk_connect");
  $("slsk-state").textContent = r ? r.status : "";
  loadSettings();
}

async function spotifyLogin() {
  await api("save_settings", collect());
  $("sp-state").textContent = "Finish the login in your web browser...";
  const r = await api("spotify_login");
  $("sp-state").textContent = r && r.ok ? "Logged in." : "Login failed: " + (r && r.error);
}

// ---------------------------------------------------------------- resize grip (frameless window)
(() => {
  let start = null;
  $("grip").addEventListener("mousedown", (e) => {
    start = { x: e.screenX, y: e.screenY, w: window.outerWidth, h: window.outerHeight };
    e.preventDefault();
  });
  let pending = false;
  window.addEventListener("mousemove", (e) => {
    if (!start || pending) return;
    pending = true;
    api("resize", start.w + e.screenX - start.x, start.h + e.screenY - start.y).finally(() => (pending = false));
  });
  window.addEventListener("mouseup", () => (start = null));
})();

window.addEventListener("pywebviewready", () => {
  ready = true;
  refresh();
  pollLoop();
});
renderJobs([]);

async function copyLog(btn) {
  const r = await api("copy_log");
  btn.textContent = r && r.ok ? "Copied!" : "Copy failed";
  setTimeout(() => (btn.textContent = "Copy log"), 1500);
}

// ---------------------------------------------------------------- resizable columns
// Drag the right edge of a column header. Widths are kept (per column) between restarts.
const colWidths = JSON.parse(localStorage.getItem("colWidths") || "{}");
function applyColWidths() {
  let st = document.getElementById("col-widths");
  if (!st) { st = document.createElement("style"); st.id = "col-widths"; document.head.appendChild(st); }
  st.textContent = Object.entries(colWidths).map(([c, w]) => `table.list .${c} { width: ${w}px; }`).join(" ");
}
applyColWidths();
let colDrag = null;
document.addEventListener("mousedown", (e) => {
  const th = e.target.closest("table.list th");
  if (!th) return;
  const r = th.getBoundingClientRect();
  const cls = [...th.classList].find((c) => c.startsWith("c-"));
  if (!cls || e.clientX < r.right - 6) return;
  colDrag = { cls, x: e.clientX, w: r.width };
  e.preventDefault(); e.stopPropagation();
}, true);
document.addEventListener("mousemove", (e) => {
  const th = e.target.closest && e.target.closest("table.list th");
  if (th) { const r = th.getBoundingClientRect(); th.style.cursor = e.clientX >= r.right - 6 ? "col-resize" : ""; }
  if (!colDrag) return;
  colWidths[colDrag.cls] = Math.max(30, Math.round(colDrag.w + e.clientX - colDrag.x));
  applyColWidths();
});
document.addEventListener("mouseup", () => {
  if (!colDrag) return;
  colDrag = null;
  window._justResized = true;
  setTimeout(() => (window._justResized = false), 50);
  localStorage.setItem("colWidths", JSON.stringify(colWidths));
});
// a click that ends a resize shouldn't also sort the column
document.addEventListener("click", (e) => { if (e.target.closest("table.list th") && window._justResized) e.stopPropagation(); }, true);

// ---------------------------------------------------------------- iPod & library tools
let toolTimer = null;
function watchTool(done) {
  clearInterval(toolTimer);
  $("tool-stop").hidden = false;
  toolTimer = setInterval(async () => {
    const t = await api("tool_status");
    $("tool-state").textContent = t.running ? `${t.name}... ${t.total ? t.done + " of " + t.total : ""}` : "";
    if (!t.running) {
      clearInterval(toolTimer);
      $("tool-stop").hidden = true;
      done(t.result || {});
    }
  }, 1000);
}
async function startTool(method, done) {
  const r = await api(method);
  if (r && r.error) return alert(r.error);
  if (r === false) return alert("Another library task is still running.");
  watchTool(done);
}
// Sync to iPod: first show what's on it and what will be copied, then sync the ticked playlists
async function ipodSync() {
  $("ipod-state").textContent = "Reading the iPod...";
  $("ipod-pick").hidden = true;
  const p = await api("ipod_plan");
  if (!p || p.error) return ($("ipod-state").textContent = (p && p.error) || "Failed");
  ipodPick(p);
}
async function ipodGo() {
  const all = [...document.querySelectorAll("#ipod-pick input.pl")];
  const picked = all.filter((i) => i.checked).map((i) => i.dataset.name);
  const loose = $("pl-loose") ? $("pl-loose").checked : false;
  $("ipod-pick").hidden = true;
  $("ipod-state").textContent = "Syncing...";
  const everything = loose && picked.length === all.length;
  const r0 = await api("ipod_sync", window._ipodDrive, everything ? null : picked, loose);
  if (r0 === false) return ($("ipod-state").textContent = "Another library task is still running. Try again when it's done.");
  if (r0 && r0.error) return ($("ipod-state").textContent = "Failed: " + r0.error);
  ipodWatch();
}
const mmss = (s) => (s >= 3600 ? Math.floor(s / 3600) + ":" + String(Math.floor(s / 60) % 60).padStart(2, "0") : Math.floor(s / 60)) + ":" + String(Math.floor(s % 60)).padStart(2, "0");
function ipodWatch() {
  clearInterval(toolTimer);
  $("ipod-prog").hidden = false;
  $("ipod-cancel").disabled = false; $("ipod-cancel").textContent = "Cancel";
  $("ipod-bar").style.width = "0%";
  $("ipod-now").textContent = "Checking which songs need copying...";
  toolTimer = setInterval(async () => {
    const t = await api("tool_status");
    if (!t) return;
    if (t.running) {
      const el = Date.now() / 1000 - (t.started || Date.now() / 1000);
      const speed = el > 1 ? t.bytes / el : 0;
      const left = speed && t.bytes_total ? (t.bytes_total - t.bytes) / speed : 0;
      if (t.bytes_total) {
        $("ipod-bar").style.width = Math.round((100 * t.bytes) / t.bytes_total) + "%";
        $("ipod-state").textContent = `Syncing: song ${Math.min(t.done + 1, t.total)} of ${t.total}`;
        $("ipod-now").textContent = `${t.current || ""}  |  ${gb(t.bytes)} of ${gb(t.bytes_total)}` +
          (speed ? `  |  ${gb(speed)}/s  |  ${mmss(left)} left` : "");
      } else if (t.total === 0 && t.bytes_total === 0 && t.started) {
        $("ipod-now").textContent = "Writing playlists...";
      }
      return;
    }
    clearInterval(toolTimer);
    $("ipod-prog").hidden = true;
    const r = t.result || {};
    $("ipod-state").textContent = r.error ? "Failed: " + r.error
      : `${r.cancelled ? "Stopped" : "Done"} (${r.drive}): ${r.copied} song(s) copied (${gb(r.bytes || 0)}) in ${mmss(r.seconds || 0)}, ` +
        `${r.kept} already there${r.deleted ? ", " + r.deleted + " removed" : ""}.` + (r.cancelled ? " Nothing half-copied was left behind." : "");
  }, 700);
}
function fixLibrary() {
  startTool("fix_library", (r) => ($("tool-state").textContent = r.error ? "Failed: " + r.error : `Updated ${r.updated} song(s).`));
}
function findDupes() {
  $("dupes").innerHTML = '<div class="empty">Looking...</div>';
  startTool("duplicates", (r) => {
    const g = r.groups || [];
    $("dupes").innerHTML = !g.length ? '<div class="empty">No duplicates found.</div>'
      : `<table class="list"><thead><tr><th>File</th><th style="width:130px">Quality</th><th style="width:70px">Size</th><th style="width:170px"></th></tr></thead><tbody>` +
        g.map((grp) => grp.map((f, n) => `<tr${n === 0 ? ' style="font-weight:bold"' : ""} title="${esc(f.path)}">
          <td>${esc(f.rel)}</td><td>${esc(f.quality)}</td><td class="c-size">${fmtSize(f.size)}</td>
          <td style="text-align:right"><button class="small" onclick="api('show_file', ${esc(JSON.stringify(f.path))})">Show</button>
          <button class="small" onclick="recycleFile(this, ${esc(JSON.stringify(f.path))})">Recycle Bin</button></td></tr>`).join("") +
          '<tr><td colspan="4" style="height:6px"></td></tr>').join("") + "</tbody></table>";
  });
}
async function recycleFile(btn, path) {
  if (!confirm("Move this file to the Recycle Bin?\n\n" + path)) return;
  try { await api("recycle", path); btn.closest("tr").remove(); } catch (e) { alert(e); }
}

// What's on the iPod, per playlist and song; tick what to sync
const gb = (b) => (b >= 1e9 ? (b / 1e9).toFixed(1) + " GB" : Math.round(b / 1e6) + " MB");
const SONG_STATE = { on: "&#10003; on iPod", new: "+ will copy", changed: "&#8635; will update" };
function ipodPick(p) {
  window._ipodDrive = p.drive; window._ipodPlan = p;
  const songList = (rows) => rows.map((r) => `<div class="ip-song ip-${r.state}"><span>${esc(r.folder)} - ${esc(r.name)}</span><span class="hint">${SONG_STATE[r.state]}</span></div>`).join("");
  const line = (id, cls, name, l, checked, extra) => `<div class="ip-pl">
      <div class="row"><input type="checkbox" class="${cls}" id="${id}" data-name="${esc(name)}" data-size="${l.copy_size}" ${checked ? "checked" : ""} onchange="ipodPickSum()">
      <label for="${id}"><b>${esc(name)}</b> <span class="hint">${l.on} of ${l.count} songs on iPod${l.copy ? `, ${l.copy} to copy (${gb(l.copy_size)})` : ""}${extra || ""}</span></label>
      <button class="small" onclick="this.closest('.ip-pl').querySelector('.ip-songs').hidden ^= 1">Songs</button></div>
      <div class="ip-songs" hidden>${songList(l.songs)}</div></div>`;
  $("ipod-state").textContent = `iPod ${p.drive}: ${p.ipod_songs} songs (${gb(p.on_ipod)}), ${gb(p.free)} free.` +
    (p.fits ? "" : ` Everything needs ${gb(p.need)}: untick some playlists.`);
  $("ipod-pick").hidden = false;
  $("ipod-pick").innerHTML = `<div class="sunken" style="max-height:340px;overflow:auto;padding:6px">` +
    p.playlists.map((l, n) => line("pl" + n, "pl", l.name, l, p.fits || l.on_ipod, l.on_ipod ? ", playlist is on iPod" : ", playlist not on iPod yet")).join("") +
    (p.loose.count ? line("pl-loose", "", "Songs not in any playlist", p.loose, p.fits) : "") +
    (p.extra.length ? `<div class="ip-pl"><div class="row"><span><b>Only on the iPod</b> <span class="hint">${p.extra.length} song(s) not in your library
       (${$("s-ipod_delete_extra").checked ? "will be removed" : "kept; turn on removal in the option above"})</span></span>
       <button class="small" onclick="this.closest('.ip-pl').querySelector('.ip-songs').hidden ^= 1">Songs</button></div>
       <div class="ip-songs" hidden>${p.extra.map((e) => `<div class="ip-song"><span>${esc(e)}</span></div>`).join("")}</div></div>` : "") +
    (p.only_on_ipod_playlists.length ? `<div class="hint" style="padding:4px">Playlists only on the iPod: ${p.only_on_ipod_playlists.map(esc).join(", ")}</div>` : "") +
    `</div><div class="row"><button class="default" onclick="ipodGo()">Sync ticked</button>
     <button onclick="document.querySelectorAll('#ipod-pick input[type=checkbox]').forEach(i => i.checked = true); ipodPickSum()">Tick all</button>
     <button onclick="$('ipod-pick').hidden = true; $('ipod-state').textContent = ''">Cancel</button><span id="pick-sum" class="hint"></span></div>`;
  ipodPickSum();
}
function ipodPickSum() {
  const p = window._ipodPlan;
  const todo = new Map();      // a song in several playlists counts once
  document.querySelectorAll("#ipod-pick input:checked").forEach((i) => {
    const l = i.id === "pl-loose" ? p.loose : p.playlists[+i.id.slice(2)];
    if (l) l.songs.forEach((r) => r.state !== "on" && todo.set(r.key, r.size));
  });
  const sum = [...todo.values()].reduce((a, b) => a + b, 0);
  $("pick-sum").textContent = `To copy: ${todo.size} songs, ${gb(sum)} of ${gb(p.free)} free` + (sum > p.free ? " (too much)" : "");
}

// bad file check
function badFiles() {
  $("dupes").innerHTML = '<div class="empty">Checking every song (takes a while for a big library)...</div>';
  startTool("bad_files", (r) => {
    const b = r.bad || [];
    window._bad = b;
    $("dupes").innerHTML = !b.length ? `<div class="empty">All ${r.checked || 0} songs look fine.</div>`
      : `<div class="row"><button onclick="api('redownload', _bad.map(x => x.path)).then(n => alert(n + ' song(s) queued for a fresh copy from Soulseek (see Downloads).'))">Re-download all from Soulseek</button></div>` +
        `<table class="list"><thead><tr><th>File</th><th style="width:300px">Problem</th><th style="width:110px">Quality</th><th style="width:150px"></th></tr></thead><tbody>` +
        b.map((f) => `<tr title="${esc(f.path)}"><td>${esc(f.rel)}</td><td class="st-Failed">${esc(f.problems.join("; "))}</td><td>${esc(f.quality)}</td>
          <td style="text-align:right"><button class="small" onclick="api('show_file', ${esc(JSON.stringify(f.path))})">Show</button>
          <button class="small" onclick="api('redownload', [${esc(JSON.stringify(f.path))}]).then(n => this.textContent = n ? 'Queued' : 'MP3 only')">Re-download</button></td></tr>`).join("") + "</tbody></table>";
  });
}

// discover
function renderDiscover(d) {
  const a = (d && d.artists) || [];
  window._disc = a;
  $("discover").innerHTML = !a.length ? '<div class="empty">Click "Find new music".</div>' : a.map((x, n) => `
    <div class="disc">
      <img src="${esc(x.picture)}" alt="" loading="lazy">
      <div class="grow"><b>${esc(x.name)}</b> <span class="hint">because you like ${esc(x.because.join(", "))}</span>
        ${x.songs.map((s, m) => `<div class="row">${s.preview ? `<button class="tiny" onclick="playPreview(this, ${esc(JSON.stringify(s.preview))})">&#9654;</button>` : ""}
          <span class="grow">${esc(s.title)} <span class="hint">${esc(s.album)}</span></span>
          <button class="tiny" onclick="api('download_songs', ${esc(JSON.stringify(s.artist + " - " + s.title))}, [_disc[${n}].songs[${m}]]).then(() => this.textContent = 'Queued')">Download</button></div>`).join("")}
      </div>
      <button class="small" onclick="api('download_songs', ${esc(JSON.stringify("Discover - " + x.name))}, _disc[${n}].songs).then(() => this.textContent = 'Queued')">Get all ${x.songs.length}</button>
    </div>`).join("");
}
async function discover() {
  $("discover").innerHTML = '<div class="empty">Looking for related artists...</div>';
  const r = await api("discover");
  if (r === false) return alert("Another library task is still running.");
  clearInterval(toolTimer);
  toolTimer = setInterval(async () => {
    const t = await api("tool_status");
    $("disc-state").textContent = t.running ? "Looking for related artists..." : "";
    if (!t.running) { clearInterval(toolTimer); renderDiscover(t.result); }
  }, 1000);
}
function discoverDownloadAll() {
  const songs = (window._disc || []).flatMap((x) => x.songs);
  if (!songs.length) return;
  api("download_songs", "Discover", songs).then(() => tab("downloads"));
}
function playPreview(btn, url) {
  const a = $("preview");
  if (a.dataset.url === url && !a.paused) { a.pause(); btn.innerHTML = "&#9654;"; return; }
  document.querySelectorAll(".disc button.tiny").forEach((b) => { if (b.textContent === "❚❚") b.innerHTML = "&#9654;"; });
  a.src = url; a.dataset.url = url; a.play(); btn.innerHTML = "&#10074;&#10074;";
}

// smart playlists: choose which ones, preview songs
let smartData = [];
async function loadSmart() {
  $("smart").innerHTML = '<span class="hint">Reading your library...</span>';
  smartData = await api("smart_preview");
  $("smart").innerHTML = !smartData.length ? '<span class="hint">None yet (add some songs first).</span>' :
    `<div class="smart-list">${smartData.map((l, n) => `<div class="row"><input type="checkbox" id="sm${n}" ${l.on ? "checked" : ""} onchange="saveSmart()">
      <a href="#" onclick="showSmart(${n});return false">${esc(l.name)}</a> <span class="hint">(${l.count})</span></div>`).join("")}</div>
     <div id="smart-songs" class="sunken smart-songs"><span class="hint">Click a playlist name.</span></div>`;
}
function showSmart(n) {
  const l = smartData[n];
  $("smart-songs").innerHTML = `<b>${esc(l.name)}</b> <span class="hint">${l.count} songs${l.count > l.songs.length ? ", first " + l.songs.length + " shown" : ""}</span>` +
    l.songs.map((s, i) => `<div>${i + 1}. ${esc(s)}</div>`).join("");
}
function saveSmart() {
  const off = smartData.filter((l, n) => !$("sm" + n).checked).map((l) => l.name);
  api("save_settings", { smart_off: off }).then(() => api("smart_playlists"));
}

// Playlists tab: add a playlist directly (it downloads, then stays here for syncing)
async function addPlaylist() {
  const box = $("pl-url");
  const urls = box.value.split(/\s+/).filter(Boolean);
  if (!urls.length) return;
  for (const u of urls) await api("add", u);
  box.value = "";
  tab("downloads");
  setTimeout(mySpotify, 4000);
}
$("pl-url").addEventListener("keydown", (e) => { if (e.key === "Enter") addPlaylist(); });

// Pick from your own Spotify playlists (and Liked Songs)
async function mySpotify() {
  const box = $("my-spotify");
  box.dataset.loaded = "1";
  box.innerHTML = '<span class="hint">Reading your Spotify playlists...</span>';
  const r = await api("spotify_playlists");
  if (r.error) return (box.innerHTML = `<span class="st-Failed">${esc(r.error)}</span>`);
  const h = await api("history");
  const have = new Set(((h && h.entries) || []).map((e) => e.url.split("?")[0]));
  box.innerHTML = `<div class="row"><b>Your Spotify playlists</b><span class="hint">Tick the ones to download. Added ones stay in sync (History: Sync all, or auto-sync in Settings).</span></div>
    <div class="sunken scroll" style="padding:6px">` +
    r.playlists.map((p, n) => {
      const added = have.has(p.url);
      return `<div class="row"><input type="checkbox" id="sp${n}" data-url="${esc(p.url)}" ${added ? "disabled checked" : ""}>
        <label for="sp${n}">${esc(p.name)} <span class="hint">(${p.count} songs${p.mine ? "" : ", by " + esc(p.owner)}${added ? ", already added" : ""})</span></label></div>`;
    }).join("") +
    `</div><div class="row"><button class="default" onclick="addMySpotify()">Add selected</button></div>`;
}
async function addMySpotify() {
  const picks = [...document.querySelectorAll("#my-spotify input:checked:not(:disabled)")].map((i) => i.dataset.url);
  for (const u of picks) await api("add", u);
  if (picks.length) { mySpotify(); tab("downloads"); }
}

async function installHelpers(btn) {
  btn.disabled = true; btn.textContent = "Installing... (a few minutes)";
  const r = await api("install_helpers");
  btn.textContent = r ? r.msg : "Failed"; btn.disabled = false;
  loadSettings();
}
