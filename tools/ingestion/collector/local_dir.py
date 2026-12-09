"""Local directory wallpaper source adapter for permitted local collections."""

from __future__ import annotations

from pathlib import Path
from typing import List, Optional
from urllib.parse import urlparse

import requests

from .base import (
    IMAGE_EXTENSIONS,
    DiscoveredWallpaper,
    DiscoveryResult,
    LicenseStatus,
    RateLimiter,
    RobotsChecker,
    SourceAdapter,
)


class LocalDirectoryAdapter(SourceAdapter):
    """Discovers wallpapers from a local folder path or `file://` URL."""

    source_id = "local-directory"
    source_name = "Local Wallpaper Directory"

    def can_handle(self, source_url: str) -> bool:
        raw = source_url.strip()
        if raw.startswith("file://"):
            return Path(urlparse(raw).path).is_dir()
        return Path(raw).expanduser().is_dir()

    def discover(
        self,
        source_url: str,
        session: requests.Session,
        rate_limiter: RateLimiter,
        robots: RobotsChecker,
        limit: Optional[int] = None,
    ) -> DiscoveryResult:
        raw = source_url.strip()
        root = Path(urlparse(raw).path if raw.startswith("file://") else raw).expanduser().resolve()
        if not root.is_dir():
            raise FileNotFoundError(f"Local directory does not exist: {root}")

        items: List[DiscoveredWallpaper] = []
        for path in sorted(root.rglob("*")):
            if not path.is_file():
                continue
            if path.suffix.lower() not in IMAGE_EXTENSIONS:
                continue
            rel = path.relative_to(root)
            cat_hint = rel.parts[0] if len(rel.parts) > 1 else ""
            items.append(
                DiscoveredWallpaper(
                    source_id=self.source_id,
                    source_name=f"Local Collection ({root.name})",
                    source_url=path.as_uri(),
                    original_url=path.as_uri(),
                    original_filename=path.name,
                    category_hint=cat_hint,
                    author_hint="Local Contributor",
                    expected_bytes=path.stat().st_size,
                    license_status=LicenseStatus.EXPLICIT_PERMISSIVE.value,
                    attribution_note=f"Local permitted collection at {root}",
                )
            )
            if limit is not None and len(items) >= limit:
                break

        return DiscoveryResult(
            source_id=self.source_id,
            source_name=f"Local Collection ({root.name})",
            license_status=LicenseStatus.EXPLICIT_PERMISSIVE.value,
            attribution_note=f"Local permitted collection at {root}",
            items=items,
        )
