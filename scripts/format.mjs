import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const check = process.argv.includes("--check");

// Prettier skips submodules and generated assets via .prettierignore.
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

execFileSync("cargo", ["fmt", "--all", ...(check ? ["--", "--check"] : [])], {
  cwd: root,
  stdio: "inherit",
});
