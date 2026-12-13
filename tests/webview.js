// Used only by the opt-in ui-smoke build with a disposable HOME.
(async () => {
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  const check = (condition, name) => { if (!condition) throw new Error(name); };
  const initial = document.body.dataset.theme;
  const invoke = (method, ...args) => window.__TAURI__.core.invoke("desktop", {method,args});
  try {
    check(ready, "desktop bridge ready");
    await refresh();
    check($("sb-main").textContent === "Ready", "empty queue");
    $("pause-all").click();
    for(let i=0;i<30 && !$("pause-all").dataset.on;i++) await wait(100);
    check($("pause-all").dataset.on === "1", "pause control");
    let rejected = false;
    try { await api("add", "https://youtube.com.invalid/track"); } catch (_) { rejected = true; }
    check(rejected, "reject unsupported domains");
    // Search pages resolve from the query text locally. Pause keeps the job offline.
    const search = "https://music.youtube.com/search?q=md98-offline-test";
    const ids = await api("add", search + " " + search);
    check(ids.length === 1, "deduplicated batch");
    await api("remove", ids[0]);
    check((await api("status")).jobs.length === 0, "queue removal");
    await api("pause", null, false);
    await loadSettings();
    check($("s-output_dir").value.length > 0, "engine settings");
    tab("settings");
    for (const name of ["macos","macos-dark","win98",initial]) {
      const field = $("theme-select");
      field.value = name;
      field.dispatchEvent(new Event("change"));
      await wait(150);
      check(document.body.dataset.theme === name, "theme selection " + name);
      check(await invoke("test_frame") === name.startsWith("macos"), "native frame " + name);
      check(field.getBoundingClientRect().width > 0, "visible selector");
    }
    if (await invoke("test_audio")) {
      const until = async (condition,name,limit = 110) => {
        for (let i=0;i<limit;i++) { if (condition()) return; await wait(60); }
        throw new Error(name + " " + ($("listen-message").textContent || $("engine-error")?.textContent || ""));
      };
      const find = selector => document.querySelector(selector);
      const click = selector => {
        const node = find(selector);
        check(node && !node.disabled, "click " + selector);
        node.click();
      };
      const nav = view => click('#listen-nav [data-view="' + view + '"]');
      const action = name => click('#player [data-do="' + name + '"]');
      tab("listen");
      await until(() => document.querySelectorAll(".p-track").length === 2, "read two MP3s");
      await until(() => find(".p-track img")?.naturalWidth > 0, "offline thumbnails");
      nav("artists");
      check(find(".p-card strong").textContent === "Mira","artist grouping");
      nav("albums");
      check(find(".p-card strong").textContent === "Light","album grouping");
      nav("playlists");
      click(".p-card");
      check(find(".p-name").textContent === "Dusk","M3U order");
      click('.p-track [data-do="star"]');
      await until(() => find('.p-track [data-do="star"][aria-pressed=true]'), "save star");
      nav("stars");
      check(document.querySelectorAll(".p-track").length === 1,"starred filter");
      click('.p-track [data-do="more"]');
      click('#song-menu button:nth-child(3)');
      await until(() => $("mix-dialog").open, "personal playlist dialog");
      $("mix-name").value = "My test list";
      click('#mix-dialog [type=submit]');
      await until(() => !$("mix-dialog").open && $("listen-nav").textContent.includes("My test list"),"save personal list");
      nav("songs");
      $("listen-search").value = "dusk";
      $("listen-search").dispatchEvent(new Event("input"));
      check(document.querySelectorAll(".p-track").length === 1, "search");
      nav("songs");
      $("listen-sort").value = "title";
      $("listen-sort").dispatchEvent(new Event("change",{bubbles:true}));
      click('#listen-actions [data-do="play-all"]');
      await until(() => Number($("seek").value) > 0.1, "native audio advances");
      action("toggle");
      check(document.body.dataset.playing === "false", "pause");
      $("seek").value = "0.5";
      $("seek").dispatchEvent(new Event("change"));
      await wait(250);
      check(Number($("seek").value) >= 0.4,"seek while paused");
      action("shuffle"); action("shuffle");
      action("expand");
      await until(() => $("player").classList.contains("p-expanded"),"expanded player");
      await wait(1000);
      if (macPlatform) check(await api("fullscreen"), "native full screen");
      action("collapse");
      await until(() => !$("player").classList.contains("p-expanded"),"exit full screen");
      await wait(900);
      action("repeat"); action("repeat"); action("repeat");
      action("queue");
      check(document.querySelectorAll(".p-queue-row").length === 2,"queue view");
      click('#up-next [data-do="queue"]');
      tab("downloads");
      check(!$("player").hidden,"persistent player");
      action("toggle");
      await until(() => find("#player-current .p-name")?.textContent === "Dusk","advance after song end",190);
      action("toggle");
      await wait(300);
      const result = await api("music_catalog");
      check(result.tracks.some(t => t.plays === 1 && t.title === "Dawn"), "count listened song");
      check(result.mixes[0].tracks.length === 1 && result.session.queue.length === 2, "save player session");
      check(!(await api("song_cover","../settings.json")), "reject non-library artwork");
      let blocked = false;
      try { await api("audio","load",{id:"../settings.json"}); } catch (_) { blocked = true; }
      check(blocked,"reject non-library audio");
    }
    check(!$("engine-error"), "no bridge errors");
    await invoke("test_finished","ok");
  } catch(e) {
    await invoke("test_finished",String(e));
  }
})();
