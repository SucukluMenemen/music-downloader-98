"""Download pinned upstream Windows tools; verify before extracting or staging."""
import hashlib
import json
from pathlib import Path
import shutil
import sys
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parent


def bundle(destination, cache):
    destination.mkdir(parents=True)
    notices = destination.parent / 'ThirdParty'
    notices.mkdir()
    cache.mkdir(parents=True, exist_ok=True)
    lock = json.loads((ROOT / 'helpers.lock.json').read_text())
    for entry in lock:
        archive = cache / (entry['name'] + '-' + entry['version'] + '.zip')
        if not archive.exists():
            temporary = archive.with_suffix('.download')
            urllib.request.urlretrieve(entry['url'], temporary)
            temporary.replace(archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest().upper() != entry['sha256']:
            raise RuntimeError(f"Checksum mismatch: remove {archive} and retry")
        with zipfile.ZipFile(archive) as source:
            folder = notices / entry['name']
            folder.mkdir()
            for name in entry['executables']:
                matches = [i for i in source.infolist() if Path(i.filename).name.lower() == name]
                if len(matches) != 1:
                    raise RuntimeError(f'Expected exactly one {name}')
                (destination / name).write_bytes(source.read(matches[0]))
            # Keep accompanying DLLs; static upstream builds usually have none.
            for info in source.infolist():
                if info.is_dir():
                    continue
                path = Path(info.filename)
                if path.suffix.lower() == '.dll':
                    target = destination / path.name
                    content = source.read(info)
                    if target.exists() and target.read_bytes() != content:
                        raise RuntimeError(f'Conflicting helper DLL: {path.name}')
                    target.write_bytes(content)
                elif path.suffix.lower() not in ('.exe', '.dll'):
                    # No archive extraction: normalize each relative documentation path.
                    if path.is_absolute() or '..' in path.parts or ':' in info.filename:
                        raise ValueError('Unsafe archive documentation path')
                    target = folder / path
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(source.read(info))
    license_url = 'https://raw.githubusercontent.com/denoland/deno/v2.6.1/LICENSE.md'
    urllib.request.urlretrieve(license_url, notices / 'deno/LICENSE.md')
    shutil.copyfile(ROOT / 'helpers.lock.json', notices / 'helpers.lock.json')
    (notices / 'SOURCES.txt').write_text(
        'FFmpeg GPL build/source: https://github.com/GyanD/codexffmpeg/releases/tag/7.1.1\n'
        'FFmpeg upstream source: https://ffmpeg.org/releases/ffmpeg-7.1.1.tar.xz\n'
        'aria2 source: https://github.com/aria2/aria2/tree/release-1.37.0\n'
        'Deno source/license: https://github.com/denoland/deno/tree/v2.6.1\n'
        'Helper archive SHA-256 values transcribed from Microsoft winget-pkgs versioned manifests.\n', encoding='utf-8')


if __name__ == '__main__':
    bundle(Path(sys.argv[1]), Path(sys.argv[2]))
