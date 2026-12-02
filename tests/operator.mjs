import assert from "node:assert/strict";
import { generateKeyPairSync, sign } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import { Miniflare } from "miniflare";

export async function runOperatorTests(manifest) {
  const base = "https://godoshi.test";
  const issuer = "https://test.cloudflareaccess.com";
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const keys = { keys: [{ ...publicKey.export({ format: "jwk" }), kid: "test", alg: "RS256", use: "sig" }] };
  const text = (value) => ({ type: "text", value });
  const worker = new Miniflare({
    telemetry: { enabled: false },
    workers: [{
      config: {
        name: "operator-test", compatibilityDate: "2026-09-26", manifest,
        env: {
          DB: { type: "d1", id: "operator-test" },
          BASE_URL: text(base), ADMIN_EMAIL: text("owner@example.com"),
          CLOUDFLARE_ACCESS_TEAM_DOMAIN: text(issuer), CLOUDFLARE_ACCESS_AUD: text("operator-app"),
          COOKIE_KEY: text("test-only".repeat(8)),
        },
      },
      dev: { outboundService: { type: "worker", worker: "access-certs" } },
    }, {
      config: {
        name: "access-certs", compatibilityDate: "2026-09-26",
        manifest: { mainModule: "certs.js", modules: { "certs.js": { type: "esm", contents:
          `export default { fetch(request) {
            if (request.url !== ${JSON.stringify(`${issuer}/cdn-cgi/access/certs`)}) return new Response(null, {status: 500});
            return Response.json(${JSON.stringify(keys)});
          } };`,
        } } },
      },
    }],
  });
  function jwt(overrides = {}) {
    const now = Math.floor(Date.now() / 1000);
    const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
    const input = `${encode({ alg: "RS256", kid: "test" })}.${encode({ iss: issuer, aud: ["operator-app"], email: "owner@example.com", exp: now + 3600, nbf: now - 1, ...overrides })}`;
    return `${input}.${sign("RSA-SHA256", Buffer.from(input), privateKey).toString("base64url")}`;
  }
  const valid = jwt();
  const headers = { "cf-access-jwt-assertion": valid };
  const get = (path, options = {}) => worker.dispatchFetch(`${base}${path}`, { headers, redirect: "manual", ...options });
  let csrf;
  const post = (path, fields, extraHeaders = {}) => get(path, {
    method: "POST", headers: { ...headers, origin: base, ...extraHeaders }, body: new URLSearchParams({ csrf, ...fields }),
  });
  try {
    const db = await worker.getD1Database("DB", "operator-test");
    const migrations = new URL("../migrations/", import.meta.url);
    for (const file of (await readdir(migrations)).filter((name) => name.endsWith(".sql")).sort()) {
      const sql = await readFile(new URL(file, migrations), "utf8");
      await db.batch(sql.split(";").map((statement) => statement.trim()).filter(Boolean).map((statement) => db.prepare(statement)));
    }

    const page = await get("/admin");
    assert.equal(page.status, 200);
    assert.equal(page.headers.get("cache-control"), "no-store");
    csrf = (await page.text()).match(/name="csrf" value="([^"]+)"/)[1];
    for (const token of ["invalid", jwt({ email: "other@example.com" }), jwt({ aud: ["blog-app"] }), jwt({ exp: 1 }), `${valid.slice(0, -12)}AAAAAAAAAAAA`]) {
      assert.equal((await get("/admin", { headers: { "cf-access-jwt-assertion": token } })).status, 403);
    }
    assert.equal((await get("/admin", { headers: { "cf-access-authenticated-user-email": "owner@example.com" } })).status, 403);
    console.log("Operator Worker: RSA authentication and rejection passed");

    for (const path of ["/admin", "/admin/", "/admin/projects", "/admin/projects/1", "/%61dmin", "/%2561dmin", "/x/../admin", "/admin//projects"]) {
      const response = await get(path, { headers: {} });
      assert.ok(!response.ok, `${path}: ${response.status}`);
    }
    assert.equal((await worker.dispatchFetch("https://preview.workers.dev/admin", { headers })).status, 403);
    for (const path of ["/~admin", "/~admin/", "/~admin/projects", "/%7Eadmin"]) {
      const response = await get(path);
      assert.ok(response.status >= 400 && response.status < 500, `old route ${path}: ${response.status}`);
    }
    console.log("Operator Worker: path and host boundaries passed");

    assert.equal((await post("/admin/projects", { name: "denied", csrf: "forged" })).status, 403);
    assert.equal((await post("/admin/projects", { name: "denied" }, { origin: "https://evil.example" })).status, 403);
    assert.equal((await get("/admin/projects", { method: "POST", headers, body: new URLSearchParams({ name: "denied", csrf }) })).status, 403);
    assert.equal(await db.prepare("SELECT count(*) AS count FROM project").first("count"), 0);
    console.log("Operator Worker: CSRF rejection without writes passed");

    assert.equal((await post("/admin/projects", { name: "admin" })).status, 400);
    assert.equal(await db.prepare("SELECT count(*) AS count FROM project").first("count"), 0);
    const created = await post("/admin/projects", { name: "demo" });
    assert.equal(created.status, 303);
    const id = await db.prepare("SELECT id FROM project WHERE name = 'demo'").first("id");
    const duplicate = await post("/admin/projects", { name: "demo" });
    assert.equal(duplicate.status, 409);
    assert.equal((await post(`/admin/projects/${id}/administrators`, { username: "owner" })).status, 303);
    assert.equal((await post(`/admin/projects/${id}/administrators`, { username: "owner" })).status, 409);
    const member = await db.prepare("SELECT * FROM project_member WHERE project_id = ?").bind(id).first();
    assert.equal(member.permission_set, 1);
    assert.equal((await get(`/admin/projects/${id}`)).status, 200);
    console.log("Operator Worker: project creation and first administrator passed");

    await db.prepare("UPDATE project_member SET permission_set = 7 WHERE project_id = ?").bind(id).run();
    assert.equal((await post(`/admin/projects/${id}/administrators/${member.user_id}`, { admin: "false" })).status, 303);
    assert.equal(await db.prepare("SELECT permission_set FROM project_member WHERE project_id = ?").bind(id).first("permission_set"), 6);
    assert.equal((await post(`/admin/projects/${id}/administrators/${member.user_id}`, { admin: "true" })).status, 303);
    assert.equal(await db.prepare("SELECT permission_set FROM project_member WHERE project_id = ?").bind(id).first("permission_set"), 7);
    assert.equal((await post(`/admin/projects/999/administrators/${member.user_id}`, { admin: "false" })).status, 404);
    console.log("Operator Worker: permission updates preserve other roles passed");

    // A pre-existing row must not turn encoded /admin into a project route.
    await db.prepare("INSERT INTO project (name) VALUES ('admin')").run();
    for (const path of ["/%61dmin/", "/a%64min/", "/%61%64%6d%69%6e/"]) {
      assert.equal((await get(path)).status, 404);
    }
    assert.equal((await get("/admin")).status, 200);
    assert.equal((await get("/admin/", { headers: {} })).status, 403);
    console.log("Operator Worker: reserved admin namespace passed");
  } finally {
    await worker.dispose();
  }
}
