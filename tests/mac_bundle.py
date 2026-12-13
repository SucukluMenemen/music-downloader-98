"""Check the staged Mac package with no Homebrew or user configuration on PATH."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def verify(app):
    engine = app.resolve() / "Contents/Resources/engine"
    tools = engine / "tools"
    with tempfile.TemporaryDirectory() as home:
        # A build machine has Homebrew's OpenSSL providers. Make sure a clean
        # Mac can run the packaged downloader without silently picking them up.
        env = dict(HOME=home, TMPDIR=home, PATH="/usr/bin:/bin", PYTHONUTF8="1",
                   OPENSSL_MODULES=str(Path(home) / "missing-providers"))

        def run(*args):
            return subprocess.check_output(args, env=env, text=True, timeout=30, cwd=home)

        assert run(tools / "deno", "eval", "console.log(21 * 2)").strip() == "42"
        assert (tools / "legacy.dylib").is_file()
        assert (engine / "_internal/certifi/cacert.pem").stat().st_size > 0
        assert "aria2 version" in run(tools / "aria2c", "--version")
        run(tools / "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=duration=0.25",
            "-c:a", "libmp3lame", "sample.mp3")
        info = json.loads(run(tools / "ffprobe", "-v", "error", "-show_streams", "-of", "json", "sample.mp3"))
        assert info["streams"][0]["codec_name"] == "mp3"
        with subprocess.Popen([engine / "md98"], env=env, cwd=home, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                print(json.dumps(dict(id=1, method="get_settings", args=[])), file=proc.stdin, flush=True)
                found = json.loads(proc.stdout.readline())["result"]["_found"]
                for key in ["ffmpeg", "aria2c", "deno"]:
                    assert Path(found[key]).resolve().is_relative_to(tools), found
            finally:
                proc.stdin.close()
                proc.wait(timeout=12)
            assert proc.returncode == 0
    print("Bundled tools, MP3 conversion, probe and engine discovery passed with system-only PATH.")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
