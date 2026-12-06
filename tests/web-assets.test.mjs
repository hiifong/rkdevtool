import { test } from "node:test";
import assert from "node:assert/strict";
import { runInNewContext } from "node:vm";

// Optional HTTP integration check against an already running Vite dev server:
// RKDEVTOOL_WEB_URL=http://127.0.0.1:1422 node --test tests/web-assets.test.mjs
// The regular test suite does not require a server or a browser.
const base = process.env.RKDEVTOOL_WEB_URL;

test("Vite serves the independent guide page and its module entry", { skip: !base }, async () => {
  for (const path of ["/guide/", "/guide/index.html"]) {
    const response = await fetch(new URL(path, base));
    assert.equal(response.status, 200, `${path} must be served successfully`);
    assert.match(response.headers.get("content-type"), /^text\/html/);
    const html = await response.text();
    assert.match(html, /<body\b[^>]*\bdata-rkdevtool-guide(?:\s|=|>)/);
    assert.match(html, /<script\b[^>]*\bsrc=["']\/src\/guide\/main\.ts(?:\?[^"']*)?["']/);
    assert.doesNotMatch(html, /<script\b[^>]*\bsrc=["']\/src\/main\.ts(?:\?[^"']*)?["']/);
  }

  const entry = await fetch(new URL("/src/guide/main.ts", base));
  assert.equal(entry.status, 200, "the guide module must be served successfully");
  assert.match(entry.headers.get("content-type"), /javascript/);
  assert.match(await entry.text(), /["'][^"']*GuideApp\.vue(?:\?[^"']*)?["']/);
});

test(
  "Vite serves the actual WASM module without adding a public-asset import query",
  { skip: !base },
  async () => {
    async function get(path) {
      const response = await fetch(new URL(path, base));
      assert.equal(response.status, 200, `${path} must be served successfully`);
      return response;
    }
    const transformed = await (await get("/src/wasm.ts")).text();
    assert.match(transformed, /new URL\([^\n]+window\.location\.href\)\.href/);
    const workerPath = transformed.match(
      /["']([^"']*wasm\.worker\.ts\?worker_file[^"']*)["']/,
    )?.[1];
    assert.ok(workerPath, "Vite must resolve the dedicated module Worker entry");
    const worker = await get(workerPath);
    assert.match(worker.headers.get("content-type"), /javascript/);
    const workerSource = await worker.text();
    const runtimePath = workerSource.match(/from ["']([^"']*worker-runtime\.ts[^"']*)["']/)?.[1];
    assert.ok(runtimePath, "the dedicated Worker must load its runtime");
    assert.match((await get(runtimePath)).headers.get("content-type"), /javascript/);
    const runtime = await (await get("/@vite/client")).text();
    const helper = runtime.match(/function injectQuery\(url, queryToInject\) \{[\s\S]*?\n\}/)?.[0];
    assert.ok(helper, "read the actual Vite import helper from the running server");
    const injectQuery = runInNewContext(`(${helper})`, { URL });
    const absolute = new URL("/wasm/rkdevtool_wasm.js", base).href;
    assert.equal(injectQuery(absolute, "import"), absolute);

    const source = await (await get(injectQuery(absolute, "import"))).text();
    const wasmResponse = await get("/wasm/rkdevtool_wasm_bg.wasm");
    assert.match(wasmResponse.headers.get("content-type"), /^application\/wasm/);
    const bytes = new Uint8Array(await wasmResponse.arrayBuffer());
    assert.equal(WebAssembly.validate(bytes), true);
    const bindings = await import(
      `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`
    );
    await bindings.default({ module_or_path: bytes });
    const packageBytes = new Uint8Array(2052);
    packageBytes.set(new TextEncoder().encode("RKAF"));
    packageBytes.set(new TextEncoder().encode("RK3576"), 8);
    new DataView(packageBytes.buffer).setUint32(132, 0x010203, true);
    const index = await bindings.inspectFirmware(new Blob([packageBytes]));
    assert.equal(index.info.format, "RKAF");
    assert.equal(index.info.chip_family, "RK3576");
    assert.equal(index.info.firmware_version, "1.2.3");
    assert.equal(index.source_size, 2052);
  },
);
