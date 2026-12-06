import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

import { buildOptions, bundleConfig, prepareDesktopCli } from "./prepare-desktop-cli.mjs";

const args = process.argv.slice(2);
const help = args.includes("--help") || args.includes("-h");
try {
  const config = help ? bundleConfig : prepareDesktopCli(buildOptions(args)).bundleConfig;
  const cli = fileURLToPath(new URL("../node_modules/@tauri-apps/cli/tauri.js", import.meta.url));
  const result = spawnSync(process.execPath, [cli, "build", "--config", config, ...args], {
    cwd: fileURLToPath(new URL("../apps/desktop", import.meta.url)),
    stdio: "inherit",
  });
  if (result.error) throw result.error;
  process.exit(result.status ?? 1);
} catch (error) {
  console.error(error.message);
  process.exit(1);
}
