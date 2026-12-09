"""Resilient streaming downloader with URL validation, safe redirects, robots check, rate limits, and size caps."""

from __future__ import annotations

import shutil
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Optional
from urllib.parse import urljoin, urlparse

import requests

from ..config.settings import IngestionConfig
from ..storage.staging import StagingManager
from .base import DiscoveredWallpaper, RateLimiter, RobotsChecker

MAX_REDIRECTS = 5


@dataclass
class DownloadOutcome:
    ok: bool
    local_path: Optional[Path] = None
    byte_size: int = 0
    error: str = ""
    reused_existing: bool = False


def validate_download_url(raw_url: str) -> tuple[bool, str]:
    parsed = urlparse(raw_url.strip())
    if parsed.scheme == "file":
        return bool(parsed.path), "file URL missing path"
    if parsed.scheme not in ("http", "https"):
        return False, f"Unsafe or unsupported URL scheme: '{parsed.scheme or 'none'}'"
    if not parsed.netloc:
        return False, f"URL missing host: '{raw_url}'"
    return True, ""


class WallpaperDownloader:
    def __init__(
        self,
        config: IngestionConfig,
        staging: StagingManager,
        rate_limiter: RateLimiter,
        robots: RobotsChecker,
    ) -> None:
        self.config = config
        self.staging = staging
        self.rate_limiter = rate_limiter
        self.robots = robots

    def download(self, item: DiscoveredWallpaper, session: Optional[requests.Session] = None) -> DownloadOutcome:
        sess = session or requests.Session()
        target_path = self.staging.original_target_path(
            item.source_id, item.category_hint, item.original_filename
        )

        # Resume / avoid repeated downloads when staged file is already complete
        if target_path.is_file() and target_path.stat().st_size > 0:
            if item.expected_bytes <= 0 or target_path.stat().st_size == item.expected_bytes:
                return DownloadOutcome(
                    ok=True,
                    local_path=target_path,
                    byte_size=target_path.stat().st_size,
                    reused_existing=True,
                )

        parsed = urlparse(item.original_url)
        if parsed.scheme == "file":
            src_file = Path(parsed.path)
            if not src_file.is_file():
                return DownloadOutcome(ok=False, error=f"Local source missing: {src_file}")
            size = src_file.stat().st_size
            if size > self.config.max_download_size_bytes:
                return DownloadOutcome(ok=False, error=f"File exceeds size limit ({size} bytes)")
            tmp = self.staging.create_secure_temp_file(target_path.parent)
            try:
                shutil.copyfile(src_file, tmp)
                self.staging.atomic_commit(tmp, target_path)
                return DownloadOutcome(ok=True, local_path=target_path, byte_size=size)
            except OSError as exc:
                tmp.unlink(missing_ok=True)
                return DownloadOutcome(ok=False, error=f"Local stage copy failed: {exc}")

        candidate_urls = [item.original_url] + [u for u in item.fallback_urls if u != item.original_url]
        last_err = "Unknown download failure"

        for initial_url in candidate_urls:
            valid_url, url_err = validate_download_url(initial_url)
            if not valid_url:
                last_err = url_err
                continue

            for attempt in range(self.config.retry_attempts):
                tmp_path = self.staging.create_secure_temp_file(target_path.parent)
                try:
                    resp, final_url, err_msg = self._open_with_safe_redirects(sess, initial_url)
                    if resp is None:
                        last_err = err_msg
                        if "HTTP 429" in err_msg or "HTTP 5" in err_msg:
                            if attempt + 1 < self.config.retry_attempts:
                                time.sleep(self.config.retry_backoff_secs * (attempt + 1))
                                continue
                        break

                    with resp:
                        cl = resp.headers.get("Content-Length")
                        if cl and cl.isdigit() and int(cl) > self.config.max_download_size_bytes:
                            last_err = f"File exceeds max_download_size_bytes ({cl} bytes)"
                            break

                        written = 0
                        with tmp_path.open("wb") as out_fh:
                            for chunk in resp.iter_content(chunk_size=65536):
                                if not chunk:
                                    continue
                                written += len(chunk)
                                if written > self.config.max_download_size_bytes:
                                    raise ValueError(
                                        f"Stream exceeded limit ({self.config.max_download_size_bytes} bytes)"
                                    )
                                out_fh.write(chunk)

                        if written == 0:
                            last_err = f"Empty response (0 bytes) from {final_url}"
                            break

                        self.staging.atomic_commit(tmp_path, target_path)
                        return DownloadOutcome(ok=True, local_path=target_path, byte_size=written)

                except (requests.RequestException, OSError, ValueError) as exc:
                    last_err = f"Download error for {initial_url}: {exc}"
                    if attempt + 1 < self.config.retry_attempts and isinstance(
                        exc, (requests.Timeout, requests.ConnectionError)
                    ):
                        time.sleep(self.config.retry_backoff_secs * (attempt + 1))
                    else:
                        break
                finally:
                    if tmp_path.exists():
                        tmp_path.unlink(missing_ok=True)

        return DownloadOutcome(ok=False, error=last_err)

    def _open_with_safe_redirects(
        self,
        sess: requests.Session,
        start_url: str,
    ) -> tuple[Optional[requests.Response], str, str]:
        current = start_url
        for _ in range(MAX_REDIRECTS + 1):
            ok, url_err = validate_download_url(current)
            if not ok:
                return None, current, url_err
            if not self.robots.is_allowed(current):
                return None, current, f"Disallowed by robots.txt: {current}"

            self.rate_limiter.wait(current)
            resp = sess.get(
                current,
                stream=True,
                allow_redirects=False,
                timeout=(15, self.config.download_timeout_secs),
            )
            if resp.status_code in (301, 302, 303, 307, 308):
                loc = resp.headers.get("Location", "")
                resp.close()
                if not loc:
                    return None, current, f"Redirect HTTP {resp.status_code} missing Location header"
                current = urljoin(current, loc)
                continue

            if resp.status_code in (401, 403):
                resp.close()
                return None, current, f"Access restricted (HTTP {resp.status_code}) for {current}"
            if resp.status_code == 404:
                resp.close()
                return None, current, f"Broken URL (HTTP 404): {current}"
            if resp.status_code >= 500 or resp.status_code == 429:
                code = resp.status_code
                resp.close()
                return None, current, f"Transient HTTP {code} for {current}"
            if resp.status_code >= 400:
                code = resp.status_code
                resp.close()
                return None, current, f"HTTP {code} for {current}"

            return resp, current, ""

        return None, current, f"Exceeded maximum redirects ({MAX_REDIRECTS}) for {start_url}"
