"""End-to-end ingestion orchestrator connecting Collector -> Validate -> Dedup -> AI -> Thumbnail -> Worker/D1."""

from __future__ import annotations

import sys
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

import requests

from ..ai.base import ClassifierBackend
from ..ai.factory import create_classifier
from ..collector import (
    AdapterRegistry,
    DiscoveredWallpaper,
    LicenseStatus,
    RateLimiter,
    RobotsChecker,
    WallpaperDownloader,
    create_default_registry,
)
from ..config.settings import IngestionConfig
from ..database import WallexWorkerClient
from ..processing import (
    MultiLevelDeduplicator,
    RemoteCatalogIndex,
    generate_thumbnail,
    validate_and_inspect_image,
)
from ..storage import IngestionStateDB, StagedItemRecord, StagingManager
from .categories import (
    clean_source_tags,
    map_ai_slug_to_wallex,
    resolve_source_category,
    summarize_discovered_categories,
)
from .reporter import IngestionReport, ProgressTracker, ReportItemSummary, write_report_files


def clean_title_from_filename(filename: str) -> str:
    stem = Path(filename).stem.replace("_", " ").replace("-", " ").strip()
    return " ".join(w.capitalize() for w in stem.split()) or "Untitled Wallpaper"


class IngestionPipeline:
    """
    Executes the full automated Wallex ingestion workflow cleanly:
      1. Source Discovery
      2. Image Download (resumable, rate-limited, robots-checked)
      3. Validation (integrity, EXIF orientation, dimensions, SHA-256, pHash)
      4. Multi-level Duplicate Detection (SHA-256, remote catalog, perceptual hash, CLIP similarity)
      5. Local AI Classification & Grounded Tag Generation
      6. Optimized Thumbnail Generation (without recompressing originals)
      7. ImageKit Upload + Cloudflare D1 Insertion (skipped cleanly in dry-run)
      8. Final Report Generation
    """

    def __init__(
        self,
        config: IngestionConfig,
        registry: Optional[AdapterRegistry] = None,
        classifier: Optional[ClassifierBackend] = None,
        worker_client: Optional[WallexWorkerClient] = None,
        session: Optional[requests.Session] = None,
    ) -> None:
        self.config = config
        self.registry = registry or create_default_registry()
        self._classifier = classifier
        self._classifier_lock = threading.Lock()
        self.worker_client = worker_client
        self._injected_session = session
        self._thread_local = threading.local()

        self.session = session or requests.Session()
        self.session.headers.update({"User-Agent": config.user_agent})

        self.staging = StagingManager(config.staging_dir)
        self.state_db = IngestionStateDB(config.state_db_path)
        self.rate_limiter = RateLimiter(config.requests_per_second)
        self.robots = RobotsChecker(
            user_agent=config.user_agent,
            timeout=config.request_timeout_secs,
            enabled=config.respect_robots_txt,
        )
        self.downloader = WallpaperDownloader(config, self.staging, self.rate_limiter, self.robots)

    def _get_thread_session(self) -> requests.Session:
        if self._injected_session is not None:
            return self._injected_session
        sess = getattr(self._thread_local, "session", None)
        if sess is None:
            sess = requests.Session()
            sess.headers.update({"User-Agent": self.config.user_agent})
            self._thread_local.session = sess
        return sess

    def close(self) -> None:
        if self._classifier is not None and hasattr(self._classifier, "release"):
            try:
                self._classifier.release()
            except Exception:
                pass
        self.state_db.close()

    def _get_classifier(self) -> ClassifierBackend:
        with self._classifier_lock:
            if self._classifier is None:
                self._classifier = create_classifier(self.config)
            return self._classifier

    def discover_summary(
        self,
        source_url: str,
        category_map: Optional[Dict[str, str]] = None,
    ) -> Dict[str, Any]:
        """Inspect source metadata & categories rapidly without downloading images or loading AI models."""
        adapter = self.registry.resolve(source_url)
        discovery = adapter.discover(
            source_url=source_url,
            session=self._get_thread_session(),
            rate_limiter=self.rate_limiter,
            robots=self.robots,
            limit=None,
        )
        categories = summarize_discovered_categories(discovery.items, category_map)
        return {
            "event": "discovery",
            "source_id": discovery.source_id,
            "source_name": discovery.source_name,
            "license_status": discovery.license_status,
            "attribution_note": discovery.attribution_note,
            "total_count": len(discovery.items),
            "categories": categories,
            "warnings": discovery.warnings,
        }

    def run(
        self,
        source_url: Optional[str] = None,
        mode: str = "incremental",  # incremental | full | resume | retry
        limit: Optional[int] = None,
        dry_run: bool = False,
        allow_review_required: Optional[bool] = None,
        confirm_review_cb: Optional[Callable[[str, str], bool]] = None,
        interactive_output: bool = True,
        json_events: bool = False,
        cancel_event: Optional[threading.Event] = None,
        cancel_file: Optional[Path] = None,
        use_ai: bool = True,
        category_map: Optional[Dict[str, str]] = None,
        source_category: Optional[str] = None,
        collection: str = "community",
    ) -> tuple[IngestionReport, Path, Path]:
        started_ts = time.time()
        started_iso = datetime.now(timezone.utc).isoformat()
        tracker = ProgressTracker(interactive_output=interactive_output, json_events=json_events)
        warnings: List[str] = []

        def is_cancelled() -> bool:
            if cancel_event is not None and cancel_event.is_set():
                return True
            if cancel_file is not None and cancel_file.exists():
                return True
            return False

        allow_review = (
            self.config.allow_review_required_sources
            if allow_review_required is None
            else allow_review_required
        )

        # Validate remote upload client early when not in dry-run
        remote_index = RemoteCatalogIndex()
        client: Optional[WallexWorkerClient] = self.worker_client
        if not dry_run:
            if client is None:
                client = WallexWorkerClient(
                    self.config,
                    session=self._injected_session,
                    prefer_direct_upload=True,
                )
            tracker.set_stage("Checking Worker & Remote Catalog")
            if self.config.check_remote_catalog:
                remote_index = client.fetch_remote_catalog_index()
        elif self.worker_client is not None and self.config.check_remote_catalog:
            remote_index = self.worker_client.fetch_remote_catalog_index()

        deduplicator = MultiLevelDeduplicator(self.config, self.state_db, remote_index)

        # Determine source metadata & items to process depending on mode
        source_name = "Resumed / Retried Queue"
        source_id = "mixed"
        lic_status = LicenseStatus.EXPLICIT_PERMISSIVE.value
        attr_note = ""
        records_to_process: List[StagedItemRecord] = []

        src_cat_filter = (
            source_category.strip().lower()
            if source_category and source_category.strip().lower() not in ("", "all")
            else None
        )
        norm_collection = (
            collection.strip().lower()
            if collection and collection.strip().lower() in ("community", "curated")
            else "community"
        )

        if mode in ("resume", "retry"):
            if source_url:
                adapter = self.registry.resolve(source_url)
                source_id = adapter.source_id_for_url(source_url)
                source_name = adapter.source_name
            job_id = self.state_db.create_job(source_url or "local-queue", source_id, mode)
            records_to_process = self.state_db.list_items_for_retry(
                source_id=source_id if source_url else None,
                include_resumable=(mode == "resume"),
            )
            if src_cat_filter is not None:
                records_to_process = [
                    r
                    for r in records_to_process
                    if r.source_category_hint.strip().lower() == src_cat_filter
                ]
            if limit is not None:
                records_to_process = records_to_process[:limit]
            tracker.set_count("discovered", len(records_to_process))
        else:
            if not source_url:
                raise ValueError("source_url is required unless running with mode='resume' or 'retry'.")
            tracker.set_stage("Discovering Source")
            adapter = self.registry.resolve(source_url)
            discovery = adapter.discover(
                source_url=source_url,
                session=self._get_thread_session(),
                rate_limiter=self.rate_limiter,
                robots=self.robots,
                limit=None if (mode == "incremental" or src_cat_filter is not None) else limit,
            )
            source_name = discovery.source_name
            source_id = discovery.source_id
            lic_status = discovery.license_status
            attr_note = discovery.attribution_note
            warnings.extend(discovery.warnings)

            # Enforce explicit licensing/permission guard cleanly before downloading/uploading
            if lic_status == LicenseStatus.RESTRICTED_DO_NOT_MIRROR.value:
                raise PermissionError(
                    f"Source '{source_name}' is marked restricted_do_not_mirror. Stopping."
                )
            if (
                lic_status == LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value
                and not dry_run
                and not allow_review
            ):
                if confirm_review_cb is not None and confirm_review_cb(source_name, attr_note):
                    allow_review = True
                else:
                    raise PermissionError(
                        f"Source '{source_name}' requires attribution/redistribution review:\n"
                        f"  {attr_note}\n"
                        "Run with --dry-run to inspect/classify locally without uploading, or pass "
                        "--allow-review-required once you confirm permission and attribution."
                    )

            job_id = self.state_db.create_job(source_url, source_id, mode)

            for disc in discovery.items:
                if src_cat_filter is not None and disc.category_hint.strip().lower() != src_cat_filter:
                    continue
                rec, is_new = self._register_or_load(job_id, disc)
                if mode == "incremental" and rec.status in ("uploaded", "skipped_duplicate"):
                    continue
                records_to_process.append(rec)
                if limit is not None and len(records_to_process) >= limit:
                    break

            tracker.set_count("discovered", len(records_to_process))

        # Preload local AI model ONLY when AI processing is enabled and items remain unprocessed
        if use_ai and any(r.stage != "processed" for r in records_to_process) and not is_cancelled():
            tracker.set_stage("Loading Local AI Model")
            self._get_classifier()

        # Stage 2: Concurrent Rate-Limited Downloads
        tracker.set_stage("Downloading Images")
        downloaded_items: List[StagedItemRecord] = []
        with ThreadPoolExecutor(max_workers=self.config.max_concurrent_downloads) as dl_pool:
            future_map = {}
            for rec in records_to_process:
                if is_cancelled():
                    break
                if (
                    rec.local_original_path
                    and Path(rec.local_original_path).is_file()
                    and Path(rec.local_original_path).stat().st_size > 0
                    and rec.stage != "discovered"
                ):
                    downloaded_items.append(rec)
                    tracker.increment("downloaded")
                    continue
                disc = DiscoveredWallpaper(
                    source_id=rec.source_id,
                    source_name=rec.source_name,
                    source_url=rec.source_url,
                    original_url=rec.original_url,
                    original_filename=rec.original_filename,
                    category_hint=rec.source_category_hint,
                    description_hint=rec.description,
                    license_status=rec.license_status,
                    attribution_note=rec.attribution_note,
                )
                # Preserve CDN fallback URL cleanly for DharmX/GitHub mirrors
                if "cdn.jsdelivr.net/gh/" in rec.original_url and "/blob/" in rec.source_url:
                    disc.fallback_urls.append(
                        rec.source_url.replace("https://github.com/", "https://raw.githubusercontent.com/").replace("/blob/", "/")
                    )
                future = dl_pool.submit(
                    lambda d=disc: self.downloader.download(d, self._get_thread_session())
                )
                future_map[future] = rec

            for fut in as_completed(future_map):
                rec = future_map[fut]
                rec.attempts += 1
                try:
                    outcome = fut.result()
                except Exception as exc:
                    outcome = None
                    err_msg = str(exc)
                else:
                    err_msg = outcome.error if outcome else "Download failed"

                if outcome and outcome.ok and outcome.local_path is not None:
                    rec.local_original_path = str(outcome.local_path)
                    rec.file_size_bytes = outcome.byte_size
                    rec.stage = "downloaded"
                    rec.status = "processing"
                    rec.error_message = ""
                    self.state_db.save_item(rec)
                    downloaded_items.append(rec)
                    tracker.increment("downloaded")
                    tracker.emit_item(
                        rec.item_id,
                        rec.title,
                        "downloaded",
                        rec.stage,
                        source_category=rec.source_category_hint,
                    )
                else:
                    rec.stage = "download"
                    rec.status = "failed"
                    rec.error_message = err_msg
                    self.state_db.save_item(rec)
                    tracker.increment("failed")
                    tracker.emit_error(err_msg, rec.item_id)
                    tracker.emit_item(
                        rec.item_id,
                        rec.title,
                        "failed",
                        rec.stage,
                        source_category=rec.source_category_hint,
                        error=err_msg,
                    )

        # Stage 3 -> 6: Validate, Deduplicate, AI Classify & Tags, Thumbnail Generation
        ready_for_upload: List[StagedItemRecord] = []
        for rec in downloaded_items:
            if is_cancelled():
                break
            if rec.status == "uploaded":
                # Preserve existing uploaded status cleanly while avoiding redundant AI/ImageKit re-uploads
                rec.duplicate_reason = "Already uploaded previously in local ledger"
                tracker.increment("duplicates")
                continue
            try:
                # Reuse already processed artifacts cleanly during resume/retry
                if (
                    rec.stage == "processed"
                    and rec.sha256_hash
                    and rec.local_original_path
                    and Path(rec.local_original_path).is_file()
                    and rec.local_thumbnail_path
                    and Path(rec.local_thumbnail_path).is_file()
                ):
                    dup = deduplicator.check_pre_ai(
                        rec.item_id,
                        rec.original_url,
                        rec.sha256_hash,
                        rec.phash_hex,
                        rec.dhash_hex,
                    )
                    if not dup.is_duplicate and rec.embedding_blob:
                        dup = deduplicator.check_embedding_similarity(
                            rec.item_id, rec.embedding_blob, rec.width, rec.height
                        )
                    if dup.is_duplicate:
                        rec.status = "skipped_duplicate"
                        rec.duplicate_reason = dup.reason
                        rec.error_message = ""
                        self.state_db.save_item(rec)
                        tracker.increment("duplicates")
                        continue

                    deduplicator.remember_batch_item(
                        rec.item_id,
                        rec.original_filename,
                        rec.sha256_hash,
                        rec.phash_hex,
                        rec.dhash_hex,
                        rec.embedding_blob,
                        rec.width,
                        rec.height,
                    )
                    tracker.increment("validated")
                    tracker.increment("classified")
                    ready_for_upload.append(rec)
                    continue

                tracker.set_stage("Validating & Deduplicating")
                orig_path = Path(rec.local_original_path)
                val = validate_and_inspect_image(
                    orig_path,
                    min_width=self.config.min_width,
                    min_height=self.config.min_height,
                )
                rec.width = val.width
                rec.height = val.height
                rec.format_name = val.format_name
                rec.mime_type = val.mime_type
                rec.file_size_bytes = val.file_size_bytes
                rec.sha256_hash = val.sha256_hash
                rec.phash_hex = val.phash_hex
                rec.dhash_hex = val.dhash_hex
                if not rec.title:
                    rec.title = clean_title_from_filename(rec.original_filename)
                rec.stage = "validated"
                tracker.increment("validated")

                # Level 1 & 2 Duplicate Detection (Local + Batch + Remote)
                dup = deduplicator.check_pre_ai(
                    rec.item_id,
                    rec.original_url,
                    rec.sha256_hash,
                    rec.phash_hex,
                    rec.dhash_hex,
                )
                if not dup.is_duplicate and client is not None and not dry_run:
                    remote_hit = client.check_duplicate_remote(rec.sha256_hash, rec.original_url)
                    if remote_hit is not None:
                        dup = type(dup)(
                            is_duplicate=True,
                            level="remote_worker_check",
                            reason=f"Matched existing D1 record ({remote_hit.get('id', 'remote')})",
                            matched_id=str(remote_hit.get("id", "remote")),
                            score=1.0,
                        )

                if dup.is_duplicate:
                    rec.status = "skipped_duplicate"
                    rec.duplicate_reason = dup.reason
                    rec.error_message = ""
                    self.state_db.save_item(rec)
                    tracker.increment("duplicates")
                    tracker.emit_item(
                        rec.item_id,
                        rec.title,
                        "skipped_duplicate",
                        rec.stage,
                        category_slug=rec.ai_category_slug,
                        source_category=rec.source_category_hint,
                        duplicate_reason=dup.reason,
                    )
                    continue

                resolved_cat = resolve_source_category(rec.source_category_hint, category_map)
                source_tags = clean_source_tags(rec.tags)

                if use_ai:
                    # Stage 5: Local AI Classification & Descriptive Tagging
                    tracker.set_stage("AI Classifying (Local)")
                    cls = self._get_classifier().classify(
                        orig_path,
                        confidence_threshold=self.config.confidence_threshold,
                        tag_threshold=self.config.tag_confidence_threshold,
                        max_tags=self.config.max_tags,
                    )
                    # NEVER silently overwrite a source-provided or user-mapped category with an AI category
                    if resolved_cat is not None:
                        rec.ai_category_slug = resolved_cat.slug
                        rec.ai_category_name = resolved_cat.name
                        rec.needs_review = False
                    else:
                        mapped_ai = map_ai_slug_to_wallex(cls.category_slug)
                        rec.ai_category_slug = mapped_ai.slug
                        rec.ai_category_name = mapped_ai.name
                        rec.needs_review = cls.needs_review
                    rec.ai_confidence = cls.confidence
                    merged_tags = list(source_tags)
                    for tag in cls.tags:
                        if tag not in merged_tags:
                            merged_tags.append(tag)
                    rec.tags = merged_tags[: self.config.max_tags]
                    rec.ai_model_name = cls.model_name
                    rec.ai_model_version = cls.model_version
                    rec.embedding_blob = cls.embedding_blob

                    # Level 3 Visual Embedding Similarity Duplicate Check
                    emb_dup = deduplicator.check_embedding_similarity(
                        rec.item_id, rec.embedding_blob, rec.width, rec.height
                    )
                    if emb_dup.is_duplicate:
                        rec.status = "skipped_duplicate"
                        rec.duplicate_reason = emb_dup.reason
                        rec.stage = "classified"
                        self.state_db.save_item(rec)
                        tracker.increment("duplicates")
                        tracker.emit_item(
                            rec.item_id,
                            rec.title,
                            "skipped_duplicate",
                            rec.stage,
                            category_slug=rec.ai_category_slug,
                            source_category=rec.source_category_hint,
                            duplicate_reason=emb_dup.reason,
                        )
                        continue

                    if not rec.description:
                        rec.description = (
                            f"{rec.width}x{rec.height} {rec.format_name} wallpaper · "
                            f"Category: {rec.ai_category_name} · "
                            f"Source: {rec.source_name}"
                        )

                    rec.stage = "classified"
                    tracker.increment("classified")
                else:
                    # AI OFF: skip classification/AI tags/AI scoring, keep mapped source categories & metadata tags
                    if resolved_cat is not None:
                        rec.ai_category_slug = resolved_cat.slug
                        rec.ai_category_name = resolved_cat.name
                        rec.needs_review = False
                    else:
                        rec.ai_category_slug = "other"
                        rec.ai_category_name = "Other"
                        rec.needs_review = bool(rec.source_category_hint.strip())
                    rec.tags = source_tags
                    rec.ai_confidence = 0.0
                    rec.ai_model_name = ""
                    rec.ai_model_version = ""
                    rec.embedding_blob = None
                    if not rec.description:
                        rec.description = (
                            f"{rec.width}x{rec.height} {rec.format_name} wallpaper · "
                            f"Category: {rec.ai_category_name} · "
                            f"Source: {rec.source_name}"
                        )
                    rec.stage = "validated"

                tracker.emit_item(
                    rec.item_id,
                    rec.title,
                    "processed",
                    rec.stage,
                    category_slug=rec.ai_category_slug,
                    source_category=rec.source_category_hint,
                )

                # Stage 6: Thumbnail Generation (preserving original untouched!)
                tracker.set_stage("Generating Thumbnails")
                thumb_ext = "webp" if self.config.thumbnail_format == "WEBP" else "jpg"
                thumb_target = self.staging.thumbnail_target_path(
                    rec.source_id, rec.sha256_hash, orig_path, thumb_ext
                )
                thumb_path, _, _ = generate_thumbnail(
                    orig_path,
                    thumb_target,
                    self.staging,
                    max_edge=self.config.thumbnail_max_edge,
                    thumb_format=self.config.thumbnail_format,
                    quality=self.config.thumbnail_quality,
                )
                rec.local_thumbnail_path = str(thumb_path)
                rec.stage = "processed"
                rec.status = "dry_run_ready" if dry_run else "ready_for_upload"
                self.state_db.save_item(rec)

                # Register into active-batch cache so subsequent items in this same batch see it cleanly
                deduplicator.remember_batch_item(
                    rec.item_id,
                    rec.original_filename,
                    rec.sha256_hash,
                    rec.phash_hex,
                    rec.dhash_hex,
                    rec.embedding_blob,
                    rec.width,
                    rec.height,
                )
                ready_for_upload.append(rec)

            except ValueError as val_exc:
                rec.stage = "validation"
                rec.status = "rejected"
                rec.error_message = str(val_exc)
                self.staging.quarantine_file(rec.source_id, Path(rec.local_original_path))
                self.state_db.save_item(rec)
                tracker.increment("failed")
                tracker.emit_error(str(val_exc), rec.item_id)
                tracker.emit_item(
                    rec.item_id,
                    rec.title,
                    "rejected",
                    rec.stage,
                    source_category=rec.source_category_hint,
                    error=str(val_exc),
                )
            except Exception as exc:
                rec.stage = "processing"
                rec.status = "failed"
                err = self.config.redact(str(exc))
                rec.error_message = err
                self.state_db.save_item(rec)
                tracker.increment("failed")
                tracker.emit_error(err, rec.item_id)
                tracker.emit_item(
                    rec.item_id,
                    rec.title,
                    "failed",
                    rec.stage,
                    source_category=rec.source_category_hint,
                    error=err,
                )

        # Stage 7: ImageKit Upload & Cloudflare D1 Persistence
        if not dry_run and client is not None and ready_for_upload and not is_cancelled():
            tracker.set_stage("Uploading to ImageKit & D1")

            def _emit_retry(
                rec_item: StagedItemRecord,
                stage: str,
                attempt_num: int,
                max_attempts: int,
                category: str,
                delay_secs: float,
            ) -> None:
                tracker.emit_item(
                    rec_item.item_id,
                    rec_item.title,
                    "retrying",
                    stage,
                    category_slug=rec_item.ai_category_slug,
                    source_category=rec_item.source_category_hint,
                    error=f"Retrying ({attempt_num}/{max_attempts}) at {stage} [{category}] in {delay_secs:.1f}s",
                )

            def _upload_one(rec_item: StagedItemRecord) -> object:
                try:
                    return client.upload_item(rec_item, norm_collection, on_retry=_emit_retry)
                except TypeError:
                    return client.upload_item(rec_item, norm_collection)

            with ThreadPoolExecutor(max_workers=self.config.max_concurrent_uploads) as up_pool:
                up_futures = {
                    up_pool.submit(_upload_one, rec): rec
                    for rec in ready_for_upload
                }
                for fut in as_completed(up_futures):
                    rec = up_futures[fut]
                    try:
                        res = fut.result()
                        if res.duplicate:
                            rec.status = "skipped_duplicate"
                            rec.duplicate_reason = f"Remote Worker D1 duplicate ({res.wallpaper_id})"
                            rec.remote_wallpaper_id = res.wallpaper_id
                            rec.remote_image_url = res.image_url
                            rec.remote_thumbnail_url = res.thumbnail_url
                            tracker.increment("duplicates")
                            tracker.emit_item(
                                rec.item_id,
                                rec.title,
                                "skipped_duplicate",
                                rec.stage,
                                category_slug=rec.ai_category_slug,
                                source_category=rec.source_category_hint,
                                duplicate_reason=rec.duplicate_reason,
                            )
                        else:
                            rec.stage = "uploaded"
                            rec.status = "uploaded"
                            rec.remote_wallpaper_id = res.wallpaper_id
                            rec.remote_image_url = res.image_url
                            rec.remote_thumbnail_url = res.thumbnail_url
                            rec.error_message = ""
                            tracker.increment("uploaded")
                            tracker.emit_item(
                                rec.item_id,
                                rec.title,
                                "uploaded",
                                rec.stage,
                                category_slug=rec.ai_category_slug,
                                source_category=rec.source_category_hint,
                            )
                        self.state_db.save_item(rec)
                    except Exception as exc:
                        rec.stage = "upload"
                        rec.status = "failed"
                        err = self.config.redact(str(exc))
                        rec.error_message = err
                        self.state_db.save_item(rec)
                        tracker.increment("failed")
                        tracker.emit_error(err, rec.item_id)
                        tracker.emit_item(
                            rec.item_id,
                            rec.title,
                            "failed",
                            rec.stage,
                            category_slug=rec.ai_category_slug,
                            source_category=rec.source_category_hint,
                            error=err,
                        )

        cancelled_now = is_cancelled()
        tracker.set_stage("Cancelled" if cancelled_now else "Finalizing Report")
        if interactive_output and not json_events and hasattr(sys.stdout, "isatty") and sys.stdout.isatty():
            print()

        all_processed = records_to_process
        needs_review_count = sum(1 for r in all_processed if r.needs_review)
        stats = {
            "discovered": tracker.counts["discovered"],
            "downloaded": tracker.counts["downloaded"],
            "classified": tracker.counts["classified"],
            "duplicates": tracker.counts["duplicates"],
            "uploaded": tracker.counts["uploaded"],
            "failed": tracker.counts["failed"],
        }
        final_job_status = "cancelled" if cancelled_now else "completed"
        self.state_db.update_job_status(job_id, final_job_status, stats)
        if cancelled_now:
            warnings.append("Run cancelled safely before full completion; run `--mode resume` to finish remaining items.")

        report = IngestionReport(
            job_id=job_id,
            source_url=source_url or "queue",
            source_name=source_name,
            mode=mode,
            dry_run=dry_run,
            started_at=started_iso,
            finished_at=datetime.now(timezone.utc).isoformat(),
            duration_secs=round(time.time() - started_ts, 2),
            license_status=lic_status,
            attribution_note=attr_note,
            discovered=tracker.counts["discovered"],
            downloaded=tracker.counts["downloaded"],
            validated=tracker.counts["validated"],
            classified=tracker.counts["classified"],
            needs_review_count=needs_review_count,
            duplicates_skipped=tracker.counts["duplicates"],
            uploaded=tracker.counts["uploaded"],
            failed=tracker.counts["failed"],
            warnings=warnings,
            items=[
                ReportItemSummary(
                    item_id=r.item_id,
                    filename=r.original_filename,
                    title=r.title,
                    status=r.status,
                    stage=r.stage,
                    source_name=r.source_name,
                    source_url=r.source_url,
                    original_url=r.original_url,
                    license_status=r.license_status,
                    category_slug=r.ai_category_slug,
                    ai_confidence=r.ai_confidence,
                    needs_review=r.needs_review,
                    tags=list(r.tags),
                    ai_model=f"{r.ai_model_name} ({r.ai_model_version})".strip(),
                    sha256_hash=r.sha256_hash,
                    phash_hex=r.phash_hex,
                    duplicate_reason=r.duplicate_reason,
                    error_message=r.error_message,
                    remote_image_url=r.remote_image_url,
                    remote_thumbnail_url=r.remote_thumbnail_url,
                )
                for r in all_processed
            ],
        )

        json_path, txt_path = write_report_files(report, self.config.reports_dir)
        if json_events:
            import json

            print(
                json.dumps(
                    {
                        "event": "cancelled" if cancelled_now else "completed",
                        "job_id": report.job_id,
                        "discovered": report.discovered,
                        "downloaded": report.downloaded,
                        "validated": report.validated,
                        "classified": report.classified,
                        "duplicates_skipped": report.duplicates_skipped,
                        "uploaded": report.uploaded,
                        "failed": report.failed,
                        "json_report": str(json_path),
                        "text_report": str(txt_path),
                    }
                ),
                flush=True,
            )
        return report, json_path, txt_path

    def _register_or_load(
        self, job_id: str, disc: DiscoveredWallpaper
    ) -> tuple[StagedItemRecord, bool]:
        item = StagedItemRecord(
            item_id=f"wp-{uuid.uuid4().hex[:12]}",
            job_id=job_id,
            source_id=disc.source_id,
            source_name=disc.source_name,
            source_url=disc.source_url,
            original_url=disc.original_url,
            original_filename=disc.original_filename,
            source_category_hint=disc.category_hint,
            license_status=disc.license_status,
            attribution_note=disc.attribution_note,
            title=disc.title_hint or clean_title_from_filename(disc.original_filename),
            description=disc.description_hint,
            tags=clean_source_tags(getattr(disc, "tags_hint", [])),
        )
        return self.state_db.register_discovered_item(item)
