#!/usr/bin/env python3
"""Command-line bridge for shell-capable browsing agents to control VidGrab."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

_TOOLS_DIR = Path(__file__).resolve().parent
if str(_TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(_TOOLS_DIR))

from vidgrab_client import VidGrabClient, VidGrabClientError  # noqa: E402


def _parse_headers(raw_headers: list[str] | None) -> dict[str, str]:
    out: dict[str, str] = {}
    for item in raw_headers or []:
        if ":" in item:
            k, v = item.split(":", 1)
            out[k.strip()] = v.strip()
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description="Control the local VidGrab companion from agents or scripts.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    sub.add_parser("status", help="Show VidGrab status, settings, and browser extension popup URL.")

    p_probe = sub.add_parser("probe", help="Probe a URL or cURL snippet for formats and metadata.")
    p_probe.add_argument("url", nargs="?", default="")
    p_probe.add_argument("--curl", dest="curl_snippet")
    p_probe.add_argument("--referer")
    p_probe.add_argument("--origin")
    p_probe.add_argument("-H", "--header", action="append", dest="headers")
    p_probe.add_argument("--fresh", action="store_true")

    p_dl = sub.add_parser("download", help="Queue a download with optional title, quality, and folder.")
    p_dl.add_argument("url", nargs="?", default="")
    p_dl.add_argument("--title")
    p_dl.add_argument("--quality", default="best", help="best, 2160p, 1080p, 720p, 480p, 360p, audio, or format_id")
    p_dl.add_argument("--format-id")
    p_dl.add_argument("--dir", dest="download_dir")
    p_dl.add_argument("--audio-only", action="store_true")
    p_dl.add_argument("--audio-format", default="mp3")
    p_dl.add_argument("--subtitles", action="store_true")
    p_dl.add_argument("--playlist", action="store_true")
    p_dl.add_argument("--playlist-items")
    p_dl.add_argument("--curl", dest="curl_snippet")
    p_dl.add_argument("--referer")
    p_dl.add_argument("--origin")
    p_dl.add_argument("-H", "--header", action="append", dest="headers")
    p_dl.add_argument("--skip-probe", action="store_true")

    p_list = sub.add_parser("list", help="List VidGrab downloads.")
    p_list.add_argument("--view", choices=["all", "active", "history"], default="all")
    p_list.add_argument("--limit", type=int, default=25)

    p_ctrl = sub.add_parser("control", help="Control a download job (pause/resume/cancel/retry).")
    p_ctrl.add_argument("job_id")
    p_ctrl.add_argument("action", choices=["pause", "resume", "cancel", "retry", "delete_history", "set_priority"])
    p_ctrl.add_argument("--priority", type=int)

    p_set = sub.add_parser("settings", help="Update VidGrab settings.")
    p_set.add_argument("--dir", dest="download_dir")
    p_set.add_argument("--template", dest="filename_template")
    p_set.add_argument("--default-format")
    p_set.add_argument("--max-concurrent", type=int)

    args = parser.parse_args()
    client = VidGrabClient()
    try:
        if args.cmd == "status":
            result = client.status()
        elif args.cmd == "probe":
            result = client.probe(
                args.url,
                fresh=args.fresh,
                curl_snippet=args.curl_snippet,
                referer=args.referer,
                origin=args.origin,
                headers=_parse_headers(args.headers),
            )
        elif args.cmd == "download":
            result = client.download(
                args.url,
                title=args.title,
                quality=args.quality,
                format_id=args.format_id,
                audio_only=args.audio_only,
                audio_format=args.audio_format,
                download_subtitles=args.subtitles,
                is_playlist=args.playlist,
                playlist_items=args.playlist_items,
                download_dir=args.download_dir,
                curl_snippet=args.curl_snippet,
                referer=args.referer,
                origin=args.origin,
                headers=_parse_headers(args.headers),
                skip_probe=args.skip_probe,
            )
        elif args.cmd == "list":
            result = client.list_downloads(view=args.view, limit=args.limit)
        elif args.cmd == "control":
            result = client.control_download(args.job_id, args.action, priority=args.priority)
        elif args.cmd == "settings":
            patch = {
                k: v for k, v in {
                    "download_dir": args.download_dir,
                    "filename_template": args.filename_template,
                    "default_format": args.default_format,
                    "max_concurrent": args.max_concurrent,
                }.items() if v is not None
            }
            result = client.update_settings(patch) if patch else client.v1("settings.get")
        else:
            raise VidGrabClientError("BAD_REQUEST", f"Unknown command: {args.cmd}")
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except VidGrabClientError as exc:
        print(json.dumps({"ok": False, "code": exc.code, "message": exc.message, "details": exc.details}, ensure_ascii=False, indent=2), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
