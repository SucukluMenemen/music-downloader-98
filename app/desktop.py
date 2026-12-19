"""Private newline-delimited JSON channel to the Tauri host. No listening socket."""
import json
import os
import shutil
import subprocess
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from main import Api, Engine, LOG_FILE, hard_exit

METHODS = frozenset("""
    status add pause cancel skip_item remove_item history history_remove sync sync_all
    tool_status tool_cancel fix_library duplicates recycle ipod_drives ipod_sync
    ipod_eject ipod_plan bad_files redownload discover discover_cached download_songs
    smart_preview smart_playlists start_upgrade open_file remove retry clear_finished
    open_folder show_file open_log get_settings save_settings slsk_connect
    slsk_disconnect spotify_login spotify_playlists spotify_logout copy_log install_helpers
    music_catalog download_selection song_path song_cover song_mark song_reveal edit_mix save_session
    project_page phone_info phone_enable phone_new_key
""".split())


def open_path(path, reveal=False):
    path = Path(path).resolve(strict=True)
    if os.name == "nt":
        if reveal:
            subprocess.Popen(["explorer", "/select,", str(path)])
        else:
            os.startfile(path)
    elif sys.platform == "darwin":
        subprocess.Popen(["/usr/bin/open", *(["-R"] if reveal else []), str(path)])
    else:
        subprocess.Popen(["xdg-open", str(path.parent if reveal else path)])


class DesktopApi(Api):
    def phone_info(self):
        return self._e.phone.info()

    def phone_enable(self, on):
        return self._e.phone.set_enabled(bool(on))

    def phone_new_key(self):
        return self._e.phone.new_key()

    def music_catalog(self):
        return self._e.listening.catalog()

    def download_selection(self, job_id=None, item_id=None):
        return self._e.listening.download_selection(job_id, item_id)

    def song_path(self, key):
        return str(self._e.listening.path(key))

    def song_cover(self, key, large=False):
        return self._e.listening.cover(key, large)

    def song_mark(self, key, action):
        return self._e.listening.mark(key, action)

    def song_reveal(self, key):
        open_path(self._e.listening.path(key), reveal=True)

    def edit_mix(self, action, mix_id, value=None):
        return self._e.listening.edit_mix(action, mix_id, value)

    def save_session(self, session):
        return self._e.listening.save_session(session)

    def add(self, links):
        # Tauri parses and validates the whole paste before sending one batch.
        if not isinstance(links, list) or not all(isinstance(url, str) for url in links):
            raise ValueError("Expected a list of links")
        return [self._e.add(url) for url in links]

    def open_file(self, path):
        if Path(path).resolve().suffix.lower() not in (".m3u8", ".m3u"):
            raise ValueError("Expected a playlist")
        open_path(path)

    def open_folder(self, path=None):
        folder = Path(path or self._e.settings["output_dir"]).expanduser()
        folder.mkdir(parents=True, exist_ok=True)
        open_path(folder)

    def show_file(self, path):
        open_path(path, reveal=True)

    def open_log(self):
        open_path(LOG_FILE)

    def copy_log(self):
        if os.name == "nt":
            return super().copy_log()
        try:
            cmd = ["pbcopy"] if sys.platform == "darwin" else (
                ["wl-copy"] if shutil.which("wl-copy") else ["xclip", "-selection", "clipboard"])
            subprocess.run(cmd, input=Path(LOG_FILE).read_bytes()[-500000:], check=True, timeout=10)
            return {"ok": True}
        except (OSError, subprocess.SubprocessError) as ex:
            return {"ok": False, "error": str(ex)}

    def install_helpers(self):
        if os.name == "nt":
            return super().install_helpers()
        if sys.platform != "darwin" or not shutil.which("brew"):
            return {"ok": False, "msg": "Install ffmpeg, deno and aria2 with your package manager."}
        try:
            subprocess.run(["brew", "install", "ffmpeg", "deno", "aria2"], check=True,
                           stdout=sys.stderr, timeout=900)
            return {"ok": True, "msg": "Installed via Homebrew."}
        except (OSError, subprocess.SubprocessError) as ex:
            return {"ok": False, "msg": str(ex)}


def private_stdio():
    """Take the protocol pipes for ourselves and give everything else harmless stand-ins.

    Helper programs (ffmpeg, aria2c, deno, ...) inherit stdin and stdout. Some read stdin, and
    a few bytes taken from the middle of a request left a broken line that stopped the engine.
    Our copies are not inheritable; fd 0 becomes the null device and fd 1 points at stderr."""
    commands = os.fdopen(os.dup(0), "rb")
    output = os.fdopen(os.dup(1), "w", encoding="utf-8")
    null = os.open(os.devnull, os.O_RDONLY)
    os.dup2(null, 0)
    os.close(null)
    os.dup2(2, 1)
    if os.name == "nt":
        # Child processes get GetStdHandle(), which dup2 may leave on the old pipe.
        import ctypes
        import msvcrt
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.SetStdHandle.argtypes = (ctypes.c_uint32, ctypes.c_void_p)
        kernel32.SetStdHandle(-10 & 0xFFFFFFFF, msvcrt.get_osfhandle(0))  # STD_INPUT_HANDLE
        kernel32.SetStdHandle(-11 & 0xFFFFFFFF, msvcrt.get_osfhandle(1))  # STD_OUTPUT_HANDLE
    sys.stdin = open(os.devnull, encoding="utf-8")
    return commands, output


def serve():
    commands, output = private_stdio()
    write_lock = threading.Lock()
    api = DesktopApi(Engine())

    def respond(message):
        reply = {"id": message["id"]}
        try:
            method = message["method"]
            if method not in METHODS:
                raise ValueError("Unknown desktop operation")
            reply["result"] = getattr(api, method)(*message["args"])
            line = json.dumps(reply, allow_nan=False)
        except Exception as exc:
            line = json.dumps({"id": reply["id"], "error": str(exc)})
        with write_lock:
            print(line, file=output, flush=True)

    # A browser login or a long library scan must not block pause and cancel.
    pool = ThreadPoolExecutor(max_workers=6)
    reason = "the app closed"
    try:
        for line in commands:
            try:
                message = json.loads(line)
            except ValueError:
                # Never stop the engine (and every download) over one unreadable request.
                api._e.log(f"Engine: ignored an unreadable request ({line[:60]!r}).")
                continue
            pool.submit(respond, message)
    except BaseException as exc:
        import traceback
        reason = "".join(traceback.format_exception(exc))
        raise
    finally:
        api._e.log("Engine stopping: " + reason)
        pool.shutdown(wait=False, cancel_futures=True)
        hard_exit(api._e)


if __name__ == "__main__":
    serve()
