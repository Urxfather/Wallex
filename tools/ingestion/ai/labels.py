"""Wallpaper category taxonomy, multi-prompt ensembles, and grounded descriptive tags."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Dict, List, Tuple


@dataclass(frozen=True)
class CategorySpec:
    slug: str
    name: str
    prompts: Tuple[str, ...]


# Target categories matching Wallex ingestion engine requirements
CATEGORY_SPECS: Tuple[CategorySpec, ...] = (
    CategorySpec(
        slug="nature",
        name="Nature",
        prompts=(
            "a high resolution nature wallpaper of lush forests, trees, flowers, or foliage",
            "botanical greenery, sunlight through woods, and natural wilderness scenery",
        ),
    ),
    CategorySpec(
        slug="landscape",
        name="Landscape",
        prompts=(
            "a scenic wide landscape wallpaper showing countryside, valleys, lakes, or horizons at sunset",
            "panoramic outdoor vista wallpaper with sky, water reflection, and open terrain",
        ),
    ),
    CategorySpec(
        slug="mountains",
        name="Mountains",
        prompts=(
            "dramatic alpine mountain peaks, rocky ridges, snow-capped summits wallpaper",
            "misty mountain range scenery at dawn or dusk",
        ),
    ),
    CategorySpec(
        slug="ocean",
        name="Ocean",
        prompts=(
            "deep ocean waves, turquoise coastline, beach shoreline, or underwater sea wallpaper",
            "vast sea horizon, coral water, or coastal cliffs wallpaper",
        ),
    ),
    CategorySpec(
        slug="architecture",
        name="Architecture",
        prompts=(
            "architectural photography of modern buildings, concrete facades, bridges, or geometric arches",
            "interior design structure, cathedral, skyscraper exterior, or brutalist architecture wallpaper",
        ),
    ),
    CategorySpec(
        slug="city",
        name="City",
        prompts=(
            "city skyline at night, urban streets illuminated by neon lights, metropolitan cityscape wallpaper",
            "downtown skyline reflections, bridges, and city traffic at dusk",
        ),
    ),
    CategorySpec(
        slug="space",
        name="Space",
        prompts=(
            "outer space wallpaper featuring colorful nebulae, galaxies, planets, stars, or astronauts",
            "deep cosmos astrophotography, milky way night sky, aurora borealis over stars",
        ),
    ),
    CategorySpec(
        slug="abstract",
        name="Abstract",
        prompts=(
            "abstract colorful fluid gradients, 3D glass waves, geometric shapes, or fractal art wallpaper",
            "non-representational modern digital textures, light trails, and iridescent waves",
        ),
    ),
    CategorySpec(
        slug="minimal",
        name="Minimal",
        prompts=(
            "minimalist clean wallpaper with vast negative space, simple silhouette, flat pastel shapes",
            "minimal geometric composition with muted tones and uncluttered background",
        ),
    ),
    CategorySpec(
        slug="anime",
        name="Anime",
        prompts=(
            "Japanese anime style illustration, anime scenery with clouds, manga character art wallpaper",
            "cel-shaded animated film background or stylized anime portrait",
        ),
    ),
    CategorySpec(
        slug="gaming",
        name="Gaming",
        prompts=(
            "video game concept art wallpaper, fantasy warrior, sci-fi game environment render",
            "cinematic video game scene with glowing armor, swords, or futuristic ruins",
        ),
    ),
    CategorySpec(
        slug="technology",
        name="Technology",
        prompts=(
            "futuristic technology circuit board, glowing microchip, holographic data network wallpaper",
            "cyberpunk hardware aesthetics, server glow, or sci-fi digital interface art",
        ),
    ),
    CategorySpec(
        slug="cars",
        name="Cars",
        prompts=(
            "sports car, supercar, classic automotive vehicle parked or drifting on road wallpaper",
            "sleek racing car headlights at night or mountain pass drive",
        ),
    ),
    CategorySpec(
        slug="animals",
        name="Animals",
        prompts=(
            "wildlife animal portrait wallpaper featuring wolf, tiger, bird, cat, whale, or fox",
            "macro or scenic wildlife photography of creatures in their habitat",
        ),
    ),
    CategorySpec(
        slug="art",
        name="Art",
        prompts=(
            "fine art painting, surreal digital illustration, oil brushstrokes, or stylized artwork wallpaper",
            "hand-painted fantasy artwork or contemporary visual illustration",
        ),
    ),
    CategorySpec(
        slug="photography",
        name="Photography",
        prompts=(
            "crisp realistic camera photograph, editorial portrait, street photography, or atmospheric macro shot",
            "DSLR real-world photography with shallow depth of field and natural lighting",
        ),
    ),
)

# Descriptive visual tag bank scored directly against CLIP image features (never hallucinated)
TAG_BANK: List[Tuple[str, str]] = [
    ("sunset", "golden hour sunset glowing warm sky"),
    ("sunrise", "early morning sunrise horizon mist"),
    ("night", "dark nighttime scene illuminated softly"),
    ("neon", "vivid glowing neon cyberpunk lighting"),
    ("minimalist", "clean minimalist composition with negative space"),
    ("dark", "deep dark obsidian shadows high contrast"),
    ("pastel", "soft muted pastel color palette"),
    ("monochrome", "black and white monochrome tonal photograph"),
    ("vibrant", "rich saturated colorful visual scene"),
    ("forest", "dense trees and green woodland canopy"),
    ("mountains", "tall rocky mountain peaks and ridges"),
    ("snow", "snowy winter ice and frost"),
    ("ocean", "sea water waves and coastal shore"),
    ("lake", "calm reflective lake water"),
    ("clouds", "dramatic sky clouds and atmosphere"),
    ("stars", "starry night sky cosmos"),
    ("nebula", "glowing cosmic nebula dust cloud"),
    ("cityscape", "urban skyscrapers and illuminated city skyline"),
    ("architecture", "geometric structural lines of a building"),
    ("anime", "Japanese anime animation illustration style"),
    ("digital-art", "stylized 3D or digital illustration"),
    ("geometric", "clean geometric patterns and symmetry"),
    ("gradient", "smooth blended multi-color gradient surface"),
    ("car", "automobile vehicle body and wheels"),
    ("wildlife", "wild animal subject"),
    ("rain", "wet rain reflections and moody weather"),
    ("fog", "soft fog haze mist over landscape"),
    ("retro", "retro 80s synthwave vaporwave aesthetic"),
    ("futuristic", "high-tech sci-fi futuristic atmosphere"),
    ("warm", "warm amber orange terracotta hues"),
    ("cool", "cool blue cyan slate tones"),
]

CATEGORY_LOOKUP: Dict[str, CategorySpec] = {c.slug: c for c in CATEGORY_SPECS}
