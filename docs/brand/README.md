# RKDevTool logo

小启灵 is the RKDevTool mascot: a cream-colored spirit holding a blue USB plug,
with its tail forming the cable. The approved design has a wink, a small smile
and orange cheeks. Keep the silhouette and proportions consistent.

The editable master is `packages/ui/src/assets/logo.svg`. The desktop and Web/WASM
sidebars and web guide use this asset through Vite. The desktop icon SVG, platform
raster/container formats and browser favicons are generated from the same master,
with transparent space around the mascot.

After editing the master, regenerate the desktop icons with:

```sh
npm run generate:icons
```

The command uses the installed Tauri CLI and updates PNG, Windows ICO,
macOS ICNS and Windows logo sizes in `apps/desktop/src-tauri/icons`. It also
updates `favicon.png` and `favicon.ico` in `apps/web/public` and
`packages/ui/public`, the public directories of the web and desktop apps. These
static assets are served directly in development and copied into production
builds; Vite adjusts the HTML URLs for the configured deployment base. Temporary
mobile assets are discarded. No system graphics tools or extra packages are
required.

Colors: cream `#fff8e9`, blue `#2b6bf4`, outline `#152541`, orange `#ffb66b`.
The background remains transparent so the mascot works on light and dark surfaces.
