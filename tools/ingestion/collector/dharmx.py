"""DharmX Walls collector (`https://dharmx.is-a.dev/walls/` and `https://github.com/dharmx/walls`)."""

from __future__ import annotations

from pathlib import Path
from typing import List, Optional
from urllib.parse import quote, urlparse

import requests

from .base import (
    IMAGE_EXTENSIONS,
    DiscoveredWallpaper,
    DiscoveryResult,
    LicenseStatus,
    RateLimiter,
    RobotsChecker,
    SourceAdapter,
    clean_source_tags,
)

REPO_SLUG = "dharmx/walls"
DEFAULT_BRANCH = "main"
SITE_MANIFEST_URL = "https://dharmx.is-a.dev/walls/manifest.json"
GITHUB_REPO_URL = "https://github.com/dharmx/walls"
GITHUB_TREE_URL = f"https://api.github.com/repos/{REPO_SLUG}/git/trees/{DEFAULT_BRANCH}?recursive=1"
JSDELIVR_LIMIT_BYTES = 19 * 1024 * 1024


class DharmxWallsAdapter(SourceAdapter):
    """
    Collects wallpaper URLs and upstream metadata from DharmX Walls:
    1. Checks robots.txt politely on dharmx.is-a.dev.
    2. Reads the structured `manifest.json` index used by the website (respecting `#category/<slug>`).
    3. Falls back to GitHub's repository tree API if `manifest.json` is unavailable.
    4. Explicitly marks `license_status = requires_attribution_review` (repo lacks a global LICENSE).
    """

    source_id = "dharmx-walls"
    source_name = "DharmX Walls"

    def can_handle(self, source_url: str) -> bool:
        low = source_url.strip().lower()
        return (
            "dharmx.is-a.dev/walls" in low
            or "github.com/dharmx/walls" in low
            or "dharmx.github.io/walls" in low
        )

    @staticmethod
    def _extract_category_filter(source_url: str) -> Optional[str]:
        parsed = urlparse(source_url)
        frag = (parsed.fragment or "").strip().lower()
        if frag.startswith("category/"):
            cat = frag[len("category/") :].strip("/")
            if cat and cat != "all":
                return cat
        return None

    @staticmethod
    def _build_urls(rel_path: str, byte_size: int = 0) -> tuple[str, List[str]]:
        quoted_path = "/".join(quote(part) for part in rel_path.split("/"))
        cdn_url = f"https://cdn.jsdelivr.net/gh/{REPO_SLUG}@{DEFAULT_BRANCH}/{quoted_path}"
        raw_url = f"https://raw.githubusercontent.com/{REPO_SLUG}/{DEFAULT_BRANCH}/{quoted_path}"
        if byte_size >= JSDELIVR_LIMIT_BYTES:
            return raw_url, [cdn_url]
        return cdn_url, [raw_url]

    def discover(
        self,
        source_url: str,
        session: requests.Session,
        rate_limiter: RateLimiter,
        robots: RobotsChecker,
        limit: Optional[int] = None,
    ) -> DiscoveryResult:
        cat_filter = self._extract_category_filter(source_url)
        warnings: List[str] = []

        if not robots.is_allowed(SITE_MANIFEST_URL):
            raise PermissionError(
                f"robots.txt disallows crawling {SITE_MANIFEST_URL}. Stopping politely."
            )

        attribution = (
            "Sourced via dharmx/walls (https://dharmx.is-a.dev/walls/). "
            "Upstream repo carries no global open-source LICENSE; verify individual asset redistribution permissions."
        )

        # Primary: official manifest.json served by dharmx.is-a.dev/walls/
        items: List[DiscoveredWallpaper] = []
        manifest_ok = False
        try:
            rate_limiter.wait(SITE_MANIFEST_URL)
            resp = session.get(SITE_MANIFEST_URL, timeout=30)
            if resp.status_code == 200:
                payload = resp.json()
                files = payload.get("files", [])
                if isinstance(files, list) and files:
                    manifest_ok = True
                    for entry in files:
                        rel_path = str(entry.get("path") or "").strip().lstrip("/")
                        if not rel_path:
                            continue
                        ext = Path(rel_path).suffix.lower()
                        if ext not in IMAGE_EXTENSIONS or entry.get("type") == "video":
                            continue
                        cat_hint = str(entry.get("category") or Path(rel_path).parent.name).strip()
                        if cat_filter and cat_hint.lower() != cat_filter:
                            continue
                        byte_size = int(entry.get("bytes") or 0)
                        primary_url, fallbacks = self._build_urls(rel_path, byte_size)
                        filename = str(entry.get("name") or Path(rel_path).name)
                        alt_text = str(entry.get("alt") or "").strip()
                        source_tags = clean_source_tags(entry.get("tags"))
                        items.append(
                            DiscoveredWallpaper(
                                source_id=self.source_id,
                                source_name=self.source_name,
                                source_url=f"{GITHUB_REPO_URL}/blob/{DEFAULT_BRANCH}/{rel_path}",
                                original_url=primary_url,
                                fallback_urls=fallbacks,
                                original_filename=filename,
                                category_hint=cat_hint,
                                tags_hint=source_tags,
                                description_hint=alt_text,
                                author_hint="dharmx & upstream contributors",
                                expected_bytes=byte_size,
                                expected_width=int(entry.get("width") or 0),
                                expected_height=int(entry.get("height") or 0),
                                license_status=LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value,
                                attribution_note=attribution,
                            )
                        )
                        if limit is not None and len(items) >= limit:
                            break
            else:
                warnings.append(f"Site manifest returned HTTP {resp.status_code}; trying GitHub tree fallback.")
        except (requests.RequestException, ValueError) as exc:
            warnings.append(f"Site manifest unavailable ({exc}); trying GitHub tree fallback.")

        # Secondary fallback: GitHub API repository tree
        if not manifest_ok:
            rate_limiter.wait(GITHUB_TREE_URL)
            tree_resp = session.get(GITHUB_TREE_URL, timeout=30)
            tree_resp.raise_for_status()
            tree_data = tree_resp.json()
            for node in tree_data.get("tree", []):
                if node.get("type") != "blob":
                    continue
                rel_path = str(node.get("path") or "").strip()
                if not rel_path or rel_path.startswith((".github/", "docs/")):
                    continue
                ext = Path(rel_path).suffix.lower()
                if ext not in IMAGE_EXTENSIONS:
                    continue
                parts = Path(rel_path).parts
                cat_hint = parts[0] if len(parts) > 1 else "other"
                if cat_filter and cat_hint.lower() != cat_filter:
                    continue
                byte_size = int(node.get("size") or 0)
                primary_url, fallbacks = self._build_urls(rel_path, byte_size)
                items.append(
                    DiscoveredWallpaper(
                        source_id=self.source_id,
                        source_name=self.source_name,
                        source_url=f"{GITHUB_REPO_URL}/blob/{DEFAULT_BRANCH}/{rel_path}",
                        original_url=primary_url,
                        fallback_urls=fallbacks,
                        original_filename=Path(rel_path).name,
                        category_hint=cat_hint,
                        author_hint="dharmx & upstream contributors",
                        expected_bytes=byte_size,
                        license_status=LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value,
                        attribution_note=attribution,
                    )
                )
                if limit is not None and len(items) >= limit:
                    break

        return DiscoveryResult(
            source_id=self.source_id,
            source_name=self.source_name,
            license_status=LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value,
            attribution_note=attribution,
            items=items,
            warnings=warnings,
        )
