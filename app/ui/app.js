const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const collapsed = {};
let sortKey = "n", sortDir = 1;          // click a column header to sort; again to reverse
const STATUS_ORDER = { Downloading: 0, Searching: 1, Waiting: 2, Queued: 2, Failed: 3, Cancelled: 4, Skipped: 5, Done: 6 };
const working = (i) => ["Downloading", "Searching", "Waiting"].includes(i.status);
const SORTERS = {
  n: (i) => i.n, order: (i) => i.order ?? (working(i) ? 0 : Infinity), artist: (i) => i.artist.toLowerCase(), title: (i) => i.title.toLowerCase(),
  source: (i) => i.source, quality: (i) => i.quality, size: (i) => i.size || 0,
  status: (i) => STATUS_ORDER[i.status] ?? 9, progress: (i) => i.progress, speed: (i) => i.speed || 0,
  eta: (i) => (i.eta == null ? Infinity : i.eta), playlist: (i) => (i.playlist || "").toLowerCase(),
};
let singleList = localStorage.getItem("singleList") === "1";
function toggleSingle() {
  shownShape = "";
  singleList = !singleList;
  if (window.md98Portable) api("save_settings", {portable_single: singleList});
  else localStorage.setItem("singleList", singleList ? "1" : "");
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
  shownShape = "";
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
  document.body.dataset.tab = name;
  document.querySelectorAll("[role=tab]").forEach((t) => t.setAttribute("aria-selected", t.dataset.tab === name));
  document.querySelectorAll(".tab-pane").forEach((p) => (p.hidden = p.id !== "tab-" + name));
  window.listening?.tabChanged(name);
  if (name === "settings") loadSettings();
  if (name === "history") loadHistory();
  if (name === "playlists" && !$("my-spotify").dataset.loaded) mySpotify();
  if (name === "discover" && !window._disc) api("discover_cached").then(renderDiscover);
  if (name === "library") api("get_settings").then((st) => st && ($("s-ipod_delete_extra").checked = !!st.ipod_delete_extra));
  if (name === "downloads" || name === "log") refresh();
}

document.querySelectorAll("[role=tab]").forEach(t => {
  t.onclick = () => tab(t.dataset.tab);
  t.tabIndex = 0;
  t.onkeydown = e => {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); t.click(); }
  };
});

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
  await api("add", url);
  if ($("url").value.trim() === url) $("url").value = "";
  tab("downloads");
  refresh();
}
$("go").onclick = go;
$("url").addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });

// Rendering: the list is only rebuilt when its shape changes (songs added/removed, sorting, folding).
// Otherwise only the rows and playlist headers whose text changed are swapped, which keeps CPU low.
const HEAD_COLS = () => `${th("n", "#", "c-n")}${th("order", "Order", "c-ord")}${th("artist", "Artist", "c-ar")}${th("title", "Title", "c-ti")}`;
const TAIL_COLS = () => `${th("source", "Source", "c-src")}${th("quality", "Quality", "c-q")}${th("size", "Size", "c-size")}${th("status", "Status", "c-st")}${th("progress", "Progress", "c-bar")}${th("speed", "Speed", "c-spd")}${th("eta", "Time left", "c-eta")}<th class="c-act"></th>`;
let shownShape = "", shownParts = {};

function renderJobs(jobs) {
  const box = $("jobs");
  $("single-btn").textContent = singleList ? "Group by playlist" : "Show as one list";
  if (!jobs.length) {
    if (shownShape !== "empty") box.innerHTML = '<div class="empty">No downloads yet.<br><br>Paste a Spotify, Apple Music or YouTube Music link above and click Download.</div>';
    shownShape = "empty";
    return;
  }
  for (const j of jobs) {
    if (j.restored && j.items.length && !(j.id in collapsed)) collapsed[j.id] = true;
  }
  const parts = {};            // element id -> html
  let shape, html;
  if (singleList) {
    const pending = jobs.filter(j => !j.items.length || j.counts.Interrupted);
    pending.forEach(j => {parts["h"+j.id] = headHtml(j);});
    const all = sortItems(jobs.flatMap((j) => j.items.map((i) => Object.assign({}, i, { playlist: j.name, paused: j.paused }))));
    all.forEach((i) => (parts["r" + i.id] = rowHtml(i, true)));
    shape = "one|" + pending.map(j => j.id).join(",") + "|" + sortKey + sortDir + "|" + all.map((i) => i.id).join(",");
    html = () => pending.map(j => parts["h"+j.id]).join("") + `<table class="list single"><thead><tr>${HEAD_COLS()}${th("playlist", "Playlist", "c-pl")}${TAIL_COLS()}</tr></thead><tbody>${all.map((i) => parts["r" + i.id]).join("")}</tbody></table>`;
  } else {
    const blocks = jobs.map((j) => {
      parts["h" + j.id] = headHtml(j);
      const items = collapsed[j.id] ? [] : sortItems(j.items);
      items.forEach((i) => (parts["r" + i.id] = rowHtml({ ...i, paused: j.paused }, false)));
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
    applyColWidths();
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
  const active = j.restored ? 0 : n - done - failed - (j.counts.Cancelled || 0) - (j.counts.Missing || 0);
  const inactive = j.restored && (j.legacy || j.kind === "upgrade");
  const pct = n ? Math.round((done / Math.max(n, j.originalTotal || 0)) * 100) : 0;
  const counts = j.error ? "" : j.waiting ? `<span class="hint">waiting in queue (${n} songs)</span>` : j.report ? `<span class="${failed || j.counts.Missing || j.counts.Interrupted || (j.originalTotal || 0) > done ? "bad" : "good"}">${esc(j.report)}</span>`
    : n ? `${done}/${n} done${failed ? `, <span class="bad">${failed} failed</span>` : ""}` : "reading...";
  return `<div class="job-head" id="h${j.id}">
        <button class="small" ${singleList || !n ? "hidden" : ""} aria-label="${collapsed[j.id] ? "Expand" : "Collapse"} download" aria-expanded="${!collapsed[j.id]}" onclick="collapsed[${j.id}]=!collapsed[${j.id}];shownShape='';refresh()">${collapsed[j.id] ? "+" : "&minus;"}</button>
        <span class="name" title="${esc(j.url)}">${esc(j.name)}${j.kind ? ` <span class="hint">(${esc(j.source)} ${esc(j.kind)})</span>` : ""}</span>
        <span class="counts">${counts}</span>
        ${n ? `<div class="progress job-bar"><div style="width:${pct}%"></div></div>` : ""}
        ${window.listening && done ? `<button class="small" title="Play downloaded tracks in order" onclick="listening.playDownload(${j.id})">▶ Play</button>` : ""}
        ${j.folder ? `<button class="small" onclick="api('open_folder', ${esc(JSON.stringify(j.folder))})">Open folder</button>` : ""}
        ${!inactive && j.counts.Interrupted ? `<button class="small" onclick="api('retry', ${j.id}, true).then(refresh)">Resume unfinished</button>` : ""}
        ${j.restored && j.kind === "upgrade" && j.counts.Interrupted ? `<button class="small" title="An upgrade can't continue after the app was closed. This starts it again; songs already upgraded are not touched." onclick="api('start_upgrade', ${esc(JSON.stringify(j.url.endsWith(':mp3') ? 'mp3' : 'flac'))}).then(() => api('remove', ${j.id})).then(refresh)">Start again</button>` : ""}
        ${j.restored && !j.kind && !j.cancelled ? `<button class="small" onclick="api('add', ${esc(JSON.stringify(j.url))}).then(() => api('remove', ${j.id})).then(refresh)">Retry link</button>` : ""}
        ${!inactive && !j.counts.Interrupted && (failed || j.counts.Cancelled || j.counts.Missing) && !active ? `<button class="small" onclick="api('retry', ${j.id}).then(refresh)">Retry failed/skipped</button>` : ""}
        ${active && !j.cancelled ? `<button class="small" onclick="api('pause', ${j.id}, ${!j.paused}).then(refresh)">${j.paused ? "Resume" : "Pause"}</button>` : ""}
        ${active && !j.cancelled ? `<button class="small" onclick="api('cancel', ${j.id}).then(refresh)">Stop</button>` : ""}
        <button class="small" title="Stop and remove from the list (downloaded files are kept)" onclick="api('remove', ${j.id}).then(refresh)">Remove</button>
      </div>`;
}

function rowHtml(i, withPlaylist) {
  return `
      <tr id="r${i.id}" title="${esc(i.message || i.file)}" ondblclick="api('show_file', ${esc(JSON.stringify(i.file))})">
        <td class="c-n">${esc(i.n)}</td><td class="c-ord" title="${i.order ? "Number " + i.order + " in line to download" : working(i) ? "Downloading now" : ""}">${i.order || (working(i) ? "now" : "")}</td><td class="c-ar">${esc(i.artist)}</td><td class="c-ti">${esc(i.title)}</td>${withPlaylist ? `<td class="c-pl">${esc(i.playlist)}</td>` : ""}
        <td class="c-src">${esc(i.source)}</td>
        <td class="c-q" title="${esc(i.quality)}">${esc(i.quality)}</td>
        <td class="c-size">${fmtSize(i.size)}</td>
        <td class="c-st st-${esc(i.status)}">${esc(i.status === "Downloading" || i.status === "Searching" ? i.message || i.status : i.status === "Failed" ? "Failed: " + i.message : i.status === "Queued" && i.paused ? "Paused" : i.status === "Skipped" && i.message.startsWith("No ") ? i.message : i.status)}</td>
        <td class="c-bar">${i.status === "Downloading" || i.status === "Done" || i.status === "Skipped" ? `<div class="progress"><div style="width:${Math.round(i.progress * 100)}%"></div></div>` : ""}</td>
        <td class="c-spd">${fmtSpeed(i.speed)}</td>
        <td class="c-eta">${fmtEta(i.eta)}</td>
        <td class="c-act">${window.listening && i.file && ["Done","Skipped"].includes(i.status) ? `<button class="tiny" title="Play this song" onclick="event.stopPropagation();listening.playDownload(null,${i.id})">&#9654;</button>` : ""}${["Failed", "Cancelled", "Missing", "Interrupted"].includes(i.status) ? `<button class="tiny" title="Try this song again" onclick="event.stopPropagation();api('retry_item', ${i.id}).then(refresh)">Retry</button>` : ""}${["Done", "Skipped", "Failed", "Cancelled", "Interrupted", "Missing"].includes(i.status) ? "" : `<button class="tiny" title="Skip this song" onclick="event.stopPropagation();api('skip_item', ${i.id}).then(refresh)">Skip</button>`}<button class="tiny" title="Remove from Downloads and any active playlist. Keep the file." onclick="event.stopPropagation();api('remove_item', ${i.id}).then(refresh)">&#10005;</button></td>
      </tr>`;
}

let logSeen = 0, logLines = [];
let maxSpeed = 1;
let busyNow = false;
let savedJobs = [], queueRevision = null, statusRequest = 0, lastResponse = 0, previousDone = 0;
async function refresh() {
  const request = ++statusRequest;
  const s = await api("status", logSeen, queueRevision);
  if (!s || request < lastResponse) return;
  if (!lastResponse && s.listening) window.listening?.restore();
  lastResponse = request;
  if (s.jobs) savedJobs = s.jobs;
  queueRevision = s.revision;
  $("downloads-warning").textContent = s.warning || "";
  $("downloads-warning").hidden = !s.warning;
  if ($("tab-downloads").hidden) shownShape = "";
  else if (s.jobs || !shownShape) renderJobs(savedJobs);
  $("sb-slsk").textContent = "Soulseek: " + s.soulseek;
  let total = 0, done = 0, busy = 0, failed = 0;
  savedJobs.forEach((j) => j.items.forEach((i) => {
    total++;
    if (i.status === "Done" || i.status === "Skipped") done++;
    if (i.status === "Downloading" || i.status === "Searching") busy++;
    if (i.status === "Failed") failed++;
  }));
  if (done !== previousDone) window.listening?.changed();
  previousDone = done;
  total += savedJobs.reduce((n, j) => n + Math.max(0, (j.originalTotal || 0) - j.items.length), 0);
  $("sb-main").textContent = total ? `${done} of ${total} songs done, ${busy} in progress` : "Ready";
  busyNow = busy > 0 || (s.speed || 0) > 0;
  maxSpeed = Math.max(maxSpeed * 0.999, s.speed || 0, 1);
  $("sb-speed-text").textContent = s.paused ? "Paused" : s.speed ? fmtSpeed(s.speed) : "Idle";
  $("retry-failed").hidden = !failed;
  $("retry-failed").textContent = `Retry failed (${failed})`;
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
    $("history").innerHTML = '<div class="empty">Finished downloads will be listed here. Add playlists in the Online playlists tab.</div>';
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

async function confirmChange(message) {
  return window.__TAURI__ ? api("confirm_change", message) : confirm(message);
}

async function upgrade(mode) {
  if (!await confirmChange("Replace matching MP3s in the library with higher quality copies?")) return;
  const n = await api("start_upgrade", mode);
  $("sb-main").textContent = n ? `Looking for better versions of ${n} MP3(s)...` : "No MP3s to upgrade.";
  tab("downloads");
}

// ---------------------------------------------------------------- settings
const FIELDS = ["output_dir", "quality_pref", "slsk_max_connections", "slsk_new_per_second", "wishlist_days", "smart_playlists", "follow_enabled", "follow_artists", "auto_sync_hours", "replaygain", "lyrics", "slsk_min_mp3_kbps", "flac_to_mp3", "flac_mp3_kbps", "write_playlists", "playlist_dir", "sync_on_start", "use_soulseek", "use_youtube", "keep_awake", "parallel_downloads", "youtube_parallel", "youtube_mp3_kbps", "max_download_kbps", "slsk_start_seconds", "slsk_max_queued",
  "slsk_username", "slsk_password", "slsk_connect_on_start", "slsk_listen_port", "slsk_share_downloads", "slsk_upload_kbps", "slsk_upload_slots", "slsk_min_speed_kbps", "spotify_client_id", "spotify_client_secret",
  "aria2c_path", "ffmpeg_path", "yt_dlp_path"];

async function loadSettings() {
  const s = await api("get_settings");
  if (!s) return;
  for (const k of FIELDS) {
    const el = $("s-" + k);
    if (!el) continue;
    if (el.type === "checkbox") el.checked = !!s[k];
    else if (el.type === "password") {
      el.value = "";
      el.placeholder = s[k + "_locked"] ? "(saved login unavailable)" :
        s[k + "_set"] ? (s._portable ? "(this session only)" : "(saved - type to change)") : "";
    }
    else el.value = s[k] ?? "";
  }
  $("sp-state").textContent = s.spotify_refresh_token_locked ? "Saved login unavailable." :
    s._spotify_logged_in ? "Login saved." : s.spotify_client_id ? "Not logged in." : "";
  const f = s._found || {};
  $("helpers-row").hidden = !!(f.ffmpeg && f.deno && f.yt_dlp);
  if (!(f.ffmpeg && f.deno && f.yt_dlp) && !sessionStorage.helpersAsked) { sessionStorage.helpersAsked = 1; setTimeout(() => tab("settings"), 500); }
  $("found").innerHTML = `Found: aria2c ${f.aria2c ? "&#10003;" : "&#10007; missing"} &nbsp; ffmpeg ${f.ffmpeg ? "&#10003;" : "&#10007; missing"} &nbsp; yt-dlp ${f.yt_dlp ? "&#10003;" : "&#10007; missing"} &nbsp; Deno (YouTube helper) ${f.deno ? "&#10003;" : "&#10007; missing"}`;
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
  if (window.md98Portable) {
    document.querySelector("#main > .title-bar .title-bar-text").append(" · Portable");
    $("storage-note").textContent = "Portable mode saves settings, history and music in Data next to the app. Passwords and login tokens expire when you quit.";
    $("browse-output").hidden = true;
    $("slsk-startup").hidden = true;
    for (const key of ["output_dir", "playlist_dir", "aria2c_path", "ffmpeg_path", "yt_dlp_path"]) {
      $("s-" + key).readOnly = true;
    }
    api("get_settings").then(s => {
      setTheme(s.portable_theme, false);
      singleList = !!s.portable_single;
      for (const [key, width] of Object.entries(JSON.parse(s.portable_columns || "{}"))) {
        if (/^c-[a-z]+$/.test(key) && Number.isFinite(width)) colWidths[key] = width;
      }
      applyColWidths();
    });
  }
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
const COL_W = { "c-n": 36, "c-ord": 50, "c-pl": 160, "c-src": 90, "c-q": 140, "c-size": 74, "c-st": 190, "c-bar": 90, "c-spd": 78, "c-eta": 72, "c-act": 104 };
const COL_RIGID = ["c-n", "c-ord", "c-act"], NAMES_MIN = 300;
// Artist and Title get what the other columns leave, and never less than NAMES_MIN together: in a
// narrow window the others shrink first, and then the list scrolls sideways.
function applyColWidths() {
  const room = $("jobs").clientWidth - 10;
  if (room <= 0) return;
  let st = document.getElementById("col-widths");
  if (!st) { st = document.createElement("style"); st.id = "col-widths"; document.head.appendChild(st); }
  const cols = Object.keys(COL_W).filter((c) => c !== "c-pl" || singleList);
  const w = Object.fromEntries(cols.map((c) => [c, colWidths[c] || COL_W[c]]));
  COL_RIGID.forEach((c) => (w[c] = Math.max(w[c], COL_W[c])));
  const sum = (list) => list.reduce((n, c) => n + w[c], 0);
  const soft = cols.filter((c) => !COL_RIGID.includes(c));
  const scale = Math.min(1, (room - NAMES_MIN - sum(COL_RIGID)) / sum(soft));
  soft.forEach((c) => (w[c] = Math.max(48, Math.floor(w[c] * scale))));
  const names = Math.max(NAMES_MIN, room - sum(cols));
  const ar = colWidths["c-ar"] || 2, ti = colWidths["c-ti"] || (colWidths["c-ar"] ? Math.max(120, names - ar) : 3);
  w["c-ar"] = Math.round(Math.min(names - 120, Math.max(100, names * ar / (ar + ti))));
  st.textContent = Object.entries(w).map(([c, x]) => `#jobs table.list .${c} { width: ${x}px; }`).join(" ")
    + ` #jobs table.list { min-width: ${sum(cols) + NAMES_MIN}px; }`;
}
applyColWidths();
window.addEventListener("resize", applyColWidths);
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
  if (window.md98Portable) api("save_settings", {portable_columns: JSON.stringify(colWidths)});
  else localStorage.setItem("colWidths", JSON.stringify(colWidths));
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
  const p = window._ipodPlan, sel = window._ipodSel;
  const picked = p.playlists.filter((l) => sel.has(l.name)).map((l) => l.name);
  const loose = sel.has(LOOSE);
  const drop = [...p.playlists.filter((l) => l.on_ipod && !sel.has(l.name)).map((l) => l.name),
                ...p.only_on_ipod_playlists.filter((l) => !sel.has(ONLY + l.name)).map((l) => l.name)];
  const prune = $("s-ipod_delete_extra").checked;
  if (prune && !await confirmChange("Remove audio outside the selected playlists and loose tracks from " + p.drive + "? This includes files found only on the device.")) return;
  await api("save_settings", {ipod_delete_extra: prune});
  $("ipod-pick").hidden = true;
  $("ipod-state").textContent = "Syncing...";
  const r0 = await api("ipod_sync", p.drive, picked, loose, drop);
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
  let samples = [], step = "";
  toolTimer = setInterval(async () => {
    const t = await api("tool_status");
    if (!t) return;
    if (t.running) {
      // speed over the last minute: the two steps don't run equally fast
      const now = Date.now() / 1000;
      if (t.step !== step) { step = t.step; samples = []; }
      samples.push([now, t.bytes]);
      while (samples.length > 2 && now - samples[0][0] > 60) samples.shift();
      const el = now - samples[0][0];
      const speed = el > 5 ? (t.bytes - samples[0][1]) / el : 0;
      const left = speed && t.bytes_total ? (t.bytes_total - t.bytes) / speed : 0;
      if (t.bytes_total) {
        $("ipod-bar").style.width = Math.round((100 * t.bytes) / t.bytes_total) + "%";
        $("ipod-state").textContent = t.step === "finish" ? "Finishing: playlists and old copies..."
          : `${t.step === "covers" ? "Step 1 of 2, making covers smaller" : "Copying"}: song ${Math.min(t.done + 1, t.total)} of ${t.total}`;
        $("ipod-now").textContent = `${t.current || ""}  |  ${gb(t.bytes)} of ${gb(t.bytes_total)}` +
          (t.step === "finish" ? "" : speed ? `  |  ${gb(speed)}/s  |  about ${mmss(left)} left` : "  |  working out the time left...");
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
        `${r.kept} already there${r.deleted ? ", " + r.deleted + " removed" : ""}.` + (r.cancelled ? " Nothing half-copied was left behind." : "") +
        (r.error ? "" : " You can eject the iPod now.");
  }, 700);
}
function fixLibrary() {
  startTool("fix_library", (r) => ($("tool-state").textContent = r.error ? "Failed: " + r.error : `Done: ${r.albums || 0} album name(s) filled in, ${r.covers || 0} cover(s) made smaller, levelling/lyrics added to ${r.updated} song(s).`));
}
// Duplicates: the first copy of each song stays; the others can be ticked and removed together.
function findDupes() {
  $("dupes").innerHTML = '<div class="empty">Looking...</div>';
  startTool("duplicates", (r) => {
    window._dupes = (r.groups || []).map((g) => g.map((f) => ({ ...f, on: f.extra })));
    drawDupes();
  });
}
function drawDupes() {
  const g = window._dupes;
  if (!g.length) return ($("dupes").innerHTML = '<div class="empty">No duplicates found.</div>');
  $("dupes").innerHTML = `<div class="row dupe-tools"><button id="dupes-go" onclick="trashDupes()"></button>
      <button onclick="tickDupes(true)">Tick all extra copies</button><button onclick="tickDupes(false)">Untick all</button>
      <span class="hint">The bold copy stays: best quality first, then the one without (2) in its name, then the album folder. Copies with another length may be another version, so they aren't ticked.</span></div>
    <table class="list"><thead><tr><th style="width:26px"></th><th>File</th><th style="width:130px">Quality</th><th style="width:54px">Length</th><th style="width:70px">Size</th><th style="width:74px"></th></tr></thead><tbody>` +
    g.map((grp, a) => grp.map((f, b) => `<tr${b === 0 ? ' style="font-weight:bold"' : ""} title="${esc(f.path)}">
      <td><input type="checkbox" aria-label="Remove this copy" data-a="${a}" data-b="${b}" ${f.on ? "checked" : ""} onchange="_dupes[${a}][${b}].on = this.checked; countDupes()"></td>
      <td>${esc(f.rel)}</td><td>${esc(f.quality)}</td><td>${fmtEta(f.duration)}</td><td class="c-size">${fmtSize(f.size)}</td>
      <td style="text-align:right"><button class="small" onclick="api('show_file', ${esc(JSON.stringify(f.path))})">Show</button></td></tr>`).join("") +
      '<tr><td colspan="6" style="height:6px"></td></tr>').join("") + "</tbody></table>";
  countDupes();
}
function countDupes() {
  const on = window._dupes.flat().filter((f) => f.on);
  $("dupes-go").textContent = `Move ${on.length} ticked to trash (${fmtSize(on.reduce((n, f) => n + f.size, 0)) || "0 MB"})`;
  $("dupes-go").disabled = !on.length;
}
function tickDupes(on) {
  window._dupes.forEach((g) => g.forEach((f) => (f.on = on && f.extra)));
  drawDupes();
}
async function trashDupes() {
  const list = window._dupes.flatMap((g) => {
    const keep = g.find((f) => !f.on);
    return g.filter((f) => f.on).map((f) => ({ path: f.path, keep: keep ? keep.path : null }));
  });
  const gone = window._dupes.filter((g) => g.every((f) => f.on)).length;
  if (!await confirmChange(`Move ${list.length} file(s) to the trash?\n\nPlaylists that use them will use the copy that stays.`
    + (gone ? `\n\nCareful: for ${gone} song(s) every copy is ticked, so none would be left.` : ""))) return;
  $("dupes-go").disabled = true;
  $("dupes-go").textContent = "Moving to trash...";
  try {
    const r = await api("recycle_duplicates", list);
    const moved = new Set(r.moved);
    window._dupes = window._dupes.map((g) => g.filter((f) => !moved.has(f.path))).filter((g) => g.length > 1);
    $("tool-state").textContent = `${r.moved.length} file(s) moved to the trash.`;
    if (r.errors.length) alert("Couldn't move:\n\n" + r.errors.slice(0, 10).join("\n"));
  } catch (e) { alert(e); }
  drawDupes();
}

// Two panes: what will be on the iPod (left) and the PC's other playlists (right). Move playlists across, then Sync.
const gb = (b) => (b >= 1e9 ? (b / 1e9).toFixed(1) + " GB" : Math.round(b / 1e6) + " MB");
const SONG_STATE = { on: "&#10003; on iPod", new: "+ will copy", changed: "&#8635; will update" };
const LOOSE = "\u0001loose", ONLY = "\u0001only:";
function ipodPick(p) {
  window._ipodPlan = p;
  window._ipodSel = new Set([...p.playlists.filter((l) => l.on_ipod).map((l) => l.name),
                             ...p.only_on_ipod_playlists.map((l) => ONLY + l.name)]);
  if (p.loose.count && p.loose.on) window._ipodSel.add(LOOSE);
  window._ipodOpen = null;
  $("ipod-state").textContent = "";
  $("ipod-pick").hidden = false;
  ipodDraw();
}
function ipodItems() {
  const p = window._ipodPlan;
  const items = p.playlists.map((l) => ({ key: l.name, name: l.name, l, songs: l.songs }));
  if (p.loose.count) items.push({ key: LOOSE, name: "Songs not in a playlist", l: p.loose, songs: p.loose.songs, special: true });
  p.only_on_ipod_playlists.forEach((o) => items.push({ key: ONLY + o.name, name: o.name, only: o, songs: [] }));
  return items;
}
function ipodRow(it, left) {
  const sel = window._ipodSel.has(it.key), l = it.l, open = window._ipodOpen === it.key;
  let info, cls = "";
  if (it.only) info = `${it.only.count} songs &middot; only on iPod`;
  else if (left) {
    info = l.copy === 0 ? `${l.count} songs &middot; <span class="ip-ok">&#10003; synced</span>`
      : l.on === 0 ? `${l.count} songs &middot; <span class="ip-add">new, ${gb(l.copy_size)}</span>`
      : `${l.on}/${l.count} songs &middot; <span class="ip-add">+${l.copy}, ${gb(l.copy_size)}</span>`;
  } else info = `${l.count} songs &middot; ${gb(l.size)}` + (l.on_ipod ? ` &middot; <span class="ip-del">will be removed</span>` : "");
  const btn = left ? `<button class="small" title="Take off the iPod" onclick="ipodMove(event, this.parentNode.dataset.k, false)">&rarr;</button>`
                   : `<button class="small" title="Put on the iPod" onclick="ipodMove(event, this.parentNode.dataset.k, true)">&larr;</button>`;
  const songs = open && it.songs.length ? `<div class="ip-songs">${it.songs.map((r) =>
      `<div class="ip-song ip-${r.state}"><span>${esc(r.folder)} - ${esc(r.name)}</span><span class="hint">${left ? SONG_STATE[r.state] : (r.state === "on" ? "on iPod" : "")}</span></div>`).join("")}</div>` : "";
  return `<div class="ip-row${open ? " open" : ""}${it.special ? " ip-special" : ""}" data-k="${esc(it.key)}" onclick="ipodOpen(this.dataset.k)">
      ${left ? "" : btn}<span class="ip-name">${esc(it.name)}</span><span class="ip-info">${info}</span>${left ? btn : ""}</div>${songs}`;
}
function ipodDraw() {
  const p = window._ipodPlan, sel = window._ipodSel, items = ipodItems();
  const left = items.filter((i) => sel.has(i.key)), right = items.filter((i) => !sel.has(i.key) && !i.only);
  // space: what's on the iPod now, what will be copied, what comes off (songs only in removed playlists)
  const keep = new Set(), add = new Map(), was = new Map();
  items.forEach((i) => (i.songs || []).forEach((r) => {
    if (r.state === "on") was.set(r.key, r.size);
    if (sel.has(i.key)) { keep.add(r.key); if (r.state !== "on") add.set(r.key, r.size); }
  }));
  const delExtra = $("s-ipod_delete_extra").checked;
  let off = 0, offN = 0;
  if (delExtra) was.forEach((size, k) => { if (!keep.has(k)) { off += size; offN++; } });
  const addB = [...add.values()].reduce((a, b) => a + b, 0);
  const cap = p.capacity, now = p.on_ipod, after = now + addB - off, free = cap - after;
  const pct = (b) => Math.max(0, Math.min(100, (100 * b) / cap)).toFixed(2) + "%";
  $("ipod-pick").innerHTML = `
    <div class="ip-panes">
      <div class="ip-pane"><div class="ip-head">On the iPod (${esc(p.drive)})<span class="hint">${left.length} playlists</span></div>
        <div class="sunken ip-list">${left.map((i) => ipodRow(i, true)).join("") || '<div class="empty">Nothing yet. Add playlists from the right.</div>'}</div></div>
      <div class="ip-mid"><button onclick="ipodAll(true)" title="Put all on the iPod">&laquo;</button><button onclick="ipodAll(false)" title="Take all off">&raquo;</button></div>
      <div class="ip-pane"><div class="ip-head">On this computer<span class="hint">${right.length} more playlists</span></div>
        <div class="sunken ip-list">${right.map((i) => ipodRow(i, false)).join("") || '<div class="empty">Every playlist is on the iPod.</div>'}</div></div>
    </div>
    <div class="ip-space" title="Used now / added by this sync / free after sync">
      <div class="ip-used" style="width:${pct(Math.min(now, after))}"></div><div class="ip-new" style="width:${pct(Math.max(0, after - now))}"></div>
    </div>
    <div class="row hint ip-legend"><span><i class="ip-used"></i> On iPod ${gb(now - off)}</span><span><i class="ip-new"></i> To copy ${add.size} songs, ${gb(addB)}</span>
      ${delExtra && offN ? `<span class="ip-del">To remove ${offN} songs, ${gb(off)}</span>` : ""}<span>Free after sync ${gb(free)}${free < 0 ? ' <b class="ip-del">(too much)</b>' : ""}</span></div>
    <div class="row"><button class="default" onclick="ipodGo()" ${free < 0 ? "disabled" : ""}>Sync</button>
      <button onclick="$('ipod-pick').hidden = true">Close</button>
      <span class="hint">Click a playlist to see its songs. ${delExtra ? "Songs not in the left list are removed from the iPod." : "Songs are only removed with the option above ticked."}</span></div>`;
}
function ipodMove(ev, key, on) {
  ev.stopPropagation();
  on ? window._ipodSel.add(key) : window._ipodSel.delete(key);
  ipodDraw();
}
function ipodAll(on) {
  ipodItems().forEach((i) => (on ? !i.only && window._ipodSel.add(i.key) : window._ipodSel.delete(i.key)));
  ipodDraw();
}
function ipodOpen(key) {
  window._ipodOpen = window._ipodOpen === key ? null : key;
  ipodDraw();
}

// bad file check
function badFiles() {
  $("dupes").innerHTML = '<div class="empty">Checking every song (takes a while for a big library)...</div>';
  startTool("bad_files", (r) => {
    const b = r.bad || [];
    window._bad = b;
    $("dupes").innerHTML = !b.length ? `<div class="empty">All ${r.checked || 0} songs look fine.</div>`
      : `<div class="row"><button onclick="api('redownload', _bad.map(x => x.path)).then(n => alert(n + ' song(s) queued for a fresh copy from Soulseek (see Downloads).'))">Re-download all from Soulseek</button></div>` +
        `<table class="list bad-list"><thead><tr><th>File</th><th style="width:34%">Problem</th><th style="width:100px">Quality</th><th style="width:150px"></th></tr></thead><tbody>` +
        b.map((f) => `<tr title="${esc(f.path)}"><td class="wrap">${esc(f.rel)}</td><td class="st-Failed wrap">${esc(f.problems.join("; "))}</td><td>${esc(f.quality)}</td>
          <td style="text-align:right"><button class="small" onclick="api('show_file', ${esc(JSON.stringify(f.path))})">Show</button>
          <button class="small" onclick="api('redownload', [${esc(JSON.stringify(f.path))}]).then(n => this.textContent = n ? 'Queued' : 'Not found')">Re-download</button></td></tr>`).join("") + "</tbody></table>";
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
  window.listening?.pause();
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
  await api("add", urls.join("\n"));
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
  if (picks.length) await api("add", picks.join("\n"));
  if (picks.length) { mySpotify(); tab("downloads"); }
}

async function installHelpers(btn) {
  btn.disabled = true; btn.textContent = "Installing... (a few minutes)";
  try {
    const r = await api("install_helpers");
    $("helper-result").textContent = typeof r === "string" ? r : (r && r.msg) || "Could not install helpers.";
    await loadSettings();
  } catch (e) {
    $("helper-result").textContent = "Could not install helpers: " + e.message;
  } finally {
    btn.textContent = "Install missing helpers";
    btn.disabled = false;
  }
}

async function ipodEject() {
  $("ipod-pick").hidden = true;
  $("ipod-state").textContent = "Ejecting...";
  const r = await api("ipod_eject", window._ipodPlan ? window._ipodPlan.drive : null);
  $("ipod-state").textContent = r ? r.msg : "Failed";
}
