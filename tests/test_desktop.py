"""Run the real desktop protocol without personal settings or network access."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'app'))


class DesktopTests(unittest.TestCase):
    def test_roundtrip(self):
        with tempfile.TemporaryDirectory() as home:
            environment = dict(os.environ, HOME=home, APPDATA=home, USERPROFILE=home,
                               XDG_CONFIG_HOME=home, PYTHONUTF8='1')
            command = [sys.executable, '-u', str(ROOT / 'app/desktop.py')]
            if os.environ.get('MD98_TEST_ENGINE'):
                command = [os.environ['MD98_TEST_ENGINE']]
            with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  env=environment, encoding='utf-8') as process:
                def ask(method, *args):
                    print(json.dumps(dict(id=7, method=method, args=args)), file=process.stdin, flush=True)
                    reply = json.loads(process.stdout.readline())
                    self.assertEqual(reply['id'], 7)
                    return reply
                try:
                    self.assertIn('error', ask('__getattribute__', '_e'))
                    settings = ask('get_settings')['result']
                    self.assertNotIn('slsk_password', settings)
                    self.assertIn('_found', settings)
                    ask('pause', None, True)
                    self.assertTrue(ask('status')['result']['paused'])
                    ask('add', ['invalid-link'])
                    self.assertEqual(ask('status')['result']['jobs'][0]['url'], 'invalid-link')
                    ask('remove', 1)
                    self.assertFalse(ask('status')['result']['jobs'])
                finally:
                    process.stdin.close()
                    process.wait(timeout=12)
                self.assertEqual(process.returncode, 0)

    def test_check_does_not_delete_library_file(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(
                os.environ, HOME=tmp, USERPROFILE=tmp, APPDATA=tmp, XDG_CONFIG_HOME=tmp):
            from musicdl.engine import Engine, Job, Item
            from musicdl.resolver import Track
            file = Path(tmp, 'existing.mp3')
            file.write_bytes(b'original')
            job = Job('fixture')
            item = Item(job, Track('Artist', 'Title'))
            item.file, item.status = str(file), 'Skipped'
            job.items = [item]
            worker = Mock()
            Engine.check_job(worker, job)
            self.assertEqual(file.read_bytes(), b'original')
            self.assertTrue(item.ignore_existing)
            worker.pool.submit.assert_called_once_with(worker._process, item)
