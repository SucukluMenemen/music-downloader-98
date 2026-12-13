"""Portable integration checks using temporary files and fake credential/device APIs."""
import importlib
import json
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'app'))
from musicdl import ipod


class PortableTests(unittest.TestCase):
    def test_device_sync_and_playlist_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            library, drive = base / 'library', base / 'device'
            (drive / '.rockbox').mkdir(parents=True)
            song = library / 'Artist' / 'Album' / 'Song.mp3'
            song.parent.mkdir(parents=True)
            song.write_bytes(b'fixture audio')
            playlists = library / 'Playlists'
            playlists.mkdir()
            (playlists / 'List.m3u8').write_text('../Artist/Album/Song.mp3\n' + str(base / 'outside.mp3') + '\n')
            with patch.object(ipod.os.path, 'ismount', side_effect=lambda p: str(p) == str(drive)):
                self.assertEqual(ipod.sync(str(library), str(playlists), str(drive), lambda _: None), (1, 0, 0))
                self.assertEqual((drive / 'Music/Artist/Album/Song.mp3').read_bytes(), b'fixture audio')
                self.assertEqual((drive / 'Playlists/List.m3u8').read_text(), '/Music/Artist/Album/Song.mp3\n')
                self.assertEqual(ipod.plan(str(library), str(playlists), str(drive))['need'], 0)
                extra = drive / 'Music/device-only.mp3'
                extra.write_bytes(b'device-only')
                ipod.sync(str(library), str(playlists), str(drive), lambda _: None,
                          only_playlists=['List'], loose=False)
                self.assertTrue(extra.exists())
                result = ipod.sync(str(library), str(playlists), str(drive), lambda _: None,
                                   delete_extra=True, only_playlists=['List'], loose=False)
                self.assertEqual(result, (0, 1, 1))
                self.assertFalse(extra.exists())

    def test_invalid_drive_does_not_create_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(ValueError):
                ipod.sync(tmp, '', tmp, lambda _: None, delete_extra=True)
            self.assertFalse((Path(tmp) / 'Music').exists())

    def test_path_component_and_symlink_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            root, outside = base / 'music', base / 'music-other'
            root.mkdir()
            outside.mkdir()
            try:
                (root / 'escape').symlink_to(outside, target_is_directory=True)
            except OSError:
                self.skipTest('Creating symlinks requires permission on this platform')
            self.assertFalse(ipod.is_within(outside, root))
            self.assertFalse(ipod.is_within(root / 'escape/song.mp3', root))
            with self.assertRaises(ValueError):
                ipod._rel(root, outside / 'song.mp3')

    def test_keyring_roundtrip_and_private_settings(self):
        with tempfile.TemporaryDirectory() as tmp:
            # Import must never create files in the real user's settings directory.
            with patch.dict(os.environ, {'HOME': tmp, 'APPDATA': tmp, 'XDG_CONFIG_HOME': tmp}):
                from musicdl import config
                importlib.reload(config)
            entries = {}
            fake = types.SimpleNamespace(
                set_password=lambda service, key, value: entries.__setitem__((service, key), value),
                get_password=lambda service, key: entries.get((service, key)),
                delete_password=lambda service, key: entries.pop((service, key)))
            with patch.dict(sys.modules, {'keyring': fake}), patch.object(config, 'IS_WINDOWS', False):
                settings = config.Settings()
                settings.update({'slsk_password': 'fixture-secret'})
                saved = Path(config.SETTINGS_FILE).read_text()
                self.assertNotIn('fixture-secret', saved)
                self.assertEqual(config.Settings()['slsk_password'], 'fixture-secret')
                self.assertNotIn('slsk_password', settings.public())
                self.assertTrue(settings.public()['slsk_password_set'])
                original = Path(config.SETTINGS_FILE).read_bytes()
                with patch.object(fake, 'get_password', side_effect=RuntimeError('locked')) as read:
                    reopened = config.Settings()
                    self.assertTrue(reopened.public()['slsk_password_set'])
                    read.assert_not_called()
                    self.assertEqual(Path(config.SETTINGS_FILE).read_bytes(), original)
                    self.assertEqual(reopened['slsk_password'], '')
                    self.assertEqual(reopened['slsk_password'], '')
                    self.assertTrue(reopened.public()['slsk_password_locked'])
                    read.assert_called_once()
                    with patch.object(fake, 'set_password') as write, patch.object(fake, 'delete_password') as delete:
                        reopened.update({'quality_pref':'mp3_first'})
                        read.assert_called_once()
                        write.assert_not_called()
                        delete.assert_not_called()
                    self.assertEqual(json.loads(Path(config.SETTINGS_FILE).read_text())['slsk_password'],
                                     'keyring:slsk_password')
                reopened.retry_secret('slsk_password')
                self.assertEqual(reopened['slsk_password'], 'fixture-secret')
                self.assertFalse(reopened.public()['slsk_password_locked'])
                with patch.object(fake, 'set_password', side_effect=RuntimeError('locked')):
                    with self.assertRaises(RuntimeError):
                        reopened.update({'slsk_password':'unsaved', 'use_soulseek':False})
                self.assertEqual(reopened['slsk_password'], 'fixture-secret')
                self.assertTrue(reopened['use_soulseek'])
                settings.update({'slsk_password': ''})
                self.assertNotIn((config.APP_NAME, 'slsk_password'), entries)

    def test_library_and_settings_do_not_unlock_accounts(self):
        from musicdl import config, listening
        from main import Api
        from threading import Lock
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "settings.json")
            path.write_text(json.dumps(dict(output_dir=tmp, spotify_client_id="fixture",
                slsk_username="fixture", slsk_password="keyring:slsk_password",
                spotify_refresh_token="keyring:spotify_refresh_token",
                spotify_client_secret="keyring:spotify_client_secret")))
            with patch.object(config, "DATA_DIR", tmp), patch.object(config, "SETTINGS_FILE", str(path)), \
                    patch.object(listening, "DATA_DIR", tmp), patch.object(config, "_dec") as read, \
                    patch.object(config, "_enc") as write:
                settings = config.Settings()
                engine = types.SimpleNamespace(settings=settings, library={}, _store_lock=Lock())
                library = listening.ListeningLibrary(engine)
                self.assertEqual(library.catalog()["tracks"], [])
                status = Api(engine).get_settings()
                self.assertTrue(status["_spotify_logged_in"])
                self.assertEqual(status["slsk_connect_on_start"], config.IS_WINDOWS)
                self.assertTrue(all(k not in status for k in config.SECRET_KEYS))
                settings.update({"smart_playlists": False})
                read.assert_not_called()
                write.assert_not_called()
                saved = json.loads(path.read_text())
                for key in config.SECRET_KEYS:
                    self.assertEqual(saved[key], "keyring:" + key)


if __name__ == '__main__':
    unittest.main()
