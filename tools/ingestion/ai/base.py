"""Abstract interfaces for pluggable local AI classification backends."""

from __future__ import annotations

from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Tuple


@dataclass(frozen=True)
class ClassificationResult:
    category_slug: str
    category_name: str
    confidence: float
    needs_review: bool
    tags: List[str]
    model_name: str
    model_version: str
    device_used: str
    embedding_blob: Optional[bytes] = None
    top_candidates: List[Tuple[str, float]] = field(default_factory=list)


class ClassifierBackend(ABC):
    """Contract for local zero-cost AI wallpaper classifiers."""

    @abstractmethod
    def backend_info(self) -> Dict[str, str]:
        """Return model metadata (model_name, model_version, device)."""

    @abstractmethod
    def classify(
        self,
        image_path: Path,
        confidence_threshold: float = 0.26,
        tag_threshold: float = 0.20,
        max_tags: int = 8,
    ) -> ClassificationResult:
        """Classify an image locally and extract grounded descriptive tags + embedding."""
