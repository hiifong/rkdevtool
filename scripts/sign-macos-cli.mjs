import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const tools = [
  { name: "rkdevtool-cli", identifier: "style.f.rkdevtool.cli" },
  { name: "rkdevtool-mcp", identifier: "style.f.rkdevtool.mcp" },
];

function runCommand(program, args, options = {}) {
  return execFileSync(program, args, { encoding: "utf8", stdio: "inherit", ...options });
}

export function signMacosCli(
  { directory, identity, keychain, notarize = false },
  run = runCommand,
) {
  if (!directory || !identity?.startsWith("Developer ID Application:") || !keychain) {
    throw new Error(
      "A binary directory, Developer ID Application identity and keychain are required",
    );
  }
  const binaries = tools.map((tool) => ({ ...tool, path: resolve(directory, tool.name) }));
  for (const binary of binaries) {
    if (!statSync(binary.path).isFile()) throw new Error(`Missing executable: ${binary.path}`);
  }

  for (const binary of binaries) {
    run("codesign", [
      "--force",
      "--sign",
      identity,
      "--options",
      "runtime",
      "--timestamp",
      "--keychain",
      keychain,
      "--identifier",
      binary.identifier,
      binary.path,
    ]);
    run("codesign", ["--verify", "--strict", "--verbose=2", binary.path]);
  }
  if (!notarize) return;

  const scratch = mkdtempSync(join(tmpdir(), "rkdevtool-cli-notarize-"));
  try {
    // Apple accepts ZIP submissions, not tar.gz. Submit exactly the signed
    // executables that the next workflow step will put in the release archive.
    const archive = join(scratch, "rkdevtool-cli.zip");
    run("zip", ["-j", archive, ...binaries.map((binary) => binary.path)]);
    const credentials = ["--keychain-profile", "rkdevtool-cli", "--keychain", keychain];
    let output;
    let submissionFailed = false;
    try {
      output = run(
        "xcrun",
        ["notarytool", "submit", archive, ...credentials, "--wait", "--output-format", "json"],
        { stdio: ["ignore", "pipe", "inherit"] },
      );
    } catch (error) {
      // Some notarytool failures still return a submission ID and useful logs.
      if (!error.stdout) throw error;
      output = error.stdout;
      submissionFailed = true;
    }
    const submission = JSON.parse(output);
    if (typeof submission.id !== "string" || !submission.id) {
      throw new Error("Apple notarization returned no submission ID");
    }
    run("xcrun", ["notarytool", "log", submission.id, ...credentials]);
    if (submissionFailed || submission.status !== "Accepted") {
      throw new Error(`Apple notarization was not accepted: ${submission.status ?? "unknown"}`);
    }
    // Standalone Mach-O files cannot be stapled. Verify their online tickets
    // before allowing the workflow to package or publish either executable.
    for (const binary of binaries) {
      run("codesign", [
        "--verify",
        "--strict",
        "--verbose=2",
        "--check-notarization",
        "-R=notarized",
        binary.path,
      ]);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const args = process.argv.slice(2);
    const directoryIndex = args.indexOf("--directory");
    signMacosCli({
      directory: directoryIndex < 0 ? undefined : args[directoryIndex + 1],
      identity: process.env.APPLE_SIGNING_IDENTITY,
      keychain: process.env.CLI_SIGNING_KEYCHAIN,
      notarize: args.includes("--notarize"),
    });
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
