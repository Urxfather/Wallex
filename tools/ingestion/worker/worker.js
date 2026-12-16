/**
 * Wallex Cloudflare Worker (`wallex-api`) — Extended Admin Upload, ImageKit & D1 Persistence
 *
 * Preserves existing public endpoints:
 *   GET /
 *   GET /api/health
 *   GET /api/categories
 *   GET /api/wallpapers
 *   GET /api/wallpapers/:id
 *
 * Administrative Bearer-authenticated endpoints (`WALLEX_ADMIN_TOKEN`):
 *   GET  /api/admin/check-duplicate
 *   POST /api/admin/upload-auth
 *   POST /api/admin/upload-finalize
 *   POST /api/admin/upload
 *
 * Required Wrangler Secrets / Vars:
 *   IMAGEKIT_PRIVATE_KEY
 *   IMAGEKIT_PUBLIC_KEY
 *   WALLEX_ADMIN_TOKEN
 *
 * Required D1 Binding:
 *   DB
 */

const MAX_FILE_BYTES = 35 * 1024 * 1024;
const MAX_THUMB_BYTES = 5 * 1024 * 1024;
const MAX_LIVE_VIDEO_BYTES = 100 * 1024 * 1024;
const ALLOWED_UPLOAD_FOLDERS = new Set([
  "/wallex/wallpapers",
  "/wallex/thumbnails",
  "/wallex/live-videos",
  "/wallex/live-thumbnails",
]);

function appendImageKitTransform(url, tr) {
  const raw = String(url || "").trim();
  if (!raw) return "";
  const normalized = raw.replace(/\?(tr=[^&#]+)/, "&$1");
  if (/([?&])tr=/.test(normalized)) return normalized;
  return `${normalized}${normalized.includes("?") ? "&" : "?"}tr=${tr}`;
}

function detectImageSignature(bytes) {
  if (!bytes || bytes.length < 12) return null;
  // JPEG
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg";
  // PNG
  if (bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) return "image/png";
  // GIF
  if (bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46) return "image/gif";
  // WebP (RIFF....WEBP)
  if (
    bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46 &&
    bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  // BMP
  if (bytes[0] === 0x42 && bytes[1] === 0x4d) return "image/bmp";
  // TIFF
  if (
    (bytes[0] === 0x49 && bytes[1] === 0x49 && bytes[2] === 0x2a && bytes[3] === 0x00) ||
    (bytes[0] === 0x4d && bytes[1] === 0x4d && bytes[2] === 0x00 && bytes[3] === 0x2a)
  ) {
    return "image/tiff";
  }
  // AVIF (ftypavif / ftypavis)
  if (
    bytes[4] === 0x66 && bytes[5] === 0x74 && bytes[6] === 0x79 && bytes[7] === 0x70 &&
    bytes[8] === 0x61 && bytes[9] === 0x76 && bytes[10] === 0x69
  ) {
    return "image/avif";
  }
  return null;
}

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, PATCH, DELETE, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, Authorization",
};

function jsonResponse(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      ...CORS_HEADERS,
    },
  });
}

async function sha256Hex(buffer) {
  const digest = await crypto.subtle.digest("SHA-256", buffer);
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

async function hmacSha1Hex(secret, message) {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-1" },
    false,
    ["sign"]
  );
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode(message));
  return Array.from(new Uint8Array(sig))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function normalizeCollection(raw) {
  return String(raw || "").trim().toLowerCase() === "community" ? "community" : "curated";
}

function parseTags(raw) {
  if (Array.isArray(raw)) {
    return [...new Set(raw.map((t) => String(t).trim()).filter(Boolean))].slice(0, 16);
  }
  const rawStr = String(raw || "[]").trim();
  try {
    const parsed = JSON.parse(rawStr);
    if (Array.isArray(parsed)) {
      return [...new Set(parsed.map((t) => String(t).trim()).filter(Boolean))].slice(0, 16);
    }
  } catch {
    // Fallback to comma-separated tags
  }
  return rawStr
    .split(",")
    .map((t) => t.trim())
    .filter(Boolean)
    .slice(0, 16);
}

const ALLOWED_IMAGE_MIMES = new Set([
  "image/jpeg",
  "image/jpg",
  "image/png",
  "image/webp",
  "image/gif",
  "image/bmp",
  "image/tiff",
  "image/avif",
]);

function inferFormatFromDetails(details, fallback = "") {
  const mime = String(details?.mime || "").trim().toLowerCase();
  const map = {
    "image/jpeg": "JPEG",
    "image/jpg": "JPEG",
    "image/png": "PNG",
    "image/webp": "WEBP",
    "image/gif": "GIF",
    "image/bmp": "BMP",
    "image/tiff": "TIFF",
    "image/avif": "AVIF",
  };
  if (map[mime]) return map[mime];
  const ext = String(details?.filePath || details?.name || "").split(".").pop().toLowerCase();
  const extMap = {
    jpg: "JPEG",
    jpeg: "JPEG",
    png: "PNG",
    webp: "WEBP",
    gif: "GIF",
    bmp: "BMP",
    tiff: "TIFF",
    tif: "TIFF",
    avif: "AVIF",
  };
  return extMap[ext] || String(fallback || "").trim().toUpperCase().slice(0, 16);
}

async function hasCollectionColumn(env) {
  try {
    const { results } = await env.DB.prepare("PRAGMA table_info(wallpapers)").all();
    return Array.isArray(results) && results.some((col) => col && col.name === "collection");
  } catch {
    return false;
  }
}

async function hasCategoryMetadataColumns(env) {
  try {
    const { results } = await env.DB.prepare("PRAGMA table_info(categories)").all();
    if (!Array.isArray(results)) return false;
    const names = new Set(results.map((col) => col && col.name).filter(Boolean));
    return names.has("icon_name") && names.has("accent_hex");
  } catch {
    return false;
  }
}

async function handleAdminAddCategory(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== "object") {
    return jsonResponse({ error: "Invalid JSON payload" }, 400);
  }

  const name = String(body.name || "").trim();
  if (name.length < 2 || name.length > 48) {
    return jsonResponse({ error: "Category name must be between 2 and 48 characters" }, 400);
  }
  const slug = slugify(name, "");
  if (!slug || slug.length < 2) {
    return jsonResponse({ error: "Category name must contain letters or numbers" }, 400);
  }

  const description = String(body.description || "").trim().slice(0, 160);
  const rawIcon = String(body.icon_name || "view-grid-symbolic").trim();
  if (!/^[a-z0-9-]{2,64}$/.test(rawIcon)) {
    return jsonResponse({ error: "Invalid category icon name" }, 400);
  }
  const rawAccent = String(body.accent_hex || "#7C5CFF").trim();
  if (!/^#[0-9a-fA-F]{6}$/.test(rawAccent)) {
    return jsonResponse({ error: "Accent color must be a 6-digit hex code like #7C5CFF" }, 400);
  }
  const accentHex = rawAccent.toUpperCase();

  const existing = await env.DB.prepare(
    "SELECT id, slug, name FROM categories WHERE LOWER(slug) = LOWER(?) OR LOWER(name) = LOWER(?) LIMIT 1"
  )
    .bind(slug, name)
    .first();
  if (existing) {
    return jsonResponse(
      { error: `Category "${existing.name || existing.slug}" already exists`, duplicate: true },
      409
    );
  }

  const id = `cat_${slug}`;
  const hasMeta = await hasCategoryMetadataColumns(env);
  if (hasMeta) {
    await env.DB.prepare(
      "INSERT INTO categories (id, slug, name, description, icon_name, accent_hex) VALUES (?, ?, ?, ?, ?, ?)"
    )
      .bind(id, slug, name, description, rawIcon, accentHex)
      .run();
  } else {
    await env.DB.prepare(
      "INSERT INTO categories (id, slug, name, description) VALUES (?, ?, ?, ?)"
    )
      .bind(id, slug, name, description)
      .run();
  }

  return jsonResponse(
    {
      ok: true,
      category: {
        id,
        slug,
        name,
        description,
        icon_name: rawIcon,
        accent_hex: accentHex,
      },
    },
    201
  );
}

async function fetchImageKitFileDetails(env, fileId) {
  if (!env.IMAGEKIT_PRIVATE_KEY) {
    throw new Error("IMAGEKIT_PRIVATE_KEY secret is not configured on the Worker");
  }
  const auth = "Basic " + btoa(`${env.IMAGEKIT_PRIVATE_KEY}:`);
  const fetchOpts = {
    method: "GET",
    headers: { Authorization: auth },
  };
  if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
    fetchOpts.signal = AbortSignal.timeout(25000);
  }
  const res = await fetch(`https://api.imagekit.io/v1/files/${encodeURIComponent(fileId)}/details`, fetchOpts);
  if (res.status === 404 || res.status === 400) {
    return { notFound: true, status: res.status };
  }
  if (!res.ok) {
    const txt = await res.text();
    throw new Error(`ImageKit verification HTTP ${res.status}: ${txt.slice(0, 240)}`);
  }
  return { notFound: false, details: await res.json() };
}

async function insertWallpaperRecord(env, record) {
  const supportCollection = await hasCollectionColumn(env);
  const cols = [
    "id",
    "title",
    "description",
    "category_slug",
    "image_url",
    "thumbnail_url",
    "imagekit_file_id",
    "imagekit_thumbnail_id",
    "width",
    "height",
    "format",
    "file_size_bytes",
    "source_name",
    "source_url",
    "original_url",
    ...(supportCollection ? ["collection"] : []),
    "sha256_hash",
    "phash_hex",
    "license_status",
    "ai_model_name",
    "ai_model_version",
    "ai_confidence",
    "needs_review",
    "ingested_at",
  ];
  const vals = [
    record.id,
    record.title,
    record.description,
    record.category_slug,
    record.image_url,
    record.thumbnail_url,
    record.imagekit_file_id,
    record.imagekit_thumbnail_id,
    record.width,
    record.height,
    record.format,
    record.file_size_bytes,
    record.source_name,
    record.source_url,
    record.original_url,
    ...(supportCollection ? [record.collection] : []),
    record.sha256_hash,
    record.phash_hex,
    record.license_status,
    record.ai_model_name,
    record.ai_model_version,
    record.ai_confidence,
    record.needs_review,
    record.ingested_at,
  ];
  const placeholders = cols.map(() => "?").join(", ");
  const stmts = [
    env.DB.prepare("INSERT OR IGNORE INTO categories (slug, name) VALUES (?, ?)").bind(
      record.category_slug,
      record.category_name
    ),
    env.DB.prepare(`INSERT INTO wallpapers (${cols.join(", ")}) VALUES (${placeholders})`).bind(...vals),
  ];

  for (const tag of record.tags) {
    const tagSlug = slugify(tag, "tag");
    stmts.push(env.DB.prepare("INSERT OR IGNORE INTO tags (slug, name) VALUES (?, ?)").bind(tagSlug, tag));
    stmts.push(
      env.DB.prepare("INSERT OR IGNORE INTO wallpaper_tags (wallpaper_id, tag_slug) VALUES (?, ?)").bind(
        record.id,
        tagSlug
      )
    );
  }
  await env.DB.batch(stmts);
  return supportCollection;
}

async function timingSafeTokenEqual(provided, expected) {
  if (!provided || !expected) return false;
  const enc = new TextEncoder();
  const a = new Uint8Array(await crypto.subtle.digest("SHA-256", enc.encode(provided)));
  const b = new Uint8Array(await crypto.subtle.digest("SHA-256", enc.encode(expected)));
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

async function requireAdmin(request, env) {
  const authHeader = request.headers.get("Authorization") || "";
  const match = authHeader.match(/^Bearer\s+(.+)$/i);
  const provided = match ? match[1].trim() : "";
  const ok = await timingSafeTokenEqual(provided, env.WALLEX_ADMIN_TOKEN || "");
  return ok;
}

function slugify(value, fallback = "item") {
  const clean = String(value || "")
    .toLowerCase()
    .trim()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return clean || fallback;
}

function titleCaseFromSlug(slug) {
  return String(slug || "Other")
    .split("-")
    .filter(Boolean)
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(" ");
}

function sanitizeFileName(name, fallback = "wallpaper.jpg") {
  const clean = String(name || "")
    .replace(/[^a-zA-Z0-9._-]+/g, "_")
    .replace(/^[._-]+|[._-]+$/g, "");
  return clean || fallback;
}

async function uploadToImageKit(env, fileBlob, fileName, folder, retries = 2) {
  if (!env.IMAGEKIT_PRIVATE_KEY) {
    throw new Error("IMAGEKIT_PRIVATE_KEY secret is not configured on the Worker");
  }
  const auth = "Basic " + btoa(`${env.IMAGEKIT_PRIVATE_KEY}:`);
  let lastError = null;

  for (let attempt = 0; attempt <= retries; attempt++) {
    try {
      const form = new FormData();
      form.append("file", fileBlob, fileName);
      form.append("fileName", fileName);
      form.append("folder", folder);
      form.append("useUniqueFileName", "true");

      const fetchOpts = {
        method: "POST",
        headers: { Authorization: auth },
        body: form,
      };
      if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
        fetchOpts.signal = AbortSignal.timeout(45000);
      }
      const res = await fetch("https://upload.imagekit.io/api/v1/files/upload", fetchOpts);
      if (res.ok) {
        return await res.json();
      }
      const errBody = await res.text();
      lastError = new Error(`ImageKit HTTP ${res.status}: ${errBody.slice(0, 300)}`);
      if (res.status >= 400 && res.status < 500 && res.status !== 429) {
        break;
      }
    } catch (err) {
      lastError = err;
    }
    if (attempt < retries) {
      await new Promise((r) => setTimeout(r, 400 * (attempt + 1)));
    }
  }
  throw lastError || new Error("ImageKit upload failed");
}

async function deleteFromImageKit(env, fileId) {
  if (!fileId || !env.IMAGEKIT_PRIVATE_KEY) return;
  const auth = "Basic " + btoa(`${env.IMAGEKIT_PRIVATE_KEY}:`);
  try {
    await fetch(`https://api.imagekit.io/api/v1/files/${encodeURIComponent(fileId)}`, {
      method: "DELETE",
      headers: { Authorization: auth },
    });
  } catch {
    // Best-effort rollback
  }
}

async function handleCheckDuplicate(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  const url = new URL(request.url);
  const sha256 = (url.searchParams.get("sha256") || "").trim();
  const originalUrl = (url.searchParams.get("original_url") || "").trim();

  if (!sha256 && !originalUrl) {
    return jsonResponse({ error: "Provide sha256 or original_url query parameter" }, 400);
  }

  let match = null;
  if (sha256) {
    match = await env.DB.prepare("SELECT id, title, image_url, thumbnail_url, original_url, sha256_hash FROM wallpapers WHERE sha256_hash = ? LIMIT 1")
      .bind(sha256)
      .first();
  }
  if (!match && originalUrl) {
    match = await env.DB.prepare("SELECT id, title, image_url, thumbnail_url, original_url, sha256_hash FROM wallpapers WHERE original_url = ? LIMIT 1")
      .bind(originalUrl)
      .first();
  }
  return jsonResponse({ duplicate: Boolean(match), wallpaper: match || null });
}

async function handleAdminUploadAuth(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  if (!env.IMAGEKIT_PRIVATE_KEY) {
    return jsonResponse({ error: "IMAGEKIT_PRIVATE_KEY secret is not configured on the Worker" }, 500);
  }
  if (!env.IMAGEKIT_PUBLIC_KEY) {
    return jsonResponse(
      { error: "IMAGEKIT_PUBLIC_KEY is not configured on the Worker" },
      500
    );
  }

  let body = {};
  if (request.method === "POST") {
    const text = await request.text();
    if (text.trim()) {
      try {
        body = JSON.parse(text);
      } catch {
        return jsonResponse({ error: "Expected JSON body" }, 400);
      }
    }
  }

  const requestedFolder = String(body.folder || "/wallex/wallpapers")
    .trim()
    .replace(/\/+$/, "") || "/wallex/wallpapers";
  if (!ALLOWED_UPLOAD_FOLDERS.has(requestedFolder)) {
    return jsonResponse({ error: "Unsupported upload folder" }, 400);
  }
  const maxBytesForFolder =
    requestedFolder === "/wallex/live-videos"
      ? MAX_LIVE_VIDEO_BYTES
      : requestedFolder === "/wallex/thumbnails" || requestedFolder === "/wallex/live-thumbnails"
        ? MAX_THUMB_BYTES
        : MAX_FILE_BYTES;

  const sha256Hash = String(body.sha256_hash || "").trim().toLowerCase();
  const fileSizeBytes = Number.parseInt(String(body.file_size_bytes || "0"), 10) || 0;
  if (fileSizeBytes < 0 || fileSizeBytes > maxBytesForFolder) {
    return jsonResponse(
      { error: `File size exceeds maximum limit (${maxBytesForFolder} bytes)` },
      413
    );
  }
  if (requestedFolder === "/wallex/wallpapers" && sha256Hash) {
    if (!/^[0-9a-f]{64}$/.test(sha256Hash)) {
      return jsonResponse({ error: "Invalid sha256_hash format" }, 400);
    }
    const existingByHash = await env.DB.prepare(
      "SELECT id, title, image_url, thumbnail_url, category_slug, sha256_hash FROM wallpapers WHERE sha256_hash = ? LIMIT 1"
    )
      .bind(sha256Hash)
      .first();
    if (existingByHash) {
      return jsonResponse({ ok: true, duplicate: true, wallpaper: existingByHash }, 200);
    }
  }

  const token = crypto.randomUUID();
  const expire = Math.floor(Date.now() / 1000) + 900; // 15 min TTL
  const signature = await hmacSha1Hex(env.IMAGEKIT_PRIVATE_KEY, `${token}${expire}`);

  return jsonResponse({
    ok: true,
    duplicate: false,
    upload_url: "https://upload.imagekit.io/api/v1/files/upload",
    public_key: env.IMAGEKIT_PUBLIC_KEY,
    folder: requestedFolder,
    use_unique_file_name: true,
    token,
    expire,
    signature,
    max_file_bytes: maxBytesForFolder,
  });
}

async function handleAdminUploadFinalize(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  if (!env.IMAGEKIT_PRIVATE_KEY) {
    return jsonResponse({ error: "IMAGEKIT_PRIVATE_KEY secret is not configured on the Worker" }, 500);
  }

  let body;
  try {
    body = await request.json();
  } catch {
    return jsonResponse({ error: "Expected JSON body" }, 400);
  }

  const fileId = String(body?.file_id || "").trim();
  if (!/^[a-zA-Z0-9_-]{6,128}$/.test(fileId)) {
    return jsonResponse({ error: "Missing or invalid ImageKit file_id" }, 400);
  }

  const sha256Hash = String(body?.sha256_hash || "").trim().toLowerCase();
  if (sha256Hash && !/^[0-9a-f]{64}$/.test(sha256Hash)) {
    return jsonResponse({ error: "Invalid sha256_hash format" }, 400);
  }

  // Idempotency check for already-finalized fileId
  const existingByFileId = await env.DB.prepare(
    "SELECT id, title, image_url, thumbnail_url, category_slug, imagekit_file_id, sha256_hash FROM wallpapers WHERE imagekit_file_id = ? LIMIT 1"
  )
    .bind(fileId)
    .first();
  if (existingByFileId) {
    return jsonResponse({ ok: true, duplicate: true, wallpaper: existingByFileId }, 200);
  }

  // Authoritative server-side lookup in ImageKit before D1 write
  const lookup = await fetchImageKitFileDetails(env, fileId);
  if (lookup.notFound || !lookup.details) {
    return jsonResponse({ error: "Uploaded ImageKit file could not be found or verified" }, 422);
  }

  const details = lookup.details;
  const imageUrl = String(details.url || "").trim();
  const filePath = String(details.filePath || "").trim();
  const mime = String(details.mime || "").trim().toLowerCase();
  const ikWidth = Math.max(0, Number.parseInt(String(details.width || "0"), 10) || 0);
  const ikHeight = Math.max(0, Number.parseInt(String(details.height || "0"), 10) || 0);
  const ikSize = Math.max(0, Number.parseInt(String(details.size || "0"), 10) || 0);

  if (!imageUrl.startsWith("https://")) {
    await deleteFromImageKit(env, fileId);
    return jsonResponse({ error: "Verified ImageKit URL must use HTTPS" }, 422);
  }
  const expectedPrefix = String(env.IMAGEKIT_URL_ENDPOINT || "").trim().replace(/\/+$/, "");
  if (expectedPrefix && !imageUrl.startsWith(`${expectedPrefix}/`)) {
    return jsonResponse({ error: "ImageKit URL endpoint mismatch" }, 422);
  }
  if (filePath && !filePath.startsWith("/wallex/wallpapers/")) {
    return jsonResponse({ error: "Uploaded file is outside the permitted /wallex/wallpapers folder" }, 422);
  }
  const isAllowedImage =
    details.fileType === "image" &&
    (!mime || ALLOWED_IMAGE_MIMES.has(mime)) &&
    ikWidth > 0 &&
    ikHeight > 0 &&
    ikSize > 0 &&
    ikSize <= MAX_FILE_BYTES;
  if (!isAllowedImage) {
    await deleteFromImageKit(env, fileId);
    return jsonResponse(
      { error: "Uploaded ImageKit asset failed image type, dimension, or size validation" },
      415
    );
  }

  const thumbFileId = String(body?.thumbnail_file_id || "").trim();
  if (thumbFileId && !/^[a-zA-Z0-9_-]{6,128}$/.test(thumbFileId)) {
    return jsonResponse({ error: "Invalid thumbnail_file_id" }, 400);
  }

  // Content deduplication before inserting
  if (sha256Hash) {
    const existingByHash = await env.DB.prepare(
      "SELECT id, title, image_url, thumbnail_url, category_slug, sha256_hash FROM wallpapers WHERE sha256_hash = ? LIMIT 1"
    )
      .bind(sha256Hash)
      .first();
    if (existingByHash) {
      await deleteFromImageKit(env, fileId);
      if (thumbFileId) await deleteFromImageKit(env, thumbFileId);
      return jsonResponse({ ok: true, duplicate: true, wallpaper: existingByHash }, 200);
    }
  }

  let thumbnailUrl = appendImageKitTransform(imageUrl, "w-640,c-at_max,f-webp,q-82");
  let imagekitThumbnailId = "";
  if (thumbFileId) {
    const thumbLookup = await fetchImageKitFileDetails(env, thumbFileId);
    if (thumbLookup.notFound || !thumbLookup.details) {
      await deleteFromImageKit(env, fileId);
      return jsonResponse({ error: "Uploaded thumbnail asset could not be verified in ImageKit" }, 422);
    }
    const td = thumbLookup.details;
    const tUrl = String(td.url || "").trim();
    const tPath = String(td.filePath || "").trim();
    const tMime = String(td.mime || "").trim().toLowerCase();
    const tw = Math.max(0, Number.parseInt(String(td.width || "0"), 10) || 0);
    const th = Math.max(0, Number.parseInt(String(td.height || "0"), 10) || 0);
    const tSize = Math.max(0, Number.parseInt(String(td.size || "0"), 10) || 0);
    const thumbValid =
      tUrl.startsWith("https://") &&
      (!expectedPrefix || tUrl.startsWith(`${expectedPrefix}/`)) &&
      (!tPath || tPath.startsWith("/wallex/thumbnails/")) &&
      td.fileType === "image" &&
      (!tMime || ALLOWED_IMAGE_MIMES.has(tMime)) &&
      tw > 0 &&
      th > 0 &&
      tSize > 0 &&
      tSize <= MAX_THUMB_BYTES;
    if (!thumbValid) {
      await deleteFromImageKit(env, fileId);
      await deleteFromImageKit(env, thumbFileId);
      return jsonResponse({ error: "Uploaded thumbnail failed validation" }, 415);
    }
    thumbnailUrl = tUrl;
    imagekitThumbnailId = thumbFileId;
  }

  const collection = normalizeCollection(body?.collection);
  const title =
    String(body?.title || "").trim().slice(0, 240) ||
    sanitizeFileName(details.name || filePath.split("/").pop(), "Untitled");
  const description = String(body?.description || "").trim().slice(0, 1000);
  const categorySlug = slugify(body?.category_slug || body?.category || "other", "other").slice(0, 64);
  const categoryName = titleCaseFromSlug(categorySlug);
  const tags = parseTags(body?.tags);
  const defaultSource = collection === "community" ? "Community Upload" : "Curated Upload";
  const sourceName = String(body?.source_name || defaultSource).trim().slice(0, 120) || defaultSource;
  const sourceUrl = String(body?.source_url || "").trim().slice(0, 1024);
  const originalUrl = String(body?.original_url || "").trim().slice(0, 1024);
  const licenseStatus = String(body?.license_status || "requires_attribution_review").trim().slice(0, 64);
  const format = inferFormatFromDetails(details, body?.format);
  const idSeed = sha256Hash || fileId.toLowerCase();
  const wallpaperId = `${slugify(title, "wall")}-${idSeed.slice(0, 10)}`;
  const nowIso = new Date().toISOString();

  const record = {
    id: wallpaperId,
    title,
    description,
    category_slug: categorySlug,
    category_name: categoryName,
    image_url: imageUrl,
    thumbnail_url: thumbnailUrl,
    imagekit_file_id: fileId,
    imagekit_thumbnail_id: imagekitThumbnailId,
    width: ikWidth,
    height: ikHeight,
    format,
    file_size_bytes: ikSize,
    source_name: sourceName,
    source_url: sourceUrl,
    original_url: originalUrl,
    collection,
    sha256_hash: sha256Hash || null,
    phash_hex: "",
    license_status: licenseStatus,
    ai_model_name: "",
    ai_model_version: "",
    ai_confidence: 0,
    needs_review: 0,
    tags,
    ingested_at: nowIso,
  };

  try {
    await insertWallpaperRecord(env, record);
    return jsonResponse(
      {
        ok: true,
        duplicate: false,
        wallpaper: {
          id: record.id,
          title: record.title,
          description: record.description,
          category_slug: record.category_slug,
          category_name: record.category_name,
          collection: record.collection,
          image_url: record.image_url,
          thumbnail_url: record.thumbnail_url,
          imagekit_file_id: record.imagekit_file_id,
          width: record.width,
          height: record.height,
          format: record.format,
          file_size_bytes: record.file_size_bytes,
          sha256_hash: record.sha256_hash,
          source_name: record.source_name,
          source_url: record.source_url,
          original_url: record.original_url,
          license_status: record.license_status,
          tags: record.tags,
          ingested_at: record.ingested_at,
        },
      },
      201
    );
  } catch (err) {
    await deleteFromImageKit(env, fileId);
    if (thumbFileId) await deleteFromImageKit(env, thumbFileId);
    return jsonResponse({ error: `Finalize failed cleanly with rollback: ${err.message}` }, 500);
  }
}

async function handleAdminUpload(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }

  let form;
  try {
    form = await request.formData();
  } catch {
    return jsonResponse({ error: "Expected multipart/form-data payload" }, 400);
  }

  const file = form.get("file");
  if (!file || typeof file === "string") {
    return jsonResponse({ error: "Missing multipart file field 'file'" }, 400);
  }

  const thumbFile = form.get("thumbnail");
  const title = String(form.get("title") || "").trim().slice(0, 240) || sanitizeFileName(file.name, "Untitled");
  const description = String(form.get("description") || "").trim().slice(0, 1000);
  const sourceName = String(form.get("source_name") || "Local Upload").trim().slice(0, 120);
  const sourceUrl = String(form.get("source_url") || "").trim().slice(0, 1024);
  const originalUrl = String(form.get("original_url") || "").trim().slice(0, 1024);
  const categorySlug = slugify(form.get("category_slug") || "other", "other").slice(0, 64);
  const categoryName = titleCaseFromSlug(categorySlug);
  const collection = normalizeCollection(form.get("collection"));
  const tags = parseTags(form.get("tags"));

  const width = Math.max(0, Number.parseInt(String(form.get("width") || "0"), 10) || 0);
  const height = Math.max(0, Number.parseInt(String(form.get("height") || "0"), 10) || 0);
  const format = String(form.get("format") || "").trim().toUpperCase().slice(0, 16);
  const fileBuf = await file.arrayBuffer();
  if (fileBuf.byteLength === 0) {
    return jsonResponse({ error: "Uploaded file is empty (0 bytes)" }, 400);
  }
  if (fileBuf.byteLength > MAX_FILE_BYTES) {
    return jsonResponse({ error: `Uploaded file exceeds maximum limit (${MAX_FILE_BYTES} bytes)` }, 413);
  }
  const detectedMime = detectImageSignature(new Uint8Array(fileBuf));
  if (!detectedMime) {
    return jsonResponse({ error: "Unsupported or invalid image file signature" }, 415);
  }

  const fileSizeBytes = Number.parseInt(String(form.get("file_size_bytes") || fileBuf.byteLength), 10) || fileBuf.byteLength;
  const computedSha256 = await sha256Hex(fileBuf);
  const providedSha = String(form.get("sha256_hash") || "").trim().toLowerCase();
  if (providedSha && providedSha !== computedSha256) {
    return jsonResponse({ error: "SHA-256 checksum mismatch for uploaded image" }, 400);
  }
  const sha256Hash = computedSha256;
  const phashHex = String(form.get("phash_hex") || "").trim().toLowerCase().slice(0, 32);
  const licenseStatus = String(form.get("license_status") || "requires_attribution_review").trim().slice(0, 64);
  const aiModelName = String(form.get("ai_model_name") || "").trim().slice(0, 64);
  const aiModelVersion = String(form.get("ai_model_version") || "").trim().slice(0, 128);
  const aiConfidence = Math.min(1, Math.max(0, Number.parseFloat(String(form.get("ai_confidence") || "0")) || 0));
  const needsReview = String(form.get("needs_review") || "0") === "1" || String(form.get("needs_review") || "").toLowerCase() === "true" ? 1 : 0;

  // Idempotent duplicate check BEFORE calling ImageKit
  const existingByHash = await env.DB.prepare(
    "SELECT id, title, image_url, thumbnail_url, category_slug, sha256_hash FROM wallpapers WHERE sha256_hash = ? LIMIT 1"
  )
    .bind(sha256Hash)
    .first();

  if (existingByHash) {
    return jsonResponse({ ok: true, duplicate: true, wallpaper: existingByHash }, 200);
  }

  if (originalUrl) {
    const existingByUrl = await env.DB.prepare(
      "SELECT id, title, image_url, thumbnail_url, category_slug, original_url FROM wallpapers WHERE original_url = ? LIMIT 1"
    )
      .bind(originalUrl)
      .first();
    if (existingByUrl) {
      return jsonResponse({ ok: true, duplicate: true, wallpaper: existingByUrl }, 200);
    }
  }

  let origUpload = null;
  let thumbUpload = null;

  try {
    const origName = sanitizeFileName(file.name, `${sha256Hash.slice(0, 12)}.jpg`);
    origUpload = await uploadToImageKit(
      env,
      new Blob([fileBuf], { type: detectedMime }),
      origName,
      "/wallex/wallpapers"
    );

    let thumbnailUrl = appendImageKitTransform(origUpload.url, "w-640,c-at_max,f-webp,q-82");
    let thumbId = "";

    if (thumbFile && typeof thumbFile !== "string") {
      const thumbBuf = await thumbFile.arrayBuffer();
      if (thumbBuf.byteLength === 0 || thumbBuf.byteLength > MAX_THUMB_BYTES) {
        throw new Error(`Invalid thumbnail size (${thumbBuf.byteLength} bytes)`);
      }
      const thumbMime = detectImageSignature(new Uint8Array(thumbBuf));
      if (!thumbMime) {
        throw new Error("Invalid thumbnail image signature");
      }
      const thumbName = sanitizeFileName(thumbFile.name, `${sha256Hash.slice(0, 12)}_thumb.webp`);
      thumbUpload = await uploadToImageKit(
        env,
        new Blob([thumbBuf], { type: thumbMime }),
        thumbName,
        "/wallex/thumbnails"
      );
      thumbnailUrl = thumbUpload.url;
      thumbId = thumbUpload.fileId || "";
    }

    const wallpaperId = `${slugify(title, "wall")}-${sha256Hash.slice(0, 10)}`;
    const nowIso = new Date().toISOString();

    await insertWallpaperRecord(env, {
      id: wallpaperId,
      title,
      description,
      category_slug: categorySlug,
      category_name: categoryName,
      image_url: origUpload.url,
      thumbnail_url: thumbnailUrl,
      imagekit_file_id: origUpload.fileId || "",
      imagekit_thumbnail_id: thumbId,
      width: width || origUpload.width || 0,
      height: height || origUpload.height || 0,
      format,
      file_size_bytes: fileSizeBytes,
      source_name: sourceName,
      source_url: sourceUrl,
      original_url: originalUrl,
      collection,
      sha256_hash: sha256Hash,
      phash_hex: phashHex,
      license_status: licenseStatus,
      ai_model_name: aiModelName,
      ai_model_version: aiModelVersion,
      ai_confidence: aiConfidence,
      needs_review: needsReview,
      tags,
      ingested_at: nowIso,
    });

    return jsonResponse(
      {
        ok: true,
        duplicate: false,
        wallpaper: {
          id: wallpaperId,
          title,
          description,
          category_slug: categorySlug,
          collection,
          image_url: origUpload.url,
          thumbnail_url: thumbnailUrl,
          width: width || origUpload.width || 0,
          height: height || origUpload.height || 0,
          format,
          file_size_bytes: fileSizeBytes,
          sha256_hash: sha256Hash,
          phash_hex: phashHex,
          source_name: sourceName,
          source_url: sourceUrl,
          original_url: originalUrl,
          license_status: licenseStatus,
          ai_model_name: aiModelName,
          ai_model_version: aiModelVersion,
          ai_confidence: aiConfidence,
          needs_review: Boolean(needsReview),
          tags,
          ingested_at: nowIso,
        },
      },
      201
    );
  } catch (err) {
    // Roll back uploaded ImageKit assets if D1 persistence failed
    if (origUpload && origUpload.fileId) await deleteFromImageKit(env, origUpload.fileId);
    if (thumbUpload && thumbUpload.fileId) await deleteFromImageKit(env, thumbUpload.fileId);
    return jsonResponse({ error: `Ingestion failed cleanly with rollback: ${err.message}` }, 500);
  }
}

async function handleAdminCreateLiveWallpaper(request, env) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== "object") {
    return jsonResponse({ error: "Invalid JSON body" }, 400);
  }
  const title = String(body.title || "").trim().slice(0, 240);
  const videoUrl = String(body.video_url || "").trim().slice(0, 1024);
  if (!title || !videoUrl) {
    return jsonResponse({ error: "title and video_url are required" }, 400);
  }
  const id = String(body.id || "").trim() || `live-${slugify(title, "video")}-${Date.now()}`;
  const description = String(body.description || "").trim().slice(0, 1000);
  const thumbnailUrl = String(body.thumbnail_url || "").trim().slice(0, 1024);
  if (!thumbnailUrl.startsWith("https://")) {
    return jsonResponse({ error: "A valid HTTPS thumbnail_url is required for live wallpapers" }, 400);
  }
  const imagekitFileId = String(body.imagekit_file_id || "").trim().slice(0, 128);
  const imagekitThumbId = String(body.imagekit_thumbnail_id || "").trim().slice(0, 128);
  const categorySlug = slugify(body.category_slug || "abstract", "abstract").slice(0, 64);
  const durationSecs = Math.max(0, Number(body.duration_secs || 0) || 0);
  const width = Math.max(0, Number.parseInt(String(body.width || "0"), 10) || 0);
  const height = Math.max(0, Number.parseInt(String(body.height || "0"), 10) || 0);
  const fileSizeBytes = Math.max(0, Number.parseInt(String(body.file_size_bytes || "0"), 10) || 0);
  const videoFormat = String(body.video_format || "MP4").trim().toUpperCase().slice(0, 16);
  const hasAudio = body.has_audio ? 1 : 0;
  const audioAllowed = body.audio_allowed === false ? 0 : 1;
  const published = body.published === false ? 0 : 1;
  const createdAt = String(body.created_at || new Date().toISOString());

  await env.DB.prepare(
    `INSERT INTO live_wallpapers (
      id, title, description, video_url, thumbnail_url, imagekit_file_id, imagekit_thumbnail_id,
      category_slug, duration_secs, width, height, file_size_bytes, video_format,
      has_audio, audio_allowed, published, created_at
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ON CONFLICT(id) DO UPDATE SET
      title = excluded.title,
      description = excluded.description,
      video_url = excluded.video_url,
      thumbnail_url = excluded.thumbnail_url,
      imagekit_file_id = excluded.imagekit_file_id,
      imagekit_thumbnail_id = excluded.imagekit_thumbnail_id,
      category_slug = excluded.category_slug,
      duration_secs = excluded.duration_secs,
      width = excluded.width,
      height = excluded.height,
      file_size_bytes = excluded.file_size_bytes,
      video_format = excluded.video_format,
      has_audio = excluded.has_audio,
      audio_allowed = excluded.audio_allowed,
      published = excluded.published`
  )
    .bind(
      id, title, description, videoUrl, thumbnailUrl, imagekitFileId, imagekitThumbId,
      categorySlug, durationSecs, width, height, fileSizeBytes, videoFormat,
      hasAudio, audioAllowed, published, createdAt
    )
    .run();

  return jsonResponse(
    {
      ok: true,
      live_wallpaper: {
        id,
        title,
        description,
        video_url: videoUrl,
        thumbnail_url: thumbnailUrl,
        category_slug: categorySlug,
        duration_secs: durationSecs,
        width,
        height,
        file_size_bytes: fileSizeBytes,
        video_format: videoFormat,
        has_audio: Boolean(hasAudio),
        audio_allowed: Boolean(audioAllowed),
        published: Boolean(published),
        created_at: createdAt,
      },
    },
    201
  );
}

async function handleAdminUpdateLiveWallpaper(request, env, id) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  const existing = await env.DB.prepare("SELECT * FROM live_wallpapers WHERE id = ? LIMIT 1").bind(id).first();
  if (!existing) {
    return jsonResponse({ error: "Live wallpaper not found" }, 404);
  }
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== "object") {
    return jsonResponse({ error: "Invalid JSON body" }, 400);
  }
  const title = body.title !== undefined ? String(body.title).trim().slice(0, 240) : existing.title;
  const description = body.description !== undefined ? String(body.description).trim().slice(0, 1000) : existing.description;
  const categorySlug = body.category_slug !== undefined ? slugify(body.category_slug, "abstract") : existing.category_slug;
  const published = body.published !== undefined ? (body.published ? 1 : 0) : existing.published;
  const audioAllowed = body.audio_allowed !== undefined ? (body.audio_allowed ? 1 : 0) : existing.audio_allowed;

  await env.DB.prepare(
    "UPDATE live_wallpapers SET title = ?, description = ?, category_slug = ?, published = ?, audio_allowed = ? WHERE id = ?"
  )
    .bind(title, description, categorySlug, published, audioAllowed, id)
    .run();
  return jsonResponse({ ok: true, id, published: Boolean(published), audio_allowed: Boolean(audioAllowed) });
}

async function handleAdminDeleteLiveWallpaper(request, env, id) {
  if (!(await requireAdmin(request, env))) {
    return jsonResponse({ error: "Unauthorized" }, 401);
  }
  const existing = await env.DB.prepare(
    "SELECT id, imagekit_file_id, imagekit_thumbnail_id FROM live_wallpapers WHERE id = ? LIMIT 1"
  )
    .bind(id)
    .first();
  if (!existing) {
    return jsonResponse({ error: "Live wallpaper not found" }, 404);
  }
  await env.DB.prepare("DELETE FROM live_wallpapers WHERE id = ?").bind(id).run();
  if (existing.imagekit_file_id) await deleteFromImageKit(env, existing.imagekit_file_id);
  if (existing.imagekit_thumbnail_id) await deleteFromImageKit(env, existing.imagekit_thumbnail_id);
  return jsonResponse({ ok: true, deleted: id });
}

export default {
  async fetch(request, env) {
    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS_HEADERS });
    }

    try {
      const url = new URL(request.url);
      const path = url.pathname;

      if (request.method === "GET" && path === "/") {
        return jsonResponse({ service: "wallex-api", status: "ok" });
      }
      if (request.method === "GET" && path === "/api/health") {
        await env.DB.prepare("SELECT 1").first();
        return jsonResponse({ ok: true, database: "connected" });
      }
      if (request.method === "GET" && path === "/api/categories") {
        const { results } = await env.DB.prepare("SELECT * FROM categories ORDER BY name ASC").all();
        return jsonResponse({ categories: results || [] });
      }
      if (request.method === "GET" && path === "/api/wallpapers") {
        const limit = Math.min(200, Math.max(1, Number.parseInt(url.searchParams.get("limit") || "100", 10) || 100));
        const offset = Math.max(0, Number.parseInt(url.searchParams.get("offset") || "0", 10) || 0);
        const { results } = await env.DB.prepare(`SELECT w.*, c.name AS category_name,
          COALESCE((SELECT json_group_array(t.name) FROM wallpaper_tags wt JOIN tags t ON t.slug = wt.tag_slug WHERE wt.wallpaper_id = w.id), '[]') AS tags_json
          FROM wallpapers w LEFT JOIN categories c ON c.slug = w.category_slug
          WHERE w.needs_review = 0 ORDER BY w.rowid DESC LIMIT ? OFFSET ?`)
          .bind(limit, offset)
          .all();
        return jsonResponse({ wallpapers: results || [], limit, offset });
      }
      if (request.method === "GET" && path.startsWith("/api/wallpapers/")) {
        const id = decodeURIComponent(path.slice("/api/wallpapers/".length));
        const row = await env.DB.prepare(`SELECT w.*, c.name AS category_name,
          COALESCE((SELECT json_group_array(t.name) FROM wallpaper_tags wt JOIN tags t ON t.slug = wt.tag_slug WHERE wt.wallpaper_id = w.id), '[]') AS tags_json
          FROM wallpapers w LEFT JOIN categories c ON c.slug = w.category_slug
          WHERE w.id = ? AND w.needs_review = 0 LIMIT 1`).bind(id).first();
        if (!row) return jsonResponse({ error: "Not found" }, 404);
        return jsonResponse({ wallpaper: row });
      }
      if (request.method === "GET" && path === "/api/admin/check-duplicate") {
        return handleCheckDuplicate(request, env);
      }
      if ((request.method === "GET" || request.method === "POST") && path === "/api/admin/upload-auth") {
        return handleAdminUploadAuth(request, env);
      }
      if (request.method === "POST" && path === "/api/admin/upload-finalize") {
        return handleAdminUploadFinalize(request, env);
      }
      if (request.method === "POST" && path === "/api/admin/categories") {
        return handleAdminAddCategory(request, env);
      }
      if (request.method === "GET" && path === "/api/live-wallpapers") {
        const { results } = await env.DB.prepare(
          "SELECT * FROM live_wallpapers WHERE published = 1 ORDER BY created_at DESC, rowid DESC"
        ).all();
        return jsonResponse({ live_wallpapers: results || [] });
      }
      if (request.method === "GET" && path === "/api/admin/live-wallpapers") {
        if (!(await requireAdmin(request, env))) {
          return jsonResponse({ error: "Unauthorized" }, 401);
        }
        const { results } = await env.DB.prepare(
          "SELECT * FROM live_wallpapers ORDER BY created_at DESC, rowid DESC"
        ).all();
        return jsonResponse({ live_wallpapers: results || [] });
      }
      if (request.method === "POST" && path === "/api/admin/live-wallpapers") {
        return handleAdminCreateLiveWallpaper(request, env);
      }
      if (request.method === "PATCH" && path.startsWith("/api/admin/live-wallpapers/")) {
        const id = decodeURIComponent(path.slice("/api/admin/live-wallpapers/".length));
        return handleAdminUpdateLiveWallpaper(request, env, id);
      }
      if (request.method === "DELETE" && path.startsWith("/api/admin/live-wallpapers/")) {
        const id = decodeURIComponent(path.slice("/api/admin/live-wallpapers/".length));
        return handleAdminDeleteLiveWallpaper(request, env, id);
      }
      if (request.method === "POST" && path === "/api/admin/repair-thumbnails") {
        if (!(await requireAdmin(request, env))) {
          return jsonResponse({ error: "Unauthorized" }, 401);
        }
        const { results } = await env.DB.prepare(
          "SELECT id, image_url, thumbnail_url FROM wallpapers"
        ).all();
        let fixed = 0;
        const stmts = [];
        for (const row of results || []) {
          const curThumb = String(row.thumbnail_url || "").trim();
          const imgUrl = String(row.image_url || "").trim();
          if (!imgUrl) continue;
          let desired = curThumb;
          if (!curThumb) {
            desired = appendImageKitTransform(imgUrl, "w-640,c-at_max,f-webp,q-82");
          } else if (curThumb.includes("?tr=") && curThumb.indexOf("?") < curThumb.indexOf("?tr=")) {
            desired = curThumb.replace("?tr=", "&tr=");
          }
          if (desired && desired !== curThumb) {
            stmts.push(
              env.DB.prepare("UPDATE wallpapers SET thumbnail_url = ? WHERE id = ?").bind(desired, row.id)
            );
            fixed += 1;
          }
        }
        if (stmts.length > 0) {
          await env.DB.batch(stmts);
        }
        return jsonResponse({ ok: true, repaired: fixed });
      }
      if (request.method === "POST" && path === "/api/admin/upload") {
        return handleAdminUpload(request, env);
      }

      return jsonResponse({ error: "Route not found" }, 404);
    } catch (err) {
      return jsonResponse({ error: `Internal worker error: ${err?.message || "unexpected error"}` }, 500);
    }
  },
};
