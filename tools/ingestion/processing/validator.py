"""Image validation, orientation inspection, metadata extraction, and hashing."""

from __future__ import annotations

import hashlib
import math
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict

import imagehash
from PIL import ExifTags, Image, ImageOps, UnidentifiedImageError

SUPPORTED_FORMATS: Dict[str, str] = {
    "JPEG": "image/jpeg",
    "PNG": "image/png",
    "WEBP": "image/webp",
    "BMP": "image/bmp",
    "GIF": "image/gif",
    "TIFF": "image/tiff",
    "AVIF": "image/avif",
}


@dataclass(frozen=True)
class ValidatedImage:
    path: Path
    format_name: str
    mime_type: str
    width: int
    height: int
    aspect_ratio: str
    file_size_bytes: int
    sha256_hash: str
    phash_hex: str
    dhash_hex: str
    exif_orientation: int = 1
    metadata: Dict[str, str] = field(default_factory=dict)


def compute_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def aspect_ratio_label(width: int, height: int) -> str:
    if width <= 0 or height <= 0:
        return "unknown"
    g = math.gcd(width, height)
    rw, rh = width // g, height // g
    if rw <= 32 and rh <= 32:
        return f"{rw}:{rh}"
    ratio = width / height
    known = [
        (16 / 9, "16:9"),
        (16 / 10, "16:10"),
        (21 / 9, "21:9"),
        (32 / 9, "32:9"),
        (4 / 3, "4:3"),
        (3 / 2, "3:2"),
        (9 / 16, "9:16"),
        (1.0, "1:1"),
    ]
    best = min(known, key=lambda item: abs(item[0] - ratio))
    if abs(best[0] - ratio) < 0.06:
        return best[1]
    return f"{ratio:.2f}:1"


def _extract_safe_exif(img: Image.Image) -> tuple[int, Dict[str, str]]:
    orientation = 1
    meta: Dict[str, str] = {}
    try:
        exif = img.getexif()
        if exif:
            orientation = int(exif.get(274, 1) or 1)
            for tag_id, value in exif.items():
                name = ExifTags.TAGS.get(tag_id, str(tag_id))
                if name in ("Make", "Model", "Software", "Artist", "Copyright", "ImageDescription"):
                    clean_val = str(value).strip()
                    if clean_val and len(clean_val) <= 200:
                        meta[name] = clean_val
    except Exception:
        pass
    return orientation, meta


def validate_and_inspect_image(
    path: Path,
    min_width: int = 800,
    min_height: int = 450,
) -> ValidatedImage:
    """
    Validate file integrity (full decode without modifying original file),
    check dimensions & format, extract safe metadata, and compute SHA-256 + pHash/dHash.
    """
    if not path.is_file():
        raise ValueError(f"File does not exist: {path}")

    size_bytes = path.stat().st_size
    if size_bytes <= 0:
        raise ValueError(f"File is empty (0 bytes): {path.name}")

    try:
        with Image.open(path) as img:
            img.verify()
    except (UnidentifiedImageError, OSError, SyntaxError, ValueError) as exc:
        raise ValueError(f"Corrupted or unsupported image '{path.name}': {exc}") from exc

    try:
        with Image.open(path) as img:
            fmt = (img.format or "").upper()
            mime_type = SUPPORTED_FORMATS.get(fmt)
            if not mime_type:
                raise ValueError(f"Unsupported format '{fmt or 'unknown'}' for '{path.name}'")

            orientation, meta = _extract_safe_exif(img)
            # Full pixel load catches truncated scans; exif_transpose yields upright coordinates cleanly
            img.load()
            upright = ImageOps.exif_transpose(img).convert("RGB")
            width, height = upright.size
            phash_hex = str(imagehash.phash(upright))
            dhash_hex = str(imagehash.dhash(upright))
    except ValueError:
        raise
    except (UnidentifiedImageError, OSError, SyntaxError) as exc:
        raise ValueError(f"Failed full image decode '{path.name}': {exc}") from exc

    if width <= 0 or height <= 0:
        raise ValueError(f"Invalid dimensions {width}x{height} in '{path.name}'")
    if width < min_width or height < min_height:
        raise ValueError(
            f"Resolution {width}x{height} below minimum wallpaper threshold ({min_width}x{min_height})"
        )

    sha256_hash = compute_sha256(path)
    return ValidatedImage(
        path=path.resolve(),
        format_name=fmt,
        mime_type=mime_type,
        width=width,
        height=height,
        aspect_ratio=aspect_ratio_label(width, height),
        file_size_bytes=size_bytes,
        sha256_hash=sha256_hash,
        phash_hex=phash_hex,
        dhash_hex=dhash_hex,
        exif_orientation=orientation,
        metadata=meta,
    )
