"""Opt-in public metadata checks. No media downloads, saved credentials or engine login."""
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))


class PublicMetadata(unittest.TestCase):
    def test_spotify(self):
        from musicdl.resolver import Spotify
        collection = Spotify._embed("track", "4uLU6hMCjMI75M1A2tKUQC")
        self.assertTrue(collection.tracks[0].title)
        self.assertTrue(collection.tracks[0].artist)

    def test_youtube(self):
        from musicdl.resolver import resolve_youtube
        from musicdl.youtube import base_opts
        from musicdl.config import Settings
        opts = dict(base_opts(Settings()), socket_timeout=12, retries=0, extractor_retries=0)
        collection = resolve_youtube("https://www.youtube.com/watch?v=aqz-KE-bpKQ", opts)
        # The resolver treats "Artist - Song" as a pair even for a film title.
        video = collection.tracks[0]
        self.assertIn("big buck bunny", video.label.lower())
        self.assertIn("aqz-KE-bpKQ", video.youtube_url)
        self.assertGreater(video.duration, 500)
        song = resolve_youtube("https://www.youtube.com/watch?v=dQw4w9WgXcQ", opts).tracks[0]
        self.assertIn("rick astley", song.artist.lower())
        self.assertIn("never gonna give you up", song.title.lower())


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, APPDATA=home, XDG_CONFIG_HOME=home, USERPROFILE=home)
        unittest.main(verbosity=2)
