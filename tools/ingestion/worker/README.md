# Wallex Cloudflare Worker & D1 Deployment Guide

> **Important:** Files in `tools/ingestion/worker/` are deployable source files inside your repository. Editing them locally does **not** automatically update your deployed `wallex-api` Worker on Cloudflare until you run `wrangler deploy`.

## 1. Set Your Existing D1 Database ID

The D1 ID is configured in `wrangler.toml`. Confirm it matches the `wallex-db` UUID shown by `npx wrangler d1 list`.

## 2. Initialize the Empty D1 Database

The current migration replaces the old schema with the schema expected by `worker.js`. It drops the existing tables, so first confirm they are empty. Do not run it on a database containing wallpaper data.

```bash
cd /home/uxf01/Downloads/Wallex
npx wrangler d1 execute wallex-db --remote --file=tools/ingestion/worker/schema_migration.sql
```

Run once after confirming the tables are empty.

If upgrading an existing D1 database that already contains wallpapers, apply the safe additive `collection` column migration instead:

```bash
cd /home/uxf01/Downloads/Wallex
npx wrangler d1 execute wallex-db --remote --file=tools/ingestion/worker/migrations/0002_add_collection.sql
```

## 3. Ensure Required Secrets & Vars Are Set on the Worker

Your secrets remain encrypted on Cloudflare and are never stored in Git:

```bash
cd /home/uxf01/Downloads/Wallex/tools/ingestion/worker
npx wrangler secret put IMAGEKIT_PRIVATE_KEY
npx wrangler secret put IMAGEKIT_PUBLIC_KEY
npx wrangler secret put WALLEX_ADMIN_TOKEN
```

(`IMAGEKIT_PUBLIC_KEY` can alternatively be configured under `[vars]` in `wrangler.toml`; it is required by `POST /api/admin/upload-auth` for direct in-app ImageKit uploads.)

## 4. Deploy Updated `wallex-api` Worker

```bash
cd /home/uxf01/Downloads/Wallex/tools/ingestion/worker
npx wrangler deploy
```

Verify health:

```bash
curl -fsS https://your-wallex-worker.example.workers.dev/api/health
```
