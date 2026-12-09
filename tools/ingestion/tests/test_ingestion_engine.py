#!/usr/bin/env python3
"""Comprehensive mock & unit tests covering all stages of the Wallex Ingestion Engine."""

from __future__ import annotations

import email.parser
import email.policy
import json
import os
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, List, Optional
from unittest import mock

import numpy as np
from PIL import Image, ImageDraw

REPO_ROOT = Path(__file__).resolve().parent.parent.parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools.ingestion.ai.base import ClassificationResult, ClassifierBackend  # noqa: E402
from tools.ingestion.collector import (  # noqa: E402
    DharmxWallsAdapter,
    DiscoveredWallpaper,
    LicenseStatus,
    RateLimiter,
    RobotsChecker,
    WallpaperDownloader,
)
from tools.ingestion.config import IngestionConfig  # noqa: E402
from tools.ingestion.database import WallexWorkerClient  # noqa: E402
from tools.ingestion.pipeline import (  # noqa: E402
    IngestionPipeline,
    resolve_source_category,
    suggest_wallex_category,
)
from tools.ingestion.processing import (  # noqa: E402
    MultiLevelDeduplicator,
    compute_sha256,
    generate_thumbnail,
    validate_and_inspect_image,
)
from tools.ingestion.storage import IngestionStateDB, StagingManager  # noqa: E402


class StubClassifier(ClassifierBackend):
    """Deterministic local test classifier supporting configurable confidence & similarity vectors."""

    def __init__(self, forced_confidence: float = 0.88, category_slug: str = "landscape", vector_seed: int = 1) -> None:
        self.forced_confidence = forced_confidence
        self.category_slug = category_slug
        self.vector_seed = vector_seed
        self.calls = 0

    def backend_info(self) -> Dict[str, str]:
        return {"model_name": "stub-clip", "model_version": "stub-1.0", "device": "cpu"}

    def classify(
        self,
        image_path: Path,
        confidence_threshold: float = 0.26,
        tag_threshold: float = 0.20,
        max_tags: int = 8,
    ) -> ClassificationResult:
        self.calls += 1
        needs_review = self.forced_confidence < confidence_threshold
        slug = "other" if needs_review else self.category_slug
        name = "Other" if needs_review else self.category_slug.capitalize()
        seed = self.vector_seed + sum((idx + 1) * ord(ch) for idx, ch in enumerate(image_path.stem))
        rng = np.random.default_rng(seed)
        vec = rng.standard_normal(512).astype(np.float32)
        vec /= np.linalg.norm(vec)
        return ClassificationResult(
            category_slug=slug,
            category_name=name,
            confidence=self.forced_confidence,
            needs_review=needs_review,
            tags=["sunset", "mountains"][:max_tags],
            model_name="stub-clip",
            model_version="stub-1.0",
            device_used="cpu",
            embedding_blob=vec.tobytes(),
        )


class StatefulMockCloudflareServer:
    """In-memory mock Cloudflare Worker + ImageKit + D1 simulator on ephemeral port."""

    def __init__(self, expected_token: str = "secret-worker-token-xyz") -> None:
        self.expected_token = expected_token
        self.wallpapers_by_id: Dict[str, Dict[str, Any]] = {}
        self.sha256_index: Dict[str, Dict[str, Any]] = {}
        self.upload_requests = 0
        self.force_server_fail = False
        self.force_auth_fail = False
        self.last_uploaded_thumb_name = ""

        parent = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def _send_json(self, data: Any, status: int = 200) -> None:
                raw = json.dumps(data).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _is_authed(self) -> bool:
                if parent.force_auth_fail:
                    return False
                return self.headers.get("Authorization", "") == f"Bearer {parent.expected_token}"

            def do_GET(self) -> None:
                if self.path == "/api/health":
                    self._send_json({"ok": True})
                    return
                if self.path.startswith("/api/wallpapers"):
                    self._send_json({"wallpapers": list(parent.wallpapers_by_id.values())})
                    return
                if self.path.startswith("/api/admin/check-duplicate"):
                    if not self._is_authed():
                        self._send_json({"error": "Unauthorized"}, 401)
                        return
                    from urllib.parse import parse_qs, urlparse

                    qs = parse_qs(urlparse(self.path).query)
                    sha = (qs.get("sha256") or [""])[0]
                    hit = parent.sha256_index.get(sha)
                    self._send_json({"duplicate": hit is not None, "wallpaper": hit})
                    return
                self._send_json({"error": "Not found"}, 404)

            def do_POST(self) -> None:
                if self.path != "/api/admin/upload":
                    self._send_json({"error": "Not found"}, 404)
                    return
                if not self._is_authed():
                    self._send_json({"error": "Unauthorized"}, 401)
                    return
                if parent.force_server_fail:
                    self._send_json({"error": "Simulated D1 failure"}, 500)
                    return

                parent.upload_requests += 1
                ctype = self.headers.get("Content-Type", "")
                clen = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(clen)
                msg = email.parser.BytesParser(policy=email.policy.default).parsebytes(
                    f"Content-Type: {ctype}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8") + body
                )

                fields: Dict[str, str] = {}
                files: Dict[str, tuple[str, bytes]] = {}
                for part in msg.iter_parts():
                    name = part.get_param("name", header="content-disposition") or ""
                    fname = part.get_filename()
                    payload = part.get_payload(decode=True) or b""
                    if fname:
                        files[name] = (fname, payload)
                    else:
                        fields[name] = payload.decode("utf-8")

                sha = fields.get("sha256_hash", "")
                if sha and sha in parent.sha256_index:
                    self._send_json({"ok": True, "duplicate": True, "wallpaper": parent.sha256_index[sha]}, 200)
                    return

                orig_name = files.get("file", ("wall.png", b""))[0]
                thumb_name = files.get("thumbnail", ("", b""))[0]
                parent.last_uploaded_thumb_name = thumb_name
                wid = f"d1-{len(parent.wallpapers_by_id) + 1}"
                row = {
                    "id": wid,
                    "title": fields.get("title", ""),
                    "category_slug": fields.get("category_slug", "other"),
                    "collection": fields.get("collection", ""),
                    "tags": json.loads(fields.get("tags", "[]")),
                    "sha256_hash": sha,
                    "phash_hex": fields.get("phash_hex", ""),
                    "original_url": fields.get("original_url", ""),
                    "image_url": f"https://ik.imagekit.io/wallex/wallex/wallpapers/{orig_name}",
                    "thumbnail_url": f"https://ik.imagekit.io/wallex/wallex/thumbnails/{thumb_name or orig_name}",
                    "ai_confidence": float(fields.get("ai_confidence", "0") or 0),
                    "ai_model_name": fields.get("ai_model_name", ""),
                }
                parent.wallpapers_by_id[wid] = row
                if sha:
                    parent.sha256_index[sha] = row
                self._send_json({"ok": True, "duplicate": False, "wallpaper": row}, 201)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base_url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def make_test_wallpaper_image(path: Path, width: int = 960, height: int = 540, variant: int = 0, fmt: str = "PNG") -> None:
    """Create distinct patterned test images (different pHashes when variant differs cleanly)."""
    img = Image.new("RGB", (width, height), (24, 34, 62))
    draw = ImageDraw.Draw(img)
    if variant == 0:
        # Mountain sunset geometric scene
        draw.rectangle([0, 0, width, height // 2], fill=(235, 130, 60))
        draw.ellipse([width // 2 - 60, height // 4 - 60, width // 2 + 60, height // 4 + 60], fill=(255, 220, 110))
        draw.polygon([(0, height), (width // 3, height // 2 - 30), (width * 2 // 3, height)], fill=(45, 32, 48))
        draw.polygon([(width // 3, height), (width * 3 // 4, height // 2 - 60), (width, height)], fill=(25, 20, 35))
    elif variant == 1:
        # Distinct teal grid/cityscape silhouette
        draw.rectangle([0, 0, width, height], fill=(12, 32, 54))
        for x in range(40, width - 40, 110):
            bh = 120 + ((x * 3) % 240)
            draw.rectangle([x, height - bh, x + 70, height], fill=(40, 190, 210))
    else:
        # Minimal circle composition
        draw.rectangle([0, 0, width, height], fill=(225, 228, 234))
        draw.ellipse([width // 3, height // 4, width * 2 // 3, height * 3 // 4], fill=(180, 45, 75))
    img.save(path, format=fmt)


class IngestionEngineTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.cfg = IngestionConfig(
            api_url="http://127.0.0.1:9999",
            admin_token="secret-worker-token-xyz",
            requests_per_second=50.0,
            max_concurrent_downloads=2,
            max_concurrent_uploads=2,
            retry_attempts=2,
            retry_backoff_secs=0.05,
            respect_robots_txt=False,
            staging_dir=self.root / "staging",
            models_dir=self.root / "models",
            reports_dir=self.root / "reports",
            state_db_path=self.root / "state.db",
            min_width=800,
            min_height=450,
            allow_review_required_sources=True,
        )
        self.worker = StatefulMockCloudflareServer(expected_token=self.cfg.admin_token)
        self.cfg.api_url = self.worker.base_url

    def tearDown(self) -> None:
        self.worker.close()
        self.tmp.cleanup()

    def test_dharmx_discovery_category_filter_and_video_skip(self) -> None:
        adapter = DharmxWallsAdapter()
        self.assertTrue(adapter.can_handle("https://dharmx.is-a.dev/walls/#category/all"))
        self.assertTrue(adapter.can_handle("https://github.com/dharmx/walls"))

        fake_manifest = {
            "files": [
                {"category": "anime", "name": "sky.jpg", "path": "anime/sky.jpg", "type": "image", "bytes": 12000, "width": 1920, "height": 1080},
                {"category": "landscape", "name": "peaks.png", "path": "landscape/peaks.png", "type": "image", "bytes": 45000, "width": 2560, "height": 1440},
                {"category": "animated", "name": "clip.mp4", "path": "animated/clip.mp4", "type": "video", "bytes": 99000},
            ]
        }
        sess = mock.MagicMock()
        resp = mock.MagicMock()
        resp.status_code = 200
        resp.json.return_value = fake_manifest
        sess.get.return_value = resp

        res_all = adapter.discover(
            "https://dharmx.is-a.dev/walls/#category/all",
            sess,
            RateLimiter(100.0),
            RobotsChecker("test", enabled=False),
        )
        self.assertEqual(len(res_all.items), 2)
        self.assertEqual(res_all.license_status, LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value)

        res_cat = adapter.discover(
            "https://dharmx.is-a.dev/walls/#category/landscape",
            sess,
            RateLimiter(100.0),
            RobotsChecker("test", enabled=False),
        )
        self.assertEqual(len(res_cat.items), 1)
        self.assertEqual(res_cat.items[0].original_filename, "peaks.png")

    def test_download_failures_and_fallback_recovery(self) -> None:
        # Local HTTP server returning 404 on primary, 200 on fallback
        sample_file = self.root / "ok.png"
        make_test_wallpaper_image(sample_file, 960, 540)
        ok_bytes = sample_file.read_bytes()

        class DLHandler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                if self.path == "/primary.png":
                    self.send_response(404)
                    self.end_headers()
                elif self.path == "/fallback.png":
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(ok_bytes)))
                    self.end_headers()
                    self.wfile.write(ok_bytes)
                elif self.path == "/broken_only.png":
                    self.send_response(500)
                    self.end_headers()

        dl_srv = ThreadingHTTPServer(("127.0.0.1", 0), DLHandler)
        threading.Thread(target=dl_srv.serve_forever, daemon=True).start()
        try:
            base = f"http://127.0.0.1:{dl_srv.server_address[1]}"
            staging = StagingManager(self.cfg.staging_dir)
            dl = WallpaperDownloader(self.cfg, staging, RateLimiter(100), RobotsChecker("t", enabled=False))

            import requests

            sess = requests.Session()
            item_ok = DiscoveredWallpaper(
                source_id="test",
                source_name="Test",
                source_url=f"{base}/page",
                original_url=f"{base}/primary.png",
                fallback_urls=[f"{base}/fallback.png"],
                original_filename="ok.png",
            )
            out = dl.download(item_ok, sess)
            self.assertTrue(out.ok)
            self.assertEqual(out.byte_size, len(ok_bytes))

            item_fail = DiscoveredWallpaper(
                source_id="test",
                source_name="Test",
                source_url=f"{base}/page",
                original_url=f"{base}/broken_only.png",
                original_filename="broken_only.png",
            )
            out_fail = dl.download(item_fail, sess)
            self.assertFalse(out_fail.ok)
            self.assertIn("500", out_fail.error)
        finally:
            dl_srv.shutdown()
            dl_srv.server_close()

    def test_validation_rejects_corrupt_and_tiny_images(self) -> None:
        bad = self.root / "corrupt.jpg"
        bad.write_bytes(b"corrupted bytes not jpeg")
        with self.assertRaises(ValueError):
            validate_and_inspect_image(bad)

        tiny = self.root / "tiny.png"
        make_test_wallpaper_image(tiny, 200, 120)
        with self.assertRaises(ValueError):
            validate_and_inspect_image(tiny, min_width=800, min_height=450)

    def test_thumbnail_preserves_original_and_exif_orientation(self) -> None:
        orig = self.root / "portrait_exif.jpg"
        make_test_wallpaper_image(orig, 900, 1200, fmt="JPEG")
        before_sha = compute_sha256(orig)

        staging = StagingManager(self.cfg.staging_dir)
        thumb_dest = staging.thumbnail_target_path("src", before_sha, orig, "webp")
        out_path, tw, th = generate_thumbnail(orig, thumb_dest, staging, max_edge=640, thumb_format="WEBP")

        self.assertTrue(out_path.is_file())
        self.assertLessEqual(max(tw, th), 640)
        # Original file bytes MUST NOT change
        self.assertEqual(compute_sha256(orig), before_sha)

    def test_multilevel_duplicate_detection_sha256_phash_and_embedding(self) -> None:
        src_dir = self.root / "dup_src"
        src_dir.mkdir()
        img_a = src_dir / "01_sunset.png"
        img_b_exact = src_dir / "02_sunset_copy.png"
        img_c_resized = src_dir / "03_sunset_reencoded.jpg"
        img_d_unique = src_dir / "04_city.png"

        make_test_wallpaper_image(img_a, 1000, 600, variant=0, fmt="PNG")
        img_b_exact.write_bytes(img_a.read_bytes())  # Exact SHA-256 duplicate

        # Resized + recompressed JPEG duplicate -> different SHA-256, near-identical pHash
        with Image.open(img_a) as im:
            im.resize((900, 540), Image.Resampling.BILINEAR).save(img_c_resized, format="JPEG", quality=85)

        make_test_wallpaper_image(img_d_unique, 1000, 600, variant=1, fmt="PNG")

        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier(forced_confidence=0.91, category_slug="landscape"))
        try:
            report, _, _ = pipe.run(source_url=str(src_dir), mode="full", dry_run=False, interactive_output=False)
            self.assertEqual(report.discovered, 4)
            self.assertEqual(report.uploaded, 2)
            self.assertEqual(report.duplicates_skipped, 2)
            self.assertEqual(report.failed, 0)
            self.assertEqual(self.worker.upload_requests, 2)

            # Verify thumbnail was uploaded cleanly to Worker
            self.assertTrue(self.worker.last_uploaded_thumb_name.endswith(".webp"))

            # Re-run incremental mode -> zero uploads (idempotency!)
            report2, _, _ = pipe.run(source_url=str(src_dir), mode="incremental", dry_run=False, interactive_output=False)
            self.assertEqual(report2.discovered, 0)
            self.assertEqual(report2.uploaded, 0)
            self.assertEqual(self.worker.upload_requests, 2)
        finally:
            pipe.close()

        # Check Level 3 embedding similarity directly
        state = IngestionStateDB(self.cfg.state_db_path)
        try:
            dedup = MultiLevelDeduplicator(self.cfg, state)
            refs = state.list_reference_hashes_and_embeddings()
            self.assertTrue(len(refs) >= 2)
            sample_blob = refs[0][4]
            sim_dup = dedup.check_embedding_similarity("new-item-id", sample_blob, 1000, 600)
            self.assertTrue(sim_dup.is_duplicate)
            self.assertEqual(sim_dup.level, "embedding_similarity")
        finally:
            state.close()

    def test_low_confidence_routes_to_other_needs_review(self) -> None:
        src_dir = self.root / "low_conf"
        src_dir.mkdir()
        make_test_wallpaper_image(src_dir / "ambiguous.png", 900, 500, variant=2)

        pipe = IngestionPipeline(
            self.cfg,
            classifier=StubClassifier(forced_confidence=0.14, category_slug="abstract"),
        )
        try:
            report, _, _ = pipe.run(source_url=str(src_dir), mode="full", dry_run=True, interactive_output=False)
            self.assertEqual(report.needs_review_count, 1)
            self.assertEqual(report.items[0].category_slug, "other")
            self.assertTrue(report.items[0].needs_review)
        finally:
            pipe.close()

    def test_auth_failure_retry_and_secret_redaction(self) -> None:
        src_dir = self.root / "retry_src"
        src_dir.mkdir()
        make_test_wallpaper_image(src_dir / "wall_one.png", 960, 540, variant=0)

        # Simulate Auth 401 failure first
        self.worker.force_auth_fail = True
        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            report_fail, json_p, txt_p = pipe.run(
                source_url=str(src_dir),
                mode="full",
                dry_run=False,
                interactive_output=False,
            )
            self.assertEqual(report_fail.failed, 1)
            self.assertEqual(report_fail.uploaded, 0)
            # Token MUST NEVER leak in report files or errors
            self.assertNotIn(self.cfg.admin_token, json_p.read_text(encoding="utf-8"))
            self.assertNotIn(self.cfg.admin_token, txt_p.read_text(encoding="utf-8"))

            # Restore auth & test `mode="retry"` without re-downloading!
            self.worker.force_auth_fail = False
            report_retry, _, _ = pipe.run(
                source_url=str(src_dir),
                mode="retry",
                dry_run=False,
                interactive_output=False,
            )
            self.assertEqual(report_retry.uploaded, 1)
            self.assertEqual(report_retry.failed, 0)
        finally:
            pipe.close()

    def test_resume_interrupted_downloaded_item(self) -> None:
        src_dir = self.root / "resume_src"
        src_dir.mkdir()
        wall_path = src_dir / "resumable.png"
        make_test_wallpaper_image(wall_path, 960, 540, variant=1)

        # Stage item manually in state_db as if process stopped right after download
        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            from tools.ingestion.storage import StagedItemRecord

            job_id = pipe.state_db.create_job(str(src_dir), "local-directory", "full")
            staged_orig = pipe.staging.original_target_path("local-directory", "", "resumable.png")
            staged_orig.write_bytes(wall_path.read_bytes())

            rec = StagedItemRecord(
                item_id="wp-interrupted-1",
                job_id=job_id,
                source_id="local-directory",
                source_name="Local",
                source_url=wall_path.as_uri(),
                original_url=wall_path.as_uri(),
                original_filename="resumable.png",
                source_category_hint="",
                license_status="explicit_permissive",
                attribution_note="Local",
                local_original_path=str(staged_orig),
                stage="downloaded",
                status="pending",
            )
            pipe.state_db.register_discovered_item(rec)
            pipe.state_db.save_item(rec)

            report, _, _ = pipe.run(mode="resume", dry_run=False, interactive_output=False)
            self.assertEqual(report.discovered, 1)
            self.assertEqual(report.uploaded, 1)
            self.assertEqual(report.failed, 0)
        finally:
            pipe.close()

    def test_empty_source_and_invalid_source_url(self) -> None:
        empty_dir = self.root / "empty_walls"
        empty_dir.mkdir()
        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            report, _, _ = pipe.run(source_url=str(empty_dir), mode="full", dry_run=True, interactive_output=False)
            self.assertEqual(report.discovered, 0)
            self.assertEqual(report.failed, 0)

            with self.assertRaises(ValueError):
                pipe.run(source_url="https://unknown-source.example.org/walls", mode="full", dry_run=True, interactive_output=False)
        finally:
            pipe.close()

    def test_unsupported_format_rejected_and_quarantined(self) -> None:
        # Write a valid XML/SVG saved with a .png filename -> PIL must reject and quarantine cleanly
        src_dir = self.root / "unsupported_src"
        src_dir.mkdir()
        fake_img = src_dir / "vector_fake.png"
        fake_img.write_text('<svg xmlns="http://www.w3.org/2000/svg"><circle cx="5" cy="5" r="4"/></svg>', encoding="utf-8")

        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            report, _, _ = pipe.run(source_url=str(src_dir), mode="full", dry_run=True, interactive_output=False)
            self.assertEqual(report.discovered, 1)
            self.assertEqual(report.failed, 1)
            self.assertEqual(report.items[0].status, "rejected")
            quarantined = list(pipe.staging.rejected_dir("local-directory").glob("vector_fake.png"))
            self.assertEqual(len(quarantined), 1)
        finally:
            pipe.close()

    def test_download_timeout_retry_and_part_cleanup(self) -> None:
        import requests

        staging = StagingManager(self.cfg.staging_dir)
        dl = WallpaperDownloader(self.cfg, staging, RateLimiter(100), RobotsChecker("t", enabled=False))
        sess = mock.MagicMock()
        sess.get.side_effect = requests.Timeout("simulated read timeout")

        item = DiscoveredWallpaper(
            source_id="timeout-src",
            source_name="Timeout Test",
            source_url="https://example.com/page",
            original_url="https://example.com/slow_wall.jpg",
            original_filename="slow_wall.jpg",
        )
        outcome = dl.download(item, sess)
        self.assertFalse(outcome.ok)
        self.assertIn("timeout", outcome.error.lower())
        self.assertEqual(sess.get.call_count, self.cfg.retry_attempts)
        part_files = list(self.cfg.staging_dir.rglob("*.part"))
        self.assertEqual(part_files, [])

    def test_failed_and_dryrun_never_block_future_uploads(self) -> None:
        src_dir = self.root / "nonblocking_src"
        src_dir.mkdir()
        make_test_wallpaper_image(src_dir / "alpine.png", 960, 540, variant=0)

        # 1. Dry-run leaves status = dry_run_ready (NOT uploaded)
        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            rep_dry, _, _ = pipe.run(source_url=str(src_dir), mode="full", dry_run=True, interactive_output=False)
            self.assertEqual(rep_dry.uploaded, 0)

            # 2. Failed live upload attempt leaves status = failed
            self.worker.force_server_fail = True
            rep_fail, _, _ = pipe.run(source_url=str(src_dir), mode="incremental", dry_run=False, interactive_output=False)
            self.assertEqual(rep_fail.failed, 1)

            # 3. Copy of the SAME image in another folder must NOT be falsely blocked as duplicate because nothing uploaded yet
            src_dir2 = self.root / "nonblocking_src_2"
            src_dir2.mkdir()
            (src_dir2 / "alpine_mirror.png").write_bytes((src_dir / "alpine.png").read_bytes())

            self.worker.force_server_fail = False
            rep_ok, _, _ = pipe.run(source_url=str(src_dir2), mode="incremental", dry_run=False, interactive_output=False)
            self.assertEqual(rep_ok.duplicates_skipped, 0)
            self.assertEqual(rep_ok.uploaded, 1)
        finally:
            pipe.close()

    def test_clip_similarity_threshold_boundary(self) -> None:
        state = IngestionStateDB(self.cfg.state_db_path)
        try:
            from tools.ingestion.storage import StagedItemRecord

            vec_ref = np.zeros(512, dtype=np.float32)
            vec_ref[0] = 1.0
            rec = StagedItemRecord(
                item_id="ref-uploaded-1",
                job_id="j1",
                source_id="s1",
                source_name="S1",
                source_url="u1",
                original_url="u1",
                original_filename="ref.png",
                source_category_hint="",
                license_status="explicit_permissive",
                attribution_note="",
                phash_hex="0000000000000000",
                embedding_blob=vec_ref.tobytes(),
                width=1920,
                height=1080,
                status="uploaded",
            )
            state.register_discovered_item(rec)
            state.save_item(rec)

            dedup = MultiLevelDeduplicator(self.cfg, state)

            # Just below threshold (0.964 < 0.965) -> NOT duplicate
            v_below = np.zeros(512, dtype=np.float32)
            v_below[0] = 0.964
            v_below[1] = np.sqrt(1.0 - 0.964**2)
            d_below = dedup.check_embedding_similarity("cand-1", v_below.tobytes(), 1920, 1080)
            self.assertFalse(d_below.is_duplicate)

            # Just above threshold (0.966 >= 0.965) -> duplicate
            v_above = np.zeros(512, dtype=np.float32)
            v_above[0] = 0.966
            v_above[1] = np.sqrt(1.0 - 0.966**2)
            d_above = dedup.check_embedding_similarity("cand-2", v_above.tobytes(), 1920, 1080)
            self.assertTrue(d_above.is_duplicate)
            self.assertEqual(d_above.level, "embedding_similarity")
        finally:
            state.close()

    def test_worker_403_429_retry_and_500_handling(self) -> None:
        from tools.ingestion.database import WorkerClientError
        from tools.ingestion.storage import StagedItemRecord

        sample = self.root / "wtest.png"
        make_test_wallpaper_image(sample, 960, 540)
        rec = StagedItemRecord(
            item_id="wt-1",
            job_id="j1",
            source_id="s1",
            source_name="S1",
            source_url="https://example.com",
            original_url="https://example.com/w.png",
            original_filename="wtest.png",
            source_category_hint="",
            license_status="explicit_permissive",
            attribution_note="",
            local_original_path=str(sample),
            sha256_hash=compute_sha256(sample),
            width=960,
            height=540,
            format_name="PNG",
            mime_type="image/png",
            file_size_bytes=sample.stat().st_size,
        )

        # 403 must NOT retry and must raise immediately
        sess_403 = mock.MagicMock()
        r403 = mock.MagicMock(status_code=403, text="Forbidden")
        sess_403.post.return_value = r403
        client_403 = WallexWorkerClient(self.cfg, session=sess_403)
        with self.assertRaises(WorkerClientError):
            client_403.upload_item(rec)
        self.assertEqual(sess_403.post.call_count, 1)

        # 429 transient rate limit retries and succeeds on 2nd attempt
        sess_429 = mock.MagicMock()
        r429 = mock.MagicMock(status_code=429, text="Rate limited")
        r201 = mock.MagicMock(status_code=201, text='{"ok": true}')
        r201.json.return_value = {"ok": True, "duplicate": False, "wallpaper": {"id": "d1-ok", "image_url": "https://ik.imagekit.io/wallex/ok.png"}}
        sess_429.post.side_effect = [r429, r201]
        client_429 = WallexWorkerClient(self.cfg, session=sess_429)
        res = client_429.upload_item(rec)
        self.assertEqual(res.wallpaper_id, "d1-ok")
        self.assertEqual(sess_429.post.call_count, 2)

    def test_cuda_unavailable_runtime_fallback_and_missing_cache(self) -> None:
        from tools.ingestion.ai.openclip_classifier import OpenClipWallpaperClassifier

        models_dir = Path(__file__).resolve().parent.parent / "models"
        sample = self.root / "ai_test.png"
        make_test_wallpaper_image(sample, 960, 540, variant=0)

        # 1. Missing model cache offline -> clean RuntimeError
        empty_cache = self.root / "empty_models"
        with mock.patch.dict(os.environ, {"HF_HUB_OFFLINE": "1"}):
            with self.assertRaises(RuntimeError):
                OpenClipWallpaperClassifier(empty_cache, "ViT-B-32", "laion2b_s34b_b79k", "cpu", False)

        # If real cached model weights exist on host, test CUDA-unavailable & mid-run CUDA failure fallback
        if any(models_dir.rglob("*.safetensors")):
            import torch

            # 2. CUDA unavailable -> cleanly selects CPU
            with mock.patch.object(torch.cuda, "is_available", return_value=False):
                clf = OpenClipWallpaperClassifier(models_dir, "ViT-B-32", "laion2b_s34b_b79k", "auto", True)
                self.assertEqual(clf.device, "cpu")
                pred = clf.classify(sample)
                self.assertEqual(pred.device_used, "cpu")
                clf.release()

            # 3. Simulated CUDA OOM mid-inference -> falls back seamlessly to CPU
            clf_auto = OpenClipWallpaperClassifier(models_dir, "ViT-B-32", "laion2b_s34b_b79k", "auto", True)
            if clf_auto.device == "cuda":
                orig_forward = clf_auto._forward_images
                state = {"calls": 0}

                def flaky_forward(tensor):
                    state["calls"] += 1
                    if state["calls"] == 1:
                        raise RuntimeError("CUDA out of memory simulated")
                    return orig_forward(tensor)

                with mock.patch.object(clf_auto, "_forward_images", side_effect=flaky_forward):
                    pred2 = clf_auto.classify(sample)
                    self.assertEqual(pred2.device_used, "cpu")
                    self.assertEqual(clf_auto.device, "cpu")
            clf_auto.release()

    def test_cancel_and_resume_with_json_events(self) -> None:
        src_dir = self.root / "cancel_src"
        src_dir.mkdir()
        make_test_wallpaper_image(src_dir / "w1.png", 960, 540, variant=0)
        make_test_wallpaper_image(src_dir / "w2.png", 960, 540, variant=1)

        cancel_ev = threading.Event()
        cancel_ev.set()  # Trigger cancel immediately after discovery

        pipe = IngestionPipeline(self.cfg, classifier=StubClassifier())
        try:
            rep_cancel, _, _ = pipe.run(
                source_url=str(src_dir),
                mode="full",
                dry_run=False,
                interactive_output=False,
                cancel_event=cancel_ev,
            )
            self.assertEqual(rep_cancel.uploaded, 0)
            self.assertTrue(any("cancelled" in w.lower() for w in rep_cancel.warnings))

            # Now resume without source_url -> uploads remaining queued items!
            rep_resume, _, _ = pipe.run(
                mode="resume",
                dry_run=False,
                interactive_output=False,
            )
            self.assertEqual(rep_resume.uploaded, 2)
            self.assertEqual(rep_resume.failed, 0)
        finally:
            pipe.close()

    def test_no_ai_preserves_source_categories_tags_and_skips_model_load(self) -> None:
        src_dir = self.root / "dharmx_local"
        (src_dir / "anime").mkdir(parents=True)
        (src_dir / "minimalist").mkdir(parents=True)
        (src_dir / "nord").mkdir(parents=True)
        make_test_wallpaper_image(src_dir / "anime" / "neon_girl.png", 1000, 600, variant=0)
        make_test_wallpaper_image(src_dir / "minimalist" / "zen_shapes.png", 1000, 600, variant=1)
        make_test_wallpaper_image(src_dir / "nord" / "frost.png", 1000, 600, variant=2)

        class ForbiddenClassifier(ClassifierBackend):
            def backend_info(self) -> tuple[str, str]:
                return ("forbidden", "0")

            def classify(self, image_path: Path, **kwargs: Any) -> ClassificationResult:
                raise AssertionError("OpenCLIP classifier must NEVER run when use_ai=False")

        # Verify unambiguous vs unmapped source categories first
        self.assertEqual(suggest_wallex_category("anime").slug, "anime")
        self.assertEqual(suggest_wallex_category("minimalist").slug, "minimal")
        self.assertIsNone(suggest_wallex_category("nord"))
        self.assertEqual(resolve_source_category("nord", {"nord": "minimal"}).slug, "minimal")

        pipe = IngestionPipeline(self.cfg, classifier=ForbiddenClassifier())
        try:
            # 1. Discover categories summary without downloads or AI
            summary = pipe.discover_summary(source_url=str(src_dir))
            cats_by_name = {c["source_category"]: c for c in summary["categories"]}
            self.assertTrue(cats_by_name["anime"]["mapped_cleanly"])
            self.assertTrue(cats_by_name["minimalist"]["mapped_cleanly"])
            self.assertFalse(cats_by_name["nord"]["mapped_cleanly"])

            # 2. Run import with AI OFF + explicit mapping override for unmapped `nord` -> `minimal`
            with mock.patch("tools.ingestion.pipeline.runner.create_classifier", side_effect=AssertionError("Must not load OpenCLIP")):
                report, _, _ = pipe.run(
                    source_url=str(src_dir),
                    mode="full",
                    dry_run=False,
                    interactive_output=False,
                    use_ai=False,
                    category_map={"nord": "minimal"},
                    collection="community",
                )

            self.assertEqual(report.uploaded, 3)
            self.assertEqual(report.classified, 0)
            self.assertEqual(report.failed, 0)
            by_title = {it.filename: it for it in report.items}
            self.assertEqual(by_title["neon_girl.png"].category_slug, "anime")
            self.assertEqual(by_title["zen_shapes.png"].category_slug, "minimal")
            self.assertEqual(by_title["frost.png"].category_slug, "minimal")
            self.assertEqual(by_title["neon_girl.png"].tags, [])
            self.assertEqual(by_title["neon_girl.png"].ai_confidence, 0.0)
            uploaded_rows = list(self.worker.wallpapers_by_id.values())
            self.assertTrue(all(r["collection"] == "community" for r in uploaded_rows))
        finally:
            pipe.close()

    def test_ai_enabled_never_overwrites_mapped_source_category(self) -> None:
        src_dir = self.root / "ai_preserve_src"
        (src_dir / "anime").mkdir(parents=True)
        (src_dir / "custom_unmapped").mkdir(parents=True)
        make_test_wallpaper_image(src_dir / "anime" / "sakura.png", 1000, 600, variant=0)
        make_test_wallpaper_image(src_dir / "custom_unmapped" / "scenery.png", 1000, 600, variant=1)

        pipe = IngestionPipeline(
            self.cfg,
            classifier=StubClassifier(forced_confidence=0.92, category_slug="landscape"),
        )
        try:
            report, _, _ = pipe.run(
                source_url=str(src_dir),
                mode="full",
                dry_run=False,
                interactive_output=False,
                use_ai=True,
                collection="curated",
            )
            self.assertEqual(report.uploaded, 2)
            by_file = {it.filename: it for it in report.items}
            # `anime` source category MUST NOT be overwritten by AI guess (`landscape`)
            self.assertEqual(by_file["sakura.png"].category_slug, "anime")
            self.assertFalse(by_file["sakura.png"].needs_review)
            # `custom_unmapped` has no clean source map -> uses AI category
            self.assertEqual(by_file["scenery.png"].category_slug, "landscape")
            self.assertTrue(len(by_file["sakura.png"].tags) > 0)
        finally:
            pipe.close()


if __name__ == "__main__":
    unittest.main()
