#!/usr/bin/env python3
"""Zero-dependency stdio MCP server exposing VidGrab to browsing and coding agents.

Supports both newline-delimited JSON-RPC 2.0 (standard MCP stdio transport) and
Content-Length framed JSON-RPC messages. Never persists or logs auth secrets.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

# Ensure sibling import works regardless of working directory.
_TOOLS_DIR = Path(__file__).resolve().parent
if str(_TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(_TOOLS_DIR))

from vidgrab_client import VidGrabClient, VidGrabClientError  # noqa: E402

SERVER_INFO = {
    "name": "vidgrab",
    "version": "1.1.1",
}

TOOLS: list[dict[str, Any]] = [
    {
        "name": "vidgrab_status",
        "description": (
            "Check whether VidGrab Desktop/engine is running, read the current save folder "
            "(download_dir), default quality, filename template, active/recent download counts, "
            "and get the installed VidGrab browser extension ID and agent popup URL "
            "(chrome-extension://<id>/popup/popup.html?agent=1)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": False,
        },
    },
    {
        "name": "vidgrab_probe",
        "description": (
            "Inspect a video, playlist, HLS (.m3u8), or DASH (.mpd) URL in VidGrab to list "
            "available video qualities/resolutions (e.g. 1280x720, 854x480, 640x360), duration, "
            "and title before downloading. Accepts optional volatile auth headers, referer, or "
            "a DevTools cURL/fetch snippet (kept strictly in volatile RAM, never persisted)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "HTTP(S) media, stream, or video page URL."},
                "curl_snippet": {"type": "string", "description": "Optional DevTools Copy-as-cURL or Copy-as-fetch snippet."},
                "referer": {"type": "string", "description": "Optional HTTP Referer URL."},
                "origin": {"type": "string", "description": "Optional HTTP Origin URL."},
                "headers": {
                    "type": "object",
                    "description": "Optional volatile HTTP headers (e.g. Authorization Bearer token).",
                    "additionalProperties": {"type": "string"},
                },
                "allowed_header_hosts": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional CDN host patterns (e.g. '*.b-cdn.net') allowed to receive custom headers.",
                },
                "fresh": {"type": "boolean", "description": "Bypass cached probe metadata."},
            },
        },
    },
    {
        "name": "vidgrab_download",
        "description": (
            "Queue a video, HLS/DASH stream, or playlist download in VidGrab with explicit "
            "naming and quality control. Defaults to the best available quality (highest resolution, "
            "e.g. 1080p/720p) when quality is omitted or 'best'. Automatically upgrades verified "
            "HLS quality sub-playlists (e.g. 360p/video.m3u8) to their parent master.m3u8 when accessible."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "HTTP(S) video, HLS (.m3u8), DASH (.mpd), or playlist URL."},
                "title": {"type": "string", "description": "Custom output title/filename stem following the user's naming strategy."},
                "quality": {
                    "type": "string",
                    "description": "Requested quality: 'best' (default), '2160p', '1080p', '720p', '480p', '360p', 'audio', or exact format_id.",
                    "default": "best",
                },
                "format_id": {"type": "string", "description": "Optional exact format_id returned by vidgrab_probe."},
                "download_dir": {"type": "string", "description": "Optional absolute folder path to update VidGrab's save location before queuing."},
                "audio_only": {"type": "boolean", "description": "Extract audio only.", "default": False},
                "audio_format": {"type": "string", "enum": ["mp3", "m4a", "opus", "flac", "wav"], "default": "mp3"},
                "download_subtitles": {"type": "boolean", "default": False},
                "subtitle_langs": {"type": "array", "items": {"type": "string"}},
                "embed_subtitles": {"type": "boolean", "default": False},
                "embed_thumbnail": {"type": "boolean", "default": False},
                "is_playlist": {"type": "boolean", "default": False},
                "playlist_items": {"type": "string", "description": "Optional playlist item selection, e.g. '1-5,7'."},
                "curl_snippet": {"type": "string", "description": "Optional DevTools cURL/fetch snippet carrying URL + volatile auth headers."},
                "referer": {"type": "string"},
                "origin": {"type": "string"},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                "allowed_header_hosts": {"type": "array", "items": {"type": "string"}},
                "skip_probe": {"type": "boolean", "default": False},
            },
        },
    },
    {
        "name": "vidgrab_list_downloads",
        "description": "List VidGrab downloads (active queue, completed history, or all) with status, progress %, speed, ETA, file size, and output file path.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "view": {"type": "string", "enum": ["all", "active", "history"], "default": "all"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 25},
            },
        },
    },
    {
        "name": "vidgrab_control_download",
        "description": "Control an existing VidGrab download job: pause, resume, cancel, retry, delete_history, or set_priority.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": {"type": "string", "description": "Download job ID."},
                "action": {
                    "type": "string",
                    "enum": ["pause", "resume", "cancel", "retry", "delete_history", "set_priority"],
                },
                "priority": {"type": "integer", "minimum": -10, "maximum": 10},
            },
            "required": ["job_id", "action"],
        },
    },
    {
        "name": "vidgrab_update_settings",
        "description": "Update VidGrab settings such as download_dir (save folder), filename_template, default_format, max_concurrent, or transliterate_bangla_filenames.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "download_dir": {"type": "string"},
                "filename_template": {"type": "string"},
                "default_format": {"type": "string"},
                "max_concurrent": {"type": "integer", "minimum": 1, "maximum": 10},
                "download_threads": {"type": "integer", "minimum": 1, "maximum": 32},
                "transliterate_bangla_filenames": {"type": "boolean"},
            },
        },
    },
]


def _handle_tool_call(client: VidGrabClient, name: str, args: dict[str, Any]) -> dict[str, Any]:
    if name == "vidgrab_status":
        return client.status()
    if name == "vidgrab_probe":
        return client.probe(
            args.get("url", ""),
            fresh=bool(args.get("fresh", False)),
            curl_snippet=args.get("curl_snippet"),
            referer=args.get("referer"),
            origin=args.get("origin"),
            headers=args.get("headers"),
            allowed_header_hosts=args.get("allowed_header_hosts"),
        )
    if name == "vidgrab_download":
        return client.download(
            args.get("url", ""),
            title=args.get("title"),
            quality=args.get("quality", "best"),
            format_id=args.get("format_id"),
            audio_only=bool(args.get("audio_only", False)),
            audio_format=args.get("audio_format", "mp3"),
            download_subtitles=bool(args.get("download_subtitles", False)),
            subtitle_langs=args.get("subtitle_langs"),
            embed_subtitles=bool(args.get("embed_subtitles", False)),
            embed_thumbnail=bool(args.get("embed_thumbnail", False)),
            is_playlist=bool(args.get("is_playlist", False)),
            playlist_items=args.get("playlist_items"),
            download_dir=args.get("download_dir"),
            curl_snippet=args.get("curl_snippet"),
            referer=args.get("referer"),
            origin=args.get("origin"),
            headers=args.get("headers"),
            allowed_header_hosts=args.get("allowed_header_hosts"),
            skip_probe=bool(args.get("skip_probe", False)),
        )
    if name == "vidgrab_list_downloads":
        return client.list_downloads(
            view=args.get("view", "all"),
            limit=int(args.get("limit", 25)),
        )
    if name == "vidgrab_control_download":
        return client.control_download(
            args["job_id"],
            args["action"],
            priority=args.get("priority"),
        )
    if name == "vidgrab_update_settings":
        patch = {k: v for k, v in args.items() if v is not None}
        if not patch:
            raise VidGrabClientError("BAD_REQUEST", "Provide at least one setting field to update")
        return client.update_settings(patch)
    raise VidGrabClientError("UNKNOWN_TOOL", f"Unknown tool: {name}")


def _read_message(stream: Any) -> tuple[dict[str, Any] | None, bool]:
    """Read one JSON-RPC message; returns (message, use_content_length_framing)."""
    while True:
        line = stream.readline()
        if not line:
            return None, False
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.lower().startswith(b"content-length:"):
            length = int(stripped.split(b":", 1)[1].strip())
            while True:
                hdr = stream.readline()
                if not hdr or hdr in (b"\r\n", b"\n"):
                    break
            body = stream.read(length)
            if not body:
                return None, True
            return json.loads(body.decode("utf-8")), True
        return json.loads(stripped.decode("utf-8")), False


def _write_message(stream: Any, payload: dict[str, Any], framed: bool) -> None:
    encoded = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if framed:
        stream.write(f"Content-Length: {len(encoded)}\r\n\r\n".encode("ascii") + encoded)
    else:
        stream.write(encoded + b"\n")
    stream.flush()


def serve_stdio() -> int:
    client = VidGrabClient()
    stdin = sys.stdin.buffer
    stdout = sys.stdout.buffer
    while True:
        try:
            msg, framed = _read_message(stdin)
        except Exception as exc:
            _write_message(stdout, {
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": f"Parse error: {exc}"},
            }, False)
            continue
        if msg is None:
            return 0

        req_id = msg.get("id")
        method = msg.get("method")
        params = msg.get("params") or {}

        # Notifications have no id and require no reply.
        if req_id is None and method in ("notifications/initialized", "notifications/cancelled"):
            continue

        if method == "initialize":
            proto = params.get("protocolVersion") or "2024-11-05"
            _write_message(stdout, {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": proto,
                    "capabilities": {"tools": {"listChanged": False}},
                    "serverInfo": SERVER_INFO,
                },
            }, framed)
        elif method == "ping":
            _write_message(stdout, {"jsonrpc": "2.0", "id": req_id, "result": {}}, framed)
        elif method == "tools/list":
            _write_message(stdout, {"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}}, framed)
        elif method == "tools/call":
            tool_name = params.get("name", "")
            tool_args = params.get("arguments") or {}
            try:
                data = _handle_tool_call(client, tool_name, tool_args)
                result = {
                    "content": [{"type": "text", "text": json.dumps(data, ensure_ascii=False, indent=2)}],
                    "isError": False,
                }
            except VidGrabClientError as exc:
                result = {
                    "content": [{"type": "text", "text": json.dumps({
                        "ok": False, "code": exc.code, "message": exc.message, "details": exc.details,
                    }, ensure_ascii=False, indent=2)}],
                    "isError": True,
                }
            except Exception as exc:
                result = {
                    "content": [{"type": "text", "text": json.dumps({
                        "ok": False, "code": "INTERNAL_ERROR", "message": str(exc),
                    }, ensure_ascii=False, indent=2)}],
                    "isError": True,
                }
            _write_message(stdout, {"jsonrpc": "2.0", "id": req_id, "result": result}, framed)
        else:
            if req_id is not None:
                _write_message(stdout, {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"Method not found: {method}"},
                }, framed)


if __name__ == "__main__":
    raise SystemExit(serve_stdio())
