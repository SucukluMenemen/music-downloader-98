"""Offline audio regression: run with `python -m unittest discover -s tests`.

Uses a generated tone and a disposable HOME; never loads personal settings.
"""
import atexit
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

_sandbox = tempfile.TemporaryDirectory(prefix="md98_tests_")
atexit.register(_sandbox.cleanup)
os.environ["HOME"] = _sandbox.name
os.environ["APPDATA"] = _sandbox.name
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import mutagen
from musicdl import engine
from musicdl.config import Settings
from musicdl.resolver import Track


def verify_pipeline(case, source, root, duration):
    """Exercise production finalization/storage without background workers or logins."""
    settings = Settings()
    settings.data.update(output_dir=str(root / "library"), playlist_dir="",
                         replaygain=False, lyrics=False, use_soulseek=False)
    worker = engine.Engine.__new__(engine.Engine)
    worker.settings = settings
    worker.history, worker.library = [], {}
    worker._store_lock, worker._lib_lock = threading.Lock(), threading.Lock()
    worker._lib, worker._lib_time = [], 0
    worker.log = lambda message: None
    track = Track("YJJcoolcool", "Short Beep", "Audio smoke test", duration,
                  number=1, year="2024")
    job = engine.Job("https://commons.wikimedia.org/wiki/File:Short_Beep.ogg")
    job.name, job.kind, job.source = "Audio smoke test", "playlist", "fixture"
    item = engine.Item(job, track)
    item.source = "Licensed fixture"
    job.items = [item]
    case.assertEqual(engine.check_length(str(source), track), str(source))
    with patch.object(engine, "HISTORY_FILE", str(root / "history.json")), \
            patch.object(engine, "LIBRARY_FILE", str(root / "library.json")):
        worker._finish(item, str(source), [])
        case.assertEqual(item.status, "Done")
        audio = mutagen.File(item.file, easy=True)
        case.assertEqual(audio["title"], [track.title])
        case.assertEqual(audio["artist"], [track.artist])
        case.assertEqual(audio["album"], [track.album])
        case.assertGreater(audio.info.length, 0)
        case.assertTrue(engine.describe(item.file).startswith("MP3"))
        worker._remember(item)
        worker.write_playlist(job, final=True)
        worker._save_history(job)
        playlist = Path(job.playlist_files[0]).read_text(encoding="utf-8-sig")
        case.assertIn("#EXTM3U", playlist)
        case.assertIn(item.file, playlist)
        case.assertEqual(json.loads((root / "history.json").read_text())[0]["ok"], 1)
        case.assertIn(item.file, json.loads((root / "library.json").read_text()))
        duplicate = engine.Item(job, track)
        worker._process_one(duplicate)
        case.assertEqual(duplicate.status, "Skipped")
        case.assertEqual(duplicate.file, item.file)
        case.assertEqual(len(list((root / "library").rglob("*.mp3"))), 1)


class AudioTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg required")
    def test_generated_audio_pipeline_and_preview_rejection(self):
        with tempfile.TemporaryDirectory(prefix="audio_offline_") as folder:
            root = Path(folder)
            source = root / "tone.mp3"
            subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                            "sine=frequency=1000:duration=1", "-c:a", "libmp3lame",
                            str(source)], check=True, capture_output=True)
            preview = root / "preview.mp3"
            shutil.copyfile(source, preview)
            with self.assertRaisesRegex(RuntimeError, "preview"):
                engine.check_length(str(preview), Track("", "", duration=10))
            self.assertFalse(preview.exists())
            verify_pipeline(self, source, root, duration=1)


if __name__ == "__main__":
    unittest.main()
