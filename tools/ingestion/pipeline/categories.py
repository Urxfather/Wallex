"""Canonical Wallex categories and clean source-to-Wallex category mapping helpers."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Dict, Iterable, List, Optional, Tuple

from ..collector.base import clean_source_tags


@dataclass(frozen=True)
class WallexCategory:
    slug: str
    name: str


WALLEX_CATEGORIES: Tuple[WallexCategory, ...] = (
    WallexCategory("abstract", "Abstract"),
    WallexCategory("anime", "Anime"),
    WallexCategory("architecture", "Architecture"),
    WallexCategory("aerial", "Aerial"),
    WallexCategory("minimal", "Minimal"),
    WallexCategory("nature", "Nature"),
    WallexCategory("landscape", "Landscape"),
    WallexCategory("space", "Space"),
    WallexCategory("cars", "Cars"),
    WallexCategory("technology", "Technology"),
    WallexCategory("dark", "Dark"),
    WallexCategory("illustration", "Illustration"),
    WallexCategory("other", "Other"),
)

WALLEX_CATEGORY_BY_SLUG: Dict[str, WallexCategory] = {c.slug: c for c in WALLEX_CATEGORIES}

# Explicit, unambiguous source folder/category -> Wallex category slug mappings.
# Deliberately omits stylistic/ambiguous folders (e.g. `nord`, `chill`, `calm`, `dev`, `miscellaneous`)
# so unmapped source categories are surfaced cleanly to the user for explicit choice.
KNOWN_SOURCE_CATEGORY_ALIASES: Dict[str, str] = {
    "abstract": "abstract",
    "anime": "anime",
    "manga": "anime",
    "architecture": "architecture",
    "arch": "architecture",
    "brutalism": "architecture",
    "buildings": "architecture",
    "aerial": "aerial",
    "drone": "aerial",
    "minimal": "minimal",
    "minimalist": "minimal",
    "minimalism": "minimal",
    "nature": "nature",
    "forest": "nature",
    "plants": "nature",
    "foliage": "nature",
    "botanical": "nature",
    "landscape": "landscape",
    "landscapes": "landscape",
    "scenery": "landscape",
    "mountains": "landscape",
    "mountain": "landscape",
    "ocean": "landscape",
    "sea": "landscape",
    "beach": "landscape",
    "space": "space",
    "astronomy": "space",
    "cosmos": "space",
    "galaxy": "space",
    "cars": "cars",
    "car": "cars",
    "automotive": "cars",
    "tech": "technology",
    "technology": "technology",
    "cyberpunk": "technology",
    "hardware": "technology",
    "futuristic": "technology",
    "dark": "dark",
    "oled": "dark",
    "amoled": "dark",
    "black": "dark",
    "illustration": "illustration",
    "digital": "illustration",
    "digital-art": "illustration",
    "art": "illustration",
    "artwork": "illustration",
    "painting": "illustration",
    "vector": "illustration",
    "other": "other",
}

AI_SLUG_TO_WALLEX: Dict[str, str] = {
    **KNOWN_SOURCE_CATEGORY_ALIASES,
    "city": "architecture",
    "gaming": "illustration",
    "animals": "nature",
    "photography": "landscape",
}


def normalize_wallex_slug(raw_slug: Optional[str]) -> Optional[WallexCategory]:
    if not raw_slug:
        return None
    key = raw_slug.strip().lower()
    if key == "tech":
        key = "technology"
    return WALLEX_CATEGORY_BY_SLUG.get(key)


def suggest_wallex_category(source_category: Optional[str]) -> Optional[WallexCategory]:
    """Return a clean Wallex category ONLY when the source category maps unambiguously."""
    if not source_category:
        return None
    key = source_category.strip().lower()
    if not key:
        return None
    target_slug = KNOWN_SOURCE_CATEGORY_ALIASES.get(key)
    if not target_slug:
        return None
    return WALLEX_CATEGORY_BY_SLUG.get(target_slug)


def resolve_source_category(
    source_category: Optional[str],
    user_category_map: Optional[Dict[str, str]] = None,
) -> Optional[WallexCategory]:
    """
    Resolve a source category honoring user overrides first, then known clean mappings.
    Returns None when unmapped so callers can surface it or fall back cleanly without silent guesses.
    """
    hint = (source_category or "").strip()
    hint_low = hint.lower()
    if user_category_map:
        for map_key in (hint_low, "__default__"):
            if map_key and map_key in user_category_map:
                chosen = normalize_wallex_slug(user_category_map[map_key])
                if chosen is not None:
                    return chosen
        # Case-insensitive fallback if keys weren't lowercased
        for k, v in user_category_map.items():
            if k.strip().lower() == hint_low and hint_low:
                chosen = normalize_wallex_slug(v)
                if chosen is not None:
                    return chosen

    return suggest_wallex_category(hint)


def map_ai_slug_to_wallex(ai_slug: Optional[str]) -> WallexCategory:
    key = (ai_slug or "other").strip().lower()
    mapped = AI_SLUG_TO_WALLEX.get(key, "other")
    return WALLEX_CATEGORY_BY_SLUG.get(mapped, WALLEX_CATEGORY_BY_SLUG["other"])


def summarize_discovered_categories(
    items: Iterable[Any],
    user_category_map: Optional[Dict[str, str]] = None,
) -> List[Dict[str, Any]]:
    counts: Dict[str, int] = {}
    display_names: Dict[str, str] = {}
    for item in items:
        raw = str(getattr(item, "category_hint", "") or "").strip() or "uncategorized"
        low = raw.lower()
        counts[low] = counts.get(low, 0) + 1
        display_names.setdefault(low, raw)

    summary: List[Dict[str, Any]] = []
    for low in sorted(counts.keys()):
        raw_name = display_names[low]
        clean_target = suggest_wallex_category(raw_name if low != "uncategorized" else "")
        resolved = resolve_source_category(raw_name if low != "uncategorized" else "", user_category_map)
        summary.append(
            {
                "source_category": raw_name,
                "count": counts[low],
                "mapped_cleanly": clean_target is not None,
                "wallex_slug": resolved.slug if resolved is not None else None,
                "wallex_name": resolved.name if resolved is not None else None,
            }
        )
    return summary
