// The copied summary contains build facts only. Never copy account values, paths or activity.
(() => {
  const box = $("about");
  const {icon} = ListenUI;
  const tauri = !!window.__TAURI__;
  const modifier = macPlatform ? "⌘" : "Ctrl";
  const project = "github.com/SucukluMenemen/music-downloader-98";
  const edition = window.md98Portable ? "Portable" : "Standard";
  const names = {macos:"macOS", linux:"Linux", windows:"Windows", aarch64:"ARM64", x86_64:"x64"};
  let active, build, components, summary, request = 0;
  $("about-symbol").innerHTML = icon("music",30);
  box.querySelector("[data-dismiss]").innerHTML = icon("close");
  box.querySelector("[data-dismiss]").onclick = $("about-done").onclick = () => box.close();
  box.querySelector('[data-info="keys"]').hidden = !tauri;

  function details(rows) {
    return `<dl>${rows.map(([name,value]) => `<div><dt>${esc(name)}</dt><dd>${esc(value)}</dd></div>`).join("")}</dl>`;
  }

  function show(view) {
    active = view;
    box.querySelectorAll("[data-info]").forEach(b => b.setAttribute("aria-pressed", String(b.dataset.info === view)));
    let body;
    if (view === "keys") {
      body = details([
        ["Play or pause", "Space"], ["Previous or next song", modifier + " + ← / →"],
        ["Seek five seconds", "← / →"], ["Volume", modifier + " + ↑ / ↓"],
        ["Star current song", "S"], ["Full screen", "F / Esc"],
        ["Find in Library", modifier + " + F"], ["Song actions", "Right-click or •••"]
      ]);
    } else if (view === "tools") {
      body = details(components) + '<p class="p-muted">Downloads use your enabled sources. You can change them in Settings.</p>';
    } else {
      const intro = tauri ? "Play local music, build playlists and download songs, albums or playlists from supported links." :
        "Download songs, albums and playlists from supported links.";
      body = `<p>${intro}</p>${details(build)}
        <p class="p-muted">${window.md98Portable ? "Music and settings travel in the Data folder. Saved logins expire when you quit." :
            "Settings and history stay in your computer’s user profile. Choose your music folder in Settings."}</p>`;
    }
    $("about-details").innerHTML = body;
    $("about-details").scrollTop = 0;
  }

  function populate(info, settings) {
    const platform = info ? [names[info.platform] || info.platform, names[info.arch] || info.arch].join(" · ") :
      tauri ? "Desktop" : "Windows";
    const version = info?.version ? "Version " + info.version : tauri ? "Tauri desktop" : "Classic Windows edition";
    const revision = /^[a-f0-9]{7,64}$/i.test(info?.revision || "") ? info.revision.slice(0,9) : "";
    const theme = THEME_REGISTRY.find(t => t.id === document.body.dataset.theme)?.label;
    $("about-version").textContent = [version,edition,revision].filter(Boolean).join(" · ");
    build = [["Platform",platform],["Theme",theme],["Links","Spotify, Apple Music, YouTube and Deezer"],["Project","SucukluMenemen / music-downloader-98"]];
    const found = settings?._found;
    const available = key => !found ? "Unknown" : found[key] ? "Available" : "Missing";
    components = [["Desktop","Tauri 2 · Rust"],["Downloads","Rust · Soulseek · yt-dlp"],["Library","SQLite"],
      ["Playback","Rodio · Symphonia"],["Tags and artwork","Lofty · image"],
      ["yt-dlp",available("yt_dlp")],["FFmpeg",available("ffmpeg")],["Deno",available("deno")],["aria2",available("aria2c")]];
    summary = [$("about-title").textContent, $("about-version").textContent,
      ...[...build,...components].map(row => row.join("  "))].join("\n");
    show(active);
  }

  box.querySelectorAll("[data-info]").forEach(b => {b.onclick = () => show(b.dataset.info);});
  $("about-project").onclick = async () => {
    try { if (await api("project_page")) return; } catch (_) { /* show a selectable URL */ }
    $("about-message").textContent = "https://" + project;
  };
  $("about-copy").onclick = async () => {
    try {
      await navigator.clipboard.writeText(summary);
    } catch (_) {
      const fallback = document.createElement("textarea");
      fallback.value = summary;
      fallback.readOnly = true;
      box.append(fallback);
      fallback.select();
      let copied = false;
      try { copied = document.execCommand("copy"); } catch (_) { /* select manually */ }
      if (!copied) {
        $("about-message").textContent = "Use " + modifier + " + C to copy the selected app info.";
        box.addEventListener("close", () => fallback.remove(), {once:true});
        return;
      }
      fallback.remove();
    }
    $("about-message").textContent = "Copied app info. No personal paths or account details included.";
    $("about-copy").focus();
  };
  window.showAbout = async () => {
    const id = ++request;
    active = "overview";
    $("about-message").textContent = "";
    populate(null,null);
    box.showModal();
    const [info,settings] = await Promise.all([
      tauri ? api("app_info").catch(() => null) : null,
      api("get_settings").catch(() => null)
    ]);
    if (box.open && request === id) populate(info,settings);
  };
})();
