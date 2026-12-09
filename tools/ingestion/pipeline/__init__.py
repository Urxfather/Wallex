"""Automated Wallex wallpaper ingestion pipeline and final reporting."""

from .categories import (
    WALLEX_CATEGORIES,
    WallexCategory,
    clean_source_tags,
    map_ai_slug_to_wallex,
    normalize_wallex_slug,
    resolve_source_category,
    suggest_wallex_category,
    summarize_discovered_categories,
)
from .reporter import IngestionReport, ProgressTracker, write_report_files
from .runner import IngestionPipeline

__all__ = [
    "IngestionPipeline",
    "IngestionReport",
    "ProgressTracker",
    "WALLEX_CATEGORIES",
    "WallexCategory",
    "clean_source_tags",
    "map_ai_slug_to_wallex",
    "normalize_wallex_slug",
    "resolve_source_category",
    "suggest_wallex_category",
    "summarize_discovered_categories",
    "write_report_files",
]
