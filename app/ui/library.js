// Library browsing is independent of the playback queue. Searching or sorting never
// changes the next song unless the listener starts a new selection.
const library = (() => {
  const {art, icon, button, clock, notify, observe} = ListenUI;
  const collator = new Intl.Collator(undefined, {numeric: true, sensitivity: "base"});
  const compare = (a, b) => collator.compare(a || "", b || "");
  const normalize = s => String(s).normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  const views = {
    songs: ["music", "Songs"], artists: ["artists", "Artists"], albums: ["albums", "Albums"],
    playlists: ["lists", "Playlists"], stars: ["star", "Starred"], recent: ["recent", "Recently played"]
  };
  const tracks = new Map(), groups = {artists: new Map(), albums: new Map(), playlists: new Map()};
  const songs = ids => ids.map(id => tracks.get(id)).filter(Boolean);
  const albumKey = t => JSON.stringify([t.albumArtist, t.album]);
  let mixes = [], files = [], listener, pending, loaded = false;
  let section = "songs", detail = "", sort = "added", rows = [], visible = [], rendered = 0;
  let readOnly = false;
  const search = $("listen-search"), content = $("listen-results");
  const count = (n, noun = "song") => n.toLocaleString() + " " + noun + (n === 1 ? "" : "s");
  const detailGroup = () => detail ? groups[section]?.get(detail) : null;
  const groupView = () => !!groups[section] && !detail;
  const selectedIds = () => visible.map(t => t.id);
  const timer = new IntersectionObserver(items => {
    if (items.some(entry => entry.isIntersecting && entry.target.isConnected)) appendRows();
  }, {root: content, rootMargin: "200px"});

  function populate() {
    for (const map of Object.values(groups)) map.clear();
    function add(map, id, name, subtitle, t) {
      if (!map.has(id)) map.set(id, {id, name, subtitle, tracks: []});
      map.get(id).tracks.push(t.id);
    }
    for (const t of tracks.values()) {
      for (const artist of t.artists) add(groups.artists, artist, artist, "", t);
      if (t.album) add(groups.albums, albumKey(t), t.album, t.albumArtist, t);
    }
    for (const list of files) groups.playlists.set(list.id, list);
    for (const mix of mixes) groups.playlists.set(mix.id, {...mix, personal: true});
    for (const map of Object.values(groups)) {
      for (const g of map.values()) {
        const members = songs(g.tracks);
        g.length = members.length;
        g.plays = members.reduce((n, t) => n + t.plays, 0);
        g.added = members.reduce((n, t) => Math.max(n, t.added), g.added || 0);
        g.search = normalize([g.name, g.subtitle, ...members.map(t => t.search)].join(" "));
      }
    }
    if (detail && !detailGroup()) detail = "";
  }

  async function load() {
    if (pending) return pending;
    if (!loaded) content.innerHTML = '<div class="p-empty">Reading local music…</div>';
    pending = api("music_catalog").then(catalog => {
      tracks.clear();
      for (const t of catalog.tracks) {
        t.search = normalize([t.title, t.artist, ...t.artists, t.album].join(" "));
        tracks.set(t.id, t);
      }
      files = catalog.playlists;
      mixes = catalog.mixes;
      readOnly = catalog.readOnly;
      populate();
      listener.catalog(loaded ? null : catalog.session);
      loaded = true;
      if (!$("tab-listen").hidden) render(false);
      if (readOnly) notify("Could not read the previous listening data. Changes will not be saved.");
    }).catch(error => {
      content.innerHTML = `<div class="p-empty">${esc(error)}<br>${button("reload","refresh","Try again",{text:"Try again"})}</div>`;
      notify(error);
    }).finally(() => { pending = null; });
    return pending;
  }

  // "MP3 320k" and "MP3 317k" are both MP3 320: the nearest usual bitrate
  function qualityName(t) {
    const [kind] = t.quality.split(" "), kbps = Number((t.quality.match(/(\d+)k\b/) || [])[1]);
    if (!kbps || /kHz|^(FLAC|WAVE|AIFF|APE|WavPack)/.test(t.quality)) return kind;
    return kind + " " + [320,256,224,192,160,128,96,64].reduce((a,b) => Math.abs(b - kbps) < Math.abs(a - kbps) ? b : a);
  }
  function qualities(list) {
    const n = new Map();
    for (const t of list) { const q = qualityName(t); n.set(q, (n.get(q) || 0) + 1); }
    const rank = q => q.includes(" ") ? Number(q.split(" ")[1]) : 1000;
    return [...n].sort((a,b) => rank(b[0]) - rank(a[0]) || b[1] - a[1]).map(([q,c]) => `${esc(q)}: <b>${c}</b>`).join(" · ");
  }

  function go(view, group = "") {
    section = view;
    detail = group;
    sort = group && view === "playlists" ? "original" : group && view === "albums" ? "number" :
      groupView() ? "title" : view === "recent" ? "last" : view === "stars" ? "starred" : "added";
    search.value = "";
    render();
  }

  function nav() {
    const link = (key, name, symbol, id = "") =>
      button("view", symbol, name, {id, text:name, pressed:section === key && (id ? detail === id : !detailGroup()?.personal),
                                   extra:`data-view="${key}"`});
    $("listen-nav").innerHTML = `
      <div class="p-nav-label">Library ${button("reload", "refresh", "Refresh local files", {size:15})}</div>
      ${Object.entries(views).map(([key,[symbol,name]]) => link(key, name, symbol)).join("")}
      <div class="p-nav-label">My playlists ${button("create", "add", "New playlist", {size:17})}</div>
      ${mixes.map(m => link("playlists",m.name,"lists",m.id)).join("") || button("create","add","New playlist",{text:"New playlist"})}
      <div class="p-nav-bottom">${button("folder","folder","Open download folder",{text:"Music folder"})}</div>`;
  }

  function artwork(group) {
    const items = songs(group.tracks).slice(0, 4);
    if (section !== "playlists" || items.length < 4) return art(items[0]);
    return `<span class="p-mosaic">${items.map(t => art(t)).join("")}</span>`;
  }

  function render(reset = true) {
    if (!loaded) return;
    const group = detailGroup(), cards = groupView(), query = normalize(search.value.trim());
    const terms = query.split(/\s+/);
    const matches = t => terms.every(term => t.search.includes(term));
    const byName = (a,b) => compare(a.title || a.name,b.title || b.name) || compare(a.artist,b.artist);
    const sorts = {
      title: byName, artist: (a,b) => compare(a.artist,b.artist) || byName(a,b),
      album: (a,b) => compare(a.album,b.album) || byName(a,b),
      number: (a,b) => a.disc - b.disc || a.number - b.number || byName(a,b),
      added: (a,b) => b.added - a.added || byName(a,b),
      plays: (a,b) => b.plays - a.plays || byName(a,b),
      last: (a,b) => b.last - a.last || byName(a,b),
      rating: (a,b) => b.rating - a.rating || byName(a,b),
      starred: (a,b) => b.starred - a.starred || byName(a,b),
      length: (a,b) => b.length - a.length || byName(a,b),
    };
    if (cards) {
      rows = Array.from(groups[section].values()).filter(matches).sort(sorts[sort] || byName);
      visible = songs([...new Set(rows.flatMap(g => g.tracks))]);
    } else {
      rows = (group ? songs(group.tracks) : [...tracks.values()]).filter(t =>
        (section !== "stars" || t.starred) && (section !== "recent" || t.last) && matches(t));
      if (sorts[sort]) rows.sort(sorts[sort]);
      visible = rows;
    }
    const duration = Math.round(visible.reduce((n,t) => n + t.duration,0) / 60);
    const length = duration ? ` · ${duration >= 60 ? Math.floor(duration / 60) + " hr " : ""}${duration % 60} min` : "";
    const summary = cards ? count(rows.length, section.slice(0,-1)) : count(rows.length) + length;
    const title = group?.name || views[section][1];
    const missing = group ? (group.missing || group.tracks.length - group.length) : 0;
    $("listen-title").innerHTML = `${group ? button("back","back", "Back to " + views[section][1]) + artwork(group) : ""}
      <div class="p-truncate"><h1 title="${esc(title)}">${esc(title)}</h1><div>${esc(group?.subtitle ? group.subtitle + " · " : "")}${summary}${missing ? " · " + missing + " unavailable" : ""}</div>
      ${visible.length ? `<div class="p-quality" title="Songs of each quality (kbps)">${qualities(visible)}</div>` : ""}</div>`;
    search.placeholder = group ? "Search in this selection" : cards ? "Search " + section : "Search songs, artists, albums";
    const choices = {title:cards ? "Name A–Z" : "Title A–Z", added:"Newest added", plays:"Most played"};
    if (cards) choices.length = "Most songs";
    else {
      Object.assign(choices, {artist:"Artist A–Z", album:"Album A–Z", last:"Recently played", rating:"Highest rated"});
      if (section === "stars") choices.starred = "Recently starred";
      if (section === "playlists") choices.original = "Playlist order";
      if (section === "albums") choices.number = "Track number";
    }
    const disabled = !visible.length;
    $("listen-actions").innerHTML = `
      ${button("play-all", "play", "Play all", {text:"Play all",cls:"p-primary",size:15,disabled})}
      ${button("shuffle-all","shuffle","Shuffle selection",{text:"Shuffle",size:16,disabled})}
      ${group?.personal ? button("mix-options", "more", "Edit playlist") : ""}
      ${cards && section === "playlists" ? button("create","add","New playlist",{text:"New playlist",size:16}) : ""}
      <label id="listen-sort-box">${icon("sort",16)}<select id="listen-sort" aria-label="Sort by">
      ${Object.entries(choices).map(([key,name]) => `<option value="${key}" ${key === sort ? "selected" : ""}>${name}</option>`).join("")}</select></label>`;
    nav();
    const scroll = reset ? 0 : content.scrollTop;
    content.className = cards ? "p-cards p-" + section : "p-songs";
    timer.disconnect();
    content.innerHTML = !rows.length ? empty(query) : cards ? "" : `<div class="p-row p-columns">
      <span></span><span>Song</span><span class="p-album">Album</span><span class="p-plays">Plays</span><span>Time</span><span class="p-rate">Rating</span><span></span><span></span></div>`;
    rendered = 0;
    appendRows(reset ? 80 : Math.max(80, Math.ceil(scroll / 44) + 60));
    content.scrollTop = scroll;
  }

  function empty(query) {
    let title = "No songs here yet", text = "Download music to this folder, then return to Library.", action = button("downloads",null,"Downloads",{text:"Go to Downloads"});
    if (query) {
      title = "No matches"; text = "Try another song, artist or album."; action = button("reset",null,"Clear search",{text:"Clear search"});
    } else if (tracks.size) {
      const current = detailGroup();
      title = section === "stars" ? "Save your favorites" : section === "recent" ? "Your listening history" :
        section === "albums" ? "No album tags yet" : section === "playlists" && !current ? "Your local playlists" : "No available songs";
      text = section === "stars" ? "Select the star beside a song to find it here." :
        section === "recent" ? "Songs appear here after 30 seconds or half the track, whichever comes first." :
        current?.personal ? "Use the ••• menu beside a song to add it to this playlist." :
        section === "albums" ? "Tracks without an album are available in Songs." :
        "Downloaded playlists appear here alongside playlists you create.";
      action = button("view", null, "Browse songs", {text:"Browse songs",extra:'data-view="songs"'});
    }
    return `<div class="p-empty">${icon(views[section][0], 38)}<h2>${title}</h2><p>${text}</p>${action}</div>`;
  }

  function star(t) {
    return button("star","star",(t.starred ? "Unstar " : "Star ") + t.title,{id:t.id, pressed:!!t.starred, size:17});
  }

  // Five stars in halves: each half is one of Rockbox's ten points.
  const starText = n => n ? n / 2 + (n === 2 ? " star" : " stars") : "No rating";
  function rate(t) {
    return `<button class="p-rate" data-do="rate" data-id="${t.id}" title="${starText(t.rating)}. Click a star, or its left side for half; click the same spot again to clear" aria-label="Rating of ${esc(t.title)}: ${starText(t.rating)}"><span class="p-stars">★★★★★<span style="width:${t.rating * 10}%">★★★★★</span></span></button>`;
  }
  function starsAt(b, event) {
    const box = b.querySelector(".p-stars").getBoundingClientRect();
    return Math.max(1, Math.min(10, Math.ceil((event.clientX - box.left) / box.width * 10)));
  }
  async function setRating(t, n) {
    try {
      t.rating = await api("song_mark", t.id, "rate:" + n);
      content.querySelectorAll(`[data-do="rate"][data-id="${t.id}"]`).forEach(b => {b.outerHTML = rate(t);});
      if (sort === "rating") render(false);
    } catch (error) { notify(error); }
  }
  function rateMenu(trigger, t, event) {
    showMenu(trigger, [10,9,8,7,6,5,4,3,2,1,0].map(n => ["star", starText(n) + (n === t.rating ? " ✓" : ""), () => setRating(t, n)]), event);
  }

  function songRow(t, n) {
    const playing = listener.current() === t.id;
    const artist = t.artists[0];
    const b = (label, action, id, cls) => `<button class="${cls}" data-do="${action}" data-id="${esc(id)}" title="${esc(label)}">${esc(label)}</button>`;
    return `<div class="p-row p-track" data-song="${t.id}" data-n="${n}" aria-current="${playing}">
      <button class="p-row-play" data-do="play" aria-label="Play ${esc(t.title)}">${art(t)}<span>${icon("play",17)}${icon("pause",17)}</span></button>
      <div class="p-truncate">${b(t.title,"play",t.id,"p-name")}${b(t.artist || artist,"artist",artist,"p-by")}</div>
      ${t.album ? b(t.album,"album",albumKey(t),"p-album") : '<span class="p-album">—</span>'}
      <span class="p-plays">${esc(t.plays || "–")}</span><span>${t.duration ? clock(t.duration) : "–"}</span>
      ${rate(t)}${star(t)}${button("more","more","More for " + t.title,{id:t.id})}</div>`;
  }

  function appendRows(amount = 80) {
    $("p-sentinel")?.remove();
    const start = rendered;
    rendered = Math.min(rows.length, rendered + amount);
    content.insertAdjacentHTML("beforeend", rows.slice(start,rendered).map((row, i) => groupView() ?
      `<button class="p-card" data-do="group" data-id="${esc(row.id)}" title="${esc(row.name)}">
        <span class="p-card-art">${artwork(row)}</span><strong>${esc(row.name)}</strong>
        <span>${esc(row.subtitle || (row.personal ? "My playlist" : ""))}${row.subtitle || row.personal ? " · " : ""}${count(row.length)}</span></button>` :
      songRow(row,start + i)).join(""));
    if (rendered < rows.length) {
      content.insertAdjacentHTML("beforeend", '<div id="p-sentinel"></div>');
      timer.observe($("p-sentinel"));
    }
    observe();
  }


  const menu = $("song-menu"), dialog = $("mix-dialog");
  let menuTrigger;
  function showMenu(trigger, entries, event) {
    menuTrigger = trigger;
    menu.innerHTML = entries.filter(Boolean).map(([symbol,label], i) => button("choose", symbol, label, {text:label,id:String(i),size:16})).join("");
    menu.hidden = false;
    const rect = trigger.getBoundingClientRect();
    const x = event?.clientX || rect.right, y = event?.clientY || rect.bottom;
    menu.style.left = Math.max(8, Math.min(innerWidth - menu.offsetWidth - 10, x - menu.offsetWidth)) + "px";
    menu.style.top = Math.max(8, Math.min(innerHeight - menu.offsetHeight - 10, y)) + "px";
    menu.onclick = e => {
      const item = e.target.closest("button");
      if (!item) return;
      menu.hidden = true;
      const run = entries.filter(Boolean)[Number(item.dataset.id)][2];
      Promise.resolve().then(run).catch(notify);
    };
    menu.querySelector("button")?.focus({preventScroll:true});
  }
  function closeMenu() {
    if (menu.hidden) return;
    menu.hidden = true;
    menuTrigger?.focus({preventScroll:true});
  }
  window.addEventListener("resize",closeMenu);
  document.addEventListener("pointerdown", e => {
    if (!menu.contains(e.target)) menu.hidden = true;
  });
  document.addEventListener("keydown", e => {
    if (menu.hidden) return;
    if (e.key === "Escape" || e.key === "Tab") { closeMenu(); e.stopImmediatePropagation(); }
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      const buttons = Array.from(menu.querySelectorAll("button"));
      const n = buttons.indexOf(document.activeElement);
      buttons[(n + (e.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length]?.focus();
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  });

  async function edit(action, mix, value) {
    mixes = await api("edit_mix",action,mix?.id || "",value);
    populate();
    render(false);
    return mixes[mixes.length - 1];
  }

  function playlistDialog(song, rename = null, selection = null) {
    dialog.innerHTML = `<form>
      <div class="p-dialog-head"><h2>${rename ? "Rename playlist" : selection ? "Save queue as playlist" : song ? "Add to playlist" : "New playlist"}</h2>
      <button type="button" class="p-icon" aria-label="Close" data-do="close">${icon("close")}</button></div>
      ${selection ? `<p>${count(new Set(selection).size)} in playback order. Each song is saved once.</p>` : ""}
      ${song ? `<div class="p-dialog-track">${art(song)}<div class="p-truncate"><strong>${esc(song.title)}</strong><div>${esc(song.artist)}</div></div></div>` : ""}
      ${song && mixes.length ? `<div class="p-dialog-lists">${mixes.map(m => {
        const added = m.tracks.includes(song.id);
        return button("add", added ? "tick" : "lists",m.name,{id:m.id,text:m.name,disabled:added});
      }).join("")}</div>` : ""}
      <label for="mix-name">${song ? "Create a playlist" : "Playlist name"}</label>
      <div class="p-mix-input"><input id="mix-name" placeholder="Playlist name" value="${esc(rename?.name || "")}" maxlength="120" required>
      <button class="p-primary p-text" type="submit">${rename ? "Save" : song ? "Create & add" : "Create"}</button></div>
      <div id="mix-error" role="alert"></div></form>`;
    const save = async mix => {
      if (dialog.dataset.saving) return;
      dialog.dataset.saving = "yes";
      try {
        if (!mix) mix = await edit(rename ? "rename" : "create",rename,$("mix-name").value);
        if (song || selection) await edit("tracks",mix,selection || [...mix.tracks,song.id]);
        dialog.close();
        if (selection) notify("Saved to " + mix.name);
        else if (song) notify("Added to " + mix.name);
        else if (!rename) go("playlists",mix.id);
      } catch (e) {
        $("mix-error").textContent = String(e);
      } finally { delete dialog.dataset.saving; }
    };
    dialog.onclick = e => {
      const b = e.target.closest("button");
      if (b?.dataset.do === "add") save(mixes.find(m => m.id === b.dataset.id));
      if (b?.dataset.do === "close") dialog.close();
    };
    dialog.querySelector("form").onsubmit = e => { e.preventDefault(); save(); };
    dialog.showModal();
    $("mix-name").focus();
    observe();
  }

  function songMenu(trigger, t, event) {
    const mix = detailGroup()?.personal ? detailGroup() : null;
    const i = mix?.tracks.indexOf(t.id);
    const move = delta => {
      const ids = [...mix.tracks];
      [ids[i],ids[i+delta]] = [ids[i+delta],ids[i]];
      return edit("tracks",mix,ids);
    };
    showMenu(trigger, [
      ["nextUp","Play next",() => listener.enqueue([t.id],true)],
      ["queue","Add to queue",() => listener.enqueue([t.id])],
      ["lists","Add to playlist…",() => playlistDialog(t)],
      mix && sort === "original" && i > 0 && ["up","Move up",() => move(-1)],
      mix && sort === "original" && i < mix.tracks.length - 1 && ["down","Move down",() => move(1)],
      mix && ["close","Remove from playlist",() => edit("tracks",mix,mix.tracks.filter(id => id !== t.id))],
      ["artists","Go to artist",() => browseArtist(t)],
      t.album && ["albums","Go to album",() => go("albums",albumKey(t))],
      ["folder",macPlatform ? "Show in Finder" : "Show in folder",() => api("song_reveal",t.id)],
    ],event);
  }

  function browseArtist(t) {
    if ($("tab-listen").hidden) tab("listen");
    go("artists",t.artists[0]);
  }

  function mixOptions(trigger) {
    const mix = detailGroup();
    showMenu(trigger, [
      ["edit","Rename playlist…",() => playlistDialog(null,mix)],
      ["trash","Delete playlist…",async () => {
        if (!await confirmChange("Delete “" + mix.name + "” from My playlists? All music files will be kept.")) return;
        await edit("delete",mix);
        go("playlists");
      }]
    ]);
  }

  async function starTrack(t) {
    if (t.starring) return;
    t.starring = true;
    try {
      t.starred = await api("song_mark",t.id,t.starred ? "unstar" : "star");
      content.querySelectorAll(`[data-do="star"][data-id="${t.id}"]`).forEach(b => {
        const focus = b === document.activeElement;
        b.outerHTML = star(t);
        if (focus) content.querySelector(`[data-do="star"][data-id="${t.id}"]`)?.focus({preventScroll:true});
      });
      if (section === "stars") render(false);
      listener.updateStar();
    } catch (error) { notify(error); }
    finally { t.starring = false; }
  }

  async function played(t) {
    try {
      const value = await api("song_mark", t.id, "played");
      t.plays++;
      t.last = value.last;
      content.querySelectorAll(`[data-song="${t.id}"] .p-plays`).forEach(cell => {cell.textContent = t.plays;});
      for (const map of Object.values(groups)) {
        for (const g of map.values()) if (g.tracks.includes(t.id)) g.plays++;
      }
      if (section === "recent" || sort === "plays" || sort === "last") render(false);
    } catch (error) { notify(error); }
  }

  function highlight() {
    const id = listener.current();
    for (const cell of content.querySelectorAll('.p-track[aria-current="true"]')) cell.setAttribute("aria-current","false");
    if (id) content.querySelectorAll(`[data-song="${id}"]`).forEach(cell => cell.setAttribute("aria-current","true"));
  }

  $("tab-listen").addEventListener("click", event => {
    const b = event.target.closest("[data-do]");
    const row = event.target.closest("[data-song]");
    if (!b && row) { listener.start(selectedIds(), Number(row.dataset.n)); return; }
    if (!b) return;
    const {id,view} = b.dataset;
    switch (b.dataset.do) {
      case "view": go(view,id); break;
      case "group": go(section,id); break;
      case "back": go(section); break;
      case "reload": load().then(() => { if (loaded) notify(count(tracks.size) + " in Library"); }); break;
      case "downloads": tab("downloads"); break;
      case "folder": api("open_folder"); break;
      case "create": playlistDialog(); break;
      case "mix-options": mixOptions(b); break;
      case "reset": search.value = ""; render(); search.focus(); break;
      case "play":
        if (b.classList.contains("p-row-play") && row.dataset.song === listener.current()) listener.togglePlay();
        else listener.start(selectedIds(),Number(row.dataset.n));
        break;
      case "play-all": listener.start(selectedIds(),0,false); break;
      case "shuffle-all": listener.start(selectedIds(),null,true); break;
      case "rate": {
        const t = tracks.get(id);
        if (!event.detail) { rateMenu(b,t); break; } // from the keyboard: choose from a list
        const n = starsAt(b,event);
        setRating(t, n === t.rating ? 0 : n);
        break;
      }
      case "star": starTrack(tracks.get(id)); break;
      case "more": songMenu(b,tracks.get(id)); break;
      case "artist": go("artists",id); break;
      case "album": go("albums",id); break;
    }
  });

  // show the stars a click would give
  const preview = (b, n) => { b.querySelector(".p-stars > span").style.width = n * 10 + "%"; };
  content.addEventListener("mousemove", event => {
    const b = event.target.closest(".p-track .p-rate");
    if (b) preview(b, starsAt(b,event));
  });
  content.addEventListener("mouseout", event => {
    const b = event.target.closest(".p-track .p-rate");
    if (b && !b.contains(event.relatedTarget)) preview(b, tracks.get(b.dataset.id)?.rating || 0);
  });

  content.addEventListener("contextmenu", event => {
    const row = event.target.closest("[data-song]");
    if (!row) return;
    event.preventDefault();
    songMenu(row.querySelector('[data-do="more"]'),tracks.get(row.dataset.song),event);
  });
  $("listen-actions").addEventListener("change", e => {
    if (e.target.id === "listen-sort") {
      sort = e.target.value;
      render();
      $("listen-sort").focus();
    }
  });
  $("listen-search-box").insertAdjacentHTML("afterbegin",icon("search",16));
  search.oninput = () => render();
  search.onkeydown = e => {
    if (e.key === "Enter" && visible.length) listener.start(selectedIds(),0,false);
    if (e.key === "Escape") { search.value = ""; render(); }
  };
  return {
    locate(t) {
      if (!t) return;
      go("songs");
      const index = rows.indexOf(t);
      if (index >= rendered) appendRows(index - rendered + 30);
      content.querySelector('[data-song="' + t.id + '"]')?.scrollIntoView({block:"center"});
    },
    load, render, tracks, visible:selectedIds, browseArtist, star, starTrack, played, highlight, playlistDialog,
    connect: delegate => { listener = delegate; },
    ready: () => loaded, readOnly: () => readOnly,
  };
})();
