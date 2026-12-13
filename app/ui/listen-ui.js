// Local cover art and small, theme-aware controls shared by Library and Now Playing.
const ListenUI = (() => {
  const paths = {
    play: "M6 4v16l14-8z", pause: "M5 4h5v16H5z M14 4h5v16h-5z",
    next: "M4 5v14l12-7z M18 5h2v14h-2z", prev: "M20 5v14L8 12z M4 5h2v14H4z",
    music: "M9 18V5l12-3v13M9 9l12-3M9 18c0 3-7 5-7 1s7-5 7-1ZM21 15c0 3-7 5-7 1s7-5 7-1Z",
    artists: "M12 12a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9ZM3.5 21c.7-5 4-6.5 8.5-6.5s7.8 1.5 8.5 6.5",
    albums: "M12 22A10 10 0 1 0 12 2a10 10 0 1 0 0 20ZM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6ZM6 11a6 6 0 0 1 5-5",
    star: "m12 2 3 6.3 7 1-5.1 5 1.2 7-6.1-3.4-6.1 3.4 1.2-7-5.1-5 7-1Z",
    recent: "M3 11a9 9 0 1 1 2 7M3 5v6h6m3-4v5l3 2",
    lists: "M3 5h18M3 11h10M3 17h6m9 0V9l3 1m-3 7c0 3-6 4.5-6 1s6-4 6-1Z",
    queue: "M3 5h18M3 11h10M3 17h8m5-5 6 4-6 4z",
    shuffle: "M3 6h2.5c5.8 0 7.2 12 13 12H21m-3-3 3 3-3 3M3 18h2.5c1.8 0 3.2-1.3 4.5-3.2m4-5.6C15.3 7.3 16.7 6 18.5 6H21m-3-3 3 3-3 3",
    repeat: "M3 11V9a4 4 0 0 1 4-4h13m-3-3 3 3-3 3M21 13v2a4 4 0 0 1-4 4H4m3 3-3-3 3-3",
    one: "M3 11V9a4 4 0 0 1 4-4h13m-3-3 3 3-3 3M21 13v2a4 4 0 0 1-4 4H4m3 3-3-3 3-3M10.5 10 13 9v6",
    volume: "M3 9h4l5-4v14l-5-4H3ZM16 9q3 3 0 6M19 6q6 6 0 12",
    mute: "M3 9h4l5-4v14l-5-4H3ZM16 9l6 6m0-6-6 6",
    full: "M9 3H3v6M15 3h6v6M3 15v6h6m6 0h6v-6",
    close: "M6 6l12 12m0-12L6 18",
    back: "M20 12H4m7-7-7 7 7 7", down: "m6 9 6 6 6-6", up: "m6 15 6-6 6 6",
    search: "M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0Zm-2.5 5.5L22 22",
    folder: "M3 19V5h7l2 2h9v12ZM3 10h18",
    add: "M12 5v14M5 12h14", more: "M4 12h.2M12 12h.2M20 12h.2",
    refresh: "M21 10a9 9 0 1 0-2 8M21 4v6h-6",
    edit: "m4 16 13-13 4 4-13 13-5 1zM14 6l4 4",
    trash: "M4 6h16M9 3h6M6 6l1 15h10l1-15M10 10v7m4-7v7",
    tick: "m4 12 5 5L20 6", lyrics: "M5 4h14M5 9h10M5 14h14M5 19h8",
    sort: "M3 5h11M3 11h8M3 17h5M18 4v16m-4-4 4 4 4-4",
    nextUp: "M3 6h18M3 12h8M3 18h8m4-3h7m-3.5-3.5v7",
  };
  function icon(name, size = 18, fill = false) {
    const solid = fill || ["play", "pause", "prev", "next"].includes(name);
    return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="${solid ? "currentColor" : "none"}" stroke="currentColor" stroke-width="${name === "more" ? 4 : solid ? 1 : 1.8}" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
  }

  function button(action, name, label, options = {}) {
    const { pressed, id, text, cls, size, disabled, extra } = options;
    return `<button type="button" class="${text ? "p-text" : "p-icon"} ${cls || ""}" data-do="${action}"
      ${id ? `data-id="${esc(id)}"` : ""} ${extra || ""} aria-label="${esc(label)}" title="${esc(label)}"
      ${disabled ? "disabled" : ""} ${pressed != null ? `aria-pressed="${!!pressed}"` : ""}>
      ${name ? icon(name, size || 18, name === "star" && pressed) : ""}${text ? `<span>${esc(text)}</span>` : ""}</button>`;
  }

  function clock(seconds) {
    const sec = Math.max(0, Math.floor(seconds || 0));
    const pad = x => String(x).padStart(2, "0");
    return (sec >= 3600 ? Math.floor(sec / 3600) + ":" + pad(Math.floor(sec / 60) % 60) : Math.floor(sec / 60)) + ":" + pad(sec % 60);
  }

  const images = new Map(), waiting = new Map();
  let requests = 0;
  const observer = new IntersectionObserver(entries => {
    for (const {target, isIntersecting} of entries) {
      if (isIntersecting) waiting.set(target, target.dataset.cover);
      else waiting.delete(target);
    }
    loadImages();
  }, {rootMargin: "130px"});
  const pending = new Map();
  function imageFor(key) {
    if (images.has(key)) {
      const url = images.get(key);
      images.delete(key);
      images.set(key, url);
      return Promise.resolve(url);
    }
    if (pending.has(key)) return pending.get(key);
    const [id, , large] = key.split(":");
    const result = api("song_cover", id, !!large).then(url => {
      if (!large) {
        images.set(key, url);
        if (images.size > 200) images.delete(images.keys().next().value);
      }
      return url;
    }).catch(() => "").finally(() => pending.delete(key));
    pending.set(key, result);
    return result;
  }

  function loadImages() {
    while (requests < 3 && waiting.size) {
      const [el, key] = waiting.entries().next().value;
      waiting.delete(el);
      observer.unobserve(el);
      if (!el.isConnected || !el.getClientRects().length) continue;
      requests++;
      imageFor(key).then(url => {
        if (el.isConnected && url && el.dataset.cover === key) {
          const image = new Image();
          image.alt = "";
          image.src = url;
          el.replaceChildren(image);
          if (el.closest("#player-current")) $("player-art-bg").style.backgroundImage = `url("${url}")`;
        }
      }).finally(() => { requests--; loadImages(); });
    }
  }

  function art(track, large = false) {
    const key = track ? track.id + ":" + track.revision + (large ? ":large" : "") : "";
    const hue = track ? parseInt(track.id.slice(0, 5), 16) % 360 : 220;
    return `<span class="p-art" style="--h:${hue}" ${key ? `data-cover="${esc(key)}"` : ""}>${icon("albums", 24)}</span>`;
  }

  function observe() {
    observer.disconnect();
    waiting.clear();
    document.querySelectorAll(".player-ui [data-cover]").forEach(el => {
      if (!el.querySelector("img")) observer.observe(el);
    });
  }

  let messageTimer;
  function notify(message) {
    clearTimeout(messageTimer);
    $("listen-message").textContent = String(message);
    $("listen-message").hidden = false;
    messageTimer = setTimeout(() => { $("listen-message").hidden = true; }, 4000);
  }
  return {icon, button, clock, art, observe, notify};
})();
