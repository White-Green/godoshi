import { generateKeyPairSync, sign } from "node:crypto";
import { writeFileSync } from "node:fs";
// A fresh ephemeral key. Only its public key and signatures are written to disk.
const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
const header = { alg: "RS256", kid: "godoshi-test" };
const claims = { iss: "https://test.cloudflareaccess.com", aud: ["operator-app"], email: "owner@example.com", exp: 4102444800, nbf: 1 };
const vectors = [
  [{}, {}],
  [{ aud: "operator-app" }, {}],
  [{ email: "OWNER@example.com" }, {}],
  [{ exp: 4102444801 }, {}],
  [{ iss: "https://evil.cloudflareaccess.com" }, {}],
  [{ aud: ["blog-app"] }, {}],
  [{ exp: 1 }, {}],
  [{ nbf: 4102444800 }, {}],
  [{ email: "other@example.com" }, {}],
  [{ email: null }, {}],
  [{}, { alg: "none" }],
  [{}, { alg: "HS256" }],
  [{}, { kid: "unknown" }],
  [{}, { crit: ["b64"] }],
].map(([claimOverrides, headerOverrides]) => {
  const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const input = `${encode({ ...header, ...headerOverrides })}.${encode({ ...claims, ...claimOverrides })}`;
  return `${input}.${sign("RSA-SHA256", Buffer.from(input), privateKey).toString("base64url")}`;
});
writeFileSync("tests/fixtures/access-test-vectors.json", JSON.stringify({
  purpose: "Public verification vectors for an ephemeral test-only key. No private key is retained; these are not issued by Cloudflare.",
  jwks: { keys: [{ ...publicKey.export({ format: "jwk" }), kid: "godoshi-test", alg: "RS256", use: "sig" }] },
  tokens: vectors,
}, null, 2) + "\n");
