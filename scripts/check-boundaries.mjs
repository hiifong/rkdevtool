// Keep the portable engine, host services and UI adapters independently usable.
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const cargo = (args) =>
  execFileSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
const metadata = JSON.parse(cargo(["metadata", "--locked", "--no-deps", "--format-version", "1"]));
const allowed = {
  "rkdevtool-adb": [],
  "rkdevtool-rockfile": [],
  "rkdevtool-rockusb": [],
  "rkdevtool-rockusb-mock": ["rkdevtool-rockusb"],
  "rkdevtool-formats": ["rkdevtool-rockfile"],
  "rkdevtool-core": ["rkdevtool-formats", "rkdevtool-rockfile", "rkdevtool-rockusb"],
  "rkdevtool-native": ["rkdevtool-core", "rkdevtool-formats", "rkdevtool-rockusb"],
  "rkdevtool-cli": ["rkdevtool-native", "rkdevtool-adb"],
  "rkdevtool-tauri": ["rkdevtool-native", "rkdevtool-adb"],
  "rkdevtool-wasm": ["rkdevtool-core", "rkdevtool-formats", "rkdevtool-rockusb"],
  "rkdevtool-mcp": ["rkdevtool-native"],
};

function fail(message) {
  throw new Error(`Architecture boundary: ${message}`);
}
for (const pkg of metadata.packages.filter((pkg) => metadata.workspace_members.includes(pkg.id))) {
  if (!(pkg.name in allowed)) fail(`${pkg.name} needs an explicit workspace dependency policy`);
}
for (const [name, dependencies] of Object.entries(allowed)) {
  const pkg = metadata.packages.find((pkg) => pkg.name === name);
  if (!pkg) fail(`workspace package ${name} is missing`);
  for (const dependency of pkg.dependencies.filter((dependency) => dependency.kind !== "dev")) {
    if (dependency.name in allowed && !dependencies.includes(dependency.name)) {
      fail(`${name} may not depend on ${dependency.name}`);
    }
    if (
      ["rkdevtool-rockfile", "rkdevtool-formats", "rkdevtool-core"].includes(name) &&
      /^(?:tauri(?:-|$)|tokio(?:-|$)|nusb$|rusb$|adb_client$|clap(?:_|$)|web-sys$|js-sys$|wasm-bindgen(?:-|$)|rkdevtool-native$|rkdevtool-adb$)/.test(
        dependency.name,
      )
    ) {
      fail(`${name} has platform dependency ${dependency.name}`);
    }
    if (
      ["rkdevtool-cli", "rkdevtool-mcp"].includes(name) &&
      /^tauri(?:-|$)/.test(dependency.name)
    ) {
      fail(`${name} may not depend on a desktop runtime`);
    }
  }
}

const wasmTree = cargo([
  "tree",
  "--locked",
  "-p",
  "rkdevtool-wasm",
  "--target",
  "wasm32-unknown-unknown",
  "--edges",
  "normal",
  "--prefix",
  "none",
  "--format",
  "{p}",
]);
for (const line of wasmTree.split("\n")) {
  const name = line.split(" ")[0];
  if (
    /^(?:rkdevtool-native$|rkdevtool-adb$|rkdevtool-tauri$|tauri(?:-|$)|nusb$|rusb$|adb_client$|tokio(?:-|$)|windows(?:-|$))/.test(
      name,
    )
  ) {
    fail(`browser build pulls native dependency ${name}`);
  }
}
const portableTree = cargo([
  "tree",
  "--locked",
  "-p",
  "rkdevtool-core",
  "-p",
  "rkdevtool-formats",
  "--target",
  "wasm32-unknown-unknown",
  "--edges",
  "normal",
  "--prefix",
  "none",
  "--format",
  "{p}",
]);
for (const line of portableTree.split("\n")) {
  const name = line.split(" ")[0];
  if (
    /^(?:rkdevtool-native$|rkdevtool-adb$|tauri(?:-|$)|nusb$|rusb$|adb_client$|tokio(?:-|$)|web-sys$|js-sys$|wasm-bindgen(?:-|$)|windows(?:-|$))/.test(
      name,
    )
  ) {
    fail(`portable engine pulls platform dependency ${name}`);
  }
}

function* files(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) yield* files(path);
    else yield path;
  }
}
for (const crateName of ["rkdevtool-formats", "rkdevtool-core"]) {
  for (const path of files(join(root, "crates", crateName, "src"))) {
    if (!path.endsWith(".rs") || path.endsWith("_tests.rs")) continue;
    // Inline test modules may use host fixtures; production code cannot.
    const source = readFileSync(path, "utf8").split("#[cfg(test)]")[0];
    if (/\bstd::(?:fs|process|thread|path)\b/.test(source))
      fail(`${path} uses native host IO in portable code`);
  }
}
for (const packageName of ["ui", "client"]) {
  for (const path of files(join(root, "packages", packageName, "src"))) {
    if (!/\.(?:ts|vue)$/.test(path)) continue;
    const source = readFileSync(path, "utf8");
    if (/(?:from\s*|import\s*\()\s*["']@tauri-apps\//.test(source))
      fail(`${path} imports a Tauri API`);
    if (/\bnavigator\s*\.\s*usb\b/.test(source)) fail(`${path} accesses WebUSB directly`);
  }
}
console.log(
  `Architecture boundaries passed: ${metadata.workspace_members.length} crates, browser dependency graph, and shared UI host isolation`,
);
