"""Unit and offline mock-socket tests for VidGrab's agent bridge (CLI + MCP server)."""

from __future__ import annotations

import json
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = ROOT / "tools"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from vidgrab_client import (  # noqa: E402
    VidGrabClient,
    parse_request_snippet,
    resolve_quality_selection,
)


def _recv_exact(conn: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError("short read")
        buf.extend(chunk)
    return bytes(buf)


class MockVidGrabSocket:
    def __init__(self, sock_path: Path):
        self.sock_path = sock_path
        self.received: list[dict] = []
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.bind(str(sock_path))
        self._sock.listen(8)
        self._sock.settimeout(0.2)
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                header = _recv_exact(conn, 4)
                (size,) = struct.unpack("=I", header)
                req = json.loads(_recv_exact(conn, size).decode("utf-8"))
                self.received.append(req)
                reply = self._handle(req)
                payload = json.dumps(reply).encode("utf-8")
                conn.sendall(struct.pack("=I", len(payload)) + payload)

    def _handle(self, req: dict) -> dict:
        op = req["op"]
        if op == "status":
            return {"spike_version": 1, "id": req["id"], "ok": True, "data": {"state": "ready"}}
        if op == "v1.request":
            inner = req["params"]
            operation = inner["operation"]
            if operation == "capabilities.get":
                data = {"instance_id": "mock-inst-1", "component_versions": {"engine": "vidgrab-rust-0.2.0"}}
            elif operation == "settings.get":
                data = {"revision": 3, "values": {"download_dir": "/tmp/vidgrab-test", "default_format": "bestvideo+bestaudio/best"}}
            elif operation == "settings.patch":
                data = {"revision": 4, "values": {**{"download_dir": "/tmp/vidgrab-test"}, **inner["params"]["patch"]}}
            elif operation == "auth.create":
                data = {"reference": "auth-ref-volatile-1", "instance_id": "mock-inst-1", "expires_at": 9999999999.0}
            elif operation == "probes.create":
                data = {
                    "probe_id": "probe-1",
                    "url": inner["params"]["url"],
                    "title": "master",
                    "thumbnail": None,
                    "is_playlist": False,
                    "formats": [
                        {"format_id": "hls-1280x720-1", "ext": "mp4", "resolution": "1280x720", "vcodec": "avc1", "acodec": "mp4a", "container": "hls"},
                        {"format_id": "hls-854x480-2", "ext": "mp4", "resolution": "854x480", "vcodec": "avc1", "acodec": "mp4a", "container": "hls"},
                        {"format_id": "hls-640x360-3", "ext": "mp4", "resolution": "640x360", "vcodec": "avc1", "acodec": "mp4a", "container": "hls"},
                    ],
                }
            elif operation == "downloads.enqueue":
                data = {"job_id": "job-42", "status": "queued", "revision": 1}
            elif operation == "downloads.list":
                data = {"counts": {"total": 1, "unfinished": 1, "history": 0}, "jobs": [{"id": "job-42", "title": "Lecture 01", "status": "queued", "revision": 1, "url": "https://cdn.example/m/master.m3u8?sig=secret"}]}
            elif operation == "downloads.get":
                data = {"id": inner["params"]["job_id"], "title": "Lecture 01", "status": "queued", "revision": 1}
            elif operation == "downloads.action":
                data = {"job_id": inner["params"]["job_id"], "accepted_status": "paused", "accepted_revision": 2}
            else:
                return {"spike_version": 1, "id": req["id"], "ok": True, "data": {"protocol_version": 1, "request_id": inner["request_id"], "ok": False, "error": {"code": "UNSUPPORTED_OPERATION", "message": operation}}}
            return {"spike_version": 1, "id": req["id"], "ok": True, "data": {"protocol_version": 1, "request_id": inner["request_id"], "ok": True, "data": data}}
        return {"spike_version": 1, "id": req["id"], "ok": False, "error": {"code": "UNSUPPORTED_OPERATION", "message": op}}

    def close(self) -> None:
        self._stop.set()
        self._sock.close()
        self._thread.join(timeout=2)


class TestAgentBridge(unittest.TestCase):
    def test_request_snippet_and_quality_resolution(self) -> None:
        curl = "curl 'https://cdn.example/m/abc/master.m3u8?exp=1' -H 'Authorization: Bearer tok123' -H 'Referer: https://course.example/' -H 'Cookie: skip=1'"
        parsed = parse_request_snippet(curl)
        self.assertIsNotNone(parsed)
        assert parsed is not None
        self.assertEqual(parsed["url"], "https://cdn.example/m/abc/master.m3u8?exp=1")
        self.assertEqual(parsed["headers"], {"Authorization": "Bearer tok123"})
        self.assertEqual(parsed["referer"], "https://course.example/")

        formats = [
            {"format_id": "hls-1280x720-1", "resolution": "1280x720", "container": "hls", "vcodec": "avc1", "acodec": None},
            {"format_id": "hls-854x480-2", "resolution": "854x480", "container": "hls", "vcodec": "avc1", "acodec": None},
            {"format_id": "299", "resolution": "1920x1080", "container": "mp4", "vcodec": "avc1", "acodec": "none"},
        ]
        # Best defaults to app best (format_id=None, audio_only=False)
        self.assertEqual(resolve_quality_selection(formats, "best"), (None, False, None))
        # Explicit 480p on HLS must NOT append +bestaudio/best
        fid_480, audio_480, matched_480 = resolve_quality_selection(formats, "480p")
        self.assertEqual(fid_480, "hls-854x480-2")
        self.assertFalse(audio_480)
        self.assertIsNotNone(matched_480)
        # Video-only MP4 1080p SHOULD append +bestaudio/best
        fid_1080, audio_1080, _ = resolve_quality_selection(formats, "1080p")
        self.assertEqual(fid_1080, "299+bestaudio/best")
        self.assertFalse(audio_1080)
        # Audio only
        self.assertEqual(resolve_quality_selection(formats, "audio"), (None, True, None))

    def test_client_and_mcp_server_end_to_end_against_mock_socket(self) -> None:
        with tempfile.TemporaryDirectory(prefix="vg-mcp-") as td:
            sock_path = Path(td) / "control.sock"
            server = MockVidGrabSocket(sock_path)
            try:
                client = VidGrabClient(socket_path=sock_path)
                st = client.status()
                self.assertTrue(st["ok"])
                self.assertEqual(st["state"], "ready")
                # Signed query string must be redacted in status summary
                self.assertNotIn("sig=secret", json.dumps(st))

                dl = client.download(
                    "https://cdn.example/m/master.m3u8",
                    title="Physics 2nd Chapter 02 Lecture 01",
                    quality="720p",
                    referer="https://web.aparsclassroom.com/",
                    headers={"Authorization": "Bearer volatile-secret"},
                )
                self.assertEqual(dl["enqueued"]["job_id"], "job-42")
                self.assertEqual(dl["selected_format_id"], "hls-1280x720-1")
                self.assertEqual(dl["title"], "Physics 2nd Chapter 02 Lecture 01")

                # Verify MCP stdio server handles both newline-delimited and Content-Length framed calls.
                env = dict(**__import__("os").environ, VIDGRAB_SOCKET=str(sock_path))
                proc = subprocess.Popen(
                    [sys.executable, str(TOOLS_DIR / "vidgrab_mcp.py")],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    env=env,
                )
                assert proc.stdin is not None and proc.stdout is not None
                req = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "vidgrab_status", "arguments": {}}}).encode("utf-8")
                proc.stdin.write(f"Content-Length: {len(req)}\r\n\r\n".encode("ascii") + req)
                proc.stdin.flush()
                hdr = proc.stdout.readline().decode("ascii")
                self.assertTrue(hdr.lower().startswith("content-length:"))
                nbytes = int(hdr.split(":", 1)[1].strip())
                proc.stdout.readline()  # blank line
                resp = json.loads(proc.stdout.read(nbytes).decode("utf-8"))
                self.assertEqual(resp["id"], 1)
                self.assertFalse(resp["result"]["isError"])
                proc.stdin.close()
                self.assertEqual(proc.wait(timeout=5), 0)
            finally:
                server.close()


if __name__ == "__main__":
    unittest.main()
