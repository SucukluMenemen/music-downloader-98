"""Regression coverage for read-only indexing, restarts and portable storage."""
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
from threading import Lock
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))
from seed_player import seed
from musicdl import downloads, listening
from musicdl.resolver import Track


class IsolatedLibrary(unittest.TestCase):
    def setUp(self):
        sandbox = tempfile.TemporaryDirectory()
        self.addCleanup(sandbox.cleanup)
        self.data = Path(sandbox.name).resolve()
        self.root = self.data / "Music"
        self.worker = SimpleNamespace(settings={"output_dir": str(self.root)}, log=Mock(), jobs=[],
                                      history=[], library={}, _store_lock=Lock())
        for module in (downloads, listening):
            self.enterContext(patch.object(module, "DATA_DIR", str(self.data)))
        self.enterContext(patch.object(downloads, "PORTABLE_DIR", str(self.data)))

    def hashes(self):
        return {p.relative_to(self.root): hashlib.sha256(p.read_bytes()).digest()
                for p in self.root.rglob("*") if p.is_file()}

    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg required")
    def test_art_playlist_filters_progress_and_restart(self):
        seed(self.root)
        playlist = self.root / "Playlists" / "Evening.m3u8"
        with playlist.open("a", encoding="utf-8") as f:
            f.write("../Mira/Light/Dusk.mp3\n../../secret.mp3\nhttps://example.invalid/audio.mp3\n")
        before = self.hashes()
        lib = listening.ListeningLibrary(self.worker)
        catalog = lib.catalog()
        self.assertEqual(len(catalog["tracks"]), 2)
        tracks = {t["title"]: t for t in catalog["tracks"]}
        dawn, dusk = tracks["Dawn"]["id"], tracks["Dusk"]["id"]
        self.assertEqual(tracks["Dawn"]["album"], "Light")
        self.assertEqual(tracks["Dusk"]["artists"], ["Mira"])
        self.assertEqual(catalog["playlists"][0]["tracks"], [dusk, dawn, dusk])
        self.assertEqual(catalog["playlists"][0]["missing"], 2)
        self.assertTrue(lib.cover(dawn).startswith("data:image/jpeg;base64,"))
        self.assertFalse(lib.cover("../settings.json"))
        with self.assertRaises(ValueError):
            lib.path(str(self.root / "Mira/Light/Dusk.mp3"))
        self.assertGreater(lib.mark(dawn, "star"), 0)
        lib.mark(dawn, "played")
        lib.mark(dawn, "played")
        mix = lib.edit_mix("create", "", "Morning")[0]
        self.assertEqual(lib.edit_mix("tracks", mix["id"], [dawn, dusk, dawn])[0]["tracks"], [dawn,dusk])
        with self.assertRaises(ValueError):
            lib.edit_mix("tracks", mix["id"], ["/some/file"])
        with self.assertRaises(ValueError):
            lib.edit_mix("create", "", "morning")
        session = dict(queue=[dawn, dusk], order=[1, 0], shuffle=True, repeat="one", volume=.4, muted=True,
                       index=0, position=1.5)
        lib.save_session(session)
        with self.assertRaises(ValueError):
            lib.save_session({**session, "order":[0,0]})
        with self.assertRaises(ValueError):
            lib.save_session({**session, "queue":["arbitrary path"]})
        lib = listening.ListeningLibrary(self.worker)
        saved = lib.catalog()
        self.assertEqual(saved["session"], session)
        self.assertNotIn(str(self.root), lib.state_file.read_text())
        self.assertEqual(saved["mixes"][0]["name"], "Morning")
        t = next(t for t in saved["tracks"] if t["id"] == dawn)
        self.assertTrue(t["starred"])
        self.assertEqual(t["plays"], 2)
        self.assertGreater(t["last"], 0)
        self.assertEqual(lib.mark(dawn,"unstar"),0)
        self.assertEqual(lib.edit_mix("rename",mix["id"],"Afternoon")[0]["name"],"Afternoon")
        self.assertEqual(lib.edit_mix("delete",mix["id"]),[])
        self.assertEqual(before, self.hashes())

    def test_recover_hidden_tracks_and_legacy_downloads_without_touching_music(self):
        from musicdl.engine import Engine
        path = self.root / ".Artist" / ".Song.mp3"
        path.parent.mkdir(parents=True)
        path.write_bytes(b"fixture")
        self.worker.library[str(path)] = {"artist":".Artist", "title":".Song"}
        playlist = self.root / "list.m3u8"
        playlist.write_text(".Artist/.Song.mp3\n")
        self.worker.history = [dict(name="Old", kind="playlist", source="spotify", url="spotify:liked",
                                    when="", total=2, ok=1, playlist=str(playlist))]
        before = self.hashes()
        worker = self.worker
        worker.TERMINAL = Engine.TERMINAL
        worker.downloads = downloads.DownloadJournal(worker)
        self.assertFalse(worker.downloads.warning)
        job, = worker.jobs
        self.assertTrue(job.legacy)
        self.assertEqual(job.items[0].file,str(path))
        self.assertEqual(job.original_total, 2)
        worker.downloads.flush(close=True)
        self.assertNotIn(str(self.data),worker.downloads.path.read_text())
        worker.jobs = []
        worker.downloads = downloads.DownloadJournal(worker)
        self.assertEqual(worker.jobs[0].items[0].status,"Done")
        Engine.clear_finished(worker)
        self.assertEqual(worker.jobs,[])
        worker.downloads = downloads.DownloadJournal(worker)
        self.assertEqual(worker.jobs,[])  # an intentionally cleared queue stays empty
        self.assertEqual(before,self.hashes())

    def test_resume_only_the_interrupted_track(self):
        from musicdl.engine import Engine, Job, Item
        worker = self.worker
        self.root.mkdir()
        completed = self.root / "done.mp3"
        completed.write_bytes(b"complete")
        worker.downloads = downloads.DownloadJournal(worker)
        job = Job("spotify:liked")
        job.name, job.folder, job.kind = "Playlist", str(self.root), "playlist"
        for state in ("Done", "Downloading", "Cancelled", "Failed"):
            item = Item(job, Track("Mira", state, number=len(job.items)+1))
            item.status = state
            if state == "Done":
                item.file = str(completed)
            job.items.append(item)
        worker.jobs.append(job)
        worker.downloads.flush(close=True)
        worker.jobs = []
        worker.downloads = downloads.DownloadJournal(worker)
        job, = worker.jobs
        self.assertEqual([it.status for it in job.items],["Done","Interrupted","Cancelled","Failed"])
        self.assertTrue(job.restored and job.started and job.ready)
        worker.TERMINAL = Engine.TERMINAL
        Engine.clear_finished(worker)
        self.assertEqual(len(worker.jobs),1)
        worker.pool, worker._process = Mock(), Mock()
        Engine.retry(worker, job.id, True)
        worker.pool.submit.assert_called_once_with(worker._process, job.items[1])
        self.assertEqual([it.status for it in job.items],["Done","Queued","Cancelled","Failed"])
        worker.downloads.flush(close=True)
        self.assertEqual(completed.read_bytes(),b"complete")

    def test_no_external_file_access_or_symlink_escape(self):
        self.root.mkdir()
        external = self.data / "outside.mp3"
        external.write_bytes(b"private")
        link = self.root / "song.mp3"
        link.write_bytes(b"music")
        self.worker.library[str(link)] = dict(title="test")
        lib = listening.ListeningLibrary(self.worker)
        key = lib.catalog()["tracks"][0]["id"]
        link.unlink()
        with self.assertRaises(ValueError):
            lib.path(key)
        try:
            link.symlink_to(external)
        except OSError:
            return  # creating symlinks may require Windows Developer Mode
        with self.assertRaises(ValueError):
            lib.path(key)
        self.assertEqual(lib.catalog()["tracks"],[])

    def test_tags_are_read_once_and_again_after_a_change(self):
        song = self.root / "Mira" / "Light" / "Dusk.mp3"
        song.parent.mkdir(parents=True)
        song.write_bytes(b"music")
        reads = []
        def fake_tags(path, modified):
            reads.append(path)
            return dict(title="Dusk", artist="Mira", duration=1)
        with patch.object(listening, "_tags", fake_tags):
            self.assertEqual(listening.ListeningLibrary(self.worker).catalog()["tracks"][0]["title"], "Dusk")
            # A restart reads the cache, not the file.
            self.assertEqual(listening.ListeningLibrary(self.worker).catalog()["tracks"][0]["artist"], "Mira")
            self.assertEqual(len(reads), 1)
            song.write_bytes(b"changed music")
            listening.ListeningLibrary(self.worker).catalog()
            self.assertEqual(len(reads), 2)
            # A missing folder (unplugged drive) keeps the cache.
            moved = self.data / "away"
            self.root.rename(moved)
            self.assertEqual(listening.ListeningLibrary(self.worker).catalog()["tracks"], [])
            moved.rename(self.root)
            listening.ListeningLibrary(self.worker).catalog()
            self.assertEqual(len(reads), 2)

    @unittest.skipUnless(sys.platform == "win32", "junctions are Windows only")
    def test_junction_out_of_the_folder_is_skipped(self):
        import subprocess
        outside = self.data / "outside"
        outside.mkdir()
        (outside / "private.mp3").write_bytes(b"private")
        self.root.mkdir()
        (self.root / "inner").mkdir()
        (self.root / "inner" / "song.mp3").write_bytes(b"music")
        subprocess.run(["cmd", "/c", "mklink", "/J", str(self.root / "escape"), str(outside)],
                       check=True, capture_output=True)
        subprocess.run(["cmd", "/c", "mklink", "/J", str(self.root / "alias"), str(self.root / "inner")],
                       check=True, capture_output=True)
        found = {p.name for p, _, _ in listening.local_files(self.root, {})}
        self.assertEqual(found, {"song.mp3"})

    def test_unreadable_state_preserved(self):
        for name in ("downloads", "listening"):
            (self.data / (name+".json")).write_text("bad json")
        journal = downloads.DownloadJournal(self.worker)
        self.assertTrue(journal.warning)
        journal.flush(close=True)
        self.assertEqual(journal.path.read_text(),"bad json")
        lib = listening.ListeningLibrary(self.worker)
        self.assertTrue(lib.catalog()["readOnly"])
        with self.assertRaises(ValueError):
            lib.edit_mix("create","","New")
        self.assertEqual(lib.state_file.read_text(),"bad json")
