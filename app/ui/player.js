// Playback stays alive while browsing Downloads or connected playlists. Only the
// native Rust transport opens song files. The webview never receives audio bytes.
(() => {
  if (!window.__TAURI__) {
    document.querySelectorAll("[data-listening]").forEach(node => { node.hidden = true; });
    return;
  }
  const {art,button,clock,icon,observe,notify} = ListenUI;
  const queue = new PlayQueue(), player = $("player"), panel = $("up-next");
  const current = () => library.tracks.get(queue.current);
  const onLibrary = () => !$("tab-listen").hidden;
  const expanded = () => player.classList.contains("p-expanded");
  let wasFullscreen = false, changingFrame = false;
  let playing = false, loaded = false, loading = false, seeking = false;
  let serial = 0, position = 0, duration = 0, volume = 0.75, muted = false;
  let listened = 0, counted = false, lastSave = 0, saved = Promise.resolve(), transport = Promise.resolve();
  let tickTimer, volumeTimer, reloadTimer, inactiveQueue = false;
  function save() {
    if (!library.ready() || library.readOnly()) return;
    const state = {...queue, position, volume, muted, queue:[...queue.queue], order:[...queue.order]};
    lastSave = Date.now();
    saved = saved.then(() => api("save_session",state)).catch(notify);
  }

  function send(command, options = {}) {
    const n = serial;
    const params = {serial:n, volume:muted ? 0 : volume, ...options};
    const request = transport.then(() => {
      if (n !== serial) return null;
      return api("audio",command,params);
    });
    transport = request.catch(() => {});
    return request.then(r => n === serial ? r : null);
  }

  function catalog(session) {
    if (session) {
      volume = session.volume ?? volume;
      muted = !!session.muted;
      const resumed = queue.restore(session,library.tracks);
      if (resumed) position = session.position || 0;
      duration = current()?.duration || 0;
    } else if (queue.queue.some(id => !library.tracks.has(id))) {
      const retained = queue.restore({...queue},library.tracks);
      if (!retained) {
        serial++;
        send("stop").catch(notify);
        position = 0; duration = current()?.duration || 0;
        playing = loaded = loading = false;
        notify("Current song is no longer available.");
      }
    }
    draw();
  }

  function recordTime(next) {
    if (playing && !counted && current()) {
      listened += Math.max(0,next - position);
      if (listened >= (duration > 0 ? Math.min(30,duration / 2) : 30)) {
        counted = true;
        library.played(current());
      }
    }
    position = next;
  }

  function updateTime() {
    const seek = $("seek");
    seek.disabled = !current() || !duration;
    if (seeking) return;
    seek.max = duration || 1;
    seek.value = position;
    seek.setAttribute("aria-valuetext",clock(position) + " of " + clock(duration));
    $("elapsed").textContent = clock(position);
    $("duration").textContent = clock(duration);
  }

  function tick() {
    clearTimeout(tickTimer);
    if (!playing || !loaded) return;
    tickTimer = setTimeout(async () => {
      const n = serial;
      try {
        const state = await send("position");
        if (state && playing) {
          recordTime(state.position);
          updateTime();
          if (Date.now() - lastSave >= 10000) save();
        } else if (n === serial && playing && loaded && !state) {
          ended(n);
        }
      } catch (error) {
        if (n === serial) failed(error);
      }
      if (n === serial) tick();
    },document.hidden ? 1300 : 300);
  }

  function failed(error) {
    playing = loading = loaded = false;
    send("stop").catch(() => {});
    draw();
    notify(error);
  }

  async function load(offset = 0, paused = false, same = false) {
    const track = current();
    if (!track) return;
    const n = ++serial;
    clearTimeout(tickTimer);
    if (!same) {
      listened = 0;
      counted = false;
      duration = track.duration;
    }
    position = offset;
    seeking = false;
    loading = true;
    playing = !paused;
    loaded = false;
    inactiveQueue = false;
    if (!paused) silencePreview();
    draw();
    save();
    try {
      const state = await send("load",{id:track.id,position:offset,paused});
      if (!state || n !== serial) return;
      position = state.position;
      duration = state.duration || track.duration || 0;
      loaded = true;
      loading = false;
      if (state.paused !== !playing) await send(playing ? "play" : "pause");
      controls();
      updateTime();
      tick();
    } catch (error) {
      if (n === serial) failed(error);
    }
  }

  function silencePreview() {
    $("preview").pause();
    document.querySelectorAll(".disc button.tiny").forEach(b => {
      if (b.textContent === "❚❚") b.innerHTML = "&#9654;";
    });
  }

  function start(ids, index, shuffle = queue.shuffle) {
    if (!ids.length) return;
    queue.start(ids, index, shuffle);
    load();
  }

  function enqueue(ids, next = false) {
    if (!ids.length) return;
    if (!current()) { start(ids,0,false); return; }
    queue.insert(ids,next);
    drawQueue();
    save();
    notify(next ? "Playing next" : "Added to queue");
  }

  async function pause() {
    if (!playing) return;
    playing = false;
    controls();
    tick();
    save();
    if (loaded) await send("pause").catch(failed);
  }

  async function togglePlay() {
    if (playing) return pause();
    if (!current()) return start(library.visible(),null);
    if (inactiveQueue) {
      queue.index = 0;
      return load();
    }
    if (!loaded && !loading) return load(position);
    silencePreview();
    playing = true;
    controls();
    if (loaded) {
      try {
        const state = await send("play");
        if (state) tick();
        else if (playing && loaded) load();
      } catch (error) { failed(error); }
    }
  }

  function step(direction, auto = false) {
    if (!current()) return;
    if (direction < 0 && position > 3) return load();
    if (queue.advance(direction, auto)) load();
    else if (direction < 0) seek(0);
    else {
      ++serial;
      send("stop").catch(notify);
      playing = loaded = loading = false;
      inactiveQueue = true;
      position = 0;
      draw();
      save();
    }
  }

  function ended(n) {
    if (n !== serial) return;
    if (!counted && playing && duration && duration - position < 2) recordTime(duration);
    step(1,true);
  }

  function seek(to) {
    if (!current()) return;
    seeking = false;
    const offset = Math.max(0,Math.min(to,Math.max(0, duration - 0.1)));
    if (!loaded && !playing) {
      position = offset;
      inactiveQueue = false;
      updateTime();
      save();
    } else load(offset,!playing,true);
  }

  function setVolume(value, mute = false) {
    volume = Math.max(0,Math.min(1,value));
    muted = mute;
    const range = $("volume");
    if (!range) return;
    range.value = muted ? 0 : volume;
    range.setAttribute("aria-valuetext", Math.round(range.value * 100) + "%");
    $("player-options").querySelector('[data-do="mute"]').outerHTML = muteButton();
    clearTimeout(volumeTimer);
    volumeTimer = setTimeout(() => {
      if (loaded || loading) send("volume").catch(notify);
      save();
    },45);
  }

  function muteButton() {
    return button("mute", muted || volume === 0 ? "mute" : "volume", muted || volume === 0 ? "Unmute" : "Mute",{pressed:muted});
  }

  function updateStar() {
    const t = current();
    const cell = $("player-current").querySelector('[data-do="star"]');
    if (cell && t) cell.outerHTML = library.star(t);
  }

  function controls() {
    const disabled = !current();
    const action = playing ? "Pause" : "Play";
    $("player-buttons").innerHTML = `
      ${button("shuffle","shuffle","Shuffle",{pressed:queue.shuffle})}
      ${button("prev","prev","Previous song",{size:21,disabled})}
      ${button("toggle",playing ? "pause" : "play",action,{cls:"p-play",size:21,disabled:disabled && !library.tracks.size})}
      ${button("next","next","Next song",{size:21,disabled})}
      ${button("repeat",queue.repeat === "one" ? "one" : "repeat","Repeat " + queue.repeat,{pressed:queue.repeat !== "off"})}`;
    document.body.dataset.playing = String(playing);
    if ("mediaSession" in navigator) navigator.mediaSession.playbackState = playing ? "playing" : "paused";
  }

  function draw() {
    const t = current();
    player.hidden = !onLibrary() && !t;
    if (!t && !panel.hidden) toggleQueue();
    if (player.hidden) return;
    $("player-top").innerHTML = `${button("collapse","down","Exit full screen")}<span>Now playing</span>${button("add","add","Add to playlist")}`;
    $("player-current").innerHTML = t ? `
      <button class="p-current-art" data-do="expand" aria-label="${expanded() ? "Exit full screen" : "Full screen"}">${art(t,expanded())}</button>
      <div class="p-truncate"><button class="p-name" title="${esc(t.title)}" data-do="locate">${esc(t.title)}</button>
      <button class="p-by" title="${esc(t.artist)}" data-do="artist">${esc(t.artist)}</button>
      <div class="p-quality">${esc([t.album,t.quality].filter(Boolean).join(" · "))}</div></div>${library.star(t)}` :
      `${art()}<div class="p-truncate"><strong>Choose a song</strong><div>Local library</div></div>`;
    $("player-art-bg").style.backgroundImage = "";
    $("player-options").innerHTML = `${muteButton()}
      <input id="volume" type="range" min="0" max="1" value="${muted ? 0 : volume}" step="0.01" aria-label="Volume">
      ${button("queue","queue","Up next",{pressed:!panel.hidden, disabled:!t})}
      ${button("expand",expanded() ? "down" : "full",expanded() ? "Exit full screen" : "Full screen",{disabled:!t})}`;
    $("volume").oninput = e => setVolume(Number(e.target.value));
    if (!t && "mediaSession" in navigator) navigator.mediaSession.metadata = null;
    if (t && "mediaSession" in navigator && window.MediaMetadata) {
      navigator.mediaSession.metadata = new MediaMetadata({title:t.title, artist:t.artist, album:t.album});
    }
    controls();
    updateTime();
    library.highlight();
    drawQueue();
    observe();
  }

  let queueLimit = 60;
  function drawQueue(reset = false) {
    if (panel.hidden) return;
    if (reset) queueLimit = 60;
    const scroll = reset ? 0 : $("p-upcoming")?.scrollTop || 0;
    const remaining = queue.order.length - queue.index - 1;
    const rows = queue.sequence.slice(queue.index,queue.index + queueLimit + 1);
    panel.innerHTML = `<div class="p-dialog-head"><h2>Up next ${remaining ? "· " + remaining : ""}</h2>
      ${button("clear",null,"Clear upcoming songs",{text:"Clear",disabled:!remaining})}
      ${button("queue","close","Close queue")}</div>
      <div id="p-upcoming">${rows.map((id,i) => {
        const t = library.tracks.get(id);
        if (!t) return "";
        return `<div class="p-queue-row" data-index="${queue.index + i}" aria-current="${i === 0}">
          <button data-do="jump" title="${esc(t.title)}">${art(t)}<span class="p-truncate"><strong>${esc(t.title)}</strong><span>${esc(t.artist)}</span></span></button>
          ${!i ? icon("music") : button("up","up","Move up",{size:14,disabled:i===1}) +
            button("down","down","Move down",{size:14,disabled:i===remaining}) + button("remove","close","Remove from queue",{size:15})}</div>`;
      }).join("")}
      ${remaining > queueLimit ? button("more",null,"Show more",{text:"Show more"}) : ""}
      ${remaining ? "" : '<p class="p-queue-empty">Use the ••• menu on a song to queue it.</p>'}</div>
      <div class="p-queue-foot">
        ${button("save","lists","Save queue as playlist",{text:"Save as playlist",size:15})}
        ${button("stop",null,"Stop playback and clear the queue",{text:"Stop & clear"})}</div>`;
    $("p-upcoming").scrollTop = scroll;
    observe();
  }

  function toggleQueue() {
    panel.hidden = !panel.hidden;
    player.classList.toggle("p-with-queue",!panel.hidden);
    $("player-options").querySelector('[data-do="queue"]')?.setAttribute("aria-pressed",String(!panel.hidden));
    drawQueue(true);
  }

  panel.onclick = e => {
    const b = e.target.closest("button");
    if (!b) return;
    const index = Number(b.closest("[data-index]")?.dataset.index);
    switch (b.dataset.do) {
      case "queue": return toggleQueue();
      case "clear": queue.clearUpcoming(); controls(); break;
      case "save": return library.playlistDialog(null,null,queue.sequence);
      case "stop":
        toggleQueue();
        expand(false);
        serial++;
        send("stop").catch(notify);
        queue.start([],0,false);
        playing = loaded = loading = inactiveQueue = false;
        duration = position = 0;
        draw(); save();
        return;
      case "up": queue.move(index,-1); break;
      case "down": queue.move(index,1); break;
      case "remove": queue.remove(index); break;
      case "more": queueLimit += 80; return drawQueue();
      case "jump": queue.index = index; return load();
    }
    drawQueue();
    save();
  };


  async function expand(enable) {
    if (changingFrame || (enable && !current()) || expanded() === enable) return;
    changingFrame = true;
    if (!panel.hidden) toggleQueue();
    player.classList.toggle("p-expanded",enable);
    $("main").querySelectorAll(":scope > :not(#player)").forEach(el => {el.inert = enable;});
    draw();
    try {
      if (enable) wasFullscreen = await api("fullscreen",true);
      else if (!wasFullscreen) await api("fullscreen",false);
    } catch (error) { notify(error); }
    finally { changingFrame = false; }
  }

  let resizeTimer;
  window.addEventListener("resize", () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(async () => {
      if (expanded() && !changingFrame && !wasFullscreen && !await api("fullscreen")) expand(false);
    },650);
  });
  document.addEventListener("pointerdown", e => {
    if (!panel.hidden && !panel.contains(e.target) && !player.contains(e.target)) toggleQueue();
  });
  player.onclick = async e => {
    const b = e.target.closest("button");
    if (!b) return;
    switch (b.dataset.do) {
      case "toggle": return togglePlay();
      case "prev": return step(-1);
      case "next": return step(1);
      case "star": return library.starTrack(current());
      case "add": return library.playlistDialog(current());
      case "artist": await expand(false); return library.browseArtist(current());
      case "locate": await expand(false); tab("listen"); return library.locate(current());
      case "mute": return setVolume(volume || 0.75,volume > 0 && !muted);
      case "queue": return toggleQueue();
      case "expand": case "collapse": return expand(!expanded());
      case "shuffle": queue.toggle(); break;
      case "repeat": queue.repeat = {off:"all",all:"one",one:"off"}[queue.repeat]; break;
    }
    controls(); drawQueue(true); save();
  };
  $("seek").oninput = e => {seeking = true; $("elapsed").textContent = clock(Number(e.target.value));};
  $("seek").onchange = e => seek(Number(e.target.value));
  $("seek").onpointercancel = () => {seeking = false; updateTime();};
  document.addEventListener("keydown", e => {
    if (e.defaultPrevented || document.querySelector("dialog[open]")) return;
    if (e.key === "Escape") {
      if (!panel.hidden) toggleQueue();
      else if (expanded()) expand(false);
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f" && onLibrary() && !expanded()) {
      e.preventDefault(); $("listen-search").select(); return;
    }
    if (e.altKey || player.hidden || e.target.closest("input,textarea,select,[contenteditable=true]")) return;
    const mod = e.metaKey || e.ctrlKey;
    if (e.key === " " && !mod && !(e.target.closest("button") && e.target.matches(":focus-visible"))) togglePlay();
    else if (e.key === "ArrowRight") mod ? step(1) : seek(position + 5);
    else if (e.key === "ArrowLeft") mod ? step(-1) : seek(position - 5);
    else if (e.key === "ArrowUp" && mod) setVolume(volume + .05);
    else if (e.key === "ArrowDown" && mod) setVolume(volume - .05);
    else if (e.key === "f" && !mod && current()) expand(!expanded());
    else if (e.key === "s" && !mod && current()) library.starTrack(current());
    else return;
    e.preventDefault();
  });
  const commands = {play:() => !playing && togglePlay(), pause, previoustrack:() => step(-1), nexttrack:() => step(1),
    seekto:e => seek(e.seekTime), seekforward:e => seek(position + (e.seekOffset || 10)),
    seekbackward:e => seek(position - (e.seekOffset || 10))};
  if ("mediaSession" in navigator) {
    for (const [command,handler] of Object.entries(commands)) {
      try { navigator.mediaSession.setActionHandler(command,handler); } catch (_) { /* Optional OS media keys. */ }
    }
  }

  window.__TAURI__.event.listen("audio-unavailable",event => {
    if (event.payload === serial) {
      failed("Audio output disconnected. Check your output device and press Play to resume.");
      save();
    }
  }).catch(notify);
  window.__TAURI__.event.listen("track-ended",event => ended(event.payload)).catch(notify);
  library.connect({catalog, current:() => queue.current, start, togglePlay, enqueue, updateStar});
  window.listening = {
    pause,
    tabChanged(name) {
      if (!panel.hidden) toggleQueue();
      player.hidden = name !== "listen" && !current();
      if (name === "listen") library.load();
    },
    changed() {
      if (!onLibrary()) return;
      clearTimeout(reloadTimer);
      reloadTimer = setTimeout(library.load,500);
    },
    async playDownload(jobId, itemId = null) {
      try {
        await library.load();
        const selection = await api("download_selection",jobId,itemId);
        start(selection.ids,selection.index,false);
      } catch (error) { notify(error); }
    },
    restore() { if (!library.ready()) library.load(); }
  };
})();
