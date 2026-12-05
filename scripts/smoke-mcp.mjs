// Exercise the actual executable and HTTP/SSE transport without opening USB.
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const root = fileURLToPath(new URL("..", import.meta.url));
const binary =
  process.argv[2] ??
  join(root, "target/debug/rkdevtool-mcp" + (process.platform === "win32" ? ".exe" : ""));
const temporary = await mkdtemp(join(tmpdir(), "rkdevtool-mcp-smoke-"));
const firmware = join(temporary, "fixture.img");
const header = Buffer.alloc(2052);
header.write("RKAF");
header.writeUInt32LE(2048, 4);
await writeFile(firmware, header);

function launch(args) {
  const child = spawn(binary, args, { stdio: ["pipe", "pipe", "pipe"] });
  let diagnostics = "";
  child.stderr.on("data", (bytes) => {
    diagnostics = (diagnostics + bytes).slice(-64 * 1024);
  });
  child.on("error", (error) => {
    diagnostics += error.message;
  });
  return { child, diagnostics: () => diagnostics };
}
async function terminate(child) {
  if (child.exitCode !== null) return;
  child.kill("SIGINT");
  await Promise.race([
    new Promise((resolve) => child.once("exit", resolve)),
    new Promise((resolve) =>
      setTimeout(() => {
        child.kill("SIGKILL");
        resolve();
      }, 1000).unref(),
    ),
  ]);
}
function initialize() {
  return {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "2025-11-25",
      capabilities: {},
      clientInfo: { name: "rkdevtool-smoke", version: "1" },
    },
  };
}
function checkInspection(messages, id) {
  const notices = messages.filter((message) => message.method === "notifications/progress");
  const progress = notices.map((message) => message.params.progress);
  assert.ok(progress.length >= 2, "inspection must stream progress before its result");
  assert.ok(
    progress.every((value, index) => index === 0 || value > progress[index - 1]),
    "progress must increase",
  );
  assert.ok(notices.every((message) => message.params.progressToken === "inspect-token"));
  const final = messages.findIndex((message) => message.id === id);
  assert.ok(final >= 0 && !messages[final].error && !messages[final].result.isError);
  assert.ok(
    messages.every(
      (message, index) => message.method !== "notifications/progress" || index < final,
    ),
  );
}

async function stdio() {
  const { child, diagnostics } = launch(["--device", "test-board"]);
  const messages = [];
  let pending = "";
  let protocolError;
  child.stdout.on("data", (bytes) => {
    pending += bytes;
    let newline;
    while ((newline = pending.indexOf("\n")) >= 0) {
      const line = pending.slice(0, newline).trim();
      pending = pending.slice(newline + 1);
      if (!line) continue;
      try {
        messages.push(JSON.parse(line));
      } catch (error) {
        protocolError = error;
      }
    }
  });
  async function send(message) {
    child.stdin.write(JSON.stringify(message) + "\n");
    if (!message.id) return;
    const deadline = Date.now() + 10_000;
    while (!messages.some((value) => value.id === message.id)) {
      if (protocolError) throw protocolError;
      if (child.exitCode !== null || Date.now() > deadline)
        throw new Error(`MCP stdio did not return: ${diagnostics()}`);
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    return messages.find((value) => value.id === message.id);
  }
  try {
    assert.ok((await send(initialize())).result.capabilities.tools);
    await send({ jsonrpc: "2.0", method: "notifications/initialized" });
    const listed = await send({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} });
    assert.ok(listed.result.tools.some((tool) => tool.name === "flash_image"));
    await send({
      jsonrpc: "2.0",
      id: 3,
      method: "tools/call",
      params: {
        name: "inspect_firmware",
        arguments: { path: firmware },
        _meta: { progressToken: "inspect-token" },
      },
    });
    checkInspection(messages, 3);
    const denied = await send({
      jsonrpc: "2.0",
      id: 4,
      method: "tools/call",
      params: {
        name: "flash_image",
        arguments: { plan_id: "not-a-plan", confirmed: true },
      },
    });
    assert.equal(denied.result.isError, true);
    assert.match(JSON.stringify(denied.result), /write_disabled/);
    assert.equal(protocolError, undefined);
    console.log(
      "MCP stdio: initialization, tool discovery, live progress, policy and protocol-only stdout passed",
    );
  } finally {
    await terminate(child);
  }
}

function frames(text) {
  return text
    .split(/\r?\n/)
    .filter((line) => line.startsWith("data:") && line.slice(5).trim())
    .map((line) => JSON.parse(line.slice(5).trim()));
}
async function http() {
  const { child, diagnostics } = launch([
    "--transport",
    "streamable-http",
    "--listen",
    "127.0.0.1:0",
    "--device",
    "test-board",
  ]);
  try {
    let url;
    const deadline = Date.now() + 10_000;
    while (!(url = diagnostics().match(/http:\/\/127\.0\.0\.1:\d+\/mcp/)?.[0])) {
      if (child.exitCode !== null || Date.now() > deadline)
        throw new Error(`MCP HTTP did not start: ${diagnostics()}`);
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    let session;
    async function post(message, extra = {}) {
      return fetch(url, {
        method: "POST",
        signal: AbortSignal.timeout(10_000),
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json, text/event-stream",
          "MCP-Protocol-Version": "2025-11-25",
          ...(session ? { "Mcp-Session-Id": session } : {}),
          ...extra,
        },
        body: JSON.stringify(message),
      });
    }
    const initialized = await post(initialize());
    assert.equal(initialized.status, 200);
    session = initialized.headers.get("mcp-session-id");
    assert.ok(session);
    const contentType = initialized.headers.get("content-type") ?? "";
    const initialText = await initialized.text();
    const initial = contentType.includes("event-stream")
      ? frames(initialText).find((value) => value.id === 1)
      : JSON.parse(initialText);
    assert.ok(initial.result.capabilities.tools);
    const ready = await post({ jsonrpc: "2.0", method: "notifications/initialized" });
    assert.ok(ready.status === 202 || ready.status === 200);
    await ready.text();
    const response = await post({
      jsonrpc: "2.0",
      id: 2,
      method: "tools/call",
      params: {
        name: "inspect_firmware",
        arguments: { path: firmware },
        _meta: { progressToken: "inspect-token" },
      },
    });
    assert.equal(response.status, 200);
    assert.match(response.headers.get("content-type"), /text\/event-stream/);
    let streamed = "";
    for await (const bytes of response.body)
      streamed += new TextDecoder().decode(bytes, { stream: true });
    checkInspection(frames(streamed), 2);
    const denied = await post(initialize(), { Origin: "https://untrusted.example" });
    assert.equal(denied.status, 403);
    await denied.text();
    console.log(
      "MCP HTTP: negotiated session, SSE progress before final result, and origin validation passed",
    );
  } finally {
    await terminate(child);
  }
}

try {
  await stdio();
  await http();
} finally {
  await rm(temporary, { recursive: true, force: true });
}
