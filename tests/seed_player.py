"""Two synthetic tracks with embedded art, always inside a disposable test profile."""
from pathlib import Path
import io
import subprocess
import sys

from mutagen.id3 import APIC, ID3, TIT2, TPE1, TALB
from PIL import Image


def seed(music):
    album = music / "Mira" / "Light"
    album.mkdir(parents=True, exist_ok=False)
    songs = []
    for n, (title, color) in enumerate([("Dawn", "#fb8d39"), ("Dusk", "#386cc9")]):
        song = album / (title + ".mp3")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"sine=frequency={330 + 110*n}:duration=3", "-c:a", "libmp3lame",
                        str(song)], check=True, timeout=30)
        picture = io.BytesIO()
        Image.new("RGB", (240, 240), color).save(picture, "JPEG")
        tags = ID3(song)
        tags.add(TIT2(encoding=3, text=title))
        tags.add(TPE1(encoding=3, text="Mira"))
        tags.add(TALB(encoding=3, text="Light"))
        tags.add(APIC(encoding=3, mime="image/jpeg", type=3, desc="Cover", data=picture.getvalue()))
        tags.save(song)
        songs.append(song)
    folder = music / "Playlists"
    folder.mkdir(exist_ok=True)
    (folder / "Evening.m3u8").write_text(
        "#EXTM3U\n../Mira/Light/Dusk.mp3\n../Mira/Light/Dawn.mp3\n", encoding="utf-8-sig")
    return songs


if __name__ == "__main__":
    seed(Path(sys.argv[1]))
