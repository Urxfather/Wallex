"""Secure Cloudflare Worker HTTP client supporting original + thumbnail uploads and D1 idempotency."""

from __future__ import annotations

import io
import json
import mimetypes
import random
import threading
import time
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO, Callable, List, Optional, Sequence, Tuple

import requests
from requests.adapters import HTTPAdapter

from ..config.settings import IngestionConfig
from ..processing.deduplicator import RemoteCatalogIndex
from ..storage.state_db import StagedItemRecord


class WorkerClientError(Exception):
    """Safe error raised when Cloudflare Worker requests fail (never contains tokens)."""

    def __init__(
        self,
        message: str,
        *,
        stage: str = "upload",
        category: str = "unknown",
        http_status: Optional[int] = None,
        attempts: int = 1,
    ) -> None:
        super().__init__(message)
        self.stage = stage
        self.category = category
        self.http_status = http_status
        self.attempts = attempts


class _StageError(Exception):
    """Internal structured error preserving stage, HTTP status, and retryability."""

    def __init__(
        self,
        message: str,
        *,
        stage: str,
        category: str,
        retryable: bool,
        http_status: Optional[int] = None,
        retry_after: Optional[str] = None,
        may_have_persisted: bool = False,
        ik_file_id: Optional[str] = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.stage = stage
        self.category = category
        self.retryable = retryable
        self.http_status = http_status
        self.retry_after = retry_after
        self.may_have_persisted = may_have_persisted
        self.ik_file_id = ik_file_id


class StreamingMultipartBody:
    """
    Streaming RFC 7578 multipart/form-data reader supporting multiple files
    without buffering large image payloads in memory.
    """

    def __init__(
        self,
        fields: Sequence[Tuple[str, str]],
        files: Sequence[Tuple[str, str, str, BinaryIO, int]],
    ) -> None:
        self.boundary = f"----WallexBoundary{uuid.uuid4().hex}"
        self._segments: List[Tuple[str, object, int]] = []
        total = 0

        prefix_buf = io.BytesIO()
        for name, value in fields:
            safe_name = name.replace('"', "")
            prefix_buf.write(f"--{self.boundary}\r\n".encode("utf-8"))
            prefix_buf.write(
                f'Content-Disposition: form-data; name="{safe_name}"\r\n\r\n'.encode("utf-8")
            )
            prefix_buf.write(str(value).encode("utf-8"))
            prefix_buf.write(b"\r\n")

        prefix_bytes = prefix_buf.getvalue()
        if prefix_bytes:
            self._segments.append(("bytes", io.BytesIO(prefix_bytes), len(prefix_bytes)))
            total += len(prefix_bytes)

        for field_name, filename, mime_type, file_obj, file_size in files:
            safe_field = field_name.replace('"', "")
            safe_filename = filename.replace('"', "_")
            hdr = (
                f"--{self.boundary}\r\n"
                f'Content-Disposition: form-data; name="{safe_field}"; filename="{safe_filename}"\r\n'
                f"Content-Type: {mime_type}\r\n\r\n"
            ).encode("utf-8")
            self._segments.append(("bytes", io.BytesIO(hdr), len(hdr)))
            total += len(hdr)

            self._segments.append(("file", file_obj, file_size))
            total += file_size

            crlf = b"\r\n"
            self._segments.append(("bytes", io.BytesIO(crlf), len(crlf)))
            total += len(crlf)

        closing = f"--{self.boundary}--\r\n".encode("utf-8")
        self._segments.append(("bytes", io.BytesIO(closing), len(closing)))
        total += len(closing)

        self._total_len = total
        self._seg_idx = 0
        self._seg_remaining = self._segments[0][2] if self._segments else 0

    @property
    def content_type(self) -> str:
        return f"multipart/form-data; boundary={self.boundary}"

    def __len__(self) -> int:
        return self._total_len

    def read(self, size: int = -1) -> bytes:
        if size is None or size < 0:
            size = 65536
        if size == 0 or self._seg_idx >= len(self._segments):
            return b""

        chunks: List[bytes] = []
        remaining = size
        while remaining > 0 and self._seg_idx < len(self._segments):
            _, obj, _ = self._segments[self._seg_idx]
            if self._seg_remaining <= 0:
                self._seg_idx += 1
                if self._seg_idx < len(self._segments):
                    self._seg_remaining = self._segments[self._seg_idx][2]
                continue
            take = min(remaining, self._seg_remaining)
            data = obj.read(take)  # type: ignore[attr-defined]
            if not data:
                self._seg_remaining = 0
                self._seg_idx += 1
                if self._seg_idx < len(self._segments):
                    self._seg_remaining = self._segments[self._seg_idx][2]
                continue
            chunks.append(data)
            self._seg_remaining -= len(data)
            remaining -= len(data)
        return b"".join(chunks)


@dataclass(frozen=True)
class RemoteUploadResult:
    wallpaper_id: str
    image_url: str
    thumbnail_url: str
    duplicate: bool = False
    raw_response: Optional[dict] = None


RetryCallback = Callable[[StagedItemRecord, str, int, int, str, float], None]


def _is_timeout_exception(exc: BaseException) -> bool:
    cur: Optional[BaseException] = exc
    seen = set()
    while cur is not None and id(cur) not in seen:
        seen.add(id(cur))
        if isinstance(cur, (requests.Timeout, TimeoutError)):
            return True
        text = str(cur).lower()
        if "timed out" in text or "timeout" in text:
            return True
        for arg in getattr(cur, "args", ()):
            if isinstance(arg, BaseException) and _is_timeout_exception(arg):
                return True
        cur = getattr(cur, "__cause__", None) or getattr(cur, "__context__", None)
    return False


class WallexWorkerClient:
    def __init__(
        self,
        config: IngestionConfig,
        session: Optional[requests.Session] = None,
        prefer_direct_upload: bool = False,
    ) -> None:
        self.config = config
        self.base_url, self.admin_token = config.validate_upload_credentials()
        self._injected_session = session
        self._thread_local = threading.local()
        self._prefer_direct_upload = prefer_direct_upload
        self._direct_supported: Optional[bool] = None

    def _configure_session(self, sess: requests.Session) -> requests.Session:
        sess.headers.update({"User-Agent": self.config.user_agent})
        adapter = HTTPAdapter(pool_connections=4, pool_maxsize=4)
        sess.mount("https://", adapter)
        sess.mount("http://", adapter)
        return sess

    def _session(self) -> requests.Session:
        if self._injected_session is not None:
            return self._injected_session
        sess = getattr(self._thread_local, "session", None)
        if sess is None:
            sess = self._configure_session(requests.Session())
            self._thread_local.session = sess
        return sess

    def _reset_session(self) -> None:
        if self._injected_session is not None:
            return
        sess = getattr(self._thread_local, "session", None)
        if sess is not None:
            try:
                sess.close()
            except Exception:
                pass
            self._thread_local.session = None

    def _auth_headers(self) -> dict:
        return {
            "Authorization": f"Bearer {self.admin_token}",
            "User-Agent": self.config.user_agent,
        }

    def _adaptive_upload_timeout(self, total_bytes: int) -> Tuple[int, int]:
        # Scale read/write timeout with payload size assuming a conservative 128 KB/s floor,
        # never below configured download_timeout_secs, capped at 300s.
        connect_timeout = 15
        scaled = 30 + max(0, int(total_bytes)) // (128 * 1024)
        rw_timeout = max(int(self.config.download_timeout_secs), min(300, scaled))
        return (connect_timeout, rw_timeout)

    def _backoff_delay(self, attempt: int, retry_after: Optional[str] = None) -> float:
        base = max(0.05, float(self.config.retry_backoff_secs))
        exp_delay = min(30.0, base * (2 ** attempt))
        jitter = random.uniform(0.0, 0.5 * base)
        delay = min(30.0, exp_delay + jitter)
        if retry_after:
            try:
                ra = float(retry_after.strip())
                if ra > 0:
                    delay = min(30.0, max(delay, ra))
            except ValueError:
                pass
        return delay

    def check_health(self) -> bool:
        url = f"{self.base_url}/api/health"
        try:
            resp = self._session().get(url, timeout=self.config.request_timeout_secs)
            return resp.status_code == 200
        except requests.RequestException:
            return False

    def fetch_remote_catalog_index(self, max_pages: int = 10) -> RemoteCatalogIndex:
        """Paginate public `GET /api/wallpapers` cleanly to index existing uploaded items."""
        idx = RemoteCatalogIndex()
        if not self.config.check_remote_catalog:
            return idx

        limit = 200
        for page in range(max_pages):
            offset = page * limit
            url = f"{self.base_url}/api/wallpapers"
            try:
                resp = self._session().get(
                    url,
                    params={"limit": limit, "offset": offset},
                    timeout=self.config.request_timeout_secs,
                )
                if resp.status_code != 200:
                    break
                data = resp.json()
                rows = data.get("wallpapers") if isinstance(data, dict) else data
                if not isinstance(rows, list) or not rows:
                    break
                for row in rows:
                    if isinstance(row, dict):
                        idx.add_record(row)
                if len(rows) < limit:
                    break
            except (requests.RequestException, ValueError):
                break
        return idx

    def check_duplicate_remote(self, sha256_hash: str, original_url: str) -> Optional[dict]:
        """Call optional Bearer-protected `/api/admin/check-duplicate` if Worker supports it."""
        url = f"{self.base_url}/api/admin/check-duplicate"
        try:
            resp = self._session().get(
                url,
                params={"sha256": sha256_hash, "original_url": original_url},
                headers=self._auth_headers(),
                timeout=self.config.request_timeout_secs,
            )
            if resp.status_code in (401, 403):
                raise WorkerClientError(
                    "Authentication rejected (HTTP 401/403). Check WALLEX_ADMIN_TOKEN.",
                    stage="check_duplicate",
                    category="auth_error",
                    http_status=resp.status_code,
                )
            if resp.status_code == 200:
                payload = resp.json()
                if payload.get("duplicate"):
                    return payload.get("wallpaper") or {}
        except WorkerClientError:
            raise
        except (requests.RequestException, ValueError):
            # Gracefully ignore if older Worker version does not expose check-duplicate yet
            return None
        return None

    def _parse_upload_response(self, item: StagedItemRecord, resp: requests.Response) -> RemoteUploadResult:
        safe_text = self.config.redact(resp.text.strip())
        payload = {}
        try:
            payload = resp.json()
        except ValueError:
            payload = {"raw": safe_text}

        wp = (
            payload.get("wallpaper")
            if isinstance(payload, dict) and isinstance(payload.get("wallpaper"), dict)
            else payload
        )
        wid = str((wp or {}).get("id") or item.item_id)
        img_url = str((wp or {}).get("image_url") or (wp or {}).get("url") or "")
        thm_url = str((wp or {}).get("thumbnail_url") or "")
        is_dup = bool(payload.get("duplicate", False)) if isinstance(payload, dict) else False

        return RemoteUploadResult(
            wallpaper_id=wid,
            image_url=img_url,
            thumbnail_url=thm_url,
            duplicate=is_dup,
            raw_response=payload if isinstance(payload, dict) else None,
        )

    def _reconcile_after_ambiguous_failure(self, item: StagedItemRecord) -> Optional[RemoteUploadResult]:
        """Check whether the server persisted the item despite a client timeout/connection abort."""
        try:
            existing = self.check_duplicate_remote(item.sha256_hash, item.original_url)
        except WorkerClientError:
            return None
        if not existing:
            return None
        return RemoteUploadResult(
            wallpaper_id=str(existing.get("id") or item.item_id),
            image_url=str(existing.get("image_url") or existing.get("url") or ""),
            thumbnail_url=str(existing.get("thumbnail_url") or ""),
            duplicate=True,
            raw_response={"ok": True, "duplicate": True, "wallpaper": existing, "reconciled": True},
        )

    def _classify_request_exception(self, exc: requests.RequestException, stage: str) -> _StageError:
        safe = self.config.redact(str(exc))
        if _is_timeout_exception(exc):
            return _StageError(
                safe,
                stage=stage,
                category="timeout",
                retryable=True,
                may_have_persisted=True,
            )
        if isinstance(exc, requests.ConnectionError):
            return _StageError(
                safe,
                stage=stage,
                category="connection_aborted",
                retryable=True,
                may_have_persisted=True,
            )
        return _StageError(
            safe,
            stage=stage,
            category="network_error",
            retryable=True,
            may_have_persisted=True,
        )

    def _upload_direct_imagekit(
        self,
        item: StagedItemRecord,
        orig_path: Path,
        collection: str,
        cached_file_id: Optional[str] = None,
        force_close: bool = False,
    ) -> Tuple[Optional[RemoteUploadResult], Optional[str]]:
        """
        Try fast direct upload (`POST /api/admin/upload-auth` -> ImageKit -> `POST /api/admin/upload-finalize`).
        Returns `(None, None)` ONLY if the Worker does not expose `upload-auth` (HTTP 404/405), allowing fallback.
        """
        file_id = cached_file_id

        if not file_id:
            auth_url = f"{self.base_url}/api/admin/upload-auth"
            file_size = orig_path.stat().st_size
            try:
                auth_resp = self._session().post(
                    auth_url,
                    json={
                        "sha256_hash": item.sha256_hash,
                        "file_size_bytes": file_size,
                    },
                    headers={**self._auth_headers(), "Content-Type": "application/json"},
                    timeout=self.config.request_timeout_secs,
                )
            except requests.RequestException as exc:
                raise self._classify_request_exception(exc, "upload_auth") from exc

            if auth_resp.status_code in (404, 405, 501):
                return None, None
            if auth_resp.status_code in (401, 403):
                raise _StageError(
                    "Authentication failed. Check WALLEX_ADMIN_TOKEN.",
                    stage="upload_auth",
                    category="auth_error",
                    retryable=False,
                    http_status=auth_resp.status_code,
                )
            if auth_resp.status_code == 429 or auth_resp.status_code >= 500:
                cat = "rate_limited" if auth_resp.status_code == 429 else "server_error"
                raise _StageError(
                    self.config.redact(auth_resp.text.strip()) or f"HTTP {auth_resp.status_code}",
                    stage="upload_auth",
                    category=cat,
                    retryable=True,
                    http_status=auth_resp.status_code,
                    retry_after=auth_resp.headers.get("Retry-After"),
                )
            if not (200 <= auth_resp.status_code < 300):
                raise _StageError(
                    self.config.redact(auth_resp.text.strip()) or f"HTTP {auth_resp.status_code}",
                    stage="upload_auth",
                    category="validation_error",
                    retryable=False,
                    http_status=auth_resp.status_code,
                )

            auth_data = auth_resp.json()
            if auth_data.get("duplicate"):
                return self._parse_upload_response(item, auth_resp), None
            if (
                not isinstance(auth_data, dict)
                or not auth_data.get("public_key")
                or not auth_data.get("signature")
                or not auth_data.get("token")
            ):
                return None, None

            upload_url = str(auth_data.get("upload_url") or "https://upload.imagekit.io/api/v1/files/upload")
            ik_fields = [
                ("fileName", orig_path.name),
                ("publicKey", str(auth_data["public_key"])),
                ("signature", str(auth_data["signature"])),
                ("expire", str(auth_data["expire"])),
                ("token", str(auth_data["token"])),
                ("folder", str(auth_data.get("folder") or "/wallex/wallpapers")),
                ("useUniqueFileName", "true" if auth_data.get("use_unique_file_name", True) else "false"),
            ]
            timeout = self._adaptive_upload_timeout(file_size)
            try:
                with orig_path.open("rb") as orig_fh:
                    stream = StreamingMultipartBody(
                        fields=ik_fields,
                        files=[("file", orig_path.name, item.mime_type or "application/octet-stream", orig_fh, file_size)],
                    )
                    ik_headers = {
                        "Content-Type": stream.content_type,
                        "Content-Length": str(len(stream)),
                        "User-Agent": self.config.user_agent,
                    }
                    if force_close or file_size > 1024 * 1024:
                        ik_headers["Connection"] = "close"
                    ik_resp = self._session().post(
                        upload_url,
                        data=stream,
                        headers=ik_headers,
                        timeout=timeout,
                    )
            except requests.RequestException as exc:
                raise self._classify_request_exception(exc, "imagekit_upload") from exc

            if ik_resp.status_code == 429 or ik_resp.status_code >= 500:
                cat = "rate_limited" if ik_resp.status_code == 429 else "server_error"
                raise _StageError(
                    self.config.redact(ik_resp.text.strip()) or f"ImageKit HTTP {ik_resp.status_code}",
                    stage="imagekit_upload",
                    category=cat,
                    retryable=True,
                    http_status=ik_resp.status_code,
                    retry_after=ik_resp.headers.get("Retry-After"),
                )
            if not (200 <= ik_resp.status_code < 300):
                raise _StageError(
                    self.config.redact(ik_resp.text.strip()) or f"ImageKit HTTP {ik_resp.status_code}",
                    stage="imagekit_upload",
                    category="validation_error",
                    retryable=False,
                    http_status=ik_resp.status_code,
                )

            ik_json = ik_resp.json()
            file_id = str(ik_json.get("fileId") or "").strip()
            if not file_id:
                raise _StageError(
                    "ImageKit direct upload succeeded without fileId",
                    stage="imagekit_upload",
                    category="server_error",
                    retryable=False,
                    http_status=ik_resp.status_code,
                )

        thumb_file_id: Optional[str] = None
        if thumb_path is not None and thumb_path.is_file():
            try:
                t_size = thumb_path.stat().st_size
                t_mime = mimetypes.guess_type(thumb_path.name)[0] or "image/webp"
                t_auth = self._session().post(
                    f"{self.base_url}/api/admin/upload-auth",
                    json={"folder": "/wallex/thumbnails", "file_size_bytes": t_size},
                    headers={**self._auth_headers(), "Content-Type": "application/json"},
                    timeout=self.config.request_timeout_secs,
                )
                if 200 <= t_auth.status_code < 300:
                    td = t_auth.json()
                    if isinstance(td, dict) and td.get("public_key") and td.get("signature") and td.get("token"):
                        t_fields = [
                            ("fileName", thumb_path.name),
                            ("publicKey", str(td["public_key"])),
                            ("signature", str(td["signature"])),
                            ("expire", str(td["expire"])),
                            ("token", str(td["token"])),
                            ("folder", str(td.get("folder") or "/wallex/thumbnails")),
                            ("useUniqueFileName", "true"),
                        ]
                        with thumb_path.open("rb") as tfh:
                            t_stream = StreamingMultipartBody(
                                fields=t_fields,
                                files=[("file", thumb_path.name, t_mime, tfh, t_size)],
                            )
                            t_up = self._session().post(
                                str(td.get("upload_url") or "https://upload.imagekit.io/api/v1/files/upload"),
                                data=t_stream,
                                headers={
                                    "Content-Type": t_stream.content_type,
                                    "Content-Length": str(len(t_stream)),
                                    "User-Agent": self.config.user_agent,
                                },
                                timeout=self._adaptive_upload_timeout(t_size),
                            )
                        if 200 <= t_up.status_code < 300:
                            thumb_file_id = str(t_up.json().get("fileId") or "").strip() or None
            except Exception:
                thumb_file_id = None

        fin_url = f"{self.base_url}/api/admin/upload-finalize"
        fin_payload = {
            "file_id": file_id,
            "title": item.title or item.original_filename,
            "description": item.description,
            "source_name": item.source_name,
            "source_url": item.source_url,
            "original_url": item.original_url,
            "category_slug": item.ai_category_slug or "other",
            "collection": collection,
            "tags": list(item.tags),
            "sha256_hash": item.sha256_hash,
            "phash_hex": item.phash_hex,
            "license_status": item.license_status,
            "ai_model_name": item.ai_model_name,
            "ai_model_version": item.ai_model_version,
            "ai_confidence": item.ai_confidence,
            "needs_review": item.needs_review,
        }
        if thumb_file_id:
            fin_payload["thumbnail_file_id"] = thumb_file_id
        try:
            fin_resp = self._session().post(
                fin_url,
                json=fin_payload,
                headers={**self._auth_headers(), "Content-Type": "application/json"},
                timeout=self.config.request_timeout_secs,
            )
        except requests.RequestException as exc:
            err = self._classify_request_exception(exc, "upload_finalize")
            err.ik_file_id = file_id
            raise err from exc

        if fin_resp.status_code in (401, 403):
            raise _StageError(
                "Authentication failed. Check WALLEX_ADMIN_TOKEN.",
                stage="upload_finalize",
                category="auth_error",
                retryable=False,
                http_status=fin_resp.status_code,
                ik_file_id=file_id,
            )
        if fin_resp.status_code == 429 or fin_resp.status_code >= 500:
            cat = "rate_limited" if fin_resp.status_code == 429 else "server_error"
            raise _StageError(
                self.config.redact(fin_resp.text.strip()) or f"HTTP {fin_resp.status_code}",
                stage="upload_finalize",
                category=cat,
                retryable=True,
                http_status=fin_resp.status_code,
                retry_after=fin_resp.headers.get("Retry-After"),
                may_have_persisted=True,
                ik_file_id=file_id,
            )
        if not (200 <= fin_resp.status_code < 300):
            raise _StageError(
                self.config.redact(fin_resp.text.strip()) or f"HTTP {fin_resp.status_code}",
                stage="upload_finalize",
                category="validation_error",
                retryable=False,
                http_status=fin_resp.status_code,
            )
        return self._parse_upload_response(item, fin_resp), file_id

    def _upload_via_worker_multipart(
        self,
        item: StagedItemRecord,
        orig_path: Path,
        thumb_path: Optional[Path],
        fields: Sequence[Tuple[str, str]],
        force_close: bool = False,
    ) -> RemoteUploadResult:
        endpoint = f"{self.base_url}/api/admin/upload"
        orig_size = orig_path.stat().st_size
        has_thumb = bool(thumb_path and thumb_path.is_file())
        thumb_size = thumb_path.stat().st_size if (has_thumb and thumb_path is not None) else 0
        total_size = orig_size + thumb_size
        timeout = self._adaptive_upload_timeout(total_size)

        try:
            with orig_path.open("rb") as orig_fh:
                if has_thumb and thumb_path is not None:
                    thumb_mime = mimetypes.guess_type(thumb_path.name)[0] or "image/webp"
                    with thumb_path.open("rb") as thumb_fh:
                        stream = StreamingMultipartBody(
                            fields=fields,
                            files=[
                                ("file", orig_path.name, item.mime_type or "application/octet-stream", orig_fh, orig_size),
                                ("thumbnail", thumb_path.name, thumb_mime, thumb_fh, thumb_size),
                            ],
                        )
                        headers = {
                            **self._auth_headers(),
                            "Content-Type": stream.content_type,
                            "Content-Length": str(len(stream)),
                        }
                        if force_close or total_size > 1024 * 1024:
                            headers["Connection"] = "close"
                        resp = self._session().post(
                            endpoint,
                            data=stream,
                            headers=headers,
                            timeout=timeout,
                        )
                else:
                    stream = StreamingMultipartBody(
                        fields=fields,
                        files=[
                            ("file", orig_path.name, item.mime_type or "application/octet-stream", orig_fh, orig_size),
                        ],
                    )
                    headers = {
                        **self._auth_headers(),
                        "Content-Type": stream.content_type,
                        "Content-Length": str(len(stream)),
                    }
                    if force_close or total_size > 1024 * 1024:
                        headers["Connection"] = "close"
                    resp = self._session().post(
                        endpoint,
                        data=stream,
                        headers=headers,
                        timeout=timeout,
                    )
        except requests.RequestException as exc:
            raise self._classify_request_exception(exc, "worker_upload") from exc

        safe_text = self.config.redact(resp.text.strip())
        if resp.status_code in (401, 403):
            raise _StageError(
                "Authentication failed. Check WALLEX_ADMIN_TOKEN in .env.",
                stage="worker_upload",
                category="auth_error",
                retryable=False,
                http_status=resp.status_code,
            )
        if resp.status_code == 429 or resp.status_code >= 500:
            cat = "rate_limited" if resp.status_code == 429 else "server_error"
            raise _StageError(
                safe_text or f"HTTP {resp.status_code}",
                stage="worker_upload",
                category=cat,
                retryable=True,
                http_status=resp.status_code,
                retry_after=resp.headers.get("Retry-After"),
                may_have_persisted=(resp.status_code >= 500),
            )
        if not (200 <= resp.status_code < 300):
            raise _StageError(
                safe_text or f"HTTP {resp.status_code}",
                stage="worker_upload",
                category="validation_error",
                retryable=False,
                http_status=resp.status_code,
            )
        return self._parse_upload_response(item, resp)

    def upload_item(
        self,
        item: StagedItemRecord,
        collection: str = "community",
        on_retry: Optional[RetryCallback] = None,
    ) -> RemoteUploadResult:
        """
        Upload original wallpaper cleanly via direct ImageKit auth+finalize flow when available,
        falling back to POST /api/admin/upload if targeting an older server/mock.
        Retries transient errors with exponential backoff, jitter, fresh socket reset,
        and SHA-256 idempotency reconciliation.
        """
        orig_path = Path(item.local_original_path)
        if not orig_path.is_file():
            raise WorkerClientError(
                f"[{item.original_filename or item.item_id}] Staged original file missing: {orig_path}",
                stage="local_file",
                category="local_file_error",
                attempts=1,
            )

        thumb_path = Path(item.local_thumbnail_path) if item.local_thumbnail_path else None
        norm_collection = (
            collection.strip().lower()
            if collection.strip().lower() in ("community", "curated")
            else "community"
        )

        fields = [
            ("title", item.title or item.original_filename),
            ("description", item.description),
            ("source_name", item.source_name),
            ("source_url", item.source_url),
            ("original_url", item.original_url),
            ("category_slug", item.ai_category_slug or "other"),
            ("collection", norm_collection),
            ("tags", json.dumps(item.tags)),
            ("width", str(item.width)),
            ("height", str(item.height)),
            ("format", item.format_name),
            ("file_size_bytes", str(item.file_size_bytes)),
            ("sha256_hash", item.sha256_hash),
            ("phash_hex", item.phash_hex),
            ("license_status", item.license_status),
            ("ai_model_name", item.ai_model_name),
            ("ai_model_version", item.ai_model_version),
            ("ai_confidence", f"{item.ai_confidence:.4f}"),
            ("needs_review", "1" if item.needs_review else "0"),
            ("target_folder", "/wallex/wallpapers/"),
            ("thumbnail_folder", "/wallex/thumbnails/"),
        ]

        max_attempts = max(1, int(self.config.retry_attempts))
        label = item.title or item.original_filename or item.item_id
        last_err: Optional[_StageError] = None
        cached_ik_file_id: Optional[str] = None
        needs_reconcile = False

        for attempt in range(max_attempts):
            if needs_reconcile:
                reconciled = self._reconcile_after_ambiguous_failure(item)
                if reconciled is not None:
                    return reconciled
                needs_reconcile = False

            force_close = attempt > 0
            try:
                if self._prefer_direct_upload and self._direct_supported is not False:
                    direct_res, file_id = self._upload_direct_imagekit(
                        item,
                        orig_path,
                        norm_collection,
                        cached_file_id=cached_ik_file_id,
                        force_close=force_close,
                    )
                    if file_id:
                        cached_ik_file_id = file_id
                    if direct_res is not None:
                        self._direct_supported = True
                        return direct_res
                    self._direct_supported = False

                return self._upload_via_worker_multipart(
                    item,
                    orig_path,
                    thumb_path,
                    fields,
                    force_close=force_close,
                )

            except _StageError as err:
                last_err = err
                if err.ik_file_id:
                    cached_ik_file_id = err.ik_file_id
                if err.category in ("timeout", "connection_aborted", "network_error"):
                    self._reset_session()
                if err.may_have_persisted:
                    needs_reconcile = True

                if not err.retryable or (attempt + 1 >= max_attempts):
                    break

                delay = self._backoff_delay(attempt, err.retry_after)
                if on_retry is not None:
                    try:
                        on_retry(item, err.stage, attempt + 1, max_attempts, err.category, delay)
                    except Exception:
                        pass
                time.sleep(delay)

        assert last_err is not None
        status_str = str(last_err.http_status) if last_err.http_status is not None else "none"
        msg = (
            f"[{label}] Upload failed at stage '{last_err.stage}' "
            f"({last_err.category}, HTTP {status_str}) after {attempt + 1} attempt(s): "
            f"{self.config.redact(last_err.message)}"
        )
        raise WorkerClientError(
            msg,
            stage=last_err.stage,
            category=last_err.category,
            http_status=last_err.http_status,
            attempts=attempt + 1,
        )
