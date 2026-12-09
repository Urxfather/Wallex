# Wallex Automated Wallpaper Ingestion Engine

A modular, zero-cost, open-source Python ingestion pipeline that discovers wallpapers from supported sources, downloads and validates originals, runs 3-level deduplication, classifies images locally using OpenCLIP (`ViT-B-32` on NVIDIA RTX 3050 CUDA with automatic CPU fallback), generates optimized WebP thumbnails, and uploads originals + thumbnails + metadata through the authenticated Cloudflare Worker (`wallex-api`) into ImageKit (`https://ik.imagekit.io/wallex`) and Cloudflare D1.

- **Completely isolated** from the native Rust/GTK4 Wallex desktop application.
- **Zero paid APIs or cloud AI keys.** Everything runs locally with cached open-source weights.
- **Zero local ImageKit private keys.** `IMAGEKIT_PRIVATE_KEY` stays strictly on your Cloudflare Worker.

---

## 1. Fedora 45 Installation Instructions

Create an isolated virtual environment inside `tools/ingestion/.venv` and install all dependencies cleanly (PyTorch 2.15 + CUDA 13.2 + OpenCLIP + ImageHash support Python 3.15 natively):

```bash
cd /home/uxf01/Downloads/Wallex
python3 -m venv tools/ingestion/.venv
source tools/ingestion/.venv/bin/activate
pip install --upgrade pip
pip install -r tools/ingestion/requirements.txt
```

*(For Phase 1 single-image `uploader.py` only, Fedora packages work out of the box: `sudo dnf install python3 python3-requests python3-dotenv python3-pillow python3-pyyaml`.)*

---

## 2. Model Cache & Storage Requirements

- **Virtual environment (`tools/ingestion/.venv`):** ~5.6 GB (PyTorch + CUDA runtime libraries).
- **OpenCLIP `ViT-B-32` weights (`tools/ingestion/models/openclip_cache/`):** ~578 MB, downloaded **once** on first AI run and reused offline automatically (`HF_HUB_OFFLINE=1` when cached).
- **Staging & SQLite ledger:** `tools/ingestion/staging/` & `tools/ingestion/storage/ingestion_state.db` (~1–5 MB per wallpaper before cleanup, never recompressing original downloads).

Verify GPU / CUDA acceleration & cached model detection:

```bash
./tools/ingestion/.venv/bin/python -c "
import torch
print('CUDA available:', torch.cuda.is_available())
if torch.cuda.is_available():
    print('Device:', torch.cuda.get_device_name(0))
"
```

---

## 3. Environment Configuration & Non-Secret Settings

1. Copy `.env.example` to `.env` (`.env` is gitignored and never committed):

```bash
cp .env.example .env
```

2. Edit `.env` with your deployed Worker URL and admin Bearer token:

```ini
WALLEX_API_URL=https://your-wallex-worker.example.workers.dev
WALLEX_ADMIN_TOKEN=your-real-admin-token
```

3. Tune thresholds, concurrency, thumbnail format (`WEBP`/`JPEG`), or paths without touching Python code in [config/ingestion.yaml](config/ingestion.yaml).

---

## 4. Cloudflare Worker & D1 Deployment

Files inside `tools/ingestion/worker/` are deployable source files. Editing them locally does **not** alter your live Cloudflare Worker until you deploy manually:

1. Put your existing Cloudflare D1 `database_id` into [worker/wrangler.toml](worker/wrangler.toml).
2. The current D1 migration resets the old schema and creates the schema expected by the Worker. Run it only after confirming all existing tables are empty:
   ```bash
   npx wrangler d1 execute wallex-db --remote --file=tools/ingestion/worker/schema_migration.sql
   ```
3. Confirm secrets are configured on Cloudflare (`IMAGEKIT_PRIVATE_KEY` and `WALLEX_ADMIN_TOKEN`), then deploy:
   ```bash
   cd /home/uxf01/Downloads/Wallex/tools/ingestion/worker
   npx wrangler deploy
   ```

See [worker/README.md](worker/README.md) for full details.

---

## 5. Execution Guide

### Interactive Wizard (Recommended for non-programmers)

```bash
./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py
```

### One-Command Automated Modes

- **Local Dry-Run (Discovery + Download + Validation + Dedup + CUDA AI + Thumbnails, zero uploads):**
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py \
    --source "https://dharmx.is-a.dev/walls/#category/all" \
    --limit 2 \
    --dry-run
  ```

- **Incremental Ingestion (skips already-uploaded items, safe to repeat):**
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py \
    --source "https://dharmx.is-a.dev/walls/#category/all" \
    --mode incremental
  ```

- **Full Source Ingestion:**
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py \
    --source "https://dharmx.is-a.dev/walls/#category/all" \
    --mode full
  ```

- **Resume Interrupted Work / Retry Failed Items:**
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py --mode resume
  ./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py --mode retry
  ```

- **Single-Image Manual Uploader (Phase 1):**
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/uploader.py
  ```

- **Fast local folder upload (skips AI classification):** Put category-named folders under one parent folder (for example `Walls/anime/` and `Walls/nature/`). The category folder name is used for each image; files directly under the selected folder use the `--category` default. First preview the list, then remove `--dry-run` to publish to the shared catalog:
  ```bash
  ./tools/ingestion/.venv/bin/python tools/ingestion/uploader.py \
    --directory "/path/to/Walls" --category other --workers 3 --dry-run
  ./tools/ingestion/.venv/bin/python tools/ingestion/uploader.py \
    --directory "/path/to/Walls" --category other --workers 3
  ```
  This direct path validates the images and uploads them concurrently without the OpenCLIP model step. Uploads become visible to all Wallex users. Only upload images you made or have permission to share.

---

## 6. Desktop Application Integration Boundary (Subprocess IPC)

The Rust/GTK4 desktop app can safely spawn and control the ingestion engine without coupling via `--json-events` and `--cancel-file` (or `SIGTERM`):

```bash
./tools/ingestion/.venv/bin/python tools/ingestion/ingest.py \
  --source "https://dharmx.is-a.dev/walls/#category/all" \
  --mode incremental \
  --json-events \
  --cancel-file /tmp/wallex_ingest.cancel
```

Stdout streams newline-delimited JSON objects:
- `{"event": "stage" | "progress", "stage": "...", "discovered": N, "downloaded": N, "validated": N, "classified": N, "duplicates": N, "uploaded": N, "failed": N}`
- `{"event": "error", "stage": "...", "item_id": "...", "message": "..."}`
- `{"event": "completed" | "cancelled", "job_id": "...", ..., "json_report": "...", "text_report": "..."}`

Creating `--cancel-file` or sending `SIGTERM` halts safely between items and persists resume checkpoints for `--mode resume`.

---

## 7. Running All Tests

```bash
./tools/ingestion/.venv/bin/python -m unittest tools/ingestion/test_uploader.py -v
./tools/ingestion/.venv/bin/python -m unittest discover -s tools/ingestion/tests -v
node --test tools/ingestion/tests/test_worker.mjs
```

---

## 8. Troubleshooting

- **`WALLEX_API_URL` or `WALLEX_ADMIN_TOKEN` error:** Copy `.env.example` to `.env` and replace placeholder strings. (`--dry-run` works without `.env`.)
- **CUDA out of memory / GPU unavailable:** Inference runs strictly at batch size `<= 4` in `fp16` (~584 MB peak VRAM on RTX 3050 4 GB). If CUDA fails or is absent, the classifier falls back to CPU automatically (or force `--device cpu`).
- **DharmX category URL filter returns 0 items:** DharmX uses folder names like `#category/mountain`, `#category/nature`, `#category/anime`, or `#category/all` rather than `#category/landscape`.
