"""Modular wallpaper source discovery and resilient downloader."""

from .base import (
    IMAGE_EXTENSIONS,
    DiscoveredWallpaper,
    DiscoveryResult,
    LicenseStatus,
    RateLimiter,
    RobotsChecker,
    SourceAdapter,
)
from .dharmx import DharmxWallsAdapter
from .downloader import DownloadOutcome, WallpaperDownloader
from .github_repo import GitHubRepoAdapter
from .local_dir import LocalDirectoryAdapter
from .registry import AdapterRegistry, create_default_registry

__all__ = [
    "IMAGE_EXTENSIONS",
    "LicenseStatus",
    "DiscoveredWallpaper",
    "DiscoveryResult",
    "SourceAdapter",
    "RateLimiter",
    "RobotsChecker",
    "DharmxWallsAdapter",
    "GitHubRepoAdapter",
    "LocalDirectoryAdapter",
    "AdapterRegistry",
    "create_default_registry",
    "WallpaperDownloader",
    "DownloadOutcome",
]
