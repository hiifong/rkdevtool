import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const check = process.argv.includes("--check");

// Explicit roots keep generated binaries, submodules and local scratch data out
// of the formatter's input, regardless of their Git status.
const targets = [
  ".github",
  "apps",
  "crates",
  "packages",
  "scripts",
  "tests",
  "docs",
  "skills",
  "schemas",
  "README.md",
  "package.json",
  "tsconfig.json",
  "tsconfig.node.json",
  ".prettierrc.json",
];
execFileSync(
  process.execPath,
  [
    fileURLToPath(new URL("../node_modules/prettier/bin/prettier.cjs", import.meta.url)),
    check ? "--check" : "--write",
    "--ignore-unknown",
    ...targets,
  ],
  { cwd: root, stdio: "inherit" },
);

const metadata = JSON.parse(
  execFileSync("cargo", ["metadata", "--locked", "--no-deps", "--format-version", "1"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 8 * 1024 * 1024,
  }),
);
const members = new Set(metadata.workspace_members);
const packages = metadata.packages.filter((pkg) => members.has(pkg.id));
execFileSync(
  "cargo",
  ["fmt", ...packages.flatMap((pkg) => ["-p", pkg.name]), ...(check ? ["--", "--check"] : [])],
  { cwd: root, stdio: "inherit" },
);
