import assert from "node:assert/strict";
import { createServer } from "node:http";
import { fixture } from "../../../broker/fixture.mjs";
import worker from "../../../broker/worker.mjs";

globalThis.fetch = async () => { throw Error("Network disabled"); };
const review = process.argv[2] === "review";
const zip = process.argv[2] === "zip";
const inbox = process.argv[2] === "inbox";
let uploads = 0;
let storedId;
let nextUser = 101;
const { env, forumReturn, call, db, r2Store } = fixture({
  R2_ACCOUNT_ID: "fixture",
  R2_ACCESS_KEY_ID: "fixture",
  R2_SECRET_ACCESS_KEY: "fixture",
  R2_QUARANTINE_BUCKET: "review",
  STARTER_CREDITS: "1",
  RUNPOD_DISPATCH: async ({ job_id }) => ({ id: "rp_" + job_id, status: "IN_QUEUE" }),
  RUNPOD_STATUS: async () => ({ status: "COMPLETED", output: { text: "שלום", audio_ms: review ? 30000 : 60000 } }),
});
function checkQueue(count) {
  assert.equal(r2Store.size, count);
  assert.ok([...r2Store.keys()].every(key => key.startsWith("con:")));
  assert.equal(db.prepare("SELECT COUNT(*) AS n FROM contribute_clips WHERE source_user_id=101").get().n, count);
}
let checkedDeletion = false;
const server = createServer(async (req, res) => {
  try {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    if (zip && req.method === "PUT") {
      // Rust redirects only the synthetic storage host to this loopback listener.
      const url = new URL(req.url, "http://localhost");
      const key = url.pathname.slice("/review/".length);
      const row = db.prepare("SELECT * FROM zip_submissions WHERE r2_key=?").get(key);
      assert.equal(row.status, "uploading");
      assert.equal(row.user_note, "Sample recording");
      assert.equal(row.user_id, 101);
      assert.equal(Object.hasOwn(req.headers, "authorization"), false);
      assert.equal(req.headers["content-type"], "application/zip");
      assert.equal(Number(req.headers["content-length"]), row.bytes);
      assert.deepEqual(Buffer.concat(chunks), Buffer.from("PK\x03\x04demo"));
      assert.equal(url.searchParams.get("X-Amz-SignedHeaders"), "content-length;content-type;host");
      assert.ok(url.searchParams.has("X-Amz-Signature"));
      await env.R2_QUARANTINE.put(key, Buffer.concat(chunks));
      storedId = row.submission_id;
      res.writeHead(200).end();
      return;
    }
    const request = new Request("https://yiddish.tripleu.org" + req.url, {
      method: req.method,
      headers: req.headers,
      body: chunks.length ? Buffer.concat(chunks) : undefined
    });
    const deleting = req.method === "DELETE" && req.url === "/api/v1/account/telemetry";
    if (deleting) {
      checkQueue(1);
      const jobs = db.prepare("SELECT result_json FROM jobs WHERE private_note=1").all();
      assert.equal(jobs.length, 1);
      assert.equal(jobs[0].result_json, null);
    }
    let result = await worker.fetch(request, env);
    if (zip && req.url === "/api/v1/contribute/finalize") {
      const receipt = await result.clone().json();
      assert.equal(receipt.submission_id, storedId);
      assert.equal(receipt.status, "review");
      storedId = undefined;
      if (++uploads === 2) result = Response.json({ ...receipt, submission_id: "other" });
    }
    if (req.url.startsWith("/api/v1/auth/jtech/start?")) {
      const id = String(nextUser++);
      result = await call(forumReturn(result, {
        external_id: id, username: "Fixture" + id, trust_level: "1",
      }));
    }
    if (deleting) {
      checkQueue(0);
      checkedDeletion = true;
    }
    res.writeHead(result.status, Object.fromEntries(result.headers));
    res.end(Buffer.from(await result.arrayBuffer()));
  } catch {
    process.exitCode = 1;
    res.writeHead(500).end();
  }
});
server.listen(0, "127.0.0.1", () => console.log(server.address().port));
process.stdin.resume();
process.stdin.on("end", () => server.close(() => assert.ok(zip ? uploads === 2 : review || inbox || checkedDeletion)));
