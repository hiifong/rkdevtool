import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const master = readFileSync(join(root, "packages/ui/src/assets/logo.svg"), "utf8");
const icons = join(root, "apps/desktop/src-tauri/icons");
const outputs = [
  "32x32.png",
  "128x128.png",
  "128x128@2x.png",
  "icon.png",
  "icon.ico",
  "icon.icns",
  "StoreLogo.png",
  ...[30, 44, 71, 89, 107, 142, 150, 284, 310].map((size) => `Square${size}x${size}Logo.png`),
];

// The desktop mascot needs transparent room around its silhouette in the Dock.
// UI uses the tighter master crop; browser favicons share the desktop rasters.
const uiViewBox = 'viewBox="64 64 384 384"';
if (!master.includes(uiViewBox)) throw new Error("Unexpected logo master viewBox");
const desktop = master.replace(uiViewBox, 'viewBox="32 24 448 448"');
const scratch = mkdtempSync(join(tmpdir(), "rkdevtool-icons-"));
try {
  const source = join(scratch, "icon.svg");
  writeFileSync(source, desktop);
  execFileSync(
    process.execPath,
    [join(root, "node_modules/@tauri-apps/cli/tauri.js"), "icon", source, "--output", scratch],
    { cwd: root, stdio: "inherit" },
  );
  writeFileSync(join(icons, "icon.svg"), desktop);
  for (const name of outputs) copyFileSync(join(scratch, name), join(icons, name));
  // Public assets work in Vite dev as well as static builds. HTML references
  // outside an app's root are only bundled in production, not served in dev.
  for (const directory of ["packages/ui/public", "apps/web/public"]) {
    const destination = join(root, directory);
    mkdirSync(destination, { recursive: true });
    copyFileSync(join(scratch, "32x32.png"), join(destination, "favicon.png"));
    copyFileSync(join(scratch, "icon.ico"), join(destination, "favicon.ico"));
  }
  console.log(`Updated desktop SVG, ${outputs.length} platform icons and browser favicons.`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
