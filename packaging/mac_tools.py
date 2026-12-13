"""Bundle Homebrew media tools into a fresh staging directory, without modifying Homebrew."""
import json
from pathlib import Path
import shutil
import subprocess
import sys

TOOLS = ("ffmpeg", "ffprobe", "aria2c", "deno")


def linked(path):
    lines = subprocess.check_output(["otool", "-L", path], text=True).splitlines()[1:]
    return [line.strip().split(" (compatibility version")[0] for line in lines if line.startswith("\t")]


def bundle(dest):
    dest.mkdir()
    notices = dest.parent / "ThirdParty"
    notices.mkdir()
    queue = [Path(shutil.which(name) or name).resolve(strict=True) for name in TOOLS]
    # aria2 opens this OpenSSL provider with dlopen. It is absent from otool -L.
    # Use the exact same Homebrew keg as aria2's crypto library.
    aria = next(p for p in queue if p.name == "aria2c")
    libraries = [Path(dep) for dep in linked(aria) if Path(dep).match("libcrypto.*.dylib")]
    if len(libraries) != 1:
        raise RuntimeError(f"Expected one OpenSSL library for aria2c, found {libraries}")
    crypto = libraries[0].resolve(strict=True)
    provider = (crypto.parent / "ossl-modules/legacy.dylib").resolve(strict=True)
    queue.append(provider)
    origins, versions = {}, {}
    while queue:
        src = queue.pop()
        if src.name in origins:
            if origins[src.name] != src:
                raise ValueError(f"Conflicting libraries for {src.name}")
            continue
        origins[src.name] = src
        keg = next(parent for parent in src.parents if (parent / "INSTALL_RECEIPT.json").exists())
        formula = keg.parent.name
        if formula not in versions:
            versions[formula] = keg.name
            folder = notices / formula
            folder.mkdir()
            for item in keg.iterdir():
                if item.is_file() and item.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "AUTHORS")):
                    shutil.copyfile(item, folder / item.name)
        target = dest / src.name
        shutil.copyfile(src, target)
        target.chmod(0o755)
        edits = []
        if src.suffix == ".dylib" and src != provider:
            edits.extend(["-id", "@loader_path/" + target.name])
        for dep in linked(src):
            if dep.startswith(("/System/", "/usr/lib/")):
                continue
            if not dep.startswith("/"):
                raise ValueError(f"Unexpected dependency {dep} in {src}")
            lib = Path(dep).resolve(strict=True)
            if lib != src:
                edits.extend(["-change", dep, "@loader_path/" + lib.name])
                queue.append(lib)
        if edits:
            subprocess.run(["install_name_tool", *edits, target], check=True)
        # Remove local symbol names only from staged copies. Preserve dynamic exports.
        subprocess.run(["strip", "-x", target], check=True)
        subprocess.run(["codesign", "--force", "--sign", "-", target], check=True)
    (notices / "versions.json").write_text(json.dumps(versions, sort_keys=True, indent=2) + "\n")
    for item in dest.iterdir():
        for dep in linked(item):
            if dep.startswith(("/System/", "/usr/lib/")):
                continue
            if not dep.startswith("@loader_path/") or not (dest / dep.split("/", 1)[1]).is_file():
                raise RuntimeError(f"Nonportable dependency {item.name}: {dep}")
    # Scope the provider directory and CA bundle to aria2, including when
    # launched by yt-dlp from a moved portable folder with spaces in its name.
    (dest / "aria2c").rename(dest / "aria2c-bin")
    shutil.copyfile(Path(__file__).with_name("mac_aria2c.sh"), dest / "aria2c")
    (dest / "aria2c").chmod(0o755)


if __name__ == "__main__":
    bundle(Path(sys.argv[1]))
