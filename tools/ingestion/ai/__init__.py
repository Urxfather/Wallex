"""Local open-source AI classification engine for wallpaper categorization and tagging."""

from .base import ClassificationResult, ClassifierBackend
from .factory import create_classifier
from .labels import CATEGORY_SPECS, CategorySpec

__all__ = [
    "ClassificationResult",
    "ClassifierBackend",
    "CategorySpec",
    "CATEGORY_SPECS",
    "create_classifier",
]
