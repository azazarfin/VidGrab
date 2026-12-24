"""Zero-dependency Protocol v1 client for the local VidGrab desktop companion.

Connects directly to the running VidGrab Unix-domain socket (control.sock) so
browsing and coding agents can inspect settings, discover the installed browser
extension popup URL, probe formats, enqueue downloads with custom titles/quality,
and monitor or control active downloads in real time.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import socket
import struct
import urllib.parse
import uuid
from pathlib import Path
from typing import Any

MAX_MESSAGE_BYTES = 65_536
MUTATION_OPS = {
    "settings.patch",
    "downloads.enqueue",
    "downloads.action",
    "downloads.authenticate",
    "downloads.clear_history",
    "auth.create",
}


class VidGrabClientError(RuntimeError):
    def __init__(self, code: str, message: str, details: dict[str, Any] | None = None):
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message
        self.details = details or {}


def discover_host_config() -> tuple[Path | None, dict[str, Any]]:
    """Locate VidGrab's active host-config.json without touching user secrets."""
    candidates: list[Path] = []
    env_cfg = os.environ.get("VIDGRAB_HOST_CONFIG", "").strip()
    if env_cfg:
        candidates.append(Path(env_cfg))
    home = Path.home()
    xdg_data = Path(os.environ.get("XDG_DATA_HOME", home / ".local" / "share"))
    candidates.extend([
        xdg_data / "vidgrab-p02" / "native" / "host-config.json",
        xdg_data / "vidgrab" / "native" / "host-config.json",
        home / ".local" / "share" / "vidgrab-p02" / "native" / "host-config.json",
        home / ".local" / "share" / "vidgrab" / "native" / "host-config.json",
    ])
    for path in candidates:
        if path.is_file():
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
                if isinstance(data, dict):
                    return path, data
            except (OSError, json.JSONDecodeError):
                continue
    return None, {}


def discover_socket_path() -> Path:
    env_sock = os.environ.get("VIDGRAB_SOCKET", "").strip()
    if env_sock:
        return Path(env_sock)
    _, cfg = discover_host_config()
    if cfg.get("data_dir"):
        sock = Path(cfg["data_dir"]) / "ipc" / "control.sock"
        if sock.exists():
            return sock
    home = Path.home()
    xdg_data = Path(os.environ.get("XDG_DATA_HOME", home / ".local" / "share"))
    for candidate in (
        xdg_data / "vidgrab-p02" / "state" / "ipc" / "control.sock",
        xdg_data / "vidgrab" / "state" / "ipc" / "control.sock",
        xdg_data / "vidgrab" / "ipc" / "control.sock",
    ):
        if candidate.exists():
            return candidate
    if cfg.get("data_dir"):
        return Path(cfg["data_dir"]) / "ipc" / "control.sock"
    return xdg_data / "vidgrab" / "state" / "ipc" / "control.sock"


def discover_extension_info() -> dict[str, Any]:
    """Return installed VidGrab browser extension IDs and agent-ready popup URL."""
    info: dict[str, Any] = {
        "extension_id": None,
        "version": None,
        "popup_url": None,
        "agent_popup_url": None,
        "known_extension_ids": [],
    }
    crx_candidates = [
        Path("/usr/lib/VidGrab/extension/crx-info.json"),
        Path("/usr/local/lib/VidGrab/extension/crx-info.json"),
        Path(__file__).resolve().parents[1] / "desktop" / "src-tauri" / "resources" / "extension" / "crx-info.json",
    ]
    for path in crx_candidates:
        if path.is_file():
            try:
                parsed = json.loads(path.read_text(encoding="utf-8"))
                ext_id = parsed.get("extension_id")
                if isinstance(ext_id, str) and ext_id:
                    info["extension_id"] = ext_id
                    info["version"] = parsed.get("version")
                    info["popup_url"] = f"chrome-extension://{ext_id}/popup/popup.html"
                    info["agent_popup_url"] = f"chrome-extension://{ext_id}/popup/popup.html?agent=1"
                    info["known_extension_ids"].append(ext_id)
                    break
            except (OSError, json.JSONDecodeError):
                continue

    cfg_path, cfg = discover_host_config()
    if cfg_path is not None:
        conn_file = cfg_path.parent / "browser-connection.json"
        if conn_file.is_file():
            try:
                conn = json.loads(conn_file.read_text(encoding="utf-8"))
                for origin in conn.get("custom_chrome_origins") or []:
                    if isinstance(origin, str) and origin.startswith("chrome-extension://"):
                        eid = origin.removeprefix("chrome-extension://").strip("/")
                        if eid and eid not in info["known_extension_ids"]:
                            info["known_extension_ids"].append(eid)
            except (OSError, json.JSONDecodeError):
                pass
        default_origin = cfg.get("chrome_origin")
        if isinstance(default_origin, str) and default_origin.startswith("chrome-extension://"):
            eid = default_origin.removeprefix("chrome-extension://").strip("/")
            if eid and eid not in info["known_extension_ids"]:
                info["known_extension_ids"].append(eid)
            if not info["extension_id"] and eid:
                info["extension_id"] = eid
                info["popup_url"] = f"chrome-extension://{eid}/popup/popup.html"
                info["agent_popup_url"] = f"chrome-extension://{eid}/popup/popup.html?agent=1"
    return info


def parse_request_snippet(raw: str) -> dict[str, Any] | None:
    """Parse a DevTools Copy-as-cURL or Copy-as-fetch snippet into url + volatile headers."""
    trimmed = (raw or "").strip()
    if not trimmed:
        return None
    if re.match(r"^fetch\s*\(", trimmed, flags=re.IGNORECASE):
        url_match = re.search(r'fetch\s*\(\s*["\'`](https?://[^"\'`]+)["\'`]', trimmed, flags=re.IGNORECASE)
        if not url_match:
            return None
        headers: dict[str, str] = {}
        hdr_block = re.search(r"headers\s*:\s*\{([\s\S]*?)\}", trimmed, flags=re.IGNORECASE)
        if hdr_block:
            for m in re.finditer(r'["\'`]([^"\'`]+)["\'`]\s*:\s*["\'`]([^"\'`]+)["\'`]', hdr_block.group(1)):
                name, val = m.group(1).strip(), m.group(2).strip()
                if name.lower() != "cookie":
                    headers[name] = val
        ref_match = re.search(r'referrer\s*:\s*["\'`](https?://[^"\'`]+)["\'`]', trimmed, flags=re.IGNORECASE)
        return {"url": url_match.group(1), "headers": headers, "referer": ref_match.group(1) if ref_match else None}

    if not re.match(r"^curl(?:\.exe)?\s+", trimmed, flags=re.IGNORECASE):
        return None
    normalized = re.sub(r"\\\r?\n", " ", trimmed)
    normalized = re.sub(r"\^\r?\n", " ", normalized)
    try:
        tokens = shlex.split(normalized)
    except ValueError:
        return None
    url: str | None = None
    headers = {}
    referer: str | None = None
    i = 1
    while i < len(tokens):
        tok = tokens[i]
        if tok in ("-H", "--header") and i + 1 < len(tokens):
            i += 1
            raw_hdr = tokens[i]
            if ":" in raw_hdr:
                name, val = raw_hdr.split(":", 1)
                name, val = name.strip(), val.strip()
                low = name.lower()
                if low == "referer":
                    referer = val
                elif low not in ("cookie", "host", "range", "content-length", "connection"):
                    headers[name] = val
        elif tok in ("-e", "--referer") and i + 1 < len(tokens):
            i += 1
            referer = tokens[i]
        elif tok == "--url" and i + 1 < len(tokens):
            i += 1
            url = tokens[i]
        elif not tok.startswith("-") and url is None and re.match(r"^https?://", tok, flags=re.IGNORECASE):
            url = tok
        i += 1
    if not url:
        return None
    return {"url": url, "headers": headers, "referer": referer}


def _parse_format_height(fmt: dict[str, Any]) -> int:
    height = fmt.get("height")
    if isinstance(height, (int, float)) and height > 0:
        return int(height)
    res = str(fmt.get("resolution") or "")
    m = re.search(r"(\d{3,4})\s*[xX]\s*(\d{3,4})", res)
    if m:
        return int(m.group(2))
    m = re.search(r"(\d{3,4})p", res, flags=re.IGNORECASE)
    if m:
        return int(m.group(1))
    return 0


def resolve_quality_selection(formats: list[dict[str, Any]] | None, quality: str | None) -> tuple[str | None, bool, dict[str, Any] | None]:
    """Resolve human quality preference ('best', '1080p', '720p', '480p', '360p', 'audio', or format_id)."""
    q = (quality or "best").strip()
    low = q.lower()
    if not low or low in ("best", "default", "highest", "auto"):
        return None, False, None
    if low in ("audio", "audio_only", "mp3", "m4a", "opus", "flac"):
        return None, True, None

    items = formats or []
    for fmt in items:
        fid = str(fmt.get("format_id") or "")
        if fid and fid.lower() == low:
            selected_fid = fid
            is_native = fmt.get("container") in ("hls", "dash") or fid.startswith(("hls-", "dash-"))
            if not is_native and fmt.get("vcodec") not in (None, "", "none") and fmt.get("acodec") in (None, "", "none"):
                selected_fid = f"{fid}+bestaudio/best"
            return selected_fid, False, fmt

    cap_match = re.match(r"^(\d{3,4})p?$", low)
    if cap_match:
        cap = int(cap_match.group(1))
        video_formats = [
            f for f in items
            if _parse_format_height(f) > 0 and f.get("vcodec") != "none"
        ]
        video_formats.sort(key=lambda f: (_parse_format_height(f), float(f.get("tbr") or 0.0)), reverse=True)
        picked = next((f for f in video_formats if _parse_format_height(f) <= cap), None)
        if picked is None and video_formats:
            picked = video_formats[-1]
        if picked is not None:
            fid = str(picked["format_id"])
            is_native = picked.get("container") in ("hls", "dash") or fid.startswith(("hls-", "dash-"))
            if not is_native and picked.get("vcodec") not in (None, "", "none") and picked.get("acodec") in (None, "", "none"):
                fid = f"{fid}+bestaudio/best"
            return fid, False, picked
        return f"bestvideo[height<=?{cap}]+bestaudio/best", False, None

    return q, False, None


class VidGrabClient:
    """Direct Unix-socket Protocol v1 client for VidGrab."""

    def __init__(self, socket_path: Path | None = None):
        self.socket_path = socket_path or discover_socket_path()

    def _call_raw(self, op: str, params: dict[str, Any] | None = None, *, req_id: str | None = None, timeout: float = 15.0) -> dict[str, Any]:
        sock_path = self.socket_path
        if not sock_path.exists():
            sock_path = discover_socket_path()
            self.socket_path = sock_path
        if not sock_path.exists():
            raise VidGrabClientError(
                "APP_UNAVAILABLE",
                f"VidGrab companion socket not found at {sock_path}. Launch VidGrab Desktop first.",
            )
        request_id = req_id or f"agent-{uuid.uuid4().hex[:12]}"
        payload = json.dumps({
            "spike_version": 1,
            "id": request_id,
            "op": op,
            "params": params or {},
        }, separators=(",", ":")).encode("utf-8")
        if len(payload) > MAX_MESSAGE_BYTES:
            raise VidGrabClientError("BAD_REQUEST", "Request exceeds VidGrab 64 KiB IPC frame limit")

        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
                conn.settimeout(timeout)
                conn.connect(str(sock_path))
                conn.sendall(struct.pack("=I", len(payload)) + payload)
                header = self._recv_exact(conn, 4)
                (size,) = struct.unpack("=I", header)
                if size == 0 or size > MAX_MESSAGE_BYTES:
                    raise VidGrabClientError("BAD_RESPONSE", f"Invalid VidGrab IPC frame size: {size}")
                body = self._recv_exact(conn, size)
        except VidGrabClientError:
            raise
        except OSError as exc:
            raise VidGrabClientError(
                "APP_UNAVAILABLE",
                f"Could not connect to VidGrab at {sock_path}: {exc}",
            ) from exc

        try:
            reply = json.loads(body.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise VidGrabClientError("BAD_RESPONSE", f"Invalid JSON from VidGrab: {exc}") from exc

        if not reply.get("ok"):
            err = reply.get("error") or {}
            raise VidGrabClientError(
                str(err.get("code") or "INTERNAL_ERROR"),
                str(err.get("message") or "VidGrab request failed"),
                err.get("details") if isinstance(err.get("details"), dict) else {},
            )
        return reply.get("data") or {}

    @staticmethod
    def _recv_exact(conn: socket.socket, n: int) -> bytes:
        chunks = bytearray()
        while len(chunks) < n:
            part = conn.recv(n - len(chunks))
            if not part:
                raise VidGrabClientError("APP_UNAVAILABLE", "VidGrab closed the IPC connection early")
            chunks.extend(part)
        return bytes(chunks)

    def supervisor_status(self) -> dict[str, Any]:
        return self._call_raw("status", {}, timeout=5.0)

    def v1(self, operation: str, params: dict[str, Any] | None = None, *, timeout: float | None = None) -> dict[str, Any]:
        req_id = f"agent-{uuid.uuid4().hex[:12]}"
        envelope: dict[str, Any] = {
            "protocol_version": 1,
            "request_id": req_id,
            "operation": operation,
            "params": params or {},
        }
        if operation in MUTATION_OPS:
            envelope["idempotency_key"] = f"idem-{uuid.uuid4().hex}"
        effective_timeout = timeout if timeout is not None else (35.0 if operation == "probes.create" else 15.0)
        outer = self._call_raw("v1.request", envelope, req_id=req_id, timeout=effective_timeout)
        if not outer.get("ok"):
            err = outer.get("error") or {}
            raise VidGrabClientError(
                str(err.get("code") or "INTERNAL_ERROR"),
                str(err.get("message") or f"{operation} failed"),
                err.get("details") if isinstance(err.get("details"), dict) else {},
            )
        return outer.get("data") or {}

    @staticmethod
    def _summarize_job(job: dict[str, Any]) -> dict[str, Any]:
        raw_url = str(job.get("url") or "")
        safe_url = raw_url.split("?", 1)[0] + ("?<query>" if "?" in raw_url else "") if raw_url else None
        return {
            "id": job.get("id"),
            "title": job.get("title"),
            "status": job.get("status"),
            "progress": job.get("progress"),
            "speed": job.get("speed"),
            "eta": job.get("eta"),
            "file_size": job.get("file_size"),
            "file_path": job.get("file_path"),
            "error_code": job.get("error_code"),
            "error_message": job.get("error_message"),
            "url_path": safe_url,
            "created_at": job.get("created_at"),
            "completed_at": job.get("completed_at"),
        }

    def status(self) -> dict[str, Any]:
        sup = self.supervisor_status()
        caps = self.v1("capabilities.get")
        settings = self.v1("settings.get")
        active = self.v1("downloads.list", {"limit": 25, "view": "active"})
        recent = self.v1("downloads.list", {"limit": 5, "view": "history"})
        return {
            "ok": True,
            "state": sup.get("state"),
            "socket_path": str(self.socket_path),
            "instance_id": caps.get("instance_id"),
            "component_versions": caps.get("component_versions") or {},
            "settings": settings.get("values") or {},
            "settings_revision": settings.get("revision"),
            "counts": active.get("counts") or {},
            "active_jobs": [self._summarize_job(j) for j in (active.get("jobs") or [])],
            "recent_jobs": [self._summarize_job(j) for j in (recent.get("jobs") or [])],
            "browser_extension": discover_extension_info(),
        }

    def create_auth_context(
        self,
        url: str,
        *,
        referer: str | None = None,
        origin: str | None = None,
        user_agent: str | None = None,
        headers: dict[str, str] | None = None,
        allowed_header_hosts: list[str] | None = None,
        cookies: list[dict[str, Any]] | None = None,
        ttl_seconds: int = 300,
    ) -> dict[str, Any] | None:
        merged_headers: dict[str, str] = {}
        for k, v in (headers or {}).items():
            if not isinstance(k, str) or not isinstance(v, str):
                continue
            low = k.strip().lower()
            if low in ("cookie", "host", "range", "content-length", "connection"):
                continue
            if low == "referer":
                if not referer:
                    referer = v.strip()
                continue
            merged_headers[k.strip()] = v.strip()
        if origin:
            merged_headers.setdefault("Origin", origin.strip())
        if not referer and not merged_headers and not cookies and not user_agent:
            return None
        caps = self.v1("capabilities.get")
        params: dict[str, Any] = {
            "instance_id": caps["instance_id"],
            "url": url,
            "cookies": cookies or [],
            "ttl_seconds": max(30, min(int(ttl_seconds), 600)),
        }
        if referer:
            params["referer"] = referer
        if user_agent:
            params["user_agent"] = user_agent
        if merged_headers:
            params["headers"] = merged_headers
        if allowed_header_hosts:
            params["allowed_header_hosts"] = allowed_header_hosts
        return self.v1("auth.create", params)

    def probe(
        self,
        url: str,
        *,
        fresh: bool = False,
        curl_snippet: str | None = None,
        referer: str | None = None,
        origin: str | None = None,
        user_agent: str | None = None,
        headers: dict[str, str] | None = None,
        allowed_header_hosts: list[str] | None = None,
        cookies: list[dict[str, Any]] | None = None,
        format_limit: int = 40,
        entry_limit: int = 128,
    ) -> dict[str, Any]:
        target_url = (url or "").strip()
        merged_headers = dict(headers or {})
        effective_referer = referer
        if curl_snippet:
            parsed = parse_request_snippet(curl_snippet)
            if not parsed:
                raise VidGrabClientError("BAD_REQUEST", "Could not parse cURL/fetch request snippet")
            if not target_url:
                target_url = parsed["url"]
            for k, v in parsed["headers"].items():
                merged_headers.setdefault(k, v)
            if not effective_referer and parsed.get("referer"):
                effective_referer = parsed["referer"]
        if not target_url:
            raise VidGrabClientError("BAD_REQUEST", "A media URL or cURL/fetch snippet is required")

        auth = self.create_auth_context(
            target_url,
            referer=effective_referer,
            origin=origin,
            user_agent=user_agent,
            headers=merged_headers,
            allowed_header_hosts=allowed_header_hosts,
            cookies=cookies,
        )
        params: dict[str, Any] = {
            "url": target_url,
            "format_limit": max(1, min(int(format_limit), 100)),
            "entry_limit": max(1, min(int(entry_limit), 128)),
        }
        if fresh:
            params["fresh"] = True
        if auth:
            params["auth_ref"] = auth["reference"]
        return self.v1("probes.create", params, timeout=40.0)

    def download(
        self,
        url: str,
        *,
        title: str | None = None,
        quality: str = "best",
        format_id: str | None = None,
        audio_only: bool = False,
        audio_format: str = "mp3",
        download_subtitles: bool = False,
        subtitle_langs: list[str] | None = None,
        subtitle_format: str = "srt",
        embed_subtitles: bool = False,
        embed_thumbnail: bool = False,
        is_playlist: bool = False,
        playlist_items: str | None = None,
        download_dir: str | None = None,
        curl_snippet: str | None = None,
        referer: str | None = None,
        origin: str | None = None,
        user_agent: str | None = None,
        headers: dict[str, str] | None = None,
        allowed_header_hosts: list[str] | None = None,
        cookies: list[dict[str, Any]] | None = None,
        skip_probe: bool = False,
    ) -> dict[str, Any]:
        target_url = (url or "").strip()
        merged_headers = dict(headers or {})
        effective_referer = referer
        if curl_snippet:
            parsed = parse_request_snippet(curl_snippet)
            if not parsed:
                raise VidGrabClientError("BAD_REQUEST", "Could not parse cURL/fetch request snippet")
            if not target_url:
                target_url = parsed["url"]
            for k, v in parsed["headers"].items():
                merged_headers.setdefault(k, v)
            if not effective_referer and parsed.get("referer"):
                effective_referer = parsed["referer"]
        if not target_url:
            raise VidGrabClientError("BAD_REQUEST", "A media URL or cURL/fetch snippet is required")

        parsed_u = urllib.parse.urlparse(target_url)
        if parsed_u.scheme not in ("http", "https") or not parsed_u.netloc:
            raise VidGrabClientError("BAD_REQUEST", "Media URL must be http:// or https://")

        if download_dir:
            self.update_settings({"download_dir": download_dir})

        auth = self.create_auth_context(
            target_url,
            referer=effective_referer,
            origin=origin,
            user_agent=user_agent,
            headers=merged_headers,
            allowed_header_hosts=allowed_header_hosts,
            cookies=cookies,
        )

        probe_data: dict[str, Any] | None = None
        if not skip_probe:
            try:
                probe_params: dict[str, Any] = {"url": target_url, "format_limit": 40, "entry_limit": 128}
                if auth:
                    probe_params["auth_ref"] = auth["reference"]
                probe_data = self.v1("probes.create", probe_params, timeout=40.0)
            except VidGrabClientError:
                probe_data = None

        probe_formats = (probe_data or {}).get("formats") or []
        if format_id:
            selected_fid: str | None = format_id
            effective_audio_only = bool(audio_only)
            matched = next((f for f in probe_formats if f.get("format_id") == format_id), None)
        else:
            selected_fid, resolved_audio, matched = resolve_quality_selection(
                probe_formats,
                "audio" if audio_only else quality,
            )
            effective_audio_only = bool(audio_only or resolved_audio)

        final_title = (title or "").strip() or (probe_data or {}).get("title") or None
        options: dict[str, Any] = {
            "download_subtitles": bool(download_subtitles),
            "subtitle_format": subtitle_format or "srt",
            "embed_subtitles": bool(embed_subtitles),
            "embed_thumbnail": bool(embed_thumbnail),
        }
        if subtitle_langs:
            options["subtitle_langs"] = subtitle_langs
        if is_playlist or (probe_data and probe_data.get("is_playlist") and playlist_items):
            options["is_playlist"] = True
        if playlist_items:
            options["playlist_items"] = str(playlist_items)

        enqueue_params: dict[str, Any] = {
            "url": target_url,
            "format_id": None if effective_audio_only else selected_fid,
            "title": final_title,
            "thumbnail_url": (probe_data or {}).get("thumbnail"),
            "audio_only": effective_audio_only,
            "audio_format": audio_format or "mp3",
            "options": options,
        }
        if auth:
            enqueue_params["auth_ref"] = auth["reference"]
        if not effective_audio_only and matched and probe_data and probe_data.get("probe_id"):
            enqueue_params["probe_id"] = probe_data["probe_id"]

        enqueued = self.v1("downloads.enqueue", enqueue_params)
        return {
            "enqueued": enqueued,
            "url": target_url,
            "title": final_title,
            "selected_format_id": enqueue_params["format_id"],
            "audio_only": effective_audio_only,
            "matched_resolution": (matched or (probe_formats[0] if probe_formats else {})).get("resolution"),
            "available_formats": [
                {
                    "format_id": f.get("format_id"),
                    "resolution": f.get("resolution"),
                    "ext": f.get("ext"),
                    "tbr": f.get("tbr"),
                }
                for f in probe_formats[:10]
            ],
        }

    def list_downloads(self, *, view: str = "all", limit: int = 25) -> dict[str, Any]:
        safe_view = view if view in ("all", "active", "history") else "all"
        return self.v1("downloads.list", {"view": safe_view, "limit": max(1, min(int(limit), 100))})

    def control_download(self, job_id: str, action: str, *, priority: int | None = None, scheduled_at: str | None = None) -> dict[str, Any]:
        job = self.v1("downloads.get", {"job_id": job_id})
        params: dict[str, Any] = {
            "job_id": job_id,
            "expected_revision": job["revision"],
            "action": action,
        }
        if priority is not None:
            params["priority"] = int(priority)
        if scheduled_at is not None:
            params["scheduled_at"] = scheduled_at
        return self.v1("downloads.action", params)

    def update_settings(self, patch: dict[str, Any]) -> dict[str, Any]:
        current = self.v1("settings.get")
        return self.v1("settings.patch", {
            "expected_revision": current["revision"],
            "patch": patch,
        })
