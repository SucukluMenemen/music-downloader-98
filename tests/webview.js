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
    check(!$("engine-error"), "no bridge errors");
    await invoke("test_finished","ok");
  } catch(e) {
    await invoke("test_finished",String(e));
  }
})();
