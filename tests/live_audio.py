"""Opt-in network smoke: `python tests/live_audio.py` (ffmpeg/ffprobe on PATH).

Fixture: "Short Beep.ogg", YJJcoolcool, own work, 0.192 seconds, CC0 1.0.
Source/license: https://commons.wikimedia.org/wiki/File:Short_Beep.ogg
License deed: https://creativecommons.org/publicdomain/zero/1.0/
Verified 2026-12-12. Downloads ~6 KB; no accounts or copyrighted songs needed.
Tests the real yt-dlp downloader and MP3 conversion, then engine duration checks,
tags, library placement, M3U8, JSON history/library persistence and duplicate skip.
This verifies the generic HTTP path, not YouTube search/extraction or Soulseek.
"""
from pathlib import Path
import tempfile
import unittest

from test_audio import verify_pipeline
from musicdl.config import Settings
from musicdl.youtube import ytdlp_download

URL = "https://upload.wikimedia.org/wikipedia/commons/8/87/Short_Beep.ogg"


class LiveAudioTests(unittest.TestCase):
    def test_cc0_download_convert_and_library(self):
        settings = Settings()
        settings.data.update(youtube_mp3_kbps="192", max_download_kbps=0)
        events = []
        with tempfile.TemporaryDirectory(prefix="md98_live_") as folder:
            # Keep yt-dlp's own temporary output inside the disposable sandbox.
            previous = tempfile.tempdir
            tempfile.tempdir = folder
            try:
                source = ytdlp_download(settings, URL,
                                        lambda *args, **kw: events.append((args, kw)),
                                        lambda: False)
                self.assertTrue(events, "downloader must report progress")
                self.assertTrue(Path(source).is_file())
                verify_pipeline(self, Path(source), Path(folder), duration=0.192)
            finally:
                tempfile.tempdir = previous


if __name__ == "__main__":
    unittest.main(verbosity=2)
