// Add a theme here and its body[data-theme=...] tokens in themes.css.
// Both the View menu and Appearance settings are built from this registry.
const THEME_REGISTRY = Object.freeze([
  { id: "win98", label: "Windows 98" },
  { id: "wood", label: "Wood" },
  { id: "portable", label: "2007 Portable" },
  { id: "hifi", label: "80s Hi-Fi" },
  { id: "dark", label: "Dark" },
  { id: "macos", label: "macOS Light", nativeFrame: true },
  { id: "macos-dark", label: "macOS Dark", nativeFrame: true },
]);
function setTheme(name, persist = true) {
  const theme = THEME_REGISTRY.find(t => t.id === name) || THEME_REGISTRY[0];
  document.body.dataset.theme = theme.id;
  document.body.dataset.nativeFrame = String(!!theme.nativeFrame && !!window.__TAURI_INTERNALS__);
  if (persist) {
    if (window.md98Portable) window.pywebview.api.save_settings({portable_theme: theme.id});
    else localStorage.setItem("theme", theme.id);
  }
  document.querySelectorAll("[data-theme-choice]").forEach(el => {
    el.setAttribute("aria-checked", String(el.dataset.themeChoice === theme.id));
  });
  const select = document.getElementById("theme-select");
  if (select) select.value = theme.id;
  if (typeof window.setNativeFrame === "function") {
    Promise.resolve(window.setNativeFrame(!!theme.nativeFrame)).catch(console.error);
  }
}
const themeMenu = document.getElementById("theme-menu");
THEME_REGISTRY.forEach(theme => {
  const item = document.createElement("div");
  item.textContent = "Theme: " + theme.label;
  item.dataset.themeChoice = theme.id;
  item.setAttribute("role", "menuitemradio");
  item.tabIndex = 0;
  item.onclick = () => setTheme(theme.id);
  item.onkeydown = event => {
    if (event.key === "Enter" || event.key === " ") { event.preventDefault(); setTheme(theme.id); }
  };
  themeMenu.appendChild(item);
  const option = document.createElement("option");
  option.value = theme.id; option.textContent = theme.label;
  document.getElementById("theme-select").appendChild(option);
});
let savedTheme;
try { savedTheme = localStorage.getItem("theme"); } catch (_) { /* default */ }
setTheme(savedTheme || "win98", false);
window.addEventListener("pywebviewready", () => setTheme(document.body.dataset.theme, false));
const hostPlatform = navigator.platform || navigator.userAgent;
const macPlatform = /Mac/i.test(hostPlatform);
document.getElementById("copy-shortcut").textContent = macPlatform ? "⌘C" : "Ctrl+C";
document.getElementById("helper-hint").textContent = macPlatform
  ? "The button installs ffmpeg, Deno and aria2 using Homebrew."
  : /Win/i.test(hostPlatform)
    ? "Free programs for YouTube audio. Installed with Windows’ winget."
    : "Install ffmpeg and Deno using your distribution’s package manager. The button checks helper availability.";
