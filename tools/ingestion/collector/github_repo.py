"""Generic GitHub repository wallpaper adapter for future community/open repositories."""

from __future__ import annotations

import re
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
)

PERMISSIVE_SPDX = frozenset({"MIT", "CC0-1.0", "UNLICENSE", "APACHE-2.0", "BSD-2-CLAUSE", "BSD-3-CLAUSE", "CC-BY-4.0", "ISC"})
GITHUB_URL_RE = re.compile(r"^/([^/]+)/([^/]+?)(?:\.git)?/?$")


class GitHubRepoAdapter(SourceAdapter):
    """Generic source adapter supporting public GitHub wallpaper repositories."""

    source_id = "github-repo"
    source_name = "GitHub Wallpaper Repository"

    def can_handle(self, source_url: str) -> bool:
        parsed = urlparse(source_url.strip())
        if parsed.netloc.lower() != "github.com":
            return False
        return bool(GITHUB_URL_RE.match(parsed.path))

    def source_id_for_url(self, source_url: str) -> str:
        parsed = urlparse(source_url.strip())
        match = GITHUB_URL_RE.match(parsed.path)
        if match:
            owner, repo = match.group(1), match.group(2)
            return f"github-{owner}-{repo}".lower()
        return self.source_id

    @staticmethod
    def _extract_category_filter(source_url: str) -> Optional[str]:
        parsed = urlparse(source_url.strip())
        frag = (parsed.fragment or "").strip().lower()
        if frag.startswith("category/"):
            cat = frag[len("category/") :].strip("/")
            if cat and cat != "all":
                return cat
        return None

    def discover(
        self,
        source_url: str,
        session: requests.Session,
        rate_limiter: RateLimiter,
        robots: RobotsChecker,
        limit: Optional[int] = None,
    ) -> DiscoveryResult:
        parsed = urlparse(source_url.strip())
        match = GITHUB_URL_RE.match(parsed.path)
        if not match:
            raise ValueError(f"Unsupported GitHub repository URL: {source_url}")
        owner, repo = match.group(1), match.group(2)
        repo_slug = f"{owner}/{repo}"
        cat_filter = self._extract_category_filter(source_url)

        meta_url = f"https://api.github.com/repos/{repo_slug}"
        rate_limiter.wait(meta_url)
        meta_resp = session.get(meta_url, timeout=30)
        meta_resp.raise_for_status()
        meta = meta_resp.json()

        branch = meta.get("default_branch", "main")
        lic_info = meta.get("license") or {}
        spdx = str(lic_info.get("spdx_id") or "").upper()
        if spdx in PERMISSIVE_SPDX:
            lic_status = LicenseStatus.EXPLICIT_PERMISSIVE.value
            note = f"GitHub repository {repo_slug} declares permissive license ({spdx})."
        else:
            lic_status = LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value
            note = f"GitHub repository {repo_slug} license ({spdx or 'unspecified'}) requires permission review before redistribution."

        tree_url = f"https://api.github.com/repos/{repo_slug}/git/trees/{branch}?recursive=1"
        rate_limiter.wait(tree_url)
        tree_resp = session.get(tree_url, timeout=30)
        tree_resp.raise_for_status()
        tree = tree_resp.json()

        items: List[DiscoveredWallpaper] = []
        for node in tree.get("tree", []):
            if node.get("type") != "blob":
                continue
            rel_path = str(node.get("path") or "").strip()
            if not rel_path or rel_path.startswith((".github/", "docs/")):
                continue
            if Path(rel_path).suffix.lower() not in IMAGE_EXTENSIONS:
                continue
            parts = Path(rel_path).parts
            cat_hint = parts[0] if len(parts) > 1 else "other"
            if cat_filter and cat_hint.lower() != cat_filter:
                continue
            quoted = "/".join(quote(p) for p in rel_path.split("/"))
            raw_url = f"https://raw.githubusercontent.com/{repo_slug}/{branch}/{quoted}"
            cdn_url = f"https://cdn.jsdelivr.net/gh/{repo_slug}@{branch}/{quoted}"
            byte_size = int(node.get("size") or 0)
            items.append(
                DiscoveredWallpaper(
                    source_id=f"github-{owner}-{repo}".lower(),
                    source_name=f"GitHub: {repo_slug}",
                    source_url=f"https://github.com/{repo_slug}/blob/{branch}/{rel_path}",
                    original_url=cdn_url if byte_size < 19 * 1024 * 1024 else raw_url,
                    fallback_urls=[raw_url],
                    original_filename=Path(rel_path).name,
                    category_hint=cat_hint,
                    author_hint=owner,
                    expected_bytes=byte_size,
                    license_status=lic_status,
                    attribution_note=note,
                )
            )
            if limit is not None and len(items) >= limit:
                break

        return DiscoveryResult(
            source_id=f"github-{owner}-{repo}".lower(),
            source_name=f"GitHub: {repo_slug}",
            license_status=lic_status,
            attribution_note=note,
            items=items,
        )
