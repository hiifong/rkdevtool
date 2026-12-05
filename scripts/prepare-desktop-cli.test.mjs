import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import { buildOptions, desktopCliPlan, stageDesktopCli } from "./prepare-desktop-cli.mjs";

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
  assert.deepEqual(
    plan.sidecars.map(({ destination }) => destination),
    plan.targets.map((target) => join(dirname(plan.destination), `rkdevtool-cli-${target}`)),
  );
});

test("universal staging retains each Rust target sidecar and the combined executable", () => {
  const root = mkdtempSync(join(tmpdir(), "rkdevtool-cli-stage-"));
  try {
    const plan = desktopCliPlan({
      target: "universal-apple-darwin",
      targetDirectory: join(root, "target"),
      binariesDirectory: join(root, "binaries"),
    });
    for (const [index, source] of plan.sources.entries()) {
      mkdirSync(dirname(source), { recursive: true });
      writeFileSync(source, `thin:${plan.targets[index]}`);
    }
    let merges = 0;
    stageDesktopCli(plan, (program, args) => {
      assert.equal(program, "lipo");
      assert.deepEqual(args, ["-create", ...plan.sources, "-output", plan.destination]);
      merges++;
      writeFileSync(
        plan.destination,
        plan.sources.map((source) => readFileSync(source, "utf8")).join("+"),
      );
    });
    assert.equal(merges, 1);
    for (const [index, sidecar] of plan.sidecars.entries()) {
      assert.equal(readFileSync(sidecar.destination, "utf8"), `thin:${plan.targets[index]}`);
      if (process.platform !== "win32")
        assert.equal(statSync(sidecar.destination).mode & 0o777, 0o755);
    }
    assert.equal(
      readFileSync(plan.destination, "utf8"),
      "thin:aarch64-apple-darwin+thin:x86_64-apple-darwin",
    );
    if (process.platform !== "win32") assert.equal(statSync(plan.destination).mode & 0o777, 0o755);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("single-target staging copies the matching executable without invoking lipo", () => {
  const root = mkdtempSync(join(tmpdir(), "rkdevtool-cli-stage-"));
  try {
    const plan = desktopCliPlan({
      target: "x86_64-pc-windows-msvc",
      targetDirectory: join(root, "target"),
      binariesDirectory: join(root, "binaries"),
    });
    mkdirSync(dirname(plan.sources[0]), { recursive: true });
    writeFileSync(plan.sources[0], "windows executable");
    stageDesktopCli(plan, () => assert.fail("Single-target staging must not run lipo"));
    assert.equal(readFileSync(plan.destination, "utf8"), "windows executable");
    assert.equal(plan.sidecars[0].destination, plan.destination);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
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
