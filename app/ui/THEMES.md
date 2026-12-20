Choose a theme from **View → Theme** or **Settings → Appearance**. The choice is saved locally and takes effect immediately. Windows 98 remains the default; Wood, 2007 Portable, 80s Hi-Fi and Dark remain available. macOS Light and macOS Dark use system typography and native window decorations in the Tauri app.

To add a theme:

1. Add an `{ id, label }` entry to `THEME_REGISTRY` in `themes.js`. The View menu and Appearance selector update automatically. Use `nativeFrame: true` when the theme should use the operating system window frame.
2. Add a `body[data-theme=your-id]` block in `themes.css` defining `--t-desk`, `--t-face`, `--t-field`, `--t-text`, `--t-muted`, `--t-accent`, `--t-accent-text`, `--t-title`, `--t-line`, `--t-radius`, `--t-font`, `--t-good` and `--t-bad`. See the existing themes as examples.
3. Scope layout overrides under your theme selector. Keep `win98.css` as the original baseline. Check Downloads, Settings, Library, menus and dialogs in both empty and populated states.

`setTheme()` validates stored theme IDs, updates both controls, and asks the Tauri bridge to change window decorations. Original pywebview hosts retain the custom window controls.
