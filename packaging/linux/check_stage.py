"""Test the actual packaged media tools, download engine and artwork reader."""
import base64
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

from mutagen.id3 import APIC, ID3, TIT2
from PIL import Image

stage = Path(sys.argv[1]).resolve()
helpers = stage / "usr/lib/music-downloader-98/engine/tools"
with tempfile.TemporaryDirectory(prefix="md98-bundle-check-") as profile:
    env = dict(os.environ, HOME=profile, APPDATA=profile, XDG_CONFIG_HOME=profile,
               XDG_CACHE_HOME=profile, XDG_DATA_HOME=profile, MD98_ENGINE_ONLY="1",
               LD_LIBRARY_PATH=str(stage / "usr/lib"),
               PATH=str(helpers) + ":/usr/bin:/bin")
    for tool, option in (("ffmpeg", "-version"), ("ffprobe", "-version"),
                         ("aria2c", "--version"), ("deno", "--version")):
        subprocess.run([str(helpers / tool), option], env=env, check=True,
                       stdout=subprocess.DEVNULL, timeout=30)
    # Create one song using the staged encoder and put art in its ID3 tag.
    music = Path(profile) / "Music/Downloader"
    music.mkdir(parents=True)
    tone = music / "tone.mp3"
    subprocess.run([str(helpers / "ffmpeg"), "-v", "error", "-f", "lavfi", "-i",
                    "sine=frequency=1000:duration=1", str(tone)], env=env,
                   check=True, timeout=30)
    probe = subprocess.check_output([str(helpers / "ffprobe"), "-v", "error",
                                     "-show_entries", "format=duration", "-of", "json",
                                     str(tone)], env=env, text=True, timeout=30)
    assert float(json.loads(probe)["format"]["duration"]) >= 0.9
    picture = io.BytesIO()
    Image.new("RGB", (192, 192), "#538bca").save(picture, "PNG")
    tags = ID3(tone)
    tags.add(TIT2(encoding=3, text="Test tone"))
    tags.add(APIC(encoding=3, mime="image/png", type=3, desc="Cover", data=picture.getvalue()))
    tags.save(tone)
    # Keep stdin open until all replies arrive: EOF deliberately shuts workers down.
    with tempfile.TemporaryFile(mode="w+", errors="replace") as errors:
        process = subprocess.Popen([str(stage / "AppRun")], env=env, text=True,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors, cwd=profile)
        watchdog = threading.Timer(40, process.kill)
        watchdog.start()

        def ask(number, method, *args):
            print(json.dumps({"id": number, "method": method, "args": args}), file=process.stdin, flush=True)
            line = process.stdout.readline()
            if not line:
                raise RuntimeError(f"Staged engine closed stdout during {method}, exit {process.poll()}")
            reply = json.loads(line)
            assert reply["id"] == number and "error" not in reply, reply.get("error", method)
            return reply["result"]

        try:
            assert ask(1, "status")["jobs"] == []
            settings = ask(2, "get_settings")
            assert Path(settings["output_dir"]) == music
            song, = ask(3, "music_catalog")["tracks"]
            assert song["title"] == "Test tone"
            prefix, payload = ask(4, "song_cover", song["id"]).split(",", 1)
            assert prefix == "data:image/jpeg;base64"
            with Image.open(io.BytesIO(base64.b64decode(payload, validate=True))) as cover:
                assert cover.size == (128, 128)
                cover.verify()
            process.stdin.close()
            assert process.wait(timeout=15) == 0
        except Exception:
            errors.seek(0)
            print(errors.read()[-4096:], file=sys.stderr)
            raise
        finally:
            watchdog.cancel()
            if process.poll() is None:
                process.kill()
                process.wait()
print("Staged engine, song indexing, cover decoding and four bundled helpers passed")
