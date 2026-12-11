"""Build the native spike into a clean, explicitly selected staging directory."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def _stage_rust_engine(output: Path, cargo_target: Path, suffix: str, components_dir: Path | None) -> dict:
    engine_dir = output / "engine"
    tools_dir = engine_dir / "_internal" / "tools"
    notices_dir = engine_dir / "_internal" / "notices"
    tools_dir.mkdir(parents=True, exist_ok=True)
    notices_dir.mkdir(parents=True, exist_ok=True)

    shutil.copy2(cargo_target / "release" / ("vidgrab-engine" + suffix), engine_dir / ("vidgrab-engine" + suffix))

    bundled_tools = []
    if components_dir is not None:
        comp_root = components_dir.resolve()
        for entry in sorted(comp_root.iterdir()):
            if entry.is_file() and not entry.is_symlink():
                shutil.copy2(entry, tools_dir / entry.name)
                if entry.name not in ("manifest.json", "GPLv3.ffmpeg.txt"):
                    bundled_tools.append(entry.name)
        if not (tools_dir / "manifest.json").is_file():
            (tools_dir / "manifest.json").write_text(
                json.dumps({"schema": 1, "engine": "rust", "mode": "bundled", "bundled_tools": bundled_tools}, indent=2) + "\n",
                encoding="utf-8",
            )
    else:
        (tools_dir / "manifest.json").write_text(
            json.dumps({"schema": 1, "engine": "rust", "mode": "on-demand", "bundled_tools": []}, indent=2) + "\n",
            encoding="utf-8",
        )

    notice_map = {
        "LICENSE": [ROOT / "LICENSE"],
        "THIRD_PARTY.md": [ROOT / "packaging" / "THIRD_PARTY.md"],
        "FONTS_LICENSE.txt": [ROOT / "extension" / "fonts" / "LICENSE.txt"],
        "GPLv3.ffmpeg.txt": [
            *([] if components_dir is None else [components_dir.resolve() / "GPLv3.ffmpeg.txt"]),
            ROOT / "packaging" / "GPLv3.ffmpeg.txt",
        ],
    }
    for name, candidates in notice_map.items():
        chosen = next((p for p in candidates if p.is_file() and not p.is_symlink()), None)
        if chosen is None:
            raise FileNotFoundError(f"Missing required license notice file for Rust staging: {name}")
        shutil.copy2(chosen, notices_dir / name)

    return {"mode": "bundled" if components_dir is not None else "on-demand", "bundled_tools": bundled_tools}


def main():
    parser = argparse.ArgumentParser(description="Build/stage the VidGrab desktop engine and native companion")
    parser.add_argument("--engine", choices=("rust", "python"), default="rust",
                        help="Engine implementation to stage (default: pure-Rust vidgrab-engine)")
    parser.add_argument("--components", type=Path,
                        help="Optional verified component directory (required only for --engine python)")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--download-dir", type=Path, required=True)
    parser.add_argument("--desktop", type=Path, help="Optional already-built Tauri executable")
    parser.add_argument("--chrome-origin", default=os.environ.get("VIDGRAB_CHROME_ORIGIN"))
    parser.add_argument("--firefox-id", default=os.environ.get("VIDGRAB_FIREFOX_ID"))
    arguments = parser.parse_args()
    if sys.platform not in ("linux", "win32"):
        parser.error("Staging supports native Linux and Windows builds")
    if arguments.engine == "python" and arguments.components is None:
        parser.error("--components is required when staging --engine python")
    suffix = ".exe" if sys.platform == "win32" else ""
    target = "x86_64-pc-windows-msvc" if sys.platform == "win32" else "x86_64-unknown-linux-gnu"
    output = arguments.output.resolve()
    if output.exists():
        parser.error("Choose a fresh output directory; staging never deletes an existing tree")
    if output.is_relative_to(ROOT) and not output.is_relative_to(ROOT / "packaging" / "out"):
        parser.error("Staging inside source is limited to the ignored packaging/out directory")
    for runtime in (arguments.data_dir.resolve(), arguments.download_dir.resolve()):
        if runtime.is_relative_to(ROOT) or runtime.is_relative_to(output):
            parser.error("Runtime and media paths must be outside source and the staged installation")
    started = time.monotonic()
    cargo_packages = ["-p", "vidgrab-supervisor", "-p", "vidgrab-native-host"]
    if arguments.engine == "rust":
        cargo_packages = ["-p", "vidgrab-engine", *cargo_packages]
    subprocess.run(["cargo", "build", "--locked", "--offline", "--release", *cargo_packages], cwd=ROOT, check=True)
    output.mkdir(parents=True)
    cargo_target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    if not cargo_target.is_absolute():
        cargo_target = ROOT / cargo_target

    if arguments.engine == "rust":
        engine_meta = _stage_rust_engine(output, cargo_target, suffix, arguments.components)
    else:
        with tempfile.TemporaryDirectory(prefix="vidgrab-freeze-") as scratch:
            subprocess.run([
                sys.executable, "-B", "-m", "PyInstaller", "--noconfirm",
                "--distpath", str(Path(scratch) / "dist"), "--workpath", str(Path(scratch) / "work"),
                str(ROOT / "packaging" / "engine.spec"),
            ], cwd=ROOT, env={**os.environ, "VIDGRAB_COMPONENT_DIR": str(arguments.components.resolve())}, check=True)
            shutil.copytree(Path(scratch) / "dist" / "vidgrab-engine", output / "engine")
        engine_meta = {"mode": "frozen-python", "bundled_tools": ["ffmpeg", "ffprobe", "deno"]}

    for name in ("vidgrab-supervisor", "vidgrab-native-host"):
        shutil.copy2(cargo_target / "release" / (name + suffix), output / (name + suffix))
    app = output / ("vidgrab-supervisor" + suffix)
    if arguments.desktop:
        app = output / ("vidgrab-desktop" + suffix)
        shutil.copy2(arguments.desktop, app)
    chrome = json.loads((ROOT / "extension" / "manifest.json").read_text())
    public = base64.b64decode(chrome["key"])
    identifier = "".join(chr(ord("a") + int(letter, 16)) for letter in hashlib.sha256(public).hexdigest()[:32])
    chrome_origin = (arguments.chrome_origin or f"chrome-extension://{identifier}/").strip()
    firefox = json.loads((ROOT / "extension" / "manifest.firefox.json").read_text())
    default_firefox_id = firefox.get("browser_specific_settings", {}).get("gecko", {}).get("id", "vidgrab@azaz.local")
    firefox_id = (arguments.firefox_id or default_firefox_id).strip()
    config = {
        "app": str(app), "engine": str(output / "engine" / ("vidgrab-engine" + suffix)),
        "data_dir": str(arguments.data_dir.resolve()), "download_dir": str(arguments.download_dir.resolve()),
        "chrome_origin": chrome_origin, "firefox_id": firefox_id,
    }
    (output / "host-config.json").write_text(json.dumps(config, indent=2) + "\n")
    # Manifests are reviewable artifacts; installing them is a separate command.
    native = output / "native"
    native.mkdir()
    for browser, allowlist in (("chrome", {"allowed_origins": [config["chrome_origin"]]}), ("firefox", {"allowed_extensions": [config["firefox_id"]]})):
        manifest = {"name": "com.vidgrab.companion", "description": "VidGrab desktop companion", "path": str(output / ("vidgrab-native-host" + suffix)), "type": "stdio", **allowlist}
        (native / f"{browser}.json").write_text(json.dumps(manifest, indent=2) + "\n")
    check_started = time.monotonic()
    result = subprocess.run([str(output / "engine" / ("vidgrab-engine" + suffix)), "--self-check"],
        env={**os.environ, "PATH": "", "PYTHONPATH": "", "PYTHONHOME": ""}, capture_output=True, text=True, check=True)
    receipt = {"target": target, "engine": arguments.engine, **engine_meta,
        "components": json.loads(result.stdout)["components"], "self_check_seconds": round(time.monotonic() - check_started, 3),
        "build_seconds": round(time.monotonic() - started, 3),
        "unpacked_bytes": sum(path.stat().st_size for path in output.rglob("*") if path.is_file())}
    (output / "build-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
