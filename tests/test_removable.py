"""Portable profiles are independent of mount paths, user settings and keychains."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

APP = Path(__file__).resolve().parents[1] / "app"
SEED = """
from pathlib import Path
import threading
from musicdl import engine as e, libtools
from musicdl.config import Settings
from musicdl.resolver import Track

settings = Settings()
settings.update(dict(portable_theme="macos", output_dir="/ignored", slsk_password="private-fixture",
                     spotify_client_secret="private-fixture", spotify_refresh_token="private-fixture"))
assert settings["slsk_password"] == "private-fixture"
library = Path(settings["output_dir"])
song = library / "Björk" / "Album" / "Tone.mp3"
song.parent.mkdir(parents=True)
song.write_bytes(b"fixture")
worker = e.Engine.__new__(e.Engine)
worker.settings = settings
worker.log = lambda msg: None
worker.library, worker.history, worker._store_lock = {}, [], threading.Lock()
job = e.Job("spotify:liked")
job.name, job.kind, job.source = "My tracks", "playlist", "spotify"
item = e.Item(job, Track("Björk", "Tone"))
item.file, item.status = str(song), "Done"
job.items = [item]
worker._remember(item)
worker.write_playlist(job, final=True)
worker._save_history(job)
worker.jobs = [job]
worker.downloads = e.DownloadJournal(worker)
worker.downloads.flush(close=True)
listen = e.ListeningLibrary(worker)
key = listen.catalog()["tracks"][0]["id"]
listen.mark(key, "star")
listen.mark(key, "played")
mix = listen.edit_mix("create", "", "My portable playlist")[0]
listen.edit_mix("tracks", mix["id"], [key])
listen.save_session(dict(queue=[key], order=[0], position=12, index=0, repeat="off", shuffle=False, volume=.5, muted=False))
libtools.smart_playlists(str(library), e.PLAYS_FILE)
"""
CHECK = """
from pathlib import Path
from musicdl import engine as e
from musicdl.config import Settings, DATA_DIR, SECRET_KEYS
settings = Settings()
assert settings.public()["_portable"] and settings["portable_theme"] == "macos"
assert all(not settings[k] for k in SECRET_KEYS)
assert Path(settings["output_dir"]) == Path(DATA_DIR) / "Music"
song, = e._load_json(e.LIBRARY_FILE, {})
assert Path(song).read_bytes() == b"fixture"
playlist = Path(e._load_json(e.HISTORY_FILE, [])[0]["playlist"])
assert playlist.is_file()
worker = e.Engine(connect_soulseek=False)
job, = worker.jobs
assert job.restored and job.items[0].file == song
catalog = worker.listening.catalog()
track, = catalog["tracks"]
assert track["starred"] and track["plays"] == 1
assert catalog["session"]["queue"] == catalog["mixes"][0]["tracks"] == [track["id"]]
assert worker.listening.download_selection(job_id=job.id)["ids"] == [track["id"]]
worker.shutdown()
for p in playlist.parent.glob("*.m3u8"):
    entry = [s for s in p.read_text(encoding="utf-8-sig").splitlines() if not s.startswith("#")][0]
    assert not Path(entry).is_absolute()
    assert (p.parent / entry).resolve() == Path(song).resolve()
"""


class RemovableTests(unittest.TestCase):
    def test_move(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            home, first, second = root / 'home', root / 'First location', root / 'Moved'
            home.mkdir()
            env = dict(os.environ, HOME=str(home), USERPROFILE=str(home), APPDATA=str(home),
                       XDG_CONFIG_HOME=str(home), PYTHONPATH=str(APP), PYTHONUTF8='1')
            env['MD98_PORTABLE_DIR'] = str(first / 'Data')
            subprocess.run([sys.executable, "-c", SEED], env=env, check=True, timeout=45)
            data = first / 'Data'
            self.assertTrue((data / 'app.log').is_file())
            for path in data.glob('*.json'):
                text = path.read_text(encoding='utf-8')
                self.assertNotIn('private-fixture', text)
                self.assertNotIn('First location', text)
            self.assertNotIn("slsk_password", json.loads((data / 'settings.json').read_text()))
            first.rename(second)
            env['MD98_PORTABLE_DIR'] = str(second / 'Data')
            subprocess.run([sys.executable, "-c", CHECK], env=env, check=True, timeout=45)
            self.assertFalse(any(home.rglob("settings.json")))
