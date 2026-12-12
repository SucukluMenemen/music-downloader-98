"""Fail the build if the staged frozen engine/helpers cannot run in isolation."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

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
    requests = [{"id": 1, "method": "status", "args": []},
                {"id": 2, "method": "get_settings", "args": []}]
    # Keep stdin open until all replies arrive: EOF deliberately shuts workers down.
    with tempfile.TemporaryFile(mode="w+") as errors:
        process = subprocess.Popen([str(stage / "AppRun")], env=env, text=True,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        import threading
        watchdog = threading.Timer(40, process.kill)
        watchdog.start()
        try:
            process.stdin.write("".join(json.dumps(r) + "\n" for r in requests))
            process.stdin.flush()
            replies = {}
            for _ in requests:
                reply = json.loads(process.stdout.readline())
                replies[reply["id"]] = reply
            process.stdin.close()
            assert process.wait(timeout=15) == 0
        finally:
            watchdog.cancel()
            if process.poll() is None:
                process.kill()
                process.wait()
    assert set(replies) == {1, 2}, replies
    assert all("error" not in r for r in replies.values()), replies
    assert replies[1]["result"]["jobs"] == [], replies
    settings = replies[2]["result"]
    assert Path(settings["output_dir"]).is_relative_to(profile), settings
    # Real conversion from a generated tone, using ONLY the staged executables.
    tone = Path(profile) / "tone.mp3"
    subprocess.run([str(helpers / "ffmpeg"), "-v", "error", "-f", "lavfi", "-i",
                    "sine=frequency=1000:duration=1", str(tone)], env=env,
                   check=True, timeout=30)
    probe = subprocess.check_output([str(helpers / "ffprobe"), "-v", "error",
                                     "-show_entries", "format=duration", "-of", "json",
                                     str(tone)], env=env, text=True, timeout=30)
    assert float(json.loads(probe)["format"]["duration"]) >= 0.9
print("Staged engine bridge and four bundled helpers passed")
