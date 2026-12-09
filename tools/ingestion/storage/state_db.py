"""SQLite persistence ledger supporting resumable jobs, retry, deduplication, and idempotency."""

from __future__ import annotations

import json
import sqlite3
import threading
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Tuple


@dataclass
class StagedItemRecord:
    item_id: str
    job_id: str
    source_id: str
    source_name: str
    source_url: str
    original_url: str
    original_filename: str
    source_category_hint: str
    license_status: str
    attribution_note: str
    title: str = ""
    description: str = ""
    local_original_path: str = ""
    local_thumbnail_path: str = ""
    sha256_hash: str = ""
    phash_hex: str = ""
    dhash_hex: str = ""
    embedding_blob: Optional[bytes] = None
    width: int = 0
    height: int = 0
    format_name: str = ""
    mime_type: str = ""
    file_size_bytes: int = 0
    ai_category_slug: str = "other"
    ai_category_name: str = "Other"
    ai_confidence: float = 0.0
    ai_model_name: str = ""
    ai_model_version: str = ""
    needs_review: bool = False
    tags: List[str] = field(default_factory=list)
    remote_wallpaper_id: str = ""
    remote_image_url: str = ""
    remote_thumbnail_url: str = ""
    stage: str = "discovered"
    status: str = "pending"
    error_message: str = ""
    duplicate_reason: str = ""
    attempts: int = 0


class IngestionStateDB:
    """Thread-safe local SQLite state store for incremental and resumable ingestion."""

    def __init__(self, db_path: Path) -> None:
        self.db_path = Path(db_path).resolve()
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(self.db_path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        with self._lock:
            self._conn.execute("PRAGMA journal_mode=WAL;")
            self._conn.execute("PRAGMA synchronous=NORMAL;")
            self._conn.execute("PRAGMA busy_timeout=5000;")
            self._init_schema()

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def _init_schema(self) -> None:
        self._conn.executescript(
            """
            CREATE TABLE IF NOT EXISTS ingestion_jobs (
                job_id TEXT PRIMARY KEY,
                source_url TEXT NOT NULL,
                source_id TEXT NOT NULL,
                mode TEXT NOT NULL,
                status TEXT NOT NULL,
                discovered_count INTEGER NOT NULL DEFAULT 0,
                downloaded_count INTEGER NOT NULL DEFAULT 0,
                classified_count INTEGER NOT NULL DEFAULT 0,
                duplicate_count INTEGER NOT NULL DEFAULT 0,
                uploaded_count INTEGER NOT NULL DEFAULT 0,
                failed_count INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ingestion_items (
                item_id TEXT PRIMARY KEY,
                job_id TEXT NOT NULL,
                source_id TEXT NOT NULL,
                source_name TEXT NOT NULL,
                source_url TEXT NOT NULL,
                original_url TEXT NOT NULL UNIQUE,
                original_filename TEXT NOT NULL,
                source_category_hint TEXT NOT NULL DEFAULT '',
                license_status TEXT NOT NULL DEFAULT 'requires_attribution_review',
                attribution_note TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL DEFAULT '',
                description TEXT NOT NULL DEFAULT '',
                local_original_path TEXT NOT NULL DEFAULT '',
                local_thumbnail_path TEXT NOT NULL DEFAULT '',
                sha256_hash TEXT NOT NULL DEFAULT '',
                phash_hex TEXT NOT NULL DEFAULT '',
                dhash_hex TEXT NOT NULL DEFAULT '',
                embedding_blob BLOB,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                format_name TEXT NOT NULL DEFAULT '',
                mime_type TEXT NOT NULL DEFAULT '',
                file_size_bytes INTEGER NOT NULL DEFAULT 0,
                ai_category_slug TEXT NOT NULL DEFAULT 'other',
                ai_category_name TEXT NOT NULL DEFAULT 'Other',
                ai_confidence REAL NOT NULL DEFAULT 0.0,
                ai_model_name TEXT NOT NULL DEFAULT '',
                ai_model_version TEXT NOT NULL DEFAULT '',
                needs_review INTEGER NOT NULL DEFAULT 0,
                tags_json TEXT NOT NULL DEFAULT '[]',
                remote_wallpaper_id TEXT NOT NULL DEFAULT '',
                remote_image_url TEXT NOT NULL DEFAULT '',
                remote_thumbnail_url TEXT NOT NULL DEFAULT '',
                stage TEXT NOT NULL DEFAULT 'discovered',
                status TEXT NOT NULL DEFAULT 'pending',
                error_message TEXT NOT NULL DEFAULT '',
                duplicate_reason TEXT NOT NULL DEFAULT '',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_items_sha256 ON ingestion_items(sha256_hash);
            CREATE INDEX IF NOT EXISTS idx_items_status ON ingestion_items(status);
            CREATE INDEX IF NOT EXISTS idx_items_source ON ingestion_items(source_id);
            CREATE INDEX IF NOT EXISTS idx_items_phash ON ingestion_items(phash_hex);
            """
        )
        self._conn.commit()

    def create_job(self, source_url: str, source_id: str, mode: str) -> str:
        now = time.time()
        job_id = f"job-{int(now)}-{uuid.uuid4().hex[:8]}"
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO ingestion_jobs
                (job_id, source_url, source_id, mode, status, created_at, updated_at)
                VALUES (?, ?, ?, ?, 'running', ?, ?)
                """,
                (job_id, source_url, source_id, mode, now, now),
            )
            self._conn.commit()
        return job_id

    def update_job_status(self, job_id: str, status: str, stats: Dict[str, int]) -> None:
        now = time.time()
        with self._lock:
            self._conn.execute(
                """
                UPDATE ingestion_jobs
                SET status = ?,
                    discovered_count = ?,
                    downloaded_count = ?,
                    classified_count = ?,
                    duplicate_count = ?,
                    uploaded_count = ?,
                    failed_count = ?,
                    updated_at = ?
                WHERE job_id = ?
                """,
                (
                    status,
                    stats.get("discovered", 0),
                    stats.get("downloaded", 0),
                    stats.get("classified", 0),
                    stats.get("duplicates", 0),
                    stats.get("uploaded", 0),
                    stats.get("failed", 0),
                    now,
                    job_id,
                ),
            )
            self._conn.commit()

    def register_discovered_item(self, item: StagedItemRecord) -> Tuple[StagedItemRecord, bool]:
        """
        Insert item if original_url is new; otherwise return existing item for incremental/resume.
        Returns (record, is_new).
        """
        now = time.time()
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM ingestion_items WHERE original_url = ?",
                (item.original_url,),
            ).fetchone()
            if row is not None:
                return self._row_to_record(row), False

            self._conn.execute(
                """
                INSERT INTO ingestion_items (
                    item_id, job_id, source_id, source_name, source_url, original_url,
                    original_filename, source_category_hint, license_status, attribution_note,
                    title, description, tags_json, stage, status, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    item.item_id,
                    item.job_id,
                    item.source_id,
                    item.source_name,
                    item.source_url,
                    item.original_url,
                    item.original_filename,
                    item.source_category_hint,
                    item.license_status,
                    item.attribution_note,
                    item.title,
                    item.description,
                    json.dumps(item.tags),
                    item.stage,
                    item.status,
                    now,
                    now,
                ),
            )
            self._conn.commit()
            return item, True

    def save_item(self, item: StagedItemRecord) -> None:
        now = time.time()
        with self._lock:
            self._conn.execute(
                """
                UPDATE ingestion_items SET
                    title = ?,
                    description = ?,
                    local_original_path = ?,
                    local_thumbnail_path = ?,
                    sha256_hash = ?,
                    phash_hex = ?,
                    dhash_hex = ?,
                    embedding_blob = ?,
                    width = ?,
                    height = ?,
                    format_name = ?,
                    mime_type = ?,
                    file_size_bytes = ?,
                    ai_category_slug = ?,
                    ai_category_name = ?,
                    ai_confidence = ?,
                    ai_model_name = ?,
                    ai_model_version = ?,
                    needs_review = ?,
                    tags_json = ?,
                    remote_wallpaper_id = ?,
                    remote_image_url = ?,
                    remote_thumbnail_url = ?,
                    stage = ?,
                    status = ?,
                    error_message = ?,
                    duplicate_reason = ?,
                    attempts = ?,
                    updated_at = ?
                WHERE item_id = ?
                """,
                (
                    item.title,
                    item.description,
                    item.local_original_path,
                    item.local_thumbnail_path,
                    item.sha256_hash,
                    item.phash_hex,
                    item.dhash_hex,
                    item.embedding_blob,
                    item.width,
                    item.height,
                    item.format_name,
                    item.mime_type,
                    item.file_size_bytes,
                    item.ai_category_slug,
                    item.ai_category_name,
                    item.ai_confidence,
                    item.ai_model_name,
                    item.ai_model_version,
                    1 if item.needs_review else 0,
                    json.dumps(item.tags),
                    item.remote_wallpaper_id,
                    item.remote_image_url,
                    item.remote_thumbnail_url,
                    item.stage,
                    item.status,
                    item.error_message,
                    item.duplicate_reason,
                    item.attempts,
                    now,
                    item.item_id,
                ),
            )
            self._conn.commit()

    def get_by_original_url(self, original_url: str) -> Optional[StagedItemRecord]:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM ingestion_items WHERE original_url = ?",
                (original_url,),
            ).fetchone()
            return self._row_to_record(row) if row else None

    def find_duplicate_by_sha256(self, sha256_hash: str, exclude_item_id: str = "") -> Optional[StagedItemRecord]:
        """Match strictly against actually uploaded records so failed/dry-run items never block valid uploads."""
        if not sha256_hash:
            return None
        with self._lock:
            row = self._conn.execute(
                """
                SELECT * FROM ingestion_items
                WHERE sha256_hash = ?
                  AND item_id != ?
                  AND status = 'uploaded'
                LIMIT 1
                """,
                (sha256_hash, exclude_item_id),
            ).fetchone()
            return self._row_to_record(row) if row else None

    def list_reference_hashes_and_embeddings(
        self, exclude_item_id: str = ""
    ) -> List[Tuple[str, str, str, str, Optional[bytes], int, int]]:
        """
        Return (item_id, original_filename, phash_hex, dhash_hex, embedding_blob, width, height)
        strictly for committed (`uploaded`) items so incomplete/failed prior runs never block uploads.
        """
        with self._lock:
            rows = self._conn.execute(
                """
                SELECT item_id, original_filename, phash_hex, dhash_hex, embedding_blob, width, height
                FROM ingestion_items
                WHERE item_id != ?
                  AND phash_hex != ''
                  AND status = 'uploaded'
                """,
                (exclude_item_id,),
            ).fetchall()
            return [
                (
                    r["item_id"],
                    r["original_filename"],
                    r["phash_hex"],
                    r["dhash_hex"],
                    r["embedding_blob"],
                    r["width"],
                    r["height"],
                )
                for r in rows
            ]

    def list_items_for_retry(
        self,
        source_id: Optional[str] = None,
        include_resumable: bool = False,
    ) -> List[StagedItemRecord]:
        statuses = (
            "('failed', 'pending', 'processing', 'ready_for_upload')"
            if include_resumable
            else "('failed', 'pending')"
        )
        with self._lock:
            if source_id:
                rows = self._conn.execute(
                    f"""
                    SELECT * FROM ingestion_items
                    WHERE source_id = ? AND status IN {statuses}
                    ORDER BY created_at ASC
                    """,
                    (source_id,),
                ).fetchall()
            else:
                rows = self._conn.execute(
                    f"""
                    SELECT * FROM ingestion_items
                    WHERE status IN {statuses}
                    ORDER BY created_at ASC
                    """
                ).fetchall()
            return [self._row_to_record(r) for r in rows]

    def list_items_for_source(self, source_id: str) -> List[StagedItemRecord]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM ingestion_items WHERE source_id = ? ORDER BY created_at ASC",
                (source_id,),
            ).fetchall()
            return [self._row_to_record(r) for r in rows]

    @staticmethod
    def _row_to_record(row: sqlite3.Row) -> StagedItemRecord:
        tags_raw = row["tags_json"] or "[]"
        try:
            tags = json.loads(tags_raw)
        except ValueError:
            tags = []
        return StagedItemRecord(
            item_id=row["item_id"],
            job_id=row["job_id"],
            source_id=row["source_id"],
            source_name=row["source_name"],
            source_url=row["source_url"],
            original_url=row["original_url"],
            original_filename=row["original_filename"],
            source_category_hint=row["source_category_hint"],
            license_status=row["license_status"],
            attribution_note=row["attribution_note"],
            title=row["title"],
            description=row["description"],
            local_original_path=row["local_original_path"],
            local_thumbnail_path=row["local_thumbnail_path"],
            sha256_hash=row["sha256_hash"],
            phash_hex=row["phash_hex"],
            dhash_hex=row["dhash_hex"],
            embedding_blob=row["embedding_blob"],
            width=row["width"],
            height=row["height"],
            format_name=row["format_name"],
            mime_type=row["mime_type"],
            file_size_bytes=row["file_size_bytes"],
            ai_category_slug=row["ai_category_slug"],
            ai_category_name=row["ai_category_name"],
            ai_confidence=float(row["ai_confidence"] or 0.0),
            ai_model_name=row["ai_model_name"],
            ai_model_version=row["ai_model_version"],
            needs_review=bool(row["needs_review"]),
            tags=tags if isinstance(tags, list) else [],
            remote_wallpaper_id=row["remote_wallpaper_id"],
            remote_image_url=row["remote_image_url"],
            remote_thumbnail_url=row["remote_thumbnail_url"],
            stage=row["stage"],
            status=row["status"],
            error_message=row["error_message"],
            duplicate_reason=row["duplicate_reason"],
            attempts=int(row["attempts"] or 0),
        )
