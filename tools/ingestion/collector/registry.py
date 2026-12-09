"""Source adapter registry selecting the appropriate collector automatically from any URL/path."""

from __future__ import annotations

from typing import List

from .base import SourceAdapter
from .dharmx import DharmxWallsAdapter
from .github_repo import GitHubRepoAdapter
from .local_dir import LocalDirectoryAdapter


class AdapterRegistry:
    def __init__(self, adapters: List[SourceAdapter]) -> None:
        self._adapters = adapters

    def register(self, adapter: SourceAdapter, prepend: bool = False) -> None:
        if prepend:
            self._adapters.insert(0, adapter)
        else:
            self._adapters.append(adapter)

    def resolve(self, source_url: str) -> SourceAdapter:
        for adapter in self._adapters:
            if adapter.can_handle(source_url):
                return adapter
        raise ValueError(
            f"No source adapter registered for URL/path '{source_url}'. "
            "Supported sources: DharmX Walls (https://dharmx.is-a.dev/walls/#category/all or https://github.com/dharmx/walls), "
            "public GitHub wallpaper repositories, or local directories."
        )


def create_default_registry() -> AdapterRegistry:
    return AdapterRegistry(
        adapters=[
            DharmxWallsAdapter(),
            GitHubRepoAdapter(),
            LocalDirectoryAdapter(),
        ]
    )
