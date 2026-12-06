import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
export const bundleConfig = join(root, "apps/desktop/src-tauri/tauri.bundle.conf.json");
const linuxArm64BundleConfig = join(root, "apps/desktop/src-tauri/tauri.linux-arm64.conf.json");

export function desktopCliPlan({
  target,
  targetDirectory,
  debug = false,
  binariesDirectory = join(root, "apps/desktop/src-tauri/binaries"),
}) {
  if (!target || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(target)) {
    throw new Error("A valid Rust target triple is required");
  }
  const targets =
    target === "universal-apple-darwin"
      ? ["aarch64-apple-darwin", "x86_64-apple-darwin"]
      : [target];
  const extension = target.includes("windows") ? ".exe" : "";
  const profile = debug ? "debug" : "release";
  const buildDirectory = join(targetDirectory, "desktop-cli");
  const sources = targets.map((triple) =>
    join(buildDirectory, triple, profile, `rkdevtool-cli${extension}`),
  );
  return {
    targets,
    bundleConfig: target === "aarch64-unknown-linux-gnu" ? linuxArm64BundleConfig : bundleConfig,
    buildDirectory,
    sources,
    sidecars: targets.map((triple, index) => ({
      source: sources[index],
      destination: join(binariesDirectory, `rkdevtool-cli-${triple}${extension}`),
    })),
    destination: join(binariesDirectory, `rkdevtool-cli-${target}${extension}`),
  };
}

export function stageDesktopCli(plan, run) {
  mkdirSync(dirname(plan.destination), { recursive: true });
  // tauri-build validates externalBin for each real Rust target before the
  // universal bundle uses its fat executable, so retain all three sidecars.
  for (const { source, destination } of plan.sidecars) {
    copyFileSync(source, destination);
    if (process.platform !== "win32") chmodSync(destination, 0o755);
  }
  if (plan.sources.length > 1) {
    run("lipo", ["-create", ...plan.sources, "-output", plan.destination]);
    if (process.platform !== "win32") chmodSync(plan.destination, 0o755);
  }
}

function runCommand(program, args, options = {}) {
  return execFileSync(program, args, {
    cwd: root,
    stdio: "inherit",
    ...options,
  });
}

export function prepareDesktopCli(
  { target, debug = false, binariesDirectory } = {},
  run = runCommand,
) {
  if (!target) {
    const version = run("rustc", ["-vV"], { encoding: "utf8", stdio: "pipe" });
    target = version.match(/^host: (.+)$/m)?.[1].trim();
  }
  const metadata = JSON.parse(
    run("cargo", ["metadata", "--locked", "--no-deps", "--format-version", "1"], {
      encoding: "utf8",
      stdio: "pipe",
      maxBuffer: 8 * 1024 * 1024,
    }),
  );
  const plan = desktopCliPlan({
    target,
    targetDirectory: metadata.target_directory,
    debug,
    binariesDirectory,
  });
  for (const triple of plan.targets) {
    run("cargo", [
      "build",
      "--locked",
      "-p",
      "rkdevtool-cli",
      "--target-dir",
      plan.buildDirectory,
      "--target",
      triple,
      ...(debug ? [] : ["--release"]),
    ]);
  }
  stageDesktopCli(plan, run);
  console.log(`Desktop CLI prepared: ${plan.destination}`);
  return plan;
}

export function buildOptions(args) {
  let target;
  let debug = false;
  for (let index = 0; index < args.length && args[index] !== "--"; index++) {
    const arg = args[index];
    if (arg === "--target" || arg === "-t") {
      target = args[++index];
      if (!target || target.startsWith("-")) throw new Error("--target requires a target triple");
    } else if (arg.startsWith("--target=")) {
      target = arg.slice("--target=".length);
      if (!target) throw new Error("--target requires a target triple");
    } else if (arg === "--debug" || arg === "-d") {
      debug = true;
    }
  }
  return { target, debug };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    prepareDesktopCli(buildOptions(process.argv.slice(2)));
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
