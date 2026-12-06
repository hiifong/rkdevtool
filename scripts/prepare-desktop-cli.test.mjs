import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import {
  buildOptions,
  desktopCliPlan,
  prepareDesktopCli,
  stageDesktopCli,
} from "./prepare-desktop-cli.mjs";

test("desktop packaging selects matching CLI target, profile and executable extension", () => {
  const windows = desktopCliPlan({
    target: "x86_64-pc-windows-msvc",
    targetDirectory: "custom-target",
  });
  assert.deepEqual(windows.sources, [
    join("custom-target", "desktop-cli", "x86_64-pc-windows-msvc", "release", "rkdevtool-cli.exe"),
  ]);
  assert.ok(windows.destination.endsWith("rkdevtool-cli-x86_64-pc-windows-msvc.exe"));
  const linux = desktopCliPlan({
    target: "aarch64-unknown-linux-gnu",
    targetDirectory: "custom-target",
    debug: true,
  });
  assert.deepEqual(linux.sources, [
    join("custom-target", "desktop-cli", "aarch64-unknown-linux-gnu", "debug", "rkdevtool-cli"),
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

test("native Linux ARM64 builds stage an ARM64 CLI and omit incompatible vendor resources", () => {
  const root = mkdtempSync(join(tmpdir(), "rkdevtool-cli-arm64-"));
  try {
    const target = "aarch64-unknown-linux-gnu";
    const plan = prepareDesktopCli(
      { binariesDirectory: join(root, "binaries") },
      (program, args) => {
        if (program === "rustc") return `host: ${target}\n`;
        if (program === "cargo" && args[0] === "metadata")
          return JSON.stringify({ target_directory: join(root, "target") });
        assert.equal(program, "cargo");
        assert.equal(args[0], "build");
        assert.equal(args[args.indexOf("--target") + 1], target);
        const output = join(
          args[args.indexOf("--target-dir") + 1],
          target,
          "release",
          "rkdevtool-cli",
        );
        mkdirSync(dirname(output), { recursive: true });
        writeFileSync(output, "native ARM64 CLI");
      },
    );
    assert.equal(plan.destination, join(root, "binaries", `rkdevtool-cli-${target}`));
    assert.equal(readFileSync(plan.destination, "utf8"), "native ARM64 CLI");
    const config = JSON.parse(readFileSync(plan.bundleConfig, "utf8"));
    assert.deepEqual(config.bundle.targets, ["appimage", "deb"]);
    assert.deepEqual(config.bundle.externalBin, ["binaries/rkdevtool-cli"]);
    assert.deepEqual(config.bundle.resources, []);
    if (process.platform !== "win32") assert.equal(statSync(plan.destination).mode & 0o777, 0o755);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("CLI compilation is isolated from the application output that Tauri owns", () => {
  const root = mkdtempSync(join(tmpdir(), "rkdevtool-cli-isolation-"));
  try {
    const targetDirectory = join(root, "application-target");
    const binariesDirectory = join(root, "binaries");
    const targets = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
    const applicationFiles = targets.map((target) =>
      join(targetDirectory, target, "release", "rkdevtool-cli"),
    );
    for (const destination of applicationFiles) {
      mkdirSync(dirname(destination), { recursive: true });
      writeFileSync(destination, "existing application sidecar");
    }
    const builds = [];
    const plan = prepareDesktopCli(
      { target: "universal-apple-darwin", binariesDirectory },
      (program, args) => {
        if (program === "cargo" && args[0] === "metadata") {
          return JSON.stringify({ target_directory: targetDirectory });
        }
        if (program === "cargo" && args[0] === "build") {
          const buildDirectory = args[args.indexOf("--target-dir") + 1];
          const target = args[args.indexOf("--target") + 1];
          assert.equal(buildDirectory, join(targetDirectory, "desktop-cli"));
          assert.ok(args.includes("--release"));
          const output = join(buildDirectory, target, "release", "rkdevtool-cli");
          mkdirSync(dirname(output), { recursive: true });
          writeFileSync(output, `compiled:${target}`);
          builds.push(target);
          return;
        }
        assert.equal(program, "lipo");
        assert.equal(args[0], "-create");
        writeFileSync(
          args.at(-1),
          args
            .slice(1, -2)
            .map((source) => readFileSync(source, "utf8"))
            .join("+"),
        );
      },
    );
    assert.deepEqual(builds, targets);
    assert.equal(plan.buildDirectory, join(targetDirectory, "desktop-cli"));
    for (const [index, sidecar] of plan.sidecars.entries()) {
      assert.equal(readFileSync(sidecar.destination, "utf8"), `compiled:${targets[index]}`);
      assert.equal(readFileSync(applicationFiles[index], "utf8"), "existing application sidecar");
    }
    assert.equal(
      readFileSync(plan.destination, "utf8"),
      "compiled:aarch64-apple-darwin+compiled:x86_64-apple-darwin",
    );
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
