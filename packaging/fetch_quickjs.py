"""Download and SHA-256-verify pinned QuickJS-ng (MIT) standalone binaries for bundling."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import sys
import tempfile
import urllib.request

QUICKJS_VERSION = "0.18.0"

PINNED_ASSETS = {
    "x86_64-unknown-linux-gnu": {
        "asset": "qjs-linux-x86_64",
        "bin": "qjs",
        "url": f"https://github.com/quickjs-ng/quickjs/releases/download/v{QUICKJS_VERSION}/qjs-linux-x86_64",
        "sha256": "85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d",
    },
    "aarch64-unknown-linux-gnu": {
        "asset": "qjs-linux-aarch64",
        "bin": "qjs",
        "url": f"https://github.com/quickjs-ng/quickjs/releases/download/v{QUICKJS_VERSION}/qjs-linux-aarch64",
        "sha256": "2c005c7171424a598d31c53c8dc4a0ae2e4958eb6fbb37908c885a307c78187c",
    },
    "x86_64-pc-windows-msvc": {
        "asset": "qjs-windows-x86_64.exe",
        "bin": "qjs.exe",
        "url": f"https://github.com/quickjs-ng/quickjs/releases/download/v{QUICKJS_VERSION}/qjs-windows-x86_64.exe",
        "sha256": "ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7",
    },
    "aarch64-apple-darwin": {
        "asset": "qjs-darwin-arm64",
        "bin": "qjs",
        "url": f"https://github.com/quickjs-ng/quickjs/releases/download/v{QUICKJS_VERSION}/qjs-darwin-arm64",
        "sha256": "91fe89916d3b0a6c01c4dc8382a99c3c1fd91ecfc214aa81ca051902bcce590d",
    },
    "x86_64-apple-darwin": {
        "asset": "qjs-darwin-x86_64",
        "bin": "qjs",
        "url": f"https://github.com/quickjs-ng/quickjs/releases/download/v{QUICKJS_VERSION}/qjs-darwin-x86_64",
        "sha256": "fa2c5dc78095daff566b32fab995ced12927875253b84216b91b834af2ef2b74",
    },
}


def default_target() -> str:
    machine = platform.machine().lower()
    if sys.platform == "win32":
        return "x86_64-pc-windows-msvc"
    if sys.platform == "darwin":
        return "aarch64-apple-darwin" if machine in ("arm64", "aarch64") else "x86_64-apple-darwin"
    return "aarch64-unknown-linux-gnu" if machine in ("aarch64", "arm64") else "x86_64-unknown-linux-gnu"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def fetch_verified_quickjs(target: str, output_dir: Path, *, cache_dir: Path | None = None, offline: bool = False) -> Path:
    if target not in PINNED_ASSETS:
        raise ValueError(f"Unsupported QuickJS-ng target: {target}")
    spec = PINNED_ASSETS[target]
    output_dir = Path(output_dir).resolve()
    output_dir.mkdir(parents=True, exist_ok=True)

    cached = (Path(cache_dir).resolve() / spec["asset"]) if cache_dir is not None else None
    if cached is not None and cached.is_file():
        actual = sha256_file(cached)
        if actual != spec["sha256"]:
            raise ValueError(f"QuickJS-ng checksum mismatch in cache for {spec['asset']}: expected {spec['sha256']}, got {actual}")
        source = cached
    else:
        if offline:
            raise ValueError(f"Missing cached QuickJS-ng binary for offline staging: {spec['asset']}")
        req = urllib.request.Request(spec["url"], headers={"User-Agent": "VidGrab-Packaging/0.1"})
        with tempfile.NamedTemporaryFile(dir=output_dir, prefix=".qjs-", delete=False) as tmp:
            tmp_path = Path(tmp.name)
            try:
                with urllib.request.urlopen(req, timeout=60) as resp:
                    shutil.copyfileobj(resp, tmp)
            except Exception:
                tmp_path.unlink(missing_ok=True)
                raise
        actual = sha256_file(tmp_path)
        if actual != spec["sha256"]:
            tmp_path.unlink(missing_ok=True)
            raise ValueError(f"QuickJS-ng checksum mismatch for {spec['asset']}: expected {spec['sha256']}, got {actual}")
        if cached is not None:
            cached.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(tmp_path, cached)
        source = tmp_path

    dest = output_dir / spec["bin"]
    if source == dest:
        pass
    elif cached is not None and source == cached:
        shutil.copy2(source, dest)
    else:
        os.replace(source, dest)
    if not target.endswith("-windows-msvc"):
        dest.chmod(0o755)
    return dest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=tuple(PINNED_ASSETS.keys()), default=default_target())
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cache", type=Path, default=None)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    try:
        dest = fetch_verified_quickjs(args.target, args.output, cache_dir=args.cache, offline=args.offline)
    except ValueError as err:
        parser.error(str(err))
    print(json.dumps({
        "target": args.target,
        "version": QUICKJS_VERSION,
        "path": str(dest),
        "bytes": dest.stat().st_size,
        "sha256": PINNED_ASSETS[args.target]["sha256"],
    }, indent=2))


if __name__ == "__main__":
    main()
