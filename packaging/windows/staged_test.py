"""Exercise staged helpers, frozen engine and real UI with a disposable user profile."""
import json
import os
import queue
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


def run(stage):
    if sys.platform != 'win32':
        raise SystemExit('Run this test natively on Windows x64.')
    with tempfile.TemporaryDirectory(prefix='md98-stage-') as profile:
        env = dict(os.environ)
        for name in ('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME'):
            env[name] = profile
        env.pop('MD98_PORTABLE_DIR', None)
        env['PYTHONUTF8'] = '1'
        windows = Path(os.environ['SystemRoot'])
        env['PATH'] = str(windows / 'System32') + os.pathsep + str(windows)
        tools = stage / 'engine/tools'
        for name, flag in [('ffmpeg', '-version'), ('ffprobe', '-version'), ('aria2c', '--version'), ('deno', '--version')]:
            subprocess.run([str(tools / (name + '.exe')), flag], env=env, check=True, timeout=30, stdout=subprocess.DEVNULL)
        engine_env = dict(env)
        engine_env['PATH'] = str(tools) + os.pathsep + env['PATH']
        if (stage / 'portable.mode').exists():
            engine_env['MD98_PORTABLE_DIR'] = str(Path(profile) / 'Data')
        with open(Path(profile) / 'engine.stderr.log', 'w+', encoding='utf-8') as errors:
            engine = subprocess.Popen([str(stage / 'engine/md98.exe')], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, stderr=errors, text=True, env=engine_env)
            lines = queue.Queue()
            def read_replies():
                for line in engine.stdout:
                    lines.put(line)
                lines.put(None)
            threading.Thread(target=read_replies, daemon=True).start()
            replies = {}
            try:
                for ident, method in ((1, 'get_settings'), (2, 'status')):
                    engine.stdin.write(json.dumps({'id': ident, 'method': method, 'args': []}) + '\n')
                    engine.stdin.flush()
                    line = lines.get(timeout=40)
                    if line is None:
                        raise RuntimeError('Frozen engine stopped before replying')
                    reply = json.loads(line)
                    if reply.get('id') != ident or 'error' in reply:
                        raise RuntimeError(f'Unexpected engine response: {reply}')
                    replies[ident] = reply['result']
                found = replies[1].get('_found', {})
                for name in ('ffmpeg', 'aria2c', 'deno'):
                    value = found.get(name)
                    if not value or not Path(value).resolve().is_relative_to(tools.resolve()):
                        raise RuntimeError(f'Frozen engine did not discover staged {name}: {value}')
            finally:
                engine.stdin.close()
                try:
                    engine.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    engine.kill()
                    engine.wait(timeout=10)
                engine.stdout.close()
            if engine.returncode:
                errors.seek(0)
                raise RuntimeError(errors.read())
        music = stage / 'Data/Music' if (stage / 'portable.mode').exists() else Path(profile) / 'Music/Downloader'
        subprocess.run([sys.executable, str(Path(__file__).resolve().parents[2] / 'tests/seed_player.py'),
                        str(music)], check=True)
        env['MD98_TEST_AUDIO'] = '1'
        binary = stage / 'MusicDownloader98.exe'
        process = subprocess.Popen([str(binary)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            stdout, stderr = process.communicate(timeout=120)
            print(stderr)
            if process.returncode or 'Webview smoke: "ok"' not in stderr:
                raise RuntimeError(f'Staged webview failed: {process.returncode}\n{stdout}\n{stderr}')
        finally:
            if process.poll() is None:
                subprocess.run([str(windows / 'System32/taskkill.exe'), '/PID', str(process.pid), '/T', '/F'], check=False)
                process.communicate(timeout=15)


if __name__ == '__main__':
    run(Path(sys.argv[1]).resolve())
