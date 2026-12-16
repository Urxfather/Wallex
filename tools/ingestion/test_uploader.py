#!/usr/bin/env python3
"""Unit and mock-server integration tests for tools/ingestion/uploader.py."""

from __future__ import annotations

import contextlib
import email.parser
import email.policy
import io
import json
import os
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent))
import uploader  # noqa: E402


class MockWorkerState:
    def __init__(self) -> None:
        self.last_path: str = ""
        self.last_auth: str = ""
        self.last_fields: Dict[str, str] = {}
        self.last_file_name: str = ""
        self.last_file_bytes: bytes = b""
        self.last_file_mime: str = ""
        self.uploaded_files: Dict[str, Tuple[str, str, bytes]] = {}
        self.response_status: int = 200
        self.response_body: Dict[str, Any] = {"ok": True, "id": "wp-test-123"}


def make_handler(state: MockWorkerState):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            state.last_path = self.path
            state.last_auth = self.headers.get("Authorization", "")
            content_type = self.headers.get("Content-Type", "")
            content_len = int(self.headers.get("Content-Length", "0"))
            raw_body = self.rfile.read(content_len)

            raw_msg = (
                f"Content-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8")
                + raw_body
            )
            msg = email.parser.BytesParser(policy=email.policy.default).parsebytes(raw_msg)
            state.last_fields = {}
            for part in msg.iter_parts():
                name = part.get_param("name", header="content-disposition")
                filename = part.get_filename()
                payload = part.get_payload(decode=True) or b""
                if filename:
                    state.uploaded_files[name or filename] = (
                        filename,
                        part.get_content_type(),
                        payload,
                    )
                    state.last_file_name = filename
                    state.last_file_bytes = payload
                    state.last_file_mime = part.get_content_type()
                elif name:
                    state.last_fields[name] = payload.decode("utf-8")

            out = json.dumps(state.response_body).encode("utf-8")
            self.send_response(state.response_status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)

    return Handler


class UploaderTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmpdir = tempfile.TemporaryDirectory()
        self.tmp_path = Path(self.tmpdir.name)
        self.sample_png = self.tmp_path / "sunset_peaks.png"
        img = Image.new("RGB", (64, 36), color=(220, 120, 50))
        img.save(self.sample_png, format="PNG")

        self.corrupt_jpg = self.tmp_path / "broken.jpg"
        self.corrupt_jpg.write_bytes(b"definitely-not-a-valid-image")

        self.state = MockWorkerState()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(self.state))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base_url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.tmpdir.cleanup()

    def test_parse_tags_comma_and_json(self) -> None:
        self.assertEqual(
            uploader.parse_tags("sunset, mountain, 4k, Sunset"),
            ["sunset", "mountain", "4k"],
        )
        self.assertEqual(
            uploader.parse_tags('["nature", "forest"]'),
            ["nature", "forest"],
        )
        self.assertEqual(uploader.parse_tags(""), [])

    def test_validate_image_rejects_corrupt_file(self) -> None:
        with self.assertRaises(uploader.UploaderError):
            uploader.validate_image_file(self.corrupt_jpg)

    def test_successful_multipart_upload_and_fields(self) -> None:
        info = uploader.validate_image_file(self.sample_png)
        payload = uploader.UploadPayload(
            image=info,
            title="Sunset Peaks",
            source_name="Personal Collection",
            source_url="https://example.com/page",
            original_url="https://example.com/raw.png",
            category_slug="landscape",
            tags=["sunset", "4k"],
        )
        secret_tok = "super-secret-admin-token-999"
        endpoint = uploader.resolve_endpoint(self.base_url)

        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            res = uploader.upload_wallpaper(
                endpoint, secret_tok, payload, show_progress=True
            )

        self.assertEqual(res["status_code"], 200)
        self.assertEqual(self.state.last_path, "/api/admin/upload")
        self.assertEqual(self.state.last_auth, f"Bearer {secret_tok}")
        self.assertEqual(self.state.last_file_name, "sunset_peaks.png")
        self.assertEqual(self.state.last_file_mime, "image/png")
        self.assertEqual(self.state.last_file_bytes, self.sample_png.read_bytes())
        self.assertEqual(self.state.last_fields["title"], "Sunset Peaks")
        self.assertEqual(self.state.last_fields["source_name"], "Personal Collection")
        self.assertEqual(self.state.last_fields["source_url"], "https://example.com/page")
        self.assertEqual(self.state.last_fields["original_url"], "https://example.com/raw.png")
        self.assertEqual(self.state.last_fields["category_slug"], "landscape")
        self.assertEqual(json.loads(self.state.last_fields["tags"]), ["sunset", "4k"])
        self.assertIn("100%", buf.getvalue())
        self.assertNotIn(secret_tok, buf.getvalue())

    def test_auth_failure_and_token_redaction_via_cli(self) -> None:
        secret_tok = "top-secret-token-never-print-me"
        self.state.response_status = 401
        self.state.response_body = {"error": f"invalid token {secret_tok}"}

        old_url = os.environ.get("WALLEX_API_URL")
        old_tok = os.environ.get("WALLEX_ADMIN_TOKEN")
        os.environ["WALLEX_API_URL"] = self.base_url
        os.environ["WALLEX_ADMIN_TOKEN"] = secret_tok
        try:
            out_buf = io.StringIO()
            err_buf = io.StringIO()
            with contextlib.redirect_stdout(out_buf), contextlib.redirect_stderr(err_buf):
                rc = uploader.main(
                    [
                        "--file",
                        str(self.sample_png),
                        "--title",
                        "Test Wall",
                        "--category",
                        "landscape",
                        "--tags",
                        "test,4k",
                        "--yes",
                    ]
                )
            self.assertEqual(rc, 1)
            combined = out_buf.getvalue() + err_buf.getvalue()
            self.assertIn("Authentication failed (HTTP 401)", combined)
            self.assertNotIn(secret_tok, combined)
        finally:
            if old_url is None:
                os.environ.pop("WALLEX_API_URL", None)
            else:
                os.environ["WALLEX_API_URL"] = old_url
            if old_tok is None:
                os.environ.pop("WALLEX_ADMIN_TOKEN", None)
            else:
                os.environ["WALLEX_ADMIN_TOKEN"] = old_tok

    def test_server_error_handling(self) -> None:
        self.state.response_status = 502
        self.state.response_body = {"error": "Upstream ImageKit failure"}
        info = uploader.validate_image_file(self.sample_png)
        payload = uploader.UploadPayload(
            image=info,
            title="Test",
            source_name="Local",
            source_url="",
            original_url="",
            category_slug="other",
            tags=[],
        )
        with self.assertRaises(uploader.UploaderError) as ctx:
            uploader.upload_wallpaper(
                uploader.resolve_endpoint(self.base_url),
                "tok-abc",
                payload,
                show_progress=False,
            )
        self.assertIn("HTTP 502", str(ctx.exception))

    def test_network_error_handling(self) -> None:
        info = uploader.validate_image_file(self.sample_png)
        payload = uploader.UploadPayload(
            image=info,
            title="Test",
            source_name="Local",
            source_url="",
            original_url="",
            category_slug="other",
            tags=[],
        )
        # Closed ephemeral port after shutdown
        closed_server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(self.state))
        closed_port = closed_server.server_address[1]
        closed_server.server_close()

        with self.assertRaises(uploader.UploaderError) as ctx:
            uploader.upload_wallpaper(
                f"http://127.0.0.1:{closed_port}/api/admin/upload",
                "tok-abc",
                payload,
                show_progress=False,
                timeout=(2, 2),
            )
        self.assertIn("Network connection failed", str(ctx.exception))

    def test_auto_and_custom_thumbnail_generation_and_failure(self) -> None:
        # Auto thumbnail preserves aspect ratio when none selected
        info = uploader.validate_image_file(self.sample_png)
        payload = uploader.UploadPayload(
            image=info,
            title="Sunset Peaks",
            source_name="Local",
            source_url="",
            original_url="",
            category_slug="landscape",
            tags=[],
        )
        uploader.upload_wallpaper(
            uploader.resolve_endpoint(self.base_url),
            "tok-abc",
            payload,
            show_progress=False,
        )
        self.assertIn("thumbnail", self.state.uploaded_files)
        t_name, t_mime, t_bytes = self.state.uploaded_files["thumbnail"]
        self.assertTrue(t_name.endswith("_thumb.jpg"))
        self.assertEqual(t_mime, "image/jpeg")
        with Image.open(io.BytesIO(t_bytes)) as t_img:
            self.assertEqual(t_img.size, (64, 36))

        # Custom thumbnail override is respected
        custom = self.tmp_path / "custom_thumb.png"
        Image.new("RGB", (320, 180), color=(40, 180, 220)).save(custom, format="PNG")
        payload_custom = uploader.UploadPayload(
            image=info,
            title="Custom",
            source_name="Local",
            source_url="",
            original_url="",
            category_slug="landscape",
            tags=[],
            thumbnail_path=custom,
        )
        uploader.upload_wallpaper(
            uploader.resolve_endpoint(self.base_url),
            "tok-abc",
            payload_custom,
            show_progress=False,
        )
        with Image.open(io.BytesIO(self.state.uploaded_files["thumbnail"][2])) as t_img2:
            self.assertEqual(t_img2.size, (320, 180))

        # Corrupt custom thumbnail raises clear error and aborts upload
        payload_bad = uploader.UploadPayload(
            image=info,
            title="Bad Thumb",
            source_name="Local",
            source_url="",
            original_url="",
            category_slug="landscape",
            tags=[],
            thumbnail_path=self.corrupt_jpg,
        )
        with self.assertRaises(uploader.UploaderError):
            uploader.upload_wallpaper(
                uploader.resolve_endpoint(self.base_url),
                "tok-abc",
                payload_bad,
                show_progress=False,
            )


if __name__ == "__main__":
    unittest.main()
