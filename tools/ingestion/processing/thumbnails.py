"""Optimized thumbnail generation leaving original wallpaper files untouched."""

from __future__ import annotations

from pathlib import Path
from typing import Tuple

from PIL import Image, ImageOps

from ..storage.staging import StagingManager


def generate_thumbnail(
    original_path: Path,
    target_path: Path,
    staging: StagingManager,
    max_edge: int = 640,
    thumb_format: str = "WEBP",
    quality: int = 84,
) -> Tuple[Path, int, int]:
    """
    Create an EXIF-oriented, aspect-preserving WebP/JPEG thumbnail without modifying
    or recompressing the original file.
    Returns (thumbnail_path, thumb_width, thumb_height).
    """
    fmt = thumb_format.upper()
    if fmt not in ("WEBP", "JPEG"):
        fmt = "WEBP"

    tmp_path = staging.create_secure_temp_file(target_path.parent, suffix=f".{fmt.lower()}.part")
    try:
        with Image.open(original_path) as img:
            upright = ImageOps.exif_transpose(img)
            if fmt == "JPEG" and upright.mode not in ("RGB", "L"):
                upright = upright.convert("RGB")
            elif upright.mode == "P":
                upright = upright.convert("RGBA" if fmt == "WEBP" else "RGB")
            elif fmt == "WEBP" and upright.mode not in ("RGB", "RGBA"):
                upright = upright.convert("RGB")

            upright.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
            tw, th = upright.size
            save_kwargs = {"quality": quality}
            if fmt == "WEBP":
                save_kwargs["method"] = 4
            else:
                save_kwargs["optimize"] = True
            upright.save(tmp_path, format=fmt, **save_kwargs)

        staging.atomic_commit(tmp_path, target_path)
        return target_path, tw, th
    finally:
        if tmp_path.exists():
            tmp_path.unlink(missing_ok=True)
