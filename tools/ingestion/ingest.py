#!/usr/bin/env python3
"""
Wallex Complete Automated Wallpaper Ingestion Engine — Main Entrypoint

One command runs the entire workflow cleanly:
  Source Discovery -> Image Download -> Integrity Validation -> Multi-Level Deduplication
  -> Local OpenCLIP AI Classification & Tagging -> Optimized Thumbnail Generation
  -> Cloudflare Worker ImageKit Upload & D1 Metadata Insertion -> Final Report.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import sys
import threading
from pathlib import Path
from typing import List, Optional

# Ensure `tools/ingestion` sibling imports work cleanly whether launched via `python3 tools/ingestion/ingest.py`
# or `python3 -m tools.ingestion.ingest`.
SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools.ingestion.config import IngestionConfig, load_ingestion_config  # noqa: E402
from tools.ingestion.pipeline import IngestionPipeline, IngestionReport  # noqa: E402


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Wallex Automated Wallpaper Ingestion Engine (Zero-Cost Local AI + ImageKit + Cloudflare D1)."
    )
    p.add_argument(
        "-s",
        "--source",
        help="Wallpaper source URL or local directory (e.g. https://dharmx.is-a.dev/walls/#category/all)",
    )
    p.add_argument(
        "-m",
        "--mode",
        choices=["incremental", "full", "resume", "retry"],
        default="incremental",
        help="Ingestion mode (default: incremental)",
    )
    p.add_argument(
        "-l",
        "--limit",
        type=int,
        default=None,
        help="Maximum number of wallpapers to process in this run",
    )
    p.add_argument(
        "--dry-run",
        action="store_true",
        help="Run discovery, download, validation, deduplication, AI classification, and thumbnails without uploading",
    )
    p.add_argument(
        "--allow-review-required",
        action="store_true",
        default=None,
        help="Acknowledge attribution/license review requirement for unverified upstream sources",
    )
    p.add_argument(
        "--device",
        choices=["auto", "cuda", "cpu"],
        default=None,
        help="Override AI inference device (default from config: auto)",
    )
    p.add_argument(
        "--confidence-threshold",
        type=float,
        default=None,
        help="Minimum AI category confidence; lower scores go to 'other' (Needs Review)",
    )
    p.add_argument(
        "--max-downloads",
        type=int,
        default=None,
        help="Max concurrent wallpaper downloads",
    )
    p.add_argument(
        "--max-uploads",
        type=int,
        default=None,
        help="Max concurrent Worker uploads",
    )
    p.add_argument(
        "-c",
        "--config",
        type=Path,
        default=None,
        help="Optional path to custom ingestion.yaml config file",
    )
    p.add_argument(
        "--interactive",
        action="store_true",
        help="Launch guided interactive wizard",
    )
    p.add_argument(
        "--json-events",
        action="store_true",
        help="Emit machine-readable JSON-lines progress & completion events (for desktop integration)",
    )
    p.add_argument(
        "--cancel-file",
        type=Path,
        default=None,
        help="Optional sentinel file path; if created, stops cleanly and saves resume checkpoint",
    )
    p.add_argument(
        "--discover-only",
        action="store_true",
        help="Discover source categories & item counts quickly without downloading images",
    )
    p.add_argument(
        "--source-category",
        type=str,
        default=None,
        help="Optional source category/folder name filter (e.g. anime, nature)",
    )
    p.add_argument(
        "--collection",
        choices=["community", "curated"],
        default="community",
        help="Target Wallex collection (default: community)",
    )
    ai_group = p.add_mutually_exclusive_group()
    ai_group.add_argument(
        "--ai",
        dest="use_ai",
        action="store_true",
        default=True,
        help="Enable local OpenCLIP AI classification & tagging (default)",
    )
    ai_group.add_argument(
        "--no-ai",
        dest="use_ai",
        action="store_false",
        help="Disable AI classification/tagging/scoring; keep validation, hashing, dedup, thumbnails & mapped source categories",
    )
    p.add_argument(
        "--category-map",
        type=str,
        default=None,
        help="Optional JSON object mapping source categories to Wallex slugs (e.g. '{\"nord\":\"minimal\"}')",
    )
    return p


def interactive_confirm_review(source_name: str, attribution_note: str) -> bool:
    print(f"\n[License Notice] Source: {source_name}")
    print(f"  {attribution_note}")
    ans = input("Confirm you have verified permissions/attribution to ingest this source? [y/N]: ").strip().lower()
    return ans in ("y", "yes")


def run_interactive_wizard(cfg: IngestionConfig) -> tuple[Optional[str], str, Optional[int], bool]:
    print("=== Wallex Automated Wallpaper Ingestion Engine ===\n")
    default_url = "https://dharmx.is-a.dev/walls/#category/all"
    print("Enter a supported wallpaper source URL or local directory path.")
    print(f"Example: {default_url}")

    source_url: Optional[str] = None
    mode = "incremental"
    dry_run = False

    print("\nSelect operation mode:")
    print("  1. Incremental ingestion (recommended — skips already uploaded/duplicate items)")
    print("  2. Full source ingestion (scan all items)")
    print("  3. Resume interrupted items")
    print("  4. Retry failed items")
    print("  5. Dry-run preview (download + local AI + thumbnails only, no upload)")
    choice = input("Choice [1]: ").strip() or "1"
    if choice == "2":
        mode = "full"
    elif choice == "3":
        mode = "resume"
    elif choice == "4":
        mode = "retry"
    elif choice == "5":
        mode = "incremental"
        dry_run = True

    if mode in ("incremental", "full") or choice in ("1", "2", "5"):
        raw_src = input(f"\nSource URL or folder [{default_url}]: ").strip()
        source_url = raw_src or default_url
    else:
        raw_src = input("\nFilter by Source URL (or press Enter for all queued items): ").strip()
        source_url = raw_src or None

    raw_limit = input("Maximum wallpapers to process in this run (Enter for no limit): ").strip()
    limit = int(raw_limit) if raw_limit.isdigit() and int(raw_limit) > 0 else None

    return source_url, mode, limit, dry_run


def print_final_summary(report: IngestionReport, json_path: Path, txt_path: Path) -> None:
    print("\n" + "=" * 64)
    print("WALLEX INGESTION COMPLETE")
    print("=" * 64)
    print(f"Source            : {report.source_name}")
    print(f"Mode              : {report.mode} (dry_run={report.dry_run})")
    print(f"Duration          : {report.duration_secs:.2f}s")
    print(f"Discovered        : {report.discovered}")
    print(f"Downloaded        : {report.downloaded}")
    print(f"Validated         : {report.validated}")
    print(f"AI Classified     : {report.classified} (Needs Review: {report.needs_review_count})")
    print(f"Duplicates Skipped: {report.duplicates_skipped}")
    print(f"Uploaded & D1     : {report.uploaded}")
    print(f"Failed / Rejected : {report.failed}")
    print(f"JSON Report       : {json_path}")
    print(f"Text Report       : {txt_path}")
    print("=" * 64)


def main(argv: Optional[List[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    cfg = load_ingestion_config(args.config)
    if args.device is not None:
        cfg.ai_device = args.device
    if args.confidence_threshold is not None:
        cfg.confidence_threshold = args.confidence_threshold
    if args.max_downloads is not None:
        cfg.max_concurrent_downloads = max(1, args.max_downloads)
    if args.max_uploads is not None:
        cfg.max_concurrent_uploads = max(1, args.max_uploads)

    use_interactive = args.interactive or (not args.source and args.mode not in ("resume", "retry"))
    if use_interactive:
        source_url, mode, limit, dry_run = run_interactive_wizard(cfg)
        allow_review = args.allow_review_required
        confirm_cb = interactive_confirm_review
    else:
        source_url = args.source
        mode = args.mode
        limit = args.limit
        dry_run = bool(args.dry_run)
        allow_review = args.allow_review_required
        confirm_cb = None

    cancel_event = threading.Event()

    def _handle_sigterm(signum, frame):
        cancel_event.set()

    signal.signal(signal.SIGTERM, _handle_sigterm)

    category_map = None
    if args.category_map:
        raw_map = json.loads(args.category_map)
        if not isinstance(raw_map, dict):
            raise ValueError("--category-map must be a JSON object")
        category_map = {str(k).strip().lower(): str(v).strip().lower() for k, v in raw_map.items()}

    pipeline = IngestionPipeline(cfg)
    try:
        if args.discover_only:
            if not source_url:
                raise ValueError("--source is required with --discover-only")
            summary = pipeline.discover_summary(source_url=source_url, category_map=category_map)
            print(json.dumps(summary, indent=None if args.json_events else 2), flush=True)
            return 0

        report, json_path, txt_path = pipeline.run(
            source_url=source_url,
            mode=mode,
            limit=limit,
            dry_run=dry_run,
            allow_review_required=allow_review,
            confirm_review_cb=confirm_cb,
            interactive_output=not args.json_events,
            json_events=bool(args.json_events),
            cancel_event=cancel_event,
            cancel_file=args.cancel_file,
            use_ai=bool(args.use_ai),
            category_map=category_map,
            source_category=args.source_category,
            collection=args.collection,
        )
        if not args.json_events:
            print_final_summary(report, json_path, txt_path)
        return 0 if report.failed == 0 else 2
    except KeyboardInterrupt:
        if args.json_events:
            print(json.dumps({"event": "interrupted", "message": "Cancelled cleanly; resume with --mode resume"}), flush=True)
        else:
            print("\nInterrupted cleanly. Progress has been saved; re-run with `--mode resume` to continue.", file=sys.stderr)
        return 130
    except Exception as exc:
        err = cfg.redact(str(exc))
        if args.json_events:
            print(json.dumps({"event": "fatal_error", "message": err}), flush=True)
        else:
            print(f"\nError: {err}", file=sys.stderr)
        return 1
    finally:
        pipeline.close()


if __name__ == "__main__":
    sys.exit(main())
