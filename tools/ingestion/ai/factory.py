"""Classifier factory allowing swappable AI backends without changing the pipeline."""

from __future__ import annotations

from pathlib import Path
from typing import Dict

from ..config.settings import IngestionConfig
from .base import ClassificationResult, ClassifierBackend


def create_classifier(config: IngestionConfig) -> ClassifierBackend:
    backend = config.ai_backend.strip().lower()
    if backend == "openclip":
        from .openclip_classifier import OpenClipWallpaperClassifier

        return OpenClipWallpaperClassifier(
            models_dir=config.models_dir,
            model_name=config.ai_model_name,
            pretrained=config.ai_pretrained,
            device_pref=config.ai_device,
            use_fp16_on_gpu=config.ai_use_fp16_on_gpu,
        )
    raise ValueError(f"Unsupported AI backend '{config.ai_backend}'. Configured default is 'openclip'.")
