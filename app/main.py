"""Music Downloader 98 - desktop window (pywebview / Edge WebView2)."""
import os
import shutil
import subprocess
import sys
import threading

FROZEN = getattr(sys, "frozen", False)       # running as the packaged .exe
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

# pythonw.exe has no console: give libraries somewhere to print
if sys.stdout is None or sys.stderr is None:
    _logdir = os.path.join(os.environ.get("APPDATA", os.path.expanduser("~")), "MusicDownloader98") if FROZEN else os.path.dirname(os.path.abspath(__file__))
    os.makedirs(_logdir, exist_ok=True)
    _sink = open(os.path.join(_logdir, "console.log"), "w", encoding="utf-8", buffering=1)
    sys.stdout = sys.stdout or _sink
    sys.stderr = sys.stderr or _sink

from musicdl import fastdns  # noqa: E402

if __name__ == "__main__":
    fastdns.install()
    import webview

from musicdl.config import APP_NAME, LOG_FILE  # noqa: E402
from musicdl.engine import Engine  # noqa: E402

HERE = sys._MEIPASS if FROZEN else os.path.dirname(os.path.abspath(__file__))


class Api:
    def __init__(self, engine):
        self._e = engine
        self._window = None

    def project_page(self):
        import webbrowser
        return webbrowser.open("https://github.com/SucukluMenemen/music-downloader-98")

    # --- downloads
    def status(self, log_from=0, known_revision=None):
        return self._e.status(log_from, known_revision)

    def add(self, url):
        added = []
        for line in (url or "").replace(",", "\n").split():
            if line.strip():
                added.append(self._e.add(line))
        return added

    def pause(self, job_id=None, on=True):
        self._e.pause(job_id, bool(on))

    def cancel(self, job_id):
        self._e.cancel(int(job_id))

    def skip_item(self, item_id):
        self._e.skip_item(int(item_id))

    def remove_item(self, item_id):
        self._e.remove_item(int(item_id))

    def history(self):
        return {"entries": self._e.history, "upgradable": len(self._e.upgrade_candidates()),
                "upgradable_mp3": len(self._e.upgrade_candidates("mp3"))}

    def history_remove(self, url):
        self._e.history_remove(url)

    def sync(self, url):
        return self._e.add(url)

    def sync_all(self):
        return self._e.sync_all()

    def tool_status(self):
        return self._e.tool

    def tool_cancel(self):
        self._e.tool["cancel"] = True

    def fix_library(self):
        return self._e.fix_library()

    def duplicates(self):
        return self._e.duplicates()

    def recycle(self, path):
        return self._e.recycle(path)

    def ipod_drives(self):
        return self._e.ipod_drives()

    def ipod_sync(self, drive=None, playlists=None, loose=True, drop=None):
        try:
            return self._e.ipod_sync(drive, playlists, bool(loose), drop or ())
        except Exception as ex:
            return {"error": str(ex)}

    def ipod_eject(self, drive=None):
        try:
            return self._e.ipod_eject(drive)
        except Exception as ex:
            return {"ok": False, "msg": str(ex)}

    def ipod_plan(self, drive=None):
        try:
            return self._e.ipod_plan(drive)
        except Exception as ex:
            return {"error": str(ex)}

    def bad_files(self):
        return self._e.bad_files()

    def redownload(self, paths):
        return self._e.redownload(paths)

    def discover(self):
        return self._e.discover()

    def discover_cached(self):
        return self._e.discover_cached()

    def download_songs(self, name, songs):
        return self._e.download_songs(name, songs)

    def smart_preview(self):
        return self._e.smart_preview()

    def smart_playlists(self):
        try:
            self._e._refresh_playlists(None)
            return True
        except Exception as ex:
            return {"error": str(ex)}

    def start_upgrade(self, mode="flac"):
        return self._e.start_upgrade(mode)

    def open_file(self, path):
        if path and os.path.exists(path):
            os.startfile(path)

    def remove(self, job_id):
        self._e.remove(int(job_id))

    def retry(self, job_id, interrupted_only=False):
        self._e.retry(int(job_id), bool(interrupted_only))

    def clear_finished(self):
        self._e.clear_finished()

    def open_folder(self, path=None):
        path = path or self._e.settings["output_dir"]
        os.makedirs(path, exist_ok=True)
        os.startfile(path)

    def show_file(self, path):
        if path and os.path.exists(path):
            subprocess.Popen(["explorer", "/select,", os.path.normpath(path)])

    def open_log(self):
        os.startfile(LOG_FILE)

    # --- settings
    def get_settings(self):
        s = self._e.settings
        d = s.public()
        d["_found"] = {"aria2c": s.aria2c() or "", "ffmpeg": s.ffmpeg_dir() or "", "telluride": s.telluride() or "",
                       "deno": s.deno() or ""}
        # Reporting the saved session must never prompt for access to it.
        d["_spotify_logged_in"] = bool(d["spotify_client_id"] and d["spotify_refresh_token_set"]
                                       and not d["spotify_refresh_token_locked"])
        return d

    def save_settings(self, values):
        # empty secret fields mean "keep what's saved"
        for k in ("slsk_password", "spotify_client_secret"):
            if not values.get(k):
                values.pop(k, None)
        st = self._e.settings
        old_user, old_share = st["slsk_username"], st["slsk_share_downloads"]
        st.update(values)
        if any(key.startswith("spotify_") for key in values):
            self._e.spotify._token = None
        if values.get("slsk_password") or old_user != st["slsk_username"]:
            self._e.slsk.disconnect()
        elif old_share != st["slsk_share_downloads"] and self._e.slsk.connected:
            def reconnect():                 # sharing on/off needs a fresh login
                self._e.slsk.disconnect()
                self._e.slsk.connect()
            threading.Thread(target=reconnect, daemon=True).start()
        else:
            self._e.slsk.apply_upload_limits()      # speed caps apply right away
        return self.get_settings()

    def browse_folder(self):
        r = self._window.create_file_dialog(webview.FOLDER_DIALOG, directory=self._e.settings["output_dir"])
        return r[0] if r else None

    def slsk_connect(self):
        self._e.slsk.disconnect()
        self._e.settings.retry_secret("slsk_password")
        ok = self._e.slsk.connect(force=True)
        return {"ok": ok, "status": self._e.slsk.status}

    def slsk_disconnect(self):
        self._e.slsk.disconnect()

    def spotify_login(self):
        try:
            self._e.spotify.login()
            return {"ok": True}
        except Exception as ex:
            return {"ok": False, "error": str(ex)}

    def spotify_playlists(self):
        try:
            self._e.settings.retry_secret("spotify_refresh_token")
            if not self._e.spotify.logged_in():
                if self._e.settings.secret_locked("spotify_refresh_token"):
                    return {"error": "Saved Spotify login is unavailable. Unlock it and try again."}
                return {"error": "Log in to Spotify first (Settings > Spotify > Log in to Spotify...)."}
            return {"playlists": self._e.spotify.my_playlists()}
        except Exception as ex:
            return {"error": str(ex)}

    def spotify_logout(self):
        self._e.settings.update({"spotify_refresh_token": ""})
        self._e.spotify._token = None

    # --- window chrome (frameless Win98 title bar)
    def minimize(self):
        self._window.minimize()

    def toggle_maximize(self):
        w = self._window
        if getattr(self, "_max", False):
            w.restore()
            self._max = False
        else:
            self._fit_work_area()
            w.maximize()
            self._max = True

    def _fit_work_area(self):
        """Frameless windows maximize over the taskbar; cap them to the screen's work area."""
        try:
            from System import Action
            from System.Drawing import Rectangle
            from System.Windows.Forms import Screen
            form = self._window.native

            def apply():
                scr = Screen.FromHandle(form.Handle)
                wa, b = scr.WorkingArea, scr.Bounds
                form.MaximizedBounds = Rectangle(wa.X - b.X, wa.Y - b.Y, wa.Width, wa.Height)
            form.Invoke(Action(apply))
        except Exception as ex:
            print("work area:", ex)

    def copy_log(self):
        """Put the whole log file on the clipboard."""
        try:
            with open(LOG_FILE, encoding="utf-8", errors="replace") as f:
                text = f.read()[-500000:]
            subprocess.run(["clip"], input=text.encode("utf-16-le"), creationflags=0x08000000, check=True)
            return {"ok": True}
        except Exception as ex:
            return {"ok": False, "error": str(ex)}

    def install_helpers(self):
        """Install the free helpers the app needs (ffmpeg, Deno) with Windows' own winget."""
        s = self._e.settings
        need = [pkg for pkg, ok in (("Gyan.FFmpeg", s.ffmpeg_dir()), ("DenoLand.Deno", s.deno())) if not ok]
        if not need:
            return {"ok": True, "msg": "Everything is already installed."}
        try:
            for pkg in need:
                subprocess.run(["winget", "install", "-e", "--id", pkg, "--accept-source-agreements", "--accept-package-agreements"],
                               creationflags=0x08000000, timeout=900)
        except Exception as ex:
            return {"ok": False, "msg": f"Couldn't install ({ex}). Install them by hand: winget install Gyan.FFmpeg DenoLand.Deno"}
        ok = bool(s.ffmpeg_dir() and s.deno())
        return {"ok": ok, "msg": "Installed." if ok else "Installed, but not found yet: restart the app."}

    def resize(self, w, h):
        self._window.resize(max(720, int(w)), max(480, int(h)))

    def close(self):
        threading.Thread(target=self._close, daemon=True).start()

    def _close(self):
        hard_exit(self._e)


def hard_exit(engine, grace=3):
    """Always quits, even mid-download or mid-login: tidy up for a few seconds at most, end the
    aria2c / ffmpeg / deno helpers, then end the process."""
    t = threading.Thread(target=engine.shutdown, daemon=True)
    t.start()
    t.join(grace)
    try:
        import psutil
        for p in psutil.Process().children(recursive=True):
            if not p.name().lower().startswith("msedgewebview2"):
                try:
                    p.kill()
                except Exception:
                    pass
    except Exception:
        pass
    os._exit(0)


def _taskbar_identity(window):
    """Store Python runs as a packaged app, so Windows shows Python's logo in the taskbar.
    Giving the window its own app id + icon makes it a separate taskbar button with our icon."""
    try:
        from win32com.propsys import propsys, pscon
        hwnd = window.native.Handle.ToInt64()
        store = propsys.SHGetPropertyStoreForWindow(hwnd, propsys.IID_IPropertyStore)
        ico = os.path.join(HERE, "ui", "icon.ico")
        cmd = f'"{sys.executable}"' if FROZEN else f'"{sys.executable.replace("python.exe", "pythonw.exe")}" "{os.path.join(HERE, "main.py")}"'
        for key, val in ((pscon.PKEY_AppUserModel_ID, "MusicDownloader98.App"),
                         (pscon.PKEY_AppUserModel_RelaunchCommand, cmd),
                         (pscon.PKEY_AppUserModel_RelaunchDisplayNameResource, APP_NAME),
                         (pscon.PKEY_AppUserModel_RelaunchIconResource, ico + ",0")):
            store.SetValue(key, propsys.PROPVARIANTType(val))
        store.Commit()
    except Exception as ex:
        print("taskbar identity:", ex)


def main():
    # Own taskbar identity, so Windows shows our icon instead of grouping us under Python's.
    try:
        import ctypes
        ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID("MusicDownloader98.App")
    except Exception:
        pass
    engine = Engine()
    api = Api(engine)
    window = webview.create_window(APP_NAME, os.path.join(HERE, "ui", "index.html"), js_api=api,
                                   width=1240, height=720, min_size=(720, 480), frameless=True, easy_drag=False,
                                   background_color="#008080")
    api._window = window
    window.events.closed += lambda: hard_exit(engine)
    window.events.shown += lambda: _taskbar_identity(window)
    # WebView2 caches the page's css/js: drop that cache so app updates always show up
    store = os.path.join(os.environ.get("APPDATA", HERE), "MusicDownloader98", "webview")
    for sub in ("Cache", "Code Cache"):
        shutil.rmtree(os.path.join(store, "EBWebView", "Default", sub), ignore_errors=True)
    webview.start(gui="edgechromium", debug="--debug" in sys.argv, private_mode=False, icon=os.path.join(HERE, "ui", "icon.ico"),
                  storage_path=os.path.join(os.environ.get("APPDATA", HERE), "MusicDownloader98", "webview"))
    os._exit(0)


if __name__ == "__main__":
    main()
