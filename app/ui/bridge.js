// Reuse the same UI with the original Windows host and the Tauri desktop host.
(() => {
  if (!window.__TAURI__) return;
  const call = (method, ...args) => window.__TAURI__.core.invoke("desktop", { method, args });
  window.setNativeFrame = enabled => call("native_frame", enabled);
  window.pywebview = { api: new Proxy({}, {
    get: (_, method) => (...args) => call(method, ...args)
  }) };
  window.addEventListener("unhandledrejection", event => {
    const status = document.getElementById("sb-main");
    if (status) status.textContent = String(event.reason);
    if (!document.getElementById("engine-error")) {
      const banner = document.createElement("div");
      banner.id = "engine-error";
      banner.role = "alert";
      banner.textContent = String(event.reason) + " ";
      const dismiss = document.createElement("button");
      dismiss.textContent = "Dismiss";
      dismiss.onclick = () => banner.remove();
      banner.append(dismiss);
      document.getElementById("main").prepend(banner);
    }
  });
  document.addEventListener("DOMContentLoaded", () => window.dispatchEvent(new Event("pywebviewready")));
})();
