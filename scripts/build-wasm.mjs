import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const result = spawnSync(
  "wasm-pack",
  [
    "build",
    "crates/rkdevtool-wasm",
    "--target",
    "web",
    "--out-name",
    "rkdevtool_wasm",
    "--out-dir",
    "../../apps/web/public/wasm",
    "--no-opt",
    "--",
    "--locked",
  ],
  { cwd: root, stdio: "inherit" },
);
if (result.error?.code === "ENOENT") {
  console.error("wasm-pack is required: cargo install wasm-pack --locked");
}
process.exit(result.status ?? 1);
