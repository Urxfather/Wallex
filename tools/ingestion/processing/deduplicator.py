"""Multi-level duplicate detection: SHA-256 exact, perceptual pHash/dHash, CLIP similarity, and remote checks."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Dict, List, Optional, Set, Tuple

import imagehash
import numpy as np

from ..config.settings import IngestionConfig
from ..storage.state_db import IngestionStateDB


@dataclass
class RemoteCatalogIndex:
    """In-memory index of existing remote Worker / D1 wallpapers for fast duplicate checks."""

    sha256_hashes: Dict[str, str] = field(default_factory=dict)
    original_urls: Dict[str, str] = field(default_factory=dict)
    phash_hexes: Dict[str, str] = field(default_factory=dict)
    titles_normalized: Set[str] = field(default_factory=set)

    def add_record(self, row: dict) -> None:
        wid = str(row.get("id") or row.get("title") or "remote")
        sha = str(row.get("sha256_hash") or "").strip().lower()
        if sha:
            self.sha256_hashes[sha] = wid
        orig_url = str(row.get("original_url") or "").strip()
        if orig_url:
            self.original_urls[orig_url] = wid
        ph = str(row.get("phash_hex") or "").strip().lower()
        if ph:
            self.phash_hexes[ph] = wid
        title = str(row.get("title") or "").strip().lower()
        if title:
            self.titles_normalized.add(title)


@dataclass(frozen=True)
class DuplicateDecision:
    is_duplicate: bool
    level: str = ""  # exact_sha256 | remote_url | perceptual_hash | embedding_similarity
    reason: str = ""
    matched_id: str = ""
    score: float = 0.0


def hamming_distance_hex(hex_a: str, hex_b: str) -> int:
    try:
        ha = imagehash.hex_to_hash(hex_a)
        hb = imagehash.hex_to_hash(hex_b)
        return int(ha - hb)
    except Exception:
        return 64


def cosine_similarity_blobs(blob_a: bytes, blob_b: bytes) -> float:
    va = np.frombuffer(blob_a, dtype=np.float32)
    vb = np.frombuffer(blob_b, dtype=np.float32)
    if va.shape != vb.shape or va.size == 0:
        return 0.0
    na = float(np.linalg.norm(va))
    nb = float(np.linalg.norm(vb))
    if na <= 1e-8 or nb <= 1e-8:
        return 0.0
    return float(np.dot(va, vb) / (na * nb))


class MultiLevelDeduplicator:
    """
    Checks exact SHA-256, perceptual hashes, optional CLIP embeddings, and remote D1 records.
    Maintains an in-run cache of already-accepted items from the current job so duplicates within
    one batch are caught before uploading, while incomplete/failed previous jobs never block future runs.
    """

    def __init__(
        self,
        config: IngestionConfig,
        state_db: IngestionStateDB,
        remote_index: Optional[RemoteCatalogIndex] = None,
    ) -> None:
        self.config = config
        self.state_db = state_db
        self.remote_index = remote_index or RemoteCatalogIndex()
        self._batch_sha256: Dict[str, str] = {}
        self._batch_refs: List[Tuple[str, str, str, str, Optional[bytes], int, int]] = []

    def remember_batch_item(
        self,
        item_id: str,
        filename: str,
        sha256_hash: str,
        phash_hex: str,
        dhash_hex: str,
        embedding_blob: Optional[bytes],
        width: int,
        height: int,
    ) -> None:
        if sha256_hash:
            self._batch_sha256[sha256_hash] = item_id
        if phash_hex or embedding_blob is not None:
            self._batch_refs.append(
                (item_id, filename, phash_hex, dhash_hex, embedding_blob, width, height)
            )

    def check_pre_ai(
        self,
        item_id: str,
        original_url: str,
        sha256_hash: str,
        phash_hex: str,
        dhash_hex: str,
    ) -> DuplicateDecision:
        """Fast pre-AI check (SHA-256 + remote URL + perceptual pHash/dHash)."""
        if self.config.enable_sha256 and sha256_hash:
            if sha256_hash in self.remote_index.sha256_hashes:
                wid = self.remote_index.sha256_hashes[sha256_hash]
                return DuplicateDecision(
                    is_duplicate=True,
                    level="exact_sha256_remote",
                    reason=f"Exact SHA-256 match with existing remote wallpaper ({wid})",
                    matched_id=wid,
                    score=1.0,
                )
            if sha256_hash in self._batch_sha256 and self._batch_sha256[sha256_hash] != item_id:
                mid = self._batch_sha256[sha256_hash]
                return DuplicateDecision(
                    is_duplicate=True,
                    level="exact_sha256_batch",
                    reason=f"Exact SHA-256 match with earlier item in active run ({mid})",
                    matched_id=mid,
                    score=1.0,
                )
            local_hit = self.state_db.find_duplicate_by_sha256(sha256_hash, exclude_item_id=item_id)
            if local_hit is not None:
                return DuplicateDecision(
                    is_duplicate=True,
                    level="exact_sha256_local",
                    reason=f"Exact SHA-256 match with uploaded '{local_hit.original_filename}' ({local_hit.item_id})",
                    matched_id=local_hit.item_id,
                    score=1.0,
                )

        if original_url and original_url in self.remote_index.original_urls:
            wid = self.remote_index.original_urls[original_url]
            return DuplicateDecision(
                is_duplicate=True,
                level="remote_url",
                reason=f"Original URL already uploaded in remote catalog ({wid})",
                matched_id=wid,
                score=1.0,
            )

        if self.config.enable_perceptual_hash and phash_hex:
            max_dist = self.config.phash_max_hamming_distance
            for ref_ph, wid in self.remote_index.phash_hexes.items():
                dist = hamming_distance_hex(phash_hex, ref_ph)
                if dist <= max_dist:
                    return DuplicateDecision(
                        is_duplicate=True,
                        level="perceptual_hash_remote",
                        reason=f"Perceptual pHash match with remote wallpaper {wid} (Hamming distance {dist} <= {max_dist})",
                        matched_id=wid,
                        score=float(dist),
                    )

            all_refs = list(self._batch_refs) + self.state_db.list_reference_hashes_and_embeddings(
                exclude_item_id=item_id
            )
            for ref_id, ref_name, ref_ph, ref_dh, _, _, _ in all_refs:
                if ref_id == item_id or not ref_ph:
                    continue
                pdist = hamming_distance_hex(phash_hex, ref_ph)
                ddist = hamming_distance_hex(dhash_hex, ref_dh) if dhash_hex and ref_dh else 64
                if pdist <= max_dist or (pdist <= max_dist + 2 and ddist <= max_dist):
                    return DuplicateDecision(
                        is_duplicate=True,
                        level="perceptual_hash_local",
                        reason=(
                            f"Perceptual hash match with '{ref_name}' ({ref_id}): "
                            f"pHash distance={pdist}, dHash distance={ddist} (threshold <= {max_dist})"
                        ),
                        matched_id=ref_id,
                        score=float(pdist),
                    )

        return DuplicateDecision(is_duplicate=False)

    def check_embedding_similarity(
        self,
        item_id: str,
        embedding_blob: Optional[bytes],
        width: int,
        height: int,
    ) -> DuplicateDecision:
        """Level 3 visual similarity check using normalized CLIP visual embeddings."""
        if not self.config.enable_embedding_similarity or not embedding_blob:
            return DuplicateDecision(is_duplicate=False)

        threshold = self.config.embedding_cosine_threshold
        my_ratio = width / max(1, height)
        all_refs = list(self._batch_refs) + self.state_db.list_reference_hashes_and_embeddings(
            exclude_item_id=item_id
        )
        for ref_id, ref_name, _, _, ref_blob, ref_w, ref_h in all_refs:
            if ref_id == item_id or not ref_blob:
                continue
            ref_ratio = ref_w / max(1, ref_h) if ref_h > 0 else my_ratio
            if abs(my_ratio - ref_ratio) > 0.35:
                continue
            sim = cosine_similarity_blobs(embedding_blob, ref_blob)
            if sim >= threshold:
                return DuplicateDecision(
                    is_duplicate=True,
                    level="embedding_similarity",
                    reason=(
                        f"High visual embedding similarity ({sim:.4f} >= {threshold:.3f}) "
                        f"with '{ref_name}' ({ref_id})"
                    ),
                    matched_id=ref_id,
                    score=sim,
                )

        return DuplicateDecision(is_duplicate=False)
