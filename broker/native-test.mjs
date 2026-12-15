// The Rust test drives the real Worker over loopback. Only Discourse and D1
// are simulated. Never follow a redirect or forward a request off this host.
import { createServer } from "node:http";
import { fixture } from "./fixture.mjs";
import worker from "./worker.mjs";

const { env, forumReturn, call } = fixture();
const server = createServer(async (req, res) => {
  try {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const request = new Request("https://3yiddish.tripleu.org" + req.url, {
      method: req.method,
      headers: req.headers,
      body: chunks.length ? Buffer.concat(chunks) : undefined
    });
    let result = await worker.fetch(request, env);
    if (req.url.startsWith("/api/v1/auth/jtech/start?")) {
      result = await call(forumReturn(result));
    }
    res.writeHead(result.status, Object.fromEntries(result.headers));
    res.end(Buffer.from(await result.arrayBuffer()));
  } catch {
    res.writeHead(500).end();
  }
});
server.listen(0, "127.0.0.1", () => console.log(server.address().port));
process.stdin.resume();
process.stdin.on("end", () => server.close());
