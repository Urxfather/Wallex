"""Live stage/progress reporter and structured final ingestion report generator."""

from __future__ import annotations

import json
import sys
import threading
import time
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Dict, List


@dataclass
class ReportItemSummary:
    item_id: str
    filename: str
    title: str
    status: str
    stage: str
    source_name: str
    source_url: str
    original_url: str
    license_status: str
    category_slug: str = "other"
    ai_confidence: float = 0.0
    needs_review: bool = False
    tags: List[str] = field(default_factory=list)
    ai_model: str = ""
    sha256_hash: str = ""
    phash_hex: str = ""
    duplicate_reason: str = ""
    error_message: str = ""
    remote_image_url: str = ""
    remote_thumbnail_url: str = ""


@dataclass
class IngestionReport:
    job_id: str
    source_url: str
    source_name: str
    mode: str
    dry_run: bool
    started_at: str
    finished_at: str
    duration_secs: float
    license_status: str
    attribution_note: str
    discovered: int
    downloaded: int
    validated: int
    classified: int
    needs_review_count: int
    duplicates_skipped: int
    uploaded: int
    failed: int
    warnings: List[str] = field(default_factory=list)
    items: List[ReportItemSummary] = field(default_factory=list)


class ProgressTracker:
    """Thread-safe live console status & counter tracker (human terminal + machine JSON-lines)."""

    def __init__(self, interactive_output: bool = True, json_events: bool = False) -> None:
        self.interactive_output = interactive_output
        self.json_events = json_events
        self._lock = threading.Lock()
        self.stage = "Initializing"
        self.counts: Dict[str, int] = {
            "discovered": 0,
            "downloaded": 0,
            "validated": 0,
            "classified": 0,
            "duplicates": 0,
            "uploaded": 0,
            "failed": 0,
        }

    def set_stage(self, stage: str) -> None:
        with self._lock:
            self.stage = stage
        self._emit("stage")

    def increment(self, key: str, amount: int = 1) -> None:
        with self._lock:
            self.counts[key] = self.counts.get(key, 0) + amount
        self._emit("progress")

    def set_count(self, key: str, value: int) -> None:
        with self._lock:
            self.counts[key] = value
        self._emit("progress")

    def emit_error(self, message: str, item_id: str = "") -> None:
        if self.json_events:
            payload = {"event": "error", "stage": self.stage, "item_id": item_id, "message": message}
            print(json.dumps(payload), flush=True)

    def emit_item(
        self,
        item_id: str,
        title: str,
        status: str,
        stage: str,
        category_slug: str = "other",
        source_category: str = "",
        error: str = "",
        duplicate_reason: str = "",
    ) -> None:
        if self.json_events:
            payload = {
                "event": "item",
                "item_id": item_id,
                "title": title,
                "status": status,
                "stage": stage,
                "category_slug": category_slug,
                "source_category": source_category,
                "error": error,
                "duplicate_reason": duplicate_reason,
            }
            print(json.dumps(payload), flush=True)

    def _emit(self, event_name: str = "progress") -> None:
        with self._lock:
            c = dict(self.counts)
            stage = self.stage
        if self.json_events:
            payload = {"event": event_name, "stage": stage, **c}
            print(json.dumps(payload), flush=True)
            return
        if not self.interactive_output:
            return
        msg = (
            f"[{stage}] "
            f"discovered={c['discovered']} "
            f"downloaded={c['downloaded']} "
            f"classified={c['classified']} "
            f"duplicates={c['duplicates']} "
            f"uploaded={c['uploaded']} "
            f"failed={c['failed']}"
        )
        if sys.stdout.isatty():
            sys.stdout.write(f"\r{msg[:118]:<118}")
            sys.stdout.flush()
        else:
            print(msg)


def write_report_files(report: IngestionReport, reports_dir: Path) -> tuple[Path, Path]:
    reports_dir.mkdir(parents=True, exist_ok=True)
    ts = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    stem = f"report_{ts}_{report.job_id}"
    json_path = reports_dir / f"{stem}.json"
    txt_path = reports_dir / f"{stem}.txt"

    json_path.write_text(json.dumps(asdict(report), indent=2), encoding="utf-8")

    lines = [
        "=" * 68,
        "WALLEX AUTOMATED WALLPAPER INGESTION REPORT",
        "=" * 68,
        f"Job ID          : {report.job_id}",
        f"Source          : {report.source_name} ({report.source_url})",
        f"Mode            : {report.mode} | Dry Run: {report.dry_run}",
        f"Duration        : {report.duration_secs:.2f}s",
        f"License Status  : {report.license_status}",
        f"Attribution     : {report.attribution_note}",
        "-" * 68,
        f"Discovered      : {report.discovered}",
        f"Downloaded      : {report.downloaded}",
        f"Validated       : {report.validated}",
        f"Classified      : {report.classified} (Needs Review: {report.needs_review_count})",
        f"Duplicates Skip : {report.duplicates_skipped}",
        f"Uploaded & D1   : {report.uploaded}",
        f"Failed/Rejected : {report.failed}",
        "=" * 68,
    ]

    dups = [i for i in report.items if i.status == "skipped_duplicate"]
    if dups:
        lines.append("\nSkipped Duplicates:")
        for d in dups[:50]:
            lines.append(f"  - {d.filename}: {d.duplicate_reason} (src: {d.source_url})")

    fails = [i for i in report.items if i.status in ("failed", "rejected")]
    if fails:
        lines.append("\nFailed / Rejected Items:")
        for f in fails[:50]:
            lines.append(f"  - {f.filename} [{f.stage}]: {f.error_message}")

    review = [i for i in report.items if i.needs_review and i.status not in ("skipped_duplicate", "failed", "rejected")]
    if review:
        lines.append("\nLow-Confidence Items Routed to Other (Needs Review):")
        for r in review[:50]:
            lines.append(f"  - {r.filename}: conf={r.ai_confidence:.3f}, tags={r.tags}")

    if report.warnings:
        lines.append("\nWarnings:")
        for w in report.warnings:
            lines.append(f"  ! {w}")

    txt_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return json_path, txt_path
