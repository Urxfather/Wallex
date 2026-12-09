import assert from "node:assert/strict";
import crypto from "node:crypto";
import { test } from "node:test";
import worker from "../worker/worker.js";

const VALID_PNG_BYTES = Buffer.from(
  "89504e470d0a1a0a0000000d4948445200000001000000010802000000907753de0000000c49444154789c63f8cfc000000301010018dd8db00000000049454e44ae426082",
  "hex"
);

function makeMockD1({
  existingSha = null,
  existingFileId = null,
  withCollection = false,
  withCategoryMeta = true,
  existingCategories = [],
  failBatch = false,
} = {}) {
  const queries = [];
  const insertedWalls = [];
  const insertedCategories = [];
  return {
    queries,
    insertedWalls,
    insertedCategories,
    prepare(sql) {
      return {
        sql,
        args: [],
        bind(...args) {
          this.args = args;
          return this;
        },
        async first() {
          queries.push({ op: "first", sql, args: this.args });
          if (sql.includes("sha256_hash = ?") && existingSha && this.args[0] === existingSha) {
            return { id: "existing-id-1", title: "Existing Wall", sha256_hash: existingSha };
          }
          if (sql.includes("imagekit_file_id = ?") && existingFileId && this.args[0] === existingFileId) {
            return { id: "existing-ik-1", title: "Existing IK", imagekit_file_id: existingFileId };
          }
          if (sql.includes("FROM categories WHERE LOWER(slug)")) {
            const slug = String(this.args[0] || "").toLowerCase();
            const name = String(this.args[1] || "").toLowerCase();
            return (
              existingCategories.find(
                (c) =>
                  String(c.slug || "").toLowerCase() === slug ||
                  String(c.name || "").toLowerCase() === name
              ) || null
            );
          }
          return null;
        },
        async all() {
          if (sql.includes("PRAGMA table_info(wallpapers)")) {
            if (withCollection) {
              return { results: [{ name: "id" }, { name: "collection" }] };
            }
            return { results: [] };
          }
          if (sql.includes("PRAGMA table_info(categories)")) {
            if (withCategoryMeta) {
              return {
                results: [
                  { name: "id" },
                  { name: "slug" },
                  { name: "name" },
                  { name: "description" },
                  { name: "icon_name" },
                  { name: "accent_hex" },
                ],
              };
            }
            return { results: [{ name: "id" }, { name: "slug" }, { name: "name" }] };
          }
          return { results: [] };
        },
        async run() {
          queries.push({ op: "run", sql, args: this.args });
          if (sql.startsWith("INSERT INTO categories")) {
            insertedCategories.push({ sql, args: this.args });
          }
          return { success: true };
        },
      };
    },
    async batch(stmts) {
      queries.push({ op: "batch", count: stmts.length });
      if (failBatch) {
        throw new Error("Simulated D1 write failure");
      }
      for (const s of stmts) {
        if (s.sql && s.sql.startsWith("INSERT INTO wallpapers")) {
          insertedWalls.push({ sql: s.sql, args: s.args });
        }
      }
      return [];
    },
  };
}

function makeUploadRequest({ token = "secret-admin-tok", bytes = VALID_PNG_BYTES, thumbBytes = VALID_PNG_BYTES, shaOverride = null } = {}) {
  const form = new FormData();
  form.append("file", new Blob([bytes], { type: "image/png" }), "sample.png");
  if (thumbBytes) {
    form.append("thumbnail", new Blob([thumbBytes], { type: "image/png" }), "sample_thumb.png");
  }
  form.append("title", "Sample Wall");
  form.append("category_slug", "landscape");
  form.append("tags", JSON.stringify(["sunset", "mountain"]));
  const sha = shaOverride ?? crypto.createHash("sha256").update(bytes).digest("hex");
  form.append("sha256_hash", sha);

  return new Request("https://wallex-api.example.workers.dev/api/admin/upload", {
    method: "POST",
    headers: token ? { Authorization: `Bearer ${token}` } : {},
    body: form,
  });
}

test("worker rejects unauthenticated and wrong-token uploads with 401", async () => {
  const db = makeMockD1();
  const env = { DB: db, WALLEX_ADMIN_TOKEN: "secret-admin-tok", IMAGEKIT_PRIVATE_KEY: "ik_priv" };

  const resMissing = await worker.fetch(makeUploadRequest({ token: "" }), env);
  assert.equal(resMissing.status, 401);

  const resWrong = await worker.fetch(makeUploadRequest({ token: "wrong-token" }), env);
  assert.equal(resWrong.status, 401);
});

test("worker rejects non-image payloads with 415 before calling ImageKit", async () => {
  const db = makeMockD1();
  const env = { DB: db, WALLEX_ADMIN_TOKEN: "secret-admin-tok", IMAGEKIT_PRIVATE_KEY: "ik_priv" };
  let fetchCalled = false;
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    fetchCalled = true;
    throw new Error("Should not call ImageKit on non-image upload");
  };
  try {
    const req = makeUploadRequest({ bytes: Buffer.from("<html>not an image</html>") });
    const res = await worker.fetch(req, env);
    assert.equal(res.status, 415);
    assert.equal(fetchCalled, false);
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("worker rejects SHA-256 mismatch with 400", async () => {
  const db = makeMockD1();
  const env = { DB: db, WALLEX_ADMIN_TOKEN: "secret-admin-tok", IMAGEKIT_PRIVATE_KEY: "ik_priv" };
  const res = await worker.fetch(makeUploadRequest({ shaOverride: "0".repeat(64) }), env);
  assert.equal(res.status, 400);
});

test("worker skips ImageKit upload cleanly when SHA-256 already exists in D1", async () => {
  const sha = crypto.createHash("sha256").update(VALID_PNG_BYTES).digest("hex");
  const db = makeMockD1({ existingSha: sha });
  const env = { DB: db, WALLEX_ADMIN_TOKEN: "secret-admin-tok", IMAGEKIT_PRIVATE_KEY: "ik_priv" };
  let fetchCalled = false;
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    fetchCalled = true;
    throw new Error("Should not call ImageKit on duplicate");
  };
  try {
    const res = await worker.fetch(makeUploadRequest(), env);
    assert.equal(res.status, 200);
    const body = await res.json();
    assert.equal(body.duplicate, true);
    assert.equal(fetchCalled, false);
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("worker rolls back ImageKit original and thumbnail uploads when D1 batch write fails", async () => {
  const db = makeMockD1({ failBatch: true });
  const env = { DB: db, WALLEX_ADMIN_TOKEN: "secret-admin-tok", IMAGEKIT_PRIVATE_KEY: "ik_priv" };
  const calls = [];
  const prevFetch = globalThis.fetch;
  let uploadCounter = 0;

  globalThis.fetch = async (url, opts) => {
    calls.push({ url: String(url), method: opts?.method || "GET" });
    if (String(url).includes("/api/v1/files/upload")) {
      uploadCounter += 1;
      const fid = uploadCounter === 1 ? "ik-orig-123" : "ik-thumb-456";
      return new Response(
        JSON.stringify({ fileId: fid, url: `https://ik.imagekit.io/wallex/${fid}.png`, width: 1, height: 1 }),
        { status: 200, headers: { "Content-Type": "application/json" } }
      );
    }
    if (String(url).includes("/api/v1/files/")) {
      return new Response(null, { status: 204 });
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  };

  try {
    const res = await worker.fetch(makeUploadRequest(), env);
    assert.equal(res.status, 500);
    const deletes = calls.filter((c) => c.method === "DELETE").map((c) => c.url);
    assert.equal(deletes.length, 2);
    assert.ok(deletes.some((u) => u.endsWith("/ik-orig-123")));
    assert.ok(deletes.some((u) => u.endsWith("/ik-thumb-456")));
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("upload-auth rejects unauthenticated callers and generates valid HMAC-SHA1 signature", async () => {
  const db = makeMockD1();
  const env = {
    DB: db,
    WALLEX_ADMIN_TOKEN: "secret-admin-tok",
    IMAGEKIT_PRIVATE_KEY: "ik_priv_test_key",
    IMAGEKIT_PUBLIC_KEY: "public_test_key",
  };

  const unauth = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/upload-auth", { method: "POST" }),
    env
  );
  assert.equal(unauth.status, 401);

  const okRes = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/upload-auth", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({ file_name: "sunset.jpg", file_size_bytes: 12345 }),
    }),
    env
  );
  assert.equal(okRes.status, 200);
  const data = await okRes.json();
  assert.equal(data.ok, true);
  assert.equal(data.duplicate, false);
  assert.equal(data.public_key, "public_test_key");
  assert.equal(data.folder, "/wallex/wallpapers");
  assert.ok(data.token);
  assert.ok(data.expire > Math.floor(Date.now() / 1000));

  const expectedSig = crypto
    .createHmac("sha1", env.IMAGEKIT_PRIVATE_KEY)
    .update(`${data.token}${data.expire}`)
    .digest("hex");
  assert.equal(data.signature, expectedSig);
  const serialized = JSON.stringify(data);
  assert.equal(serialized.includes("ik_priv_test_key"), false);
  assert.equal(serialized.includes("secret-admin-tok"), false);
});

test("upload-finalize verifies ImageKit asset server-side and writes collection to D1", async () => {
  const db = makeMockD1({ withCollection: true });
  const env = {
    DB: db,
    WALLEX_ADMIN_TOKEN: "secret-admin-tok",
    IMAGEKIT_PRIVATE_KEY: "ik_priv_test_key",
    IMAGEKIT_URL_ENDPOINT: "https://ik.imagekit.io/wallex",
  };
  const sha = "a".repeat(64);
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async (url, opts) => {
    assert.equal(String(url), "https://api.imagekit.io/v1/files/ik_file_999999/details");
    assert.equal(opts?.method || "GET", "GET");
    assert.equal(
      opts?.headers?.Authorization,
      "Basic " + Buffer.from("ik_priv_test_key:").toString("base64")
    );
    return new Response(
      JSON.stringify({
        fileId: "ik_file_999999",
        name: "sunset_abc.png",
        filePath: "/wallex/wallpapers/sunset_abc.png",
        url: "https://ik.imagekit.io/wallex/wallex/wallpapers/sunset_abc.png",
        fileType: "image",
        mime: "image/png",
        width: 3840,
        height: 2160,
        size: 4200000,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } }
    );
  };

  try {
    const req = new Request("https://wallex-api.example.workers.dev/api/admin/upload-finalize", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({
        file_id: "ik_file_999999",
        title: "Crimson Sunset",
        category_slug: "landscape",
        collection: "community",
        tags: ["sunset", "4k"],
        sha256_hash: sha,
      }),
    });
    const res = await worker.fetch(req, env);
    assert.equal(res.status, 201);
    const out = await res.json();
    assert.equal(out.ok, true);
    assert.equal(out.wallpaper.collection, "community");
    assert.equal(out.wallpaper.width, 3840);
    assert.equal(out.wallpaper.height, 2160);
    assert.equal(out.wallpaper.format, "PNG");
    assert.ok(db.insertedWalls[0].sql.includes("collection"));
    assert.ok(db.insertedWalls[0].args.includes("community"));
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("upload-finalize rejects non-image ImageKit assets and cleans them up", async () => {
  const db = makeMockD1({ withCollection: true });
  const env = {
    DB: db,
    WALLEX_ADMIN_TOKEN: "secret-admin-tok",
    IMAGEKIT_PRIVATE_KEY: "ik_priv_test_key",
    IMAGEKIT_URL_ENDPOINT: "https://ik.imagekit.io/wallex",
  };
  const deleted = [];
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async (url, opts) => {
    if ((opts?.method || "GET") === "DELETE") {
      deleted.push(String(url));
      return new Response(null, { status: 204 });
    }
    return new Response(
      JSON.stringify({
        fileId: "ik_bad_file_1",
        filePath: "/wallex/wallpapers/bad.svg",
        url: "https://ik.imagekit.io/wallex/wallex/wallpapers/bad.svg",
        fileType: "non-image",
        mime: "image/svg+xml",
        width: 0,
        height: 0,
        size: 1024,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } }
    );
  };

  try {
    const req = new Request("https://wallex-api.example.workers.dev/api/admin/upload-finalize", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({ file_id: "ik_bad_file_1", title: "Bad", category_slug: "other" }),
    });
    const res = await worker.fetch(req, env);
    assert.equal(res.status, 415);
    assert.equal(db.insertedWalls.length, 0);
    assert.equal(deleted.length, 1);
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("POST /api/admin/categories requires admin auth, validates input, prevents duplicates, and inserts", async () => {
  const db = makeMockD1({
    existingCategories: [{ id: "cat_anime", slug: "anime", name: "Anime" }],
  });
  const env = {
    DB: db,
    WALLEX_ADMIN_TOKEN: "secret-admin-tok",
  };

  // Unauthorized
  const unauthRes = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/categories", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Cyberpunk" }),
    }),
    env
  );
  assert.equal(unauthRes.status, 401);

  // Duplicate rejection
  const dupRes = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/categories", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Anime", icon_name: "sparkles-symbolic", accent_hex: "#FF6B6B" }),
    }),
    env
  );
  assert.equal(dupRes.status, 409);

  // Invalid accent hex
  const badHexRes = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/categories", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Cyberpunk", accent_hex: "not-a-hex" }),
    }),
    env
  );
  assert.equal(badHexRes.status, 400);

  // Valid creation
  const okRes = await worker.fetch(
    new Request("https://wallex-api.example.workers.dev/api/admin/categories", {
      method: "POST",
      headers: { Authorization: "Bearer secret-admin-tok", "Content-Type": "application/json" },
      body: JSON.stringify({
        name: "Cyberpunk Neon",
        description: "Neon cityscapes",
        icon_name: "sparkles-symbolic",
        accent_hex: "#ff3366",
      }),
    }),
    env
  );
  assert.equal(okRes.status, 201);
  const okBody = await okRes.json();
  assert.equal(okBody.ok, true);
  assert.equal(okBody.category.slug, "cyberpunk-neon");
  assert.equal(okBody.category.accent_hex, "#FF3366");
  assert.equal(db.insertedCategories.length, 1);
});
