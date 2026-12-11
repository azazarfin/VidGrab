"""Copy a staged native spike into Tauri's ignored resource directories."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import tempfile
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-unknown-linux-gnu"
LINUX_ARM64_TARGET = "aarch64-unknown-linux-gnu"
WINDOWS_TARGET = "x86_64-pc-windows-msvc"
MACOS_ARM64_TARGET = "aarch64-apple-darwin"
MACOS_X64_TARGET = "x86_64-apple-darwin"
SUPPORTED_TARGETS = (
    TARGET,
    LINUX_ARM64_TARGET,
    WINDOWS_TARGET,
    MACOS_ARM64_TARGET,
    MACOS_X64_TARGET,
)


def default_target() -> str:
    machine = platform.machine().lower()
    if sys.platform == "win32":
        return WINDOWS_TARGET
    if sys.platform == "darwin":
        return MACOS_ARM64_TARGET if machine in ("arm64", "aarch64") else MACOS_X64_TARGET
    return LINUX_ARM64_TARGET if machine in ("aarch64", "arm64") else TARGET


def _stage_extension_resources(resources: Path) -> None:
    ext_source = ROOT / "extension"
    ext_dest = resources / "extension"
    if ext_dest.is_symlink():
        raise ValueError("The Tauri extension resource directory must not be a symlink")
    if not (ext_source / "manifest.json").is_file() or not (ext_source / "manifest.firefox.json").is_file():
        return

    excluded_names = {".DS_Store", "Thumbs.db", "__pycache__", "manifest.json", "manifest.firefox.json"}
    excluded_suffixes = (".pyc", ".pyo", ".swp", ".swo", ".tmp", ".bak", ".orig")
    shared_files: list[tuple[str, Path]] = []
    for root, dirs, names in os.walk(ext_source, followlinks=False):
        root_path = Path(root)
        kept_dirs = []
        for d in sorted(dirs):
            cand = root_path / d
            if cand.is_symlink():
                raise ValueError(f"Refused symlink directory in extension sources: {cand}")
            if d in excluded_names or d.startswith(".") or d in ("tests", "test", "node_modules"):
                continue
            kept_dirs.append(d)
        dirs[:] = kept_dirs
        for name in sorted(names):
            cand = root_path / name
            if cand.is_symlink():
                raise ValueError(f"Refused symlink file in extension sources: {cand}")
            if not cand.is_file() or name in excluded_names or name.startswith(".") or name.endswith(excluded_suffixes):
                continue
            shared_files.append((cand.relative_to(ext_source).as_posix(), cand))
    shared_files.sort(key=lambda item: item[0])

    chrome_manifest = json.loads((ext_source / "manifest.json").read_text(encoding="utf-8"))
    firefox_manifest = json.loads((ext_source / "manifest.firefox.json").read_text(encoding="utf-8"))
    chrome_key = os.environ.get("VIDGRAB_CHROME_KEY", "").strip()
    if chrome_key:
        chrome_manifest["key"] = chrome_key
    elif os.environ.get("VIDGRAB_OMIT_CHROME_KEY", "").strip() == "1":
        chrome_manifest.pop("key", None)
    firefox_id = os.environ.get("VIDGRAB_FIREFOX_ID", "").strip()
    if firefox_id:
        firefox_manifest.setdefault("browser_specific_settings", {}).setdefault("gecko", {})["id"] = firefox_id

    with tempfile.TemporaryDirectory(prefix=".extension-", dir=resources) as scratch:
        staged_ext = Path(scratch) / "extension"
        chromium_dir = staged_ext / "chromium"
        firefox_dir = staged_ext / "firefox"
        chromium_dir.mkdir(parents=True, exist_ok=True)
        firefox_dir.mkdir(parents=True, exist_ok=True)

        chrome_manifest_bytes = (json.dumps(chrome_manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
        firefox_manifest_bytes = (json.dumps(firefox_manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
        (chromium_dir / "manifest.json").write_bytes(chrome_manifest_bytes)
        (firefox_dir / "manifest.json").write_bytes(firefox_manifest_bytes)

        for rel, src_file in shared_files:
            for target_dir in (chromium_dir, firefox_dir):
                dst = target_dir / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src_file, dst)

        # Also ship a ready-to-load deterministic Firefox .zip archive (with manifest.json at archive root).
        zip_path = staged_ext / "vidgrab-firefox-extension.zip"
        fixed_time = (2026, 11, 20, 0, 0, 0)
        with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
            entries = [("manifest.json", firefox_manifest_bytes)] + [
                (rel, src_file.read_bytes()) for rel, src_file in shared_files
            ]
            entries.sort(key=lambda item: item[0])
            for arcname, payload in entries:
                info = zipfile.ZipInfo(filename=arcname, date_time=fixed_time)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.create_system = 3
                info.external_attr = 0o644 << 16
                zf.writestr(info, payload)

        # Optional Mozilla-signed .xpi slot for 1-click permanent Firefox sideload/install.
        signed_env = os.environ.get("VIDGRAB_SIGNED_FIREFOX_XPI", "").strip()
        signed_candidates = [
            *([] if not signed_env else [Path(signed_env)]),
            ROOT / "packaging" / "signed" / "vidgrab-firefox-extension.xpi",
        ]
        signed_xpi = next((p for p in signed_candidates if p.is_file() and not p.is_symlink()), None)
        if signed_xpi is not None:
            shutil.copy2(signed_xpi, staged_ext / "vidgrab-firefox-extension.xpi")

        if ext_dest.exists():
            shutil.rmtree(ext_dest)
        staged_ext.rename(ext_dest)


def prepare(bundle, tauri_dir, *, target=TARGET):
    if target not in SUPPORTED_TARGETS:
        raise ValueError("Unsupported native bundle target")
    suffix = ".exe" if target == WINDOWS_TARGET else ""
    bundle = Path(bundle).resolve()
    tauri_dir = Path(tauri_dir).resolve()
    if bundle.is_relative_to(tauri_dir) or tauri_dir.is_relative_to(bundle):
        raise ValueError("The bundle and Tauri resource paths must not overlap")
    engine = bundle / "engine"
    native = bundle / ("vidgrab-native-host" + suffix)
    required = (engine / ("vidgrab-engine" + suffix), engine / "_internal" / "tools" / "manifest.json", native)
    if not all(path.is_file() for path in required):
        raise ValueError("Use a complete staged native bundle with its frozen engine and native host")
    notice_sources = {
        "LICENSE": [engine / "_internal" / "notices" / "LICENSE", ROOT / "LICENSE"],
        "THIRD_PARTY.md": [engine / "_internal" / "notices" / "THIRD_PARTY.md", ROOT / "packaging" / "THIRD_PARTY.md"],
        "FONTS_LICENSE.txt": [
            engine / "_internal" / "notices" / "FONTS_LICENSE.txt",
            ROOT / "extension" / "fonts" / "LICENSE.txt",
        ],
        "GPLv3.ffmpeg.txt": [
            engine / "_internal" / "notices" / "GPLv3.ffmpeg.txt",
            engine / "_internal" / "tools" / "GPLv3.ffmpeg.txt",
            ROOT / "packaging" / "GPLv3.ffmpeg.txt",
        ],
    }
    resolved_notices = {}
    for name, candidates in notice_sources.items():
        chosen = next((p for p in candidates if p.is_file() and not p.is_symlink()), None)
        if chosen is None:
            raise ValueError(f"Missing required license notice file: {name}")
        resolved_notices[name] = chosen

    resources = tauri_dir / "resources"
    destination = resources / "engine"
    if destination.is_symlink():
        raise ValueError("The Tauri engine resource directory must not be a symlink")
    resources.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".engine-", dir=resources) as scratch:
        staged = Path(scratch) / "engine"
        shutil.copytree(engine, staged)
        if destination.exists():
            shutil.rmtree(destination)
        staged.rename(destination)

    notices_dest = resources / "notices"
    if notices_dest.is_symlink():
        raise ValueError("The Tauri notices resource directory must not be a symlink")
    with tempfile.TemporaryDirectory(prefix=".notices-", dir=resources) as scratch:
        staged_notices = Path(scratch) / "notices"
        staged_notices.mkdir(parents=True, exist_ok=True)
        for name, chosen in resolved_notices.items():
            shutil.copy2(chosen, staged_notices / name)
        if notices_dest.exists():
            shutil.rmtree(notices_dest)
        staged_notices.rename(notices_dest)

    _stage_extension_resources(resources)

    binaries = tauri_dir / "binaries"
    binaries.mkdir(parents=True, exist_ok=True)
    shutil.copy2(native, binaries / f"vidgrab-native-host-{target}{suffix}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--target", choices=SUPPORTED_TARGETS, default=default_target())
    arguments = parser.parse_args()
    try:
        prepare(arguments.bundle, ROOT / "desktop" / "src-tauri", target=arguments.target)
    except ValueError as error:
        parser.error(str(error))
    print(f"Prepared the complete frozen engine and {arguments.target} native host for Tauri")


if __name__ == "__main__":
    main()
