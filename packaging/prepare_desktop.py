"""Copy a staged native spike into Tauri's ignored resource directories."""

import argparse
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import secrets
import shutil
import struct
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


def _der_len(length: int) -> bytes:
    if length < 0x80:
        return bytes([length])
    raw = length.to_bytes((length.bit_length() + 7) // 8, "big")
    return bytes([0x80 | len(raw)]) + raw


def _der_tlv(tag: int, body: bytes) -> bytes:
    return bytes([tag]) + _der_len(len(body)) + body


def _der_int(value: int) -> bytes:
    raw = value.to_bytes((value.bit_length() + 7) // 8 or 1, "big")
    if raw[0] & 0x80:
        raw = b"\x00" + raw
    return _der_tlv(0x02, raw)


def _der_read_tlv(data: bytes, offset: int) -> tuple[int, bytes, int]:
    tag = data[offset]
    offset += 1
    first = data[offset]
    offset += 1
    if first < 0x80:
        length = first
    else:
        count = first & 0x7F
        length = int.from_bytes(data[offset : offset + count], "big")
        offset += count
    return tag, data[offset : offset + length], offset + length


def _parse_rsa_pem(pem_bytes: bytes) -> tuple[int, int, int]:
    """Parse PKCS#1 or PKCS#8 unencrypted RSA private PEM into (n, e, d)."""
    lines = [
        line.strip()
        for line in pem_bytes.decode("ascii").splitlines()
        if line.strip() and not line.strip().startswith("-----")
    ]
    der = base64.b64decode("".join(lines))
    tag, seq, _ = _der_read_tlv(der, 0)
    if tag != 0x30:
        raise ValueError("Invalid RSA PEM sequence")
    pos = 0
    _, _, pos = _der_read_tlv(seq, pos)  # version
    tag2, body2, pos = _der_read_tlv(seq, pos)
    if tag2 == 0x30:
        # PKCS#8 PrivateKeyInfo: version, algorithm, OCTET STRING containing PKCS#1 RSAPrivateKey
        tag3, pkcs1_der, _ = _der_read_tlv(seq, pos)
        if tag3 != 0x04:
            raise ValueError("Invalid PKCS#8 private key payload")
        _, seq, _ = _der_read_tlv(pkcs1_der, 0)
        pos = 0
        _, _, pos = _der_read_tlv(seq, pos)  # version
        tag2, body2, pos = _der_read_tlv(seq, pos)
    if tag2 != 0x02:
        raise ValueError("Expected RSA modulus integer")
    n = int.from_bytes(body2, "big")
    _, e_bytes, pos = _der_read_tlv(seq, pos)
    _, d_bytes, _ = _der_read_tlv(seq, pos)
    return n, int.from_bytes(e_bytes, "big"), int.from_bytes(d_bytes, "big")


def _is_probable_prime(n: int, rounds: int = 16) -> bool:
    if n < 2:
        return False
    for p in (2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97):
        if n == p:
            return True
        if n % p == 0:
            return False
    r, d = 0, n - 1
    while d % 2 == 0:
        r += 1
        d //= 2
    for _ in range(rounds):
        a = secrets.randbelow(n - 3) + 2
        x = pow(a, d, n)
        if x == 1 or x == n - 1:
            continue
        for _ in range(r - 1):
            x = pow(x, 2, n)
            if x == n - 1:
                break
        else:
            return False
    return True


def _generate_rsa_2048() -> tuple[int, int, int]:
    e = 65537
    while True:
        p = 0
        while True:
            cand = secrets.randbits(1024) | (1 << 1023) | 1
            if _is_probable_prime(cand):
                p = cand
                break
        q = 0
        while True:
            cand = secrets.randbits(1024) | (1 << 1023) | 1
            if cand != p and _is_probable_prime(cand):
                q = cand
                break
        phi = (p - 1) * (q - 1)
        if math.gcd(e, phi) == 1:
            n = p * q
            if n.bit_length() == 2048:
                return n, e, pow(e, -1, phi)


def _rsa_spki_der(n: int, e: int) -> bytes:
    """Encode RSA (n, e) as X.509 SubjectPublicKeyInfo DER."""
    rsa_pub = _der_tlv(0x30, _der_int(n) + _der_int(e))
    # rsaEncryption OID 1.2.840.113549.1.1.1 + NULL
    alg_id = _der_tlv(0x30, bytes.fromhex("06092a864886f70d0101010500"))
    bit_string = _der_tlv(0x03, b"\x00" + rsa_pub)
    return _der_tlv(0x30, alg_id + bit_string)


def _rsa_sign_sha256_pkcs1v15(n: int, d: int, message: bytes) -> bytes:
    """Sign message with RSASSA-PKCS1-v1_5 using SHA-256."""
    digest = hashlib.sha256(message).digest()
    # DigestInfo prefix for SHA-256 (RFC 8017 Section 9.2)
    t = bytes.fromhex("3031300d060960864801650304020105000420") + digest
    k = (n.bit_length() + 7) // 8
    ps_len = k - len(t) - 3
    if ps_len < 8:
        raise ValueError("RSA key too small for SHA-256 PKCS#1 v1.5")
    em = b"\x00\x01" + (b"\xff" * ps_len) + b"\x00" + t
    sig = pow(int.from_bytes(em, "big"), d, n)
    return sig.to_bytes(k, "big")


def _pb_varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            break
    return bytes(out)


def _pb_bytes(field_number: int, payload: bytes) -> bytes:
    return _pb_varint((field_number << 3) | 2) + _pb_varint(len(payload)) + payload


def _build_chromium_crx3(
    chrome_manifest: dict,
    shared_files: list[tuple[str, Path]],
    staged_ext: Path,
    scratch: Path,
) -> None:
    crx_manifest = dict(chrome_manifest)
    crx_manifest.pop("key", None)
    version = str(crx_manifest.get("version") or "1.0.0")
    crx_manifest_bytes = (json.dumps(crx_manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")

    fixed_time = (2026, 11, 20, 0, 0, 0)
    zip_path = scratch / "chromium-crx-payload.zip"
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        entries = [("manifest.json", crx_manifest_bytes)] + [
            (rel, src_file.read_bytes()) for rel, src_file in shared_files
        ]
        entries.sort(key=lambda item: item[0])
        for arcname, payload in entries:
            info = zipfile.ZipInfo(filename=arcname, date_time=fixed_time)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = 0o644 << 16
            zf.writestr(info, payload)
    zip_bytes = zip_path.read_bytes()

    key_env = os.environ.get("VIDGRAB_CRX_KEY_PEM", "").strip()
    key_candidates = [
        *([] if not key_env else [Path(key_env)]),
        ROOT / "packaging" / "signed" / "vidgrab-crx.pem",
    ]
    existing_key = next((p for p in key_candidates if p.is_file() and not p.is_symlink()), None)
    if existing_key is not None:
        n, e, d = _parse_rsa_pem(existing_key.read_bytes())
    else:
        n, e, d = _generate_rsa_2048()

    pub_bytes = _rsa_spki_der(n, e)
    crx_id_bytes = hashlib.sha256(pub_bytes).digest()[:16]
    ext_id = "".join(chr(ord("a") + (b >> 4)) + chr(ord("a") + (b & 0xF)) for b in crx_id_bytes)

    signed_header_data = _pb_bytes(1, crx_id_bytes)
    sign_input = (
        b"CRX3 SignedData\x00"
        + struct.pack("<I", len(signed_header_data))
        + signed_header_data
        + zip_bytes
    )
    sig_bytes = _rsa_sign_sha256_pkcs1v15(n, d, sign_input)

    proof = _pb_bytes(1, pub_bytes) + _pb_bytes(2, sig_bytes)
    header = _pb_bytes(2, proof) + _pb_bytes(10000, signed_header_data)
    crx_bytes = b"Cr24" + struct.pack("<II", 3, len(header)) + header + zip_bytes

    (staged_ext / "vidgrab-chromium-extension.crx").write_bytes(crx_bytes)
    (staged_ext / "crx-info.json").write_text(
        json.dumps({"extension_id": ext_id, "version": version}, indent=2) + "\n",
        encoding="utf-8",
    )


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

        # Build a signed CRX3 package for 1-click system/policy Chromium installs.
        _build_chromium_crx3(chrome_manifest, shared_files, staged_ext, Path(scratch))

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
