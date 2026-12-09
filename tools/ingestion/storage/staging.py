"""Structured, atomic local staging directory management."""

from __future__ import annotations

import os
import re
import shutil
import tempfile
from pathlib import Path
from typing import Optional


def safe_slug(value: str, fallback: str = "item", max_len: int = 80) -> str:
    cleaned = re.sub(r"[^a-zA-Z0-9._-]+", "_", value.strip()).strip("._-")
    if not cleaned:
        return fallback
    return cleaned[:max_len]


class StagingManager:
    """
    Organizes downloaded originals, generated thumbnails, and quarantined files cleanly:
      staging/<source_id>/originals/<category_hint>/<original_filename>
      staging/<source_id>/thumbnails/<sha256_prefix>_<stem>.<ext>
      staging/<source_id>/rejected/<filename>
    """

    def __init__(self, root_dir: Path) -> None:
        self.root_dir = Path(root_dir).resolve()
        self.root_dir.mkdir(parents=True, exist_ok=True)

    def source_root(self, source_id: str) -> Path:
        root = self.root_dir / safe_slug(source_id, "source")
        root.mkdir(parents=True, exist_ok=True)
        return root

    def original_target_path(
        self,
        source_id: str,
        category_hint: str,
        filename: str,
    ) -> Path:
        cat_dir = self.source_root(source_id) / "originals" / safe_slug(category_hint or "uncategorized")
        cat_dir.mkdir(parents=True, exist_ok=True)
        safe_name = safe_slug(Path(filename).name, "wallpaper.bin", max_len=140)
        return cat_dir / safe_name

    def thumbnail_target_path(
        self,
        source_id: str,
        sha256_hex: str,
        original_path: Path,
        ext: str,
    ) -> Path:
        thumb_dir = self.source_root(source_id) / "thumbnails"
        thumb_dir.mkdir(parents=True, exist_ok=True)
        stem = safe_slug(original_path.stem, "thumb", max_len=90)
        clean_ext = ext.lstrip(".").lower() or "webp"
        return thumb_dir / f"{sha256_hex[:12]}_{stem}.{clean_ext}"

    def rejected_dir(self, source_id: str) -> Path:
        d = self.source_root(source_id) / "rejected"
        d.mkdir(parents=True, exist_ok=True)
        return d

    def create_secure_temp_file(self, target_dir: Path, suffix: str = ".part") -> Path:
        target_dir.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(prefix=".wallex_", suffix=suffix, dir=str(target_dir))
        os.close(fd)
        return Path(tmp_name)

    @staticmethod
    def atomic_commit(temp_path: Path, final_path: Path) -> Path:
        final_path.parent.mkdir(parents=True, exist_ok=True)
        os.replace(temp_path, final_path)
        return final_path

    def quarantine_file(self, source_id: str, file_path: Path) -> Optional[Path]:
        if not file_path.exists():
            return None
        dest = self.rejected_dir(source_id) / file_path.name
        try:
            shutil.move(str(file_path), str(dest))
            return dest
        except OSError:
            return None
