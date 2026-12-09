"""Targeted reliability, timeout, retry, and idempotency tests for WallexWorkerClient."""

from __future__ import annotations

import hashlib
import json
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import MagicMock

import requests

REPO_ROOT = Path(__file__).resolve().parents[3]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools.ingestion.config.settings import IngestionConfig
from tools.ingestion.database.worker_client import (
    StreamingMultipartBody,
    WallexWorkerClient,
    WorkerClientError,
)
from tools.ingestion.storage.state_db import IngestionStateDB, StagedItemRecord


def _make_item(tmp_dir: Path, idx: int = 1, with_thumb: bool = True) -> StagedItemRecord:
    orig_bytes = (f"PNGDATA-{idx}-" * 2048).encode("utf-8")
    orig_path = tmp_dir / f"wall_{idx}.png"
    orig_path.write_bytes(orig_bytes)
    sha = hashlib.sha256(orig_bytes).hexdigest()

    thumb_path = ""
    if with_thumb:
        tp = tmp_dir / f"wall_{idx}_thumb.webp"
        tp.write_bytes(f"WEBPDATA-{idx}-".encode("utf-8") * 128)
        thumb_path = str(tp)

    return StagedItemRecord(
        item_id=f"item-{idx}",
        job_id="job-test-1",
        source_id="src-test",
        source_name="Test Source",
        source_url="https://example.com/walls",
        original_url=f"https://example.com/walls/wall_{idx}.png",
        original_filename=f"wall_{idx}.png",
        source_category_hint="landscape",
        license_status="explicit_permissive",
        attribution_note="",
        sha256_hash=sha,
        title=f"Wall {idx}",
        local_original_path=str(orig_path),
        local_thumbnail_path=thumb_path,
        width=1920,
        height=1080,
        format_name="PNG",
        mime_type="image/png",
        file_size_bytes=len(orig_bytes),
        ai_category_slug="landscape",
        tags=["nature"],
    )


def _make_cfg(tmp_dir: Path, base_url: str, retry_attempts: int = 3) -> IngestionConfig:
    return IngestionConfig(
        api_url=base_url,
        admin_token="super-secret-admin-token-xyz",
        request_timeout_secs=2,
        download_timeout_secs=3,
        retry_attempts=retry_attempts,
        retry_backoff_secs=0.05,
        max_concurrent_uploads=2,
        check_remote_catalog=False,
        staging_dir=tmp_dir / "staging",
        models_dir=tmp_dir / "models",
        reports_dir=tmp_dir / "reports",
        state_db_path=tmp_dir / "state.db",
    )


class UploadReliabilityTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp_dir = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_streaming_multipart_preserves_original_and_thumbnail_bytes(self) -> None:
        item = _make_item(self.tmp_dir, idx=1, with_thumb=True)
        orig_bytes = Path(item.local_original_path).read_bytes()
        thumb_bytes = Path(item.local_thumbnail_path).read_bytes()

        with open(item.local_original_path, "rb") as f1, open(item.local_thumbnail_path, "rb") as f2:
            body = StreamingMultipartBody(
                fields=[("title", "Wall 1"), ("sha256_hash", item.sha256_hash)],
                files=[
                    ("file", "wall_1.png", "image/png", f1, len(orig_bytes)),
                    ("thumbnail", "wall_1_thumb.webp", "image/webp", f2, len(thumb_bytes)),
                ],
            )
            chunks = []
            while True:
                part = body.read(1024)
                if not part:
                    break
                chunks.append(part)
            assembled = b"".join(chunks)

        self.assertEqual(len(assembled), len(body))
        self.assertIn(orig_bytes, assembled)
        self.assertIn(thumb_bytes, assembled)

    def test_successful_upload_and_slow_server_response(self) -> None:
        received = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                return

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                received.append((self.path, raw))
                time.sleep(0.25)  # Slow server response within timeout
                body = json.dumps(
                    {
                        "ok": True,
                        "duplicate": False,
                        "wallpaper": {
                            "id": "wall-1-ok",
                            "image_url": "https://ik.imagekit.io/wallex/wall_1.png",
                            "thumbnail_url": "https://ik.imagekit.io/wallex/wall_1_thumb.webp",
                        },
                    }
                ).encode("utf-8")
                self.send_response(201)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            cfg = _make_cfg(self.tmp_dir, f"http://127.0.0.1:{srv.server_port}")
            client = WallexWorkerClient(cfg)
            item = _make_item(self.tmp_dir, idx=1, with_thumb=True)
            res = client.upload_item(item, collection="community")
            self.assertEqual(res.wallpaper_id, "wall-1-ok")
            self.assertFalse(res.duplicate)
            self.assertEqual(len(received), 1)
            self.assertEqual(received[0][0], "/api/admin/upload")
            self.assertIn(Path(item.local_original_path).read_bytes(), received[0][1])
            self.assertIn(Path(item.local_thumbnail_path).read_bytes(), received[0][1])
        finally:
            srv.shutdown()
            srv.server_close()

    def test_write_timeout_and_connection_aborted_retry_then_succeed(self) -> None:
        item = _make_item(self.tmp_dir, idx=2)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=3)

        ok_resp = MagicMock(spec=requests.Response)
        ok_resp.status_code = 201
        ok_resp.text = json.dumps({"ok": True, "duplicate": False, "wallpaper": {"id": "wall-2-ok"}})
        ok_resp.json.return_value = {"ok": True, "duplicate": False, "wallpaper": {"id": "wall-2-ok"}}

        sess = MagicMock(spec=requests.Session)
        sess.get.return_value = MagicMock(status_code=200, json=lambda: {"duplicate": False})
        sess.post.side_effect = [
            requests.ConnectionError(("Connection aborted.", TimeoutError("The write operation timed out"))),
            requests.ReadTimeout("Read timed out"),
            ok_resp,
        ]

        retries = []
        client = WallexWorkerClient(cfg, session=sess)
        res = client.upload_item(
            item,
            on_retry=lambda it, st, att, mx, cat, d: retries.append((it.item_id, st, att, mx, cat)),
        )
        self.assertEqual(res.wallpaper_id, "wall-2-ok")
        self.assertEqual(sess.post.call_count, 3)
        self.assertEqual(len(retries), 2)
        self.assertEqual(retries[0][4], "timeout")
        self.assertEqual(retries[1][4], "timeout")

    def test_http_429_and_5xx_retry_then_succeed(self) -> None:
        item = _make_item(self.tmp_dir, idx=3)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=3)

        r429 = MagicMock(spec=requests.Response)
        r429.status_code = 429
        r429.text = "Rate limited"
        r429.headers = {"Retry-After": "0.05"}

        r502 = MagicMock(spec=requests.Response)
        r502.status_code = 502
        r502.text = "Bad gateway"
        r502.headers = {}

        r201 = MagicMock(spec=requests.Response)
        r201.status_code = 201
        r201.text = json.dumps({"ok": True, "wallpaper": {"id": "wall-3-ok"}})
        r201.json.return_value = {"ok": True, "wallpaper": {"id": "wall-3-ok"}}

        sess = MagicMock(spec=requests.Session)
        sess.get.return_value = MagicMock(status_code=200, json=lambda: {"duplicate": False})
        sess.post.side_effect = [r429, r502, r201]

        client = WallexWorkerClient(cfg, session=sess)
        res = client.upload_item(item)
        self.assertEqual(res.wallpaper_id, "wall-3-ok")
        self.assertEqual(sess.post.call_count, 3)

    def test_permanent_400_and_401_do_not_retry(self) -> None:
        item = _make_item(self.tmp_dir, idx=4)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=3)

        for code, expected_cat in [(400, "validation_error"), (401, "auth_error")]:
            resp = MagicMock(spec=requests.Response)
            resp.status_code = code
            resp.text = f"Error {code} token={cfg.admin_token}"
            resp.headers = {}
            sess = MagicMock(spec=requests.Session)
            sess.post.return_value = resp

            client = WallexWorkerClient(cfg, session=sess)
            with self.assertRaises(WorkerClientError) as ctx:
                client.upload_item(item)
            self.assertEqual(sess.post.call_count, 1)
            self.assertEqual(ctx.exception.category, expected_cat)
            self.assertEqual(ctx.exception.http_status, code)
            self.assertNotIn(cfg.admin_token, str(ctx.exception))

    def test_all_retries_fail_reports_structured_error_without_secret(self) -> None:
        item = _make_item(self.tmp_dir, idx=5)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=3)

        sess = MagicMock(spec=requests.Session)
        sess.get.return_value = MagicMock(status_code=200, json=lambda: {"duplicate": False})
        sess.post.side_effect = requests.ConnectionError(
            f"Connection aborted while sending with {cfg.admin_token}"
        )

        client = WallexWorkerClient(cfg, session=sess)
        with self.assertRaises(WorkerClientError) as ctx:
            client.upload_item(item)
        err = ctx.exception
        self.assertEqual(sess.post.call_count, 3)
        self.assertEqual(err.attempts, 3)
        self.assertEqual(err.stage, "worker_upload")
        self.assertEqual(err.category, "connection_aborted")
        self.assertIn("Wall 5", str(err))
        self.assertNotIn(cfg.admin_token, str(err))

    def test_server_persists_before_client_timeout_reconciles_without_reupload(self) -> None:
        item = _make_item(self.tmp_dir, idx=6)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=3)

        sess = MagicMock(spec=requests.Session)
        sess.post.side_effect = [
            requests.ConnectionError(("Connection aborted.", TimeoutError("The write operation timed out"))),
        ]
        dup_resp = MagicMock(spec=requests.Response)
        dup_resp.status_code = 200
        dup_resp.json.return_value = {
            "duplicate": True,
            "wallpaper": {
                "id": "wall-6-persisted",
                "image_url": "https://ik.imagekit.io/wallex/wall_6.png",
                "thumbnail_url": "https://ik.imagekit.io/wallex/wall_6_thumb.webp",
            },
        }
        sess.get.return_value = dup_resp

        client = WallexWorkerClient(cfg, session=sess)
        res = client.upload_item(item)
        self.assertEqual(res.wallpaper_id, "wall-6-persisted")
        self.assertTrue(res.duplicate)
        # Only 1 POST attempt was made; check-duplicate reconciled it without a second upload!
        self.assertEqual(sess.post.call_count, 1)
        self.assertEqual(sess.get.call_count, 1)

    def test_batch_continues_after_one_failure_and_resume_skips_uploaded(self) -> None:
        item1 = _make_item(self.tmp_dir, idx=7)
        item2 = _make_item(self.tmp_dir, idx=8)
        cfg = _make_cfg(self.tmp_dir, "https://wallex.example.workers.dev", retry_attempts=2)
        db = IngestionStateDB(cfg.state_db_path)
        job_id = db.create_job("https://example.com/walls", "src-test", "incremental")
        item1.job_id = job_id
        item2.job_id = job_id
        db.register_discovered_item(item1)
        db.register_discovered_item(item2)

        sess = MagicMock(spec=requests.Session)
        sess.get.return_value = MagicMock(status_code=200, json=lambda: {"duplicate": False})

        ok_resp = MagicMock(spec=requests.Response)
        ok_resp.status_code = 201
        ok_resp.text = json.dumps({"ok": True, "wallpaper": {"id": "wall-8-ok"}})
        ok_resp.json.return_value = {"ok": True, "wallpaper": {"id": "wall-8-ok"}}

        def post_side_effect(*args, **kwargs):
            data = kwargs.get("data")
            if isinstance(data, StreamingMultipartBody):
                buf = b"".join(iter(lambda: data.read(4096), b""))
                if b"Wall 7" in buf:
                    raise requests.ReadTimeout("The write operation timed out")
            return ok_resp

        sess.post.side_effect = post_side_effect
        client = WallexWorkerClient(cfg, session=sess)

        # Simulate batch: item1 fails, item2 succeeds
        for rec in (item1, item2):
            try:
                res = client.upload_item(rec)
                rec.status = "uploaded"
                rec.remote_wallpaper_id = res.wallpaper_id
            except WorkerClientError as exc:
                rec.status = "failed"
                rec.error_message = str(exc)
            db.save_item(rec)

        # Resume / Retry Failed only loads failed item1, skipping already-uploaded item2
        retry_queue = db.list_items_for_retry()
        retry_ids = [r.item_id for r in retry_queue]
        self.assertEqual(retry_ids, [item1.item_id])
        self.assertEqual(retry_queue[0].status, "failed")
        self.assertEqual(item2.status, "uploaded")
        db.close()


if __name__ == "__main__":
    unittest.main()
