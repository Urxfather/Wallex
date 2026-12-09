"""Local OpenCLIP classifier optimized for RTX 3050 (4 GB VRAM) with offline cache reuse and CPU fallback."""

from __future__ import annotations

import logging
import os
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

import numpy as np
from PIL import Image, ImageOps

from .base import ClassificationResult, ClassifierBackend
from .labels import CATEGORY_SPECS, TAG_BANK

logger = logging.getLogger(__name__)


class OpenClipWallpaperClassifier(ClassifierBackend):
    """
    Runs zero-cost local OpenCLIP inference using cached weights stored in `models_dir`.
    Reuses existing local weights offline whenever cached, runs fp16 on CUDA (RTX 3050 4 GB VRAM),
    manages GPU memory cleanly, and automatically falls back to CPU if CUDA is unavailable or fails.
    """

    def __init__(
        self,
        models_dir: Path,
        model_name: str = "ViT-B-32",
        pretrained: str = "laion2b_s34b_b79k",
        device_pref: str = "auto",
        use_fp16_on_gpu: bool = True,
        cache_cleanup_interval: int = 20,
    ) -> None:
        self.models_dir = Path(models_dir).resolve()
        self.models_dir.mkdir(parents=True, exist_ok=True)
        self.model_name = model_name
        self.pretrained = pretrained
        self.device_pref = device_pref.lower()
        self.use_fp16_on_gpu = use_fp16_on_gpu
        self.cache_cleanup_interval = max(1, cache_cleanup_interval)
        self._inference_calls = 0

        openclip_cache = self.models_dir / "openclip_cache"
        hf_cache = self.models_dir / "hf_cache"
        torch_cache = self.models_dir / "torch_cache"
        for d in (openclip_cache, hf_cache, torch_cache):
            d.mkdir(parents=True, exist_ok=True)

        # Direct all HuggingFace / PyTorch / OpenCLIP caches into tools/ingestion/models/
        os.environ.setdefault("HF_HOME", str(hf_cache))
        os.environ.setdefault("TORCH_HOME", str(torch_cache))
        os.environ.setdefault("OPENCLIP_CACHE_DIR", str(openclip_cache))

        # Detect whether weights are already cached locally BEFORE importing huggingface/open_clip
        has_local_weights = (
            any(openclip_cache.rglob("*.safetensors"))
            or any(openclip_cache.rglob("*.bin"))
            or any(openclip_cache.rglob("*.pt"))
        )
        if has_local_weights:
            os.environ.setdefault("HF_HUB_OFFLINE", "1")

        import open_clip
        import torch

        self._torch = torch
        self._open_clip = open_clip
        self.model_version = f"open_clip-{getattr(open_clip, '__version__', 'unknown')}:{pretrained}"

        if self.device_pref == "cuda" or (self.device_pref == "auto" and torch.cuda.is_available()):
            self.device = "cuda"
        else:
            self.device = "cpu"

        self.use_half = self.device == "cuda" and self.use_fp16_on_gpu
        self.model, self.preprocess, self.tokenizer = self._load_model_with_cache_reuse(
            openclip_cache, has_local_weights
        )

        self._move_model_to_target_device()
        self.model.eval()
        self._cat_features, self._tag_features = self._precompute_text_features()

    def _load_model_with_cache_reuse(self, openclip_cache: Path, prefer_offline: bool):
        open_clip = self._open_clip
        prev_offline = os.environ.get("HF_HUB_OFFLINE")
        try:
            if prefer_offline:
                os.environ["HF_HUB_OFFLINE"] = "1"
            try:
                model, _, preprocess = open_clip.create_model_and_transforms(
                    model_name=self.model_name,
                    pretrained=self.pretrained,
                    cache_dir=str(openclip_cache),
                )
                tokenizer = open_clip.get_tokenizer(self.model_name)
                return model, preprocess, tokenizer
            except Exception as first_exc:
                # If offline cache was incomplete, allow online download once cleanly; if already online, retry offline
                if prefer_offline:
                    os.environ.pop("HF_HUB_OFFLINE", None)
                else:
                    os.environ["HF_HUB_OFFLINE"] = "1"
                try:
                    model, _, preprocess = open_clip.create_model_and_transforms(
                        model_name=self.model_name,
                        pretrained=self.pretrained,
                        cache_dir=str(openclip_cache),
                    )
                    tokenizer = open_clip.get_tokenizer(self.model_name)
                    return model, preprocess, tokenizer
                except Exception:
                    raise RuntimeError(
                        f"Failed loading OpenCLIP model {self.model_name} ({self.pretrained}). "
                        f"Cache dir: {openclip_cache}. Error: {first_exc}"
                    ) from first_exc
        finally:
            if prev_offline is None:
                os.environ.pop("HF_HUB_OFFLINE", None)
            else:
                os.environ["HF_HUB_OFFLINE"] = prev_offline

    def _move_model_to_target_device(self) -> None:
        try:
            self.model = self.model.to(self.device)
            if self.use_half:
                self.model = self.model.half()
        except Exception as cuda_exc:
            logger.warning("Falling back to CPU OpenCLIP inference (%s)", cuda_exc)
            self._switch_to_cpu()

    def _switch_to_cpu(self) -> None:
        torch = self._torch
        self.device = "cpu"
        self.use_half = False
        try:
            if torch.cuda.is_available():
                torch.cuda.empty_cache()
        except Exception:
            pass
        self.model = self.model.float().to("cpu")

    def _encode_texts(self, prompts: List[str]):
        torch = self._torch
        tokens = self.tokenizer(prompts).to(self.device)
        with torch.inference_mode():
            if self.use_half:
                with torch.amp.autocast("cuda", dtype=torch.float16):
                    feats = self.model.encode_text(tokens)
            else:
                feats = self.model.encode_text(tokens)
            feats = feats.float()
            feats = feats / feats.norm(dim=-1, keepdim=True).clamp_min(1e-8)
        del tokens
        return feats

    def _precompute_text_features(self):
        torch = self._torch
        cat_vectors = []
        for spec in CATEGORY_SPECS:
            feats = self._encode_texts(list(spec.prompts))
            avg = feats.mean(dim=0)
            avg = avg / avg.norm().clamp_min(1e-8)
            cat_vectors.append(avg)
        cat_matrix = torch.stack(cat_vectors, dim=0)

        tag_prompts = [prompt for _, prompt in TAG_BANK]
        tag_matrix = self._encode_texts(tag_prompts)
        return cat_matrix, tag_matrix

    def backend_info(self) -> Dict[str, str]:
        return {
            "model_name": self.model_name,
            "model_version": self.model_version,
            "device": self.device,
            "dtype": "fp16" if self.use_half else "fp32",
        }

    def release(self) -> None:
        """Release cached GPU VRAM cleanly when pipeline finishes."""
        torch = self._torch
        if self.device == "cuda" and torch.cuda.is_available():
            try:
                self.model.to("cpu")
                self._cat_features = self._cat_features.cpu()
                self._tag_features = self._tag_features.cpu()
                torch.cuda.empty_cache()
            except Exception:
                pass

    def _preprocess_image(self, image_path: Path):
        with Image.open(image_path) as raw_img:
            upright = ImageOps.exif_transpose(raw_img).convert("RGB")
        return self.preprocess(upright)

    def classify(
        self,
        image_path: Path,
        confidence_threshold: float = 0.26,
        tag_threshold: float = 0.20,
        max_tags: int = 8,
    ) -> ClassificationResult:
        return self.classify_batch(
            [image_path],
            confidence_threshold=confidence_threshold,
            tag_threshold=tag_threshold,
            max_tags=max_tags,
            max_batch_size=1,
        )[0]

    def classify_batch(
        self,
        image_paths: Sequence[Path],
        confidence_threshold: float = 0.26,
        tag_threshold: float = 0.20,
        max_tags: int = 8,
        max_batch_size: int = 4,
    ) -> List[ClassificationResult]:
        """
        Micro-batch classification bounded strictly to `max_batch_size` (default <= 4)
        so peak VRAM stays safely well within RTX 3050 4 GB limits.
        """
        if not image_paths:
            return []

        torch = self._torch
        results: List[ClassificationResult] = []
        batch_cap = max(1, min(4, max_batch_size))

        for start in range(0, len(image_paths), batch_cap):
            chunk = image_paths[start : start + batch_cap]
            cpu_batch = torch.stack([self._preprocess_image(p) for p in chunk], dim=0)
            results.extend(
                self._infer_tensor_batch(cpu_batch, confidence_threshold, tag_threshold, max_tags)
            )
            del cpu_batch

            self._inference_calls += len(chunk)
            if (
                self.device == "cuda"
                and torch.cuda.is_available()
                and self._inference_calls % self.cache_cleanup_interval == 0
            ):
                torch.cuda.empty_cache()

        return results

    def _infer_tensor_batch(
        self,
        cpu_batch,
        confidence_threshold: float,
        tag_threshold: float,
        max_tags: int,
    ) -> List[ClassificationResult]:
        torch = self._torch
        try:
            batch_tensor = cpu_batch.to(self.device, non_blocking=(self.device == "cuda"))
            if self.use_half:
                batch_tensor = batch_tensor.half()

            img_feats = self._forward_images(batch_tensor)
            del batch_tensor
        except Exception as exc:
            if self.device == "cuda":
                logger.warning("CUDA inference failed (%s); falling back cleanly to CPU.", exc)
                self._switch_to_cpu()
                self._cat_features = self._cat_features.float().to("cpu")
                self._tag_features = self._tag_features.float().to("cpu")
                cpu_only = cpu_batch.to("cpu").float()
                img_feats = self._forward_images(cpu_only)
                del cpu_only
            else:
                raise

        with torch.inference_mode():
            logit_scale = min(100.0, float(self.model.logit_scale.exp().item()))
            cat_logits = (img_feats @ self._cat_features.T) * logit_scale
            cat_probs_batch = torch.softmax(cat_logits, dim=-1).cpu().numpy()
            tag_sims_batch = (img_feats @ self._tag_features.T).cpu().numpy()
            emb_batch = img_feats.detach().cpu().numpy().astype(np.float32)

        del img_feats, cat_logits

        out: List[ClassificationResult] = []
        for idx in range(emb_batch.shape[0]):
            cat_probs = cat_probs_batch[idx]
            tag_sims = tag_sims_batch[idx]
            emb_vec = emb_batch[idx]

            ranked_cat_idx = np.argsort(-cat_probs)
            top_candidates: List[Tuple[str, float]] = [
                (CATEGORY_SPECS[int(i)].slug, float(cat_probs[int(i)]))
                for i in ranked_cat_idx[:3]
            ]

            best_idx = int(ranked_cat_idx[0])
            best_spec = CATEGORY_SPECS[best_idx]
            best_conf = float(cat_probs[best_idx])

            if best_conf < confidence_threshold:
                cat_slug = "other"
                cat_name = "Other"
                needs_review = True
            else:
                cat_slug = best_spec.slug
                cat_name = best_spec.name
                needs_review = False

            ranked_tag_idx = np.argsort(-tag_sims)
            tags: List[str] = []
            for tidx in ranked_tag_idx:
                score = float(tag_sims[int(tidx)])
                if score < tag_threshold:
                    break
                tag_name = TAG_BANK[int(tidx)][0]
                if tag_name not in tags:
                    tags.append(tag_name)
                if len(tags) >= max_tags:
                    break

            out.append(
                ClassificationResult(
                    category_slug=cat_slug,
                    category_name=cat_name,
                    confidence=round(best_conf, 4),
                    needs_review=needs_review,
                    tags=tags,
                    model_name=self.model_name,
                    model_version=self.model_version,
                    device_used=self.device,
                    embedding_blob=emb_vec.tobytes(),
                    top_candidates=top_candidates,
                )
            )
        return out

    def _forward_images(self, tensor):
        torch = self._torch
        with torch.inference_mode():
            if self.use_half:
                with torch.amp.autocast("cuda", dtype=torch.float16):
                    feats = self.model.encode_image(tensor)
            else:
                feats = self.model.encode_image(tensor)
            feats = feats.float()
            feats = feats / feats.norm(dim=-1, keepdim=True).clamp_min(1e-8)
            return feats
