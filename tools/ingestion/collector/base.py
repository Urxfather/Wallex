"""Base abstractions for modular wallpaper source adapters, rate limiting, and robots compliance."""

from __future__ import annotations

import threading
import time
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Dict, Iterable, List, Optional
from urllib.parse import urlparse
from urllib.robotparser import RobotFileParser

import requests

IMAGE_EXTENSIONS = frozenset({".jpg", ".jpeg", ".png", ".webp", ".bmp", ".gif", ".tiff", ".tif", ".avif"})


def clean_source_tags(raw: Any) -> List[str]:
    """Normalize source-provided metadata tags cleanly; never invents tags when none exist."""
    if raw is None:
        return []
    candidates: Iterable[str]
    if isinstance(raw, str):
        candidates = raw.split(",")
    elif isinstance(raw, (list, tuple, set)):
        candidates = (str(x) for x in raw)
    else:
        return []

    out: List[str] = []
    seen = set()
    for token in candidates:
        cleaned = token.strip().lower().replace("_", "-")
        cleaned = "-".join(part for part in cleaned.split() if part)
        if not cleaned or len(cleaned) < 2 or cleaned in seen:
            continue
        seen.add(cleaned)
        out.append(cleaned[:32])
        if len(out) >= 12:
            break
    return out


class LicenseStatus(str, Enum):
    EXPLICIT_PERMISSIVE = "explicit_permissive"
    REQUIRES_ATTRIBUTION_REVIEW = "requires_attribution_review"
    RESTRICTED_DO_NOT_MIRROR = "restricted_do_not_mirror"


@dataclass
class DiscoveredWallpaper:
    source_id: str
    source_name: str
    source_url: str
    original_url: str
    original_filename: str
    category_hint: str = ""
    tags_hint: List[str] = field(default_factory=list)
    fallback_urls: List[str] = field(default_factory=list)
    title_hint: str = ""
    description_hint: str = ""
    author_hint: str = ""
    expected_bytes: int = 0
    expected_width: int = 0
    expected_height: int = 0
    license_status: str = LicenseStatus.REQUIRES_ATTRIBUTION_REVIEW.value
    attribution_note: str = ""


@dataclass
class DiscoveryResult:
    source_id: str
    source_name: str
    license_status: str
    attribution_note: str
    items: List[DiscoveredWallpaper]
    warnings: List[str] = field(default_factory=list)


class RateLimiter:
    """Thread-safe per-host token/interval limiter so source websites are never overloaded."""

    def __init__(self, requests_per_second: float = 4.0) -> None:
        self.min_interval = 1.0 / max(0.1, requests_per_second)
        self._lock = threading.Lock()
        self._last_hit: Dict[str, float] = {}

    def wait(self, url: str) -> None:
        host = urlparse(url).netloc or "local"
        with self._lock:
            now = time.monotonic()
            prev = self._last_hit.get(host, 0.0)
            wait_for = self.min_interval - (now - prev)
            if wait_for > 0:
                self._last_hit[host] = prev + self.min_interval
            else:
                self._last_hit[host] = now
        if wait_for > 0:
            time.sleep(wait_for)


class RobotsChecker:
    """Checks robots.txt per scheme+netloc politely and caches decisions."""

    def __init__(self, user_agent: str, timeout: int = 10, enabled: bool = True) -> None:
        self.user_agent = user_agent
        self.timeout = timeout
        self.enabled = enabled
        self._lock = threading.Lock()
        self._parsers: Dict[str, Optional[RobotFileParser]] = {}

    def is_allowed(self, url: str) -> bool:
        if not self.enabled:
            return True
        parsed = urlparse(url)
        if parsed.scheme not in ("http", "https") or not parsed.netloc:
            return True
        origin = f"{parsed.scheme}://{parsed.netloc}"
        with self._lock:
            if origin not in self._parsers:
                self._parsers[origin] = self._fetch_parser(origin)
            rp = self._parsers[origin]
        if rp is None:
            return True
        return rp.can_fetch(self.user_agent, url)

    def _fetch_parser(self, origin: str) -> Optional[RobotFileParser]:
        robots_url = f"{origin}/robots.txt"
        try:
            resp = requests.get(
                robots_url,
                timeout=self.timeout,
                headers={"User-Agent": self.user_agent},
            )
            if resp.status_code == 200:
                rp = RobotFileParser()
                rp.set_url(robots_url)
                rp.parse(resp.text.splitlines())
                return rp
            if resp.status_code in (401, 403):
                # Access restriction on robots.txt: treat conservatively as disallow
                rp = RobotFileParser()
                rp.parse(["User-agent: *", "Disallow: /"])
                return rp
        except requests.RequestException:
            return None
        return None


class SourceAdapter(ABC):
    """Contract for modular wallpaper source collectors."""

    source_id: str
    source_name: str

    def source_id_for_url(self, source_url: str) -> str:
        return self.source_id

    @abstractmethod
    def can_handle(self, source_url: str) -> bool:
        """Return True if this adapter handles `source_url`."""

    @abstractmethod
    def discover(
        self,
        source_url: str,
        session: requests.Session,
        rate_limiter: RateLimiter,
        robots: RobotsChecker,
        limit: Optional[int] = None,
    ) -> DiscoveryResult:
        """Discover wallpaper entries without altering or bypassing access restrictions."""
