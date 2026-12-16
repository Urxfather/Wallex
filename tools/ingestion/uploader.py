#!/usr/bin/env python3
"""
Wallex Wallpaper Ingestion Engine — Phase 1: Secure Wallpaper Uploader

Uploads a local wallpaper image to the Wallex Cloudflare Worker endpoint
(POST /api/admin/upload) using multipart/form-data and Bearer authentication.

Security guarantees:
- Credentials are read strictly from environment variables / local .env file.
- WALLEX_ADMIN_TOKEN is never printed, logged, or exposed in error output.
- No ImageKit private keys are used here; those remain on the Cloudflare Worker.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import io
import json
import os
import sys
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO, Callable, Dict, List, Optional, Tuple

import requests
from dotenv import load_dotenv
from PIL import Image, ImageOps, UnidentifiedImageError

VALID_CATEGORIES: Tuple[str, ...] = (
    "landscape",
    "abstract",
    "nature",
    "minimal",
    "space",
    "dark",
    "anime",
    "architecture",
    "aerial",
    "cars",
    "illustration",
    "tech",
    "other",
)

FORMAT_MIME_MAP: Dict[str, str] = {
    "JPEG": "image/jpeg",
    "PNG": "image/png",
    "WEBP": "image/webp",
    "BMP": "image/bmp",
    "GIF": "image/gif",
    "TIFF": "image/tiff",
    "AVIF": "image/avif",
}

DEFAULT_TIMEOUT_SECS = (15, 120)


class UploaderError(Exception):
    """Base error for user-facing uploader failures."""


@dataclass(frozen=True)
class ImageInfo:
    path: Path
    format_name: str
    mime_type: str
    width: int
    height: int
    size_bytes: int


@dataclass(frozen=True)
class UploadPayload:
    image: ImageInfo
    title: str
    source_name: str
    source_url: str
    original_url: str
    category_slug: str
    tags: List[str]
    thumbnail_path: Optional[Path] = None


def load_environment() -> None:
    """
    Load variables from .env without overriding already-set environment variables.
    Checks current working directory, tools/ingestion/.env, and repository root .env.
    """
    script_dir = Path(__file__).resolve().parent
    repo_root = script_dir.parent.parent
    candidates = [
        Path.cwd() / ".env",
        script_dir / ".env",
        repo_root / ".env",
    ]
    seen = set()
    for candidate in candidates:
        resolved = candidate.resolve()
        if resolved in seen:
            continue
        seen.add(resolved)
        if resolved.is_file():
            load_dotenv(dotenv_path=resolved, override=False)


def resolve_endpoint(api_url: str) -> str:
    """Build the exact POST /api/admin/upload URL from WALLEX_API_URL."""
    base = api_url.strip().rstrip("/")
    if not base.startswith(("https://", "http://")):
        raise UploaderError(
            "WALLEX_API_URL must start with https:// or http:// (check your .env file)."
        )
    if base.endswith("/api/admin/upload"):
        return base
    return f"{base}/api/admin/upload"


def load_config_from_env() -> Tuple[str, str]:
    """Read and validate WALLEX_API_URL and WALLEX_ADMIN_TOKEN from environment."""
    load_environment()
    api_url = os.environ.get("WALLEX_API_URL", "").strip()
    admin_token = os.environ.get("WALLEX_ADMIN_TOKEN", "").strip()

    if not api_url or "your-wallex-worker.example" in api_url:
        raise UploaderError(
            "WALLEX_API_URL is missing or still set to the placeholder value.\n"
            "Copy .env.example to .env and set WALLEX_API_URL to your Cloudflare Worker URL."
        )

    if not admin_token or admin_token == "replace-with-your-admin-token":
        raise UploaderError(
            "WALLEX_ADMIN_TOKEN is missing or still set to the placeholder value.\n"
            "Set WALLEX_ADMIN_TOKEN in your local .env file."
        )

    return resolve_endpoint(api_url), admin_token


def redact_secret(text: str, secret: str) -> str:
    """Ensure the admin token can never appear in any output or error string."""
    if secret and secret in text:
        return text.replace(secret, "[REDACTED]")
    return text


def clean_user_path(raw_path: str) -> Path:
    """Normalize terminal/drag-and-drop paths (strip surrounding quotes and expand ~)."""
    cleaned = raw_path.strip()
    if len(cleaned) >= 2 and cleaned[0] == cleaned[-1] and cleaned[0] in ("'", '"'):
        cleaned = cleaned[1:-1]
    return Path(cleaned).expanduser()


def validate_image_file(path: Path) -> ImageInfo:
    """Verify the file exists, is readable, and is a valid image supported for upload."""
    if not path.exists():
        raise UploaderError(f"Image file not found: {path}")
    if not path.is_file():
        raise UploaderError(f"Path is not a file: {path}")

    size_bytes = path.stat().st_size
    if size_bytes <= 0:
        raise UploaderError(f"Image file is empty (0 bytes): {path}")

    try:
        with Image.open(path) as img:
            img.verify()
        with Image.open(path) as img:
            fmt = (img.format or "").upper()
            width, height = img.size
    except (UnidentifiedImageError, OSError, SyntaxError, ValueError) as exc:
        raise UploaderError(f"Invalid or unsupported image file '{path.name}': {exc}") from exc

    if width <= 0 or height <= 0:
        raise UploaderError(f"Image has invalid dimensions ({width}x{height}): {path.name}")

    mime_type = FORMAT_MIME_MAP.get(fmt)
    if not mime_type:
        raise UploaderError(
            f"Unsupported image format '{fmt or 'unknown'}'. "
            f"Supported formats: {', '.join(FORMAT_MIME_MAP.keys())}"
        )

    return ImageInfo(
        path=path.resolve(),
        format_name=fmt,
        mime_type=mime_type,
        width=width,
        height=height,
        size_bytes=size_bytes,
    )


def parse_tags(raw_tags: str) -> List[str]:
    """
    Parse tags from either a JSON array string (e.g. '["sunset","4k"]')
    or a comma-separated list (e.g. 'sunset, mountain, 4k').
    """
    stripped = raw_tags.strip()
    if not stripped:
        return []

    if stripped.startswith("["):
        try:
            parsed = json.loads(stripped)
        except json.JSONDecodeError as exc:
            raise UploaderError(f"Invalid JSON array for tags: {exc}") from exc
        if not isinstance(parsed, list):
            raise UploaderError("Tags JSON value must be an array, e.g. [\"sunset\", \"4k\"].")
        items = [str(item).strip() for item in parsed if str(item).strip()]
    else:
        items = [part.strip() for part in stripped.split(",") if part.strip()]

    # Preserve order while removing case-insensitive duplicates
    deduped: List[str] = []
    seen = set()
    for tag in items:
        key = tag.lower()
        if key not in seen:
            seen.add(key)
            deduped.append(tag)
    return deduped


def default_title_from_path(path: Path) -> str:
    stem = path.stem.replace("_", " ").replace("-", " ").strip()
    return " ".join(word.capitalize() for word in stem.split()) or "Untitled Wallpaper"


def format_bytes(num_bytes: int) -> str:
    units = ("B", "KB", "MB", "GB")
    val = float(num_bytes)
    for unit in units:
        if val < 1024.0 or unit == units[-1]:
            return f"{val:.1f} {unit}" if unit != "B" else f"{int(val)} B"
        val /= 1024.0
    return f"{num_bytes} B"


class MultipartProgressStream:
    """
    Streaming RFC 7578 multipart/form-data reader that reports exact byte progress
    without loading the entire image file into memory.
    """

    def __init__(
        self,
        fields: List[Tuple[str, str]],
        file_field: str,
        filename: str,
        mime_type: str,
        file_obj: BinaryIO,
        file_size: int,
        progress_cb: Optional[Callable[[int, int], None]] = None,
        extra_files: Optional[List[Tuple[str, str, str, bytes]]] = None,
    ) -> None:
        self.boundary = f"----WallexBoundary{uuid.uuid4().hex}"
        self._file_obj = file_obj
        self._progress_cb = progress_cb

        prefix_buf = io.BytesIO()
        for name, value in fields:
            safe_name = name.replace('"', "")
            prefix_buf.write(f"--{self.boundary}\r\n".encode("utf-8"))
            prefix_buf.write(
                f'Content-Disposition: form-data; name="{safe_name}"\r\n\r\n'.encode("utf-8")
            )
            prefix_buf.write(value.encode("utf-8"))
            prefix_buf.write(b"\r\n")

        for extra_field, extra_filename, extra_mime, extra_bytes in (extra_files or []):
            safe_ef = extra_field.replace('"', "")
            safe_efn = extra_filename.replace('"', "_")
            prefix_buf.write(f"--{self.boundary}\r\n".encode("utf-8"))
            prefix_buf.write(
                f'Content-Disposition: form-data; name="{safe_ef}"; filename="{safe_efn}"\r\n'.encode("utf-8")
            )
            prefix_buf.write(f"Content-Type: {extra_mime}\r\n\r\n".encode("utf-8"))
            prefix_buf.write(extra_bytes)
            prefix_buf.write(b"\r\n")

        safe_filename = filename.replace('"', "_")
        prefix_buf.write(f"--{self.boundary}\r\n".encode("utf-8"))
        prefix_buf.write(
            f'Content-Disposition: form-data; name="{file_field}"; filename="{safe_filename}"\r\n'.encode(
                "utf-8"
            )
        )
        prefix_buf.write(f"Content-Type: {mime_type}\r\n\r\n".encode("utf-8"))

        self._prefix = prefix_buf.getvalue()
        self._suffix = f"\r\n--{self.boundary}--\r\n".encode("utf-8")

        self._total_len = len(self._prefix) + file_size + len(self._suffix)
        self._prefix_pos = 0
        self._file_remaining = file_size
        self._suffix_pos = 0
        self._bytes_sent = 0

    @property
    def content_type(self) -> str:
        return f"multipart/form-data; boundary={self.boundary}"

    def __len__(self) -> int:
        return self._total_len

    def read(self, size: int = -1) -> bytes:
        if size is None or size < 0:
            size = 65536
        if size == 0:
            return b""

        chunks: List[bytes] = []
        remaining = size

        if self._prefix_pos < len(self._prefix) and remaining > 0:
            take = min(remaining, len(self._prefix) - self._prefix_pos)
            chunks.append(self._prefix[self._prefix_pos : self._prefix_pos + take])
            self._prefix_pos += take
            remaining -= take

        if self._prefix_pos >= len(self._prefix) and self._file_remaining > 0 and remaining > 0:
            to_read = min(remaining, self._file_remaining)
            data = self._file_obj.read(to_read)
            if data:
                chunks.append(data)
                self._file_remaining -= len(data)
                remaining -= len(data)
            else:
                self._file_remaining = 0

        if (
            self._prefix_pos >= len(self._prefix)
            and self._file_remaining == 0
            and self._suffix_pos < len(self._suffix)
            and remaining > 0
        ):
            take = min(remaining, len(self._suffix) - self._suffix_pos)
            chunks.append(self._suffix[self._suffix_pos : self._suffix_pos + take])
            self._suffix_pos += take

        out = b"".join(chunks)
        if out and self._progress_cb is not None:
            self._bytes_sent += len(out)
            self._progress_cb(self._bytes_sent, self._total_len)
        return out


def render_terminal_progress(sent: int, total: int, width: int = 28) -> None:
    if total <= 0:
        return
    ratio = min(1.0, max(0.0, sent / total))
    filled = int(width * ratio)
    bar = "#" * filled + "-" * (width - filled)
    pct = int(ratio * 100)
    line = f"\rUploading: [{bar}] {pct:3d}% ({format_bytes(sent)} / {format_bytes(total)})"
    sys.stdout.write(line)
    sys.stdout.flush()


def generate_static_thumbnail_bytes(
    image_path: Path,
    custom_thumb: Optional[Path] = None,
    max_edge: int = 640,
) -> Tuple[bytes, str, str]:
    """Generate or validate an EXIF-corrected aspect-ratio-preserving thumbnail for upload."""
    src = custom_thumb if custom_thumb is not None else image_path
    if not src.is_file():
        raise UploaderError(f"Thumbnail source file not found: {src}")
    try:
        with Image.open(src) as img:
            upright = ImageOps.exif_transpose(img)
            if upright.width <= 0 or upright.height <= 0:
                raise UploaderError(f"Thumbnail image has invalid dimensions: {src.name}")
            if upright.mode not in ("RGB", "RGBA"):
                upright = upright.convert("RGB")
            elif upright.mode == "RGBA":
                # Composite transparency cleanly when encoding JPEG/WebP
                bg = Image.new("RGBA", upright.size, (18, 18, 22, 255))
                bg.alpha_composite(upright)
                upright = bg.convert("RGB")
            upright.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
            buf = io.BytesIO()
            upright.save(buf, format="JPEG", quality=88, optimize=True)
            data = buf.getvalue()
            if not data:
                raise UploaderError("Generated thumbnail encoded to 0 bytes.")
            return data, f"{image_path.stem}_thumb.jpg", "image/jpeg"
    except UploaderError:
        raise
    except (UnidentifiedImageError, OSError, ValueError) as exc:
        raise UploaderError(f"Failed creating thumbnail from '{src.name}': {exc}") from exc


def upload_wallpaper(
    endpoint: str,
    admin_token: str,
    payload: UploadPayload,
    show_progress: bool = True,
    timeout: Tuple[int, int] = DEFAULT_TIMEOUT_SECS,
) -> Dict[str, object]:
    """Send multipart/form-data POST request to /api/admin/upload."""
    thumb_bytes, thumb_name, thumb_mime = generate_static_thumbnail_bytes(
        payload.image.path,
        custom_thumb=payload.thumbnail_path,
    )
    fields = [
        ("title", payload.title),
        ("source_name", payload.source_name),
        ("source_url", payload.source_url),
        ("original_url", payload.original_url),
        ("category_slug", payload.category_slug),
        ("tags", json.dumps(payload.tags)),
    ]

    progress_fn = render_terminal_progress if show_progress else None

    try:
        with payload.image.path.open("rb") as fh:
            stream = MultipartProgressStream(
                fields=fields,
                file_field="file",
                filename=payload.image.path.name,
                mime_type=payload.image.mime_type,
                file_obj=fh,
                file_size=payload.image.size_bytes,
                progress_cb=progress_fn,
                extra_files=[("thumbnail", thumb_name, thumb_mime, thumb_bytes)],
            )
            headers = {
                "Authorization": f"Bearer {admin_token}",
                "Content-Type": stream.content_type,
                "Content-Length": str(len(stream)),
                "User-Agent": "WallexIngestionUploader/1.0",
            }
            response = requests.post(
                endpoint,
                data=stream,
                headers=headers,
                timeout=timeout,
            )
    except requests.exceptions.Timeout as exc:
        raise UploaderError(
            "Upload timed out while waiting for the Cloudflare Worker. Please try again."
        ) from exc
    except requests.exceptions.SSLError as exc:
        raise UploaderError(
            f"TLS/SSL connection error: {redact_secret(str(exc), admin_token)}"
        ) from exc
    except requests.exceptions.ConnectionError as exc:
        raise UploaderError(
            "Network connection failed. Check your internet connection and WALLEX_API_URL."
        ) from exc
    except requests.exceptions.RequestException as exc:
        raise UploaderError(
            f"Network request failed: {redact_secret(str(exc), admin_token)}"
        ) from exc
    finally:
        if show_progress:
            sys.stdout.write("\n")
            sys.stdout.flush()

    status = response.status_code
    raw_body = redact_secret(response.text.strip(), admin_token)

    parsed_body: object
    try:
        parsed_body = response.json()
    except ValueError:
        parsed_body = raw_body

    if status in (401, 403):
        raise UploaderError(
            f"Authentication failed (HTTP {status}). Verify WALLEX_ADMIN_TOKEN in your .env file."
        )
    if 400 <= status < 500:
        raise UploaderError(f"Upload rejected (HTTP {status}): {raw_body or 'Bad Request'}")
    if status >= 500:
        raise UploaderError(
            f"Server error from Cloudflare Worker (HTTP {status}): {raw_body or 'Internal Server Error'}"
        )

    return {
        "status_code": status,
        "body": parsed_body,
    }


def prompt_text(label: str, default: str = "", required: bool = False) -> str:
    while True:
        suffix = f" [{default}]" if default else ""
        value = input(f"{label}{suffix}: ").strip()
        if not value and default:
            return default
        if value:
            return value
        if not required:
            return ""
        print("  This field is required. Please enter a value.")


def prompt_category(default_slug: str = "landscape") -> str:
    print("\nAvailable categories:")
    for idx, slug in enumerate(VALID_CATEGORIES, start=1):
        print(f"  {idx:2d}. {slug}")
    while True:
        choice = input(f"Category slug or number [{default_slug}]: ").strip()
        if not choice:
            return default_slug
        if choice.isdigit():
            num = int(choice)
            if 1 <= num <= len(VALID_CATEGORIES):
                return VALID_CATEGORIES[num - 1]
            print(f"  Please choose a number between 1 and {len(VALID_CATEGORIES)}.")
            continue
        return choice.lower()


def collect_interactive_payload(initial_file: Optional[str] = None) -> UploadPayload:
    print("=== Wallex Secure Wallpaper Uploader ===\n")

    while True:
        raw_path = initial_file or input("Path to wallpaper image (you can drag & drop here): ")
        initial_file = None
        try:
            img_info = validate_image_file(clean_user_path(raw_path))
            break
        except UploaderError as exc:
            print(f"Error: {exc}\n")

    print(
        f"  Verified {img_info.format_name} image: {img_info.width}x{img_info.height} "
        f"({format_bytes(img_info.size_bytes)}, {img_info.mime_type})"
    )

    title = prompt_text("Wallpaper title", default=default_title_from_path(img_info.path), required=True)
    category_slug = prompt_category("landscape")
    raw_tags = prompt_text("Tags (comma-separated, e.g. sunset, mountain, 4k)", default="")
    tags = parse_tags(raw_tags)
    source_name = prompt_text("Source name", default="Local Upload", required=True)
    source_url = prompt_text("Source page URL (optional)", default="")
    original_url = prompt_text("Original image URL (optional)", default="")

    return UploadPayload(
        image=img_info,
        title=title,
        source_name=source_name,
        source_url=source_url,
        original_url=original_url,
        category_slug=category_slug,
        tags=tags,
    )


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Wallex Phase 1: Upload a local wallpaper image to POST /api/admin/upload."
    )
    source_group = parser.add_mutually_exclusive_group()
    source_group.add_argument("-f", "--file", help="Path to one local wallpaper image")
    source_group.add_argument("-d", "--directory", help="Upload image files from a local folder (recursively)")
    parser.add_argument("-t", "--title", help="Wallpaper title (defaults to filename)")
    parser.add_argument(
        "-c",
        "--category",
        dest="category_slug",
        help=f"Category slug (e.g. {', '.join(VALID_CATEGORIES[:6])}, ...)",
    )
    parser.add_argument(
        "--tags",
        default=None,
        help="Comma-separated tags or JSON array (e.g. 'sunset,4k' or '[\"sunset\",\"4k\"]')",
    )
    parser.add_argument("--source-name", default=None, help="Source attribution name")
    parser.add_argument("--source-url", default="", help="Attribution source page URL")
    parser.add_argument("--original-url", default="", help="Original upstream image URL")
    parser.add_argument("--thumbnail", default=None, help="Optional custom thumbnail image path")
    parser.add_argument("--workers", type=int, default=3, help="Parallel uploads for --directory (default: 3)")
    parser.add_argument("--dry-run", action="store_true", help="List files and chosen categories without uploading")
    parser.add_argument(
        "-y",
        "--yes",
        action="store_true",
        help="Skip confirmation prompt before uploading",
    )
    parser.add_argument(
        "--interactive",
        action="store_true",
        help="Run guided interactive mode",
    )
    return parser


def collect_directory_payloads(directory: Path, default_category: str, source_name: str) -> Tuple[List[UploadPayload], List[str]]:
    """Validate images in a directory; a matching category subfolder sets each image's category."""
    if not directory.is_dir():
        raise UploaderError(f"Folder not found: {directory}")
    image_exts = {".jpg", ".jpeg", ".png", ".webp", ".bmp", ".gif", ".tif", ".tiff", ".avif"}
    payloads: List[UploadPayload] = []
    skipped: List[str] = []
    seen_hashes = set()
    for path in sorted(p for p in directory.rglob("*") if p.is_file() and p.suffix.lower() in image_exts):
        try:
            info = validate_image_file(path)
            digest = hashlib.sha256()
            with info.path.open("rb") as image_file:
                for chunk in iter(lambda: image_file.read(1024 * 1024), b""):
                    digest.update(chunk)
            if digest.digest() in seen_hashes:
                skipped.append(f"{path.name}: duplicate inside selected folder")
                continue
            seen_hashes.add(digest.digest())
            rel_parts = path.relative_to(directory).parts[:-1]
            category = next((part.lower() for part in reversed(rel_parts) if part.lower() in VALID_CATEGORIES), default_category)
            payloads.append(UploadPayload(
                image=info,
                title=default_title_from_path(info.path),
                source_name=source_name,
                source_url="",
                original_url="",
                category_slug=category,
                tags=[],
            ))
        except UploaderError as exc:
            skipped.append(f"{path.name}: {exc}")
    return payloads, skipped


def upload_directory(endpoint: str, token: str, payloads: List[UploadPayload], workers: int) -> int:
    """Upload a validated batch concurrently, reporting per-image outcomes without secrets."""
    failures = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, min(workers, 6))) as pool:
        jobs = {pool.submit(upload_wallpaper, endpoint, token, payload, False): payload for payload in payloads}
        for future in concurrent.futures.as_completed(jobs):
            payload = jobs[future]
            try:
                result = future.result()
                body = result.get("body")
                duplicate = isinstance(body, dict) and bool(body.get("duplicate"))
                label = "Already in catalog" if duplicate else "Uploaded"
                print(f"{label}: {payload.image.path.name} → {payload.category_slug}")
            except UploaderError as exc:
                failures += 1
                print(f"Failed: {payload.image.path.name}: {exc}", file=sys.stderr)
    print(f"\nBatch complete: {len(payloads) - failures} succeeded, {failures} failed.")
    return 1 if failures else 0


def main(argv: Optional[List[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    try:
        endpoint, admin_token = load_config_from_env()

        if args.directory:
            default_category = (args.category_slug or "other").strip().lower()
            if default_category not in VALID_CATEGORIES:
                raise UploaderError(f"Unknown default category '{default_category}'. Choose from: {', '.join(VALID_CATEGORIES)}")
            payloads, skipped = collect_directory_payloads(clean_user_path(args.directory), default_category, (args.source_name or "Local Upload").strip())
            if not payloads:
                print("No valid images found to upload.")
                for item in skipped:
                    print(f"Skipped: {item}")
                return 1
            print(f"\nFound {len(payloads)} valid image(s); uploads go to the shared Wallex catalog:")
            for payload in payloads:
                print(f"  {payload.image.path.name} → {payload.category_slug} ({format_bytes(payload.image.size_bytes)})")
            for item in skipped:
                print(f"Skipped: {item}")
            if args.dry_run:
                print("Dry run only; nothing was uploaded.")
                return 0
            if not args.yes:
                confirm = input(f"\nUpload these {len(payloads)} image(s) now? [Y/n]: ").strip().lower()
                if confirm not in ("", "y", "yes"):
                    print("Upload cancelled.")
                    return 0
            return upload_directory(endpoint, admin_token, payloads, args.workers)

        use_interactive = args.interactive or not args.file
        if use_interactive:
            payload = collect_interactive_payload(args.file)
        else:
            img_info = validate_image_file(clean_user_path(args.file))
            payload = UploadPayload(
                image=img_info,
                title=(args.title or default_title_from_path(img_info.path)).strip(),
                source_name=(args.source_name or "Local Upload").strip(),
                source_url=(args.source_url or "").strip(),
                original_url=(args.original_url or "").strip(),
                category_slug=(args.category_slug or "other").strip().lower(),
                tags=parse_tags(args.tags or ""),
                thumbnail_path=clean_user_path(args.thumbnail) if args.thumbnail else None,
            )

        if args.dry_run:
            print("Dry run only; nothing was uploaded.")
            return 0

        print("\nUpload Summary:")
        print(f"  Endpoint : {endpoint}")
        print(f"  File     : {payload.image.path.name} ({payload.image.width}x{payload.image.height}, {format_bytes(payload.image.size_bytes)})")
        print(f"  Title    : {payload.title}")
        print(f"  Category : {payload.category_slug}")
        print(f"  Tags     : {json.dumps(payload.tags)}")
        print(f"  Source   : {payload.source_name}")
        print("  Auth     : Bearer [CONFIGURED — HIDDEN]")

        if not args.yes:
            confirm = input("\nProceed with upload? [Y/n]: ").strip().lower()
            if confirm not in ("", "y", "yes"):
                print("Upload cancelled.")
                return 0

        result = upload_wallpaper(endpoint, admin_token, payload, show_progress=True)
        print(f"\nUpload succeeded (HTTP {result['status_code']}):")
        body = result["body"]
        if isinstance(body, (dict, list)):
            print(json.dumps(body, indent=2))
        else:
            print(body)
        return 0

    except KeyboardInterrupt:
        print("\nCancelled by user.", file=sys.stderr)
        return 130
    except UploaderError as exc:
        print(f"\nError: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
