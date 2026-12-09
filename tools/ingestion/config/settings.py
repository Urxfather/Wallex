"""Typed configuration and `.env` / YAML loader for the Wallex Ingestion Engine."""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path
from typing import Optional, Tuple

import yaml
from dotenv import load_dotenv

INGESTION_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = INGESTION_ROOT.parent.parent
DEFAULT_YAML_PATH = INGESTION_ROOT / "config" / "ingestion.yaml"


def load_env_files() -> None:
    """Load `.env` from CWD, tools/ingestion/, or repository root without overriding env vars."""
    candidates = [
        Path.cwd() / ".env",
        INGESTION_ROOT / ".env",
        REPO_ROOT / ".env",
    ]
    seen = set()
    for p in candidates:
        resolved = p.resolve()
        if resolved in seen:
            continue
        seen.add(resolved)
        if resolved.is_file():
            load_dotenv(dotenv_path=resolved, override=False)


def _resolve_rel(base: Path, raw: str) -> Path:
    p = Path(raw)
    return p if p.is_absolute() else (base / p).resolve()


@dataclass
class IngestionConfig:
    # Endpoint & secret (optional during dry-run / local-only inspection)
    api_url: str = ""
    admin_token: str = ""

    # Network & politeness
    request_timeout_secs: int = 30
    download_timeout_secs: int = 90
    max_download_size_bytes: int = 35 * 1024 * 1024
    requests_per_second: float = 4.0
    max_concurrent_downloads: int = 4
    max_concurrent_uploads: int = 2
    retry_attempts: int = 3
    retry_backoff_secs: float = 1.5
    respect_robots_txt: bool = True
    user_agent: str = "WallexIngestionBot/1.0 (+https://github.com/Urxfather/Wallex)"

    # AI Classifier
    ai_backend: str = "openclip"
    ai_model_name: str = "ViT-B-32"
    ai_pretrained: str = "laion2b_s34b_b79k"
    ai_device: str = "auto"
    ai_use_fp16_on_gpu: bool = True
    confidence_threshold: float = 0.26
    tag_confidence_threshold: float = 0.20
    max_tags: int = 8

    # Deduplication
    enable_sha256: bool = True
    enable_perceptual_hash: bool = True
    phash_max_hamming_distance: int = 6
    enable_embedding_similarity: bool = True
    embedding_cosine_threshold: float = 0.965
    check_remote_catalog: bool = True

    # Image processing
    thumbnail_max_edge: int = 640
    thumbnail_format: str = "WEBP"
    thumbnail_quality: int = 84
    min_width: int = 800
    min_height: int = 450

    # Licensing policy (attribution always tracked in metadata; allowed by default per project configuration)
    allow_review_required_sources: bool = True

    # Directories / storage
    staging_dir: Path = INGESTION_ROOT / "staging"
    models_dir: Path = INGESTION_ROOT / "models"
    reports_dir: Path = INGESTION_ROOT / "reports"
    state_db_path: Path = INGESTION_ROOT / "storage" / "ingestion_state.db"

    def validate_upload_credentials(self) -> Tuple[str, str]:
        """Return validated (base_url, token) or raise ValueError without leaking secrets."""
        base = self.api_url.strip().rstrip("/")
        tok = self.admin_token.strip()
        if not base or "your-wallex-worker.example" in base or not base.startswith(("https://", "http://")):
            raise ValueError(
                "WALLEX_API_URL is missing or placeholder in .env. Set WALLEX_API_URL=https://..."
            )
        if not tok or tok == "replace-with-your-admin-token":
            raise ValueError(
                "WALLEX_ADMIN_TOKEN is missing or placeholder in .env. Set WALLEX_ADMIN_TOKEN."
            )
        return base, tok

    def redact(self, text: str) -> str:
        """Scrub WALLEX_ADMIN_TOKEN from any string before displaying or logging."""
        if self.admin_token and self.admin_token in text:
            return text.replace(self.admin_token, "[REDACTED]")
        return text


def load_ingestion_config(config_path: Optional[Path] = None) -> IngestionConfig:
    """Load non-secret settings from YAML and secrets from environment/.env."""
    load_env_files()
    cfg_file = Path(config_path) if config_path else DEFAULT_YAML_PATH
    data = {}
    if cfg_file.is_file():
        with cfg_file.open("r", encoding="utf-8") as fh:
            data = yaml.safe_load(fh) or {}

    net = data.get("network", {})
    ai = data.get("ai", {})
    dedup = data.get("deduplication", {})
    proc = data.get("processing", {})
    lic = data.get("licensing", {})
    paths = data.get("paths", {})

    base_dir = INGESTION_ROOT

    return IngestionConfig(
        api_url=os.environ.get("WALLEX_API_URL", "").strip().rstrip("/"),
        admin_token=os.environ.get("WALLEX_ADMIN_TOKEN", "").strip(),
        request_timeout_secs=int(net.get("request_timeout_secs", 30)),
        download_timeout_secs=int(net.get("download_timeout_secs", 90)),
        max_download_size_bytes=int(float(net.get("max_download_size_mb", 35)) * 1024 * 1024),
        requests_per_second=float(net.get("requests_per_second", 4.0)),
        max_concurrent_downloads=max(1, int(net.get("max_concurrent_downloads", 4))),
        max_concurrent_uploads=max(1, int(net.get("max_concurrent_uploads", 2))),
        retry_attempts=max(1, int(net.get("retry_attempts", 3))),
        retry_backoff_secs=float(net.get("retry_backoff_secs", 1.5)),
        respect_robots_txt=bool(net.get("respect_robots_txt", True)),
        user_agent=str(net.get("user_agent", "WallexIngestionBot/1.0 (+https://github.com/Urxfather/Wallex)")),
        ai_backend=str(ai.get("backend", "openclip")),
        ai_model_name=str(ai.get("model_name", "ViT-B-32")),
        ai_pretrained=str(ai.get("pretrained", "laion2b_s34b_b79k")),
        ai_device=str(ai.get("device", "auto")),
        ai_use_fp16_on_gpu=bool(ai.get("use_fp16_on_gpu", True)),
        confidence_threshold=float(ai.get("confidence_threshold", 0.26)),
        tag_confidence_threshold=float(ai.get("tag_confidence_threshold", 0.20)),
        max_tags=max(1, int(ai.get("max_tags", 8))),
        enable_sha256=bool(dedup.get("enable_sha256", True)),
        enable_perceptual_hash=bool(dedup.get("enable_perceptual_hash", True)),
        phash_max_hamming_distance=int(dedup.get("phash_max_hamming_distance", 6)),
        enable_embedding_similarity=bool(dedup.get("enable_embedding_similarity", True)),
        embedding_cosine_threshold=float(dedup.get("embedding_cosine_threshold", 0.965)),
        check_remote_catalog=bool(dedup.get("check_remote_catalog", True)),
        thumbnail_max_edge=max(128, int(proc.get("thumbnail_max_edge", 640))),
        thumbnail_format=str(proc.get("thumbnail_format", "WEBP")).upper(),
        thumbnail_quality=int(proc.get("thumbnail_quality", 84)),
        min_width=int(proc.get("min_width", 800)),
        min_height=int(proc.get("min_height", 450)),
        allow_review_required_sources=bool(lic.get("allow_review_required_sources", True)),
        staging_dir=_resolve_rel(base_dir, str(paths.get("staging_dir", "staging"))),
        models_dir=_resolve_rel(base_dir, str(paths.get("models_dir", "models"))),
        reports_dir=_resolve_rel(base_dir, str(paths.get("reports_dir", "reports"))),
        state_db_path=_resolve_rel(base_dir, str(paths.get("state_db_path", "storage/ingestion_state.db"))),
    )
