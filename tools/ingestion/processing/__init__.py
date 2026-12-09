"""Image integrity validation, EXIF/perceptual hash extraction, deduplication, and thumbnails."""

from .deduplicator import DuplicateDecision, MultiLevelDeduplicator, RemoteCatalogIndex
from .thumbnails import generate_thumbnail
from .validator import ValidatedImage, compute_sha256, validate_and_inspect_image

__all__ = [
    "ValidatedImage",
    "compute_sha256",
    "validate_and_inspect_image",
    "DuplicateDecision",
    "RemoteCatalogIndex",
    "MultiLevelDeduplicator",
    "generate_thumbnail",
]
