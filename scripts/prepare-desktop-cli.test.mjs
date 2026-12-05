import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";

import { buildOptions, desktopCliPlan } from "./prepare-desktop-cli.mjs";

test("desktop packaging selects matching CLI target, profile and executable extension", () => {
  const windows = desktopCliPlan({
    target: "x86_64-pc-windows-msvc",
    targetDirectory: "custom-target",
  });
  assert.deepEqual(windows.sources, [
    join("custom-target", "x86_64-pc-windows-msvc", "release", "rkdevtool-cli.exe"),
  ]);
  assert.ok(windows.destination.endsWith("rkdevtool-cli-x86_64-pc-windows-msvc.exe"));
  const linux = desktopCliPlan({
    target: "aarch64-unknown-linux-gnu",
    targetDirectory: "custom-target",
    debug: true,
  });
  assert.deepEqual(linux.sources, [
    join("custom-target", "aarch64-unknown-linux-gnu", "debug", "rkdevtool-cli"),
  ]);
  assert.ok(linux.destination.endsWith("rkdevtool-cli-aarch64-unknown-linux-gnu"));
});

test("universal macOS packaging includes both architectures", () => {
  const plan = desktopCliPlan({ target: "universal-apple-darwin", targetDirectory: "target" });
  assert.deepEqual(plan.targets, ["aarch64-apple-darwin", "x86_64-apple-darwin"]);
  assert.equal(plan.sources.length, 2);
  assert.ok(plan.destination.endsWith("rkdevtool-cli-universal-apple-darwin"));
});

test("wrapper follows Tauri build targets and ignores forwarded cargo arguments", () => {
  assert.deepEqual(buildOptions(["--target=x86_64-apple-darwin", "--debug"]), {
    target: "x86_64-apple-darwin",
    debug: true,
  });
  assert.deepEqual(buildOptions(["-t", "aarch64-apple-darwin", "-d"]), {
    target: "aarch64-apple-darwin",
    debug: true,
  });
  assert.deepEqual(buildOptions(["--", "--target", "unused"]), { target: undefined, debug: false });
  assert.throws(() => buildOptions(["--target"]), /requires/);
  assert.throws(() => desktopCliPlan({ target: "../escape", targetDirectory: "target" }), /valid/);
});
