#!/usr/bin/env python3
"""Generate offline Flathub cargo-sources.json from Cargo.lock."""
import json
import pathlib
import tomllib

repo_root = pathlib.Path(__file__).resolve().parent.parent
lock_data = tomllib.loads((repo_root / "Cargo.lock").read_text(encoding="utf-8"))

sources = [
    {
        "type": "inline",
        "dest": "cargo",
        "dest-filename": "config",
        "contents": '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "cargo/vendor"\n',
    }
]

for pkg in lock_data.get("package", []):
    src = pkg.get("source", "")
    if not src.startswith("registry+"):
        continue
    name = pkg["name"]
    version = pkg["version"]
    checksum = pkg["checksum"]
    dest = f"cargo/vendor/{name}-{version}"
    sources.append(
        {
            "type": "archive",
            "archive-type": "tar-gzip",
            "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
            "sha256": checksum,
            "dest": dest,
        }
    )
    sources.append(
        {
            "type": "inline",
            "dest": dest,
            "dest-filename": ".cargo-checksum.json",
            "contents": json.dumps({"files": {}, "package": checksum}),
        }
    )

out_path = repo_root / "packaging" / "flatpak" / "cargo-sources.json"
out_path.write_text(json.dumps(sources, indent=2) + "\n", encoding="utf-8")
print(f"Wrote {len(sources)} source entries to {out_path}")
