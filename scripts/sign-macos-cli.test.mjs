import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { signMacosCli } from "./sign-macos-cli.mjs";

function fixture(t) {
  const directory = mkdtempSync(join(tmpdir(), "rkdevtool-cli-signing-test-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  for (const name of ["rkdevtool-cli", "rkdevtool-mcp"]) {
    writeFileSync(join(directory, name), "unsigned");
  }
  return {
    directory,
    identity: "Developer ID Application: Test Developer (TESTTEAM)",
    keychain: join(directory, "test.keychain-db"),
  };
}

test("signing refuses ad-hoc identities and missing tools before modifying either executable", (t) => {
  const options = fixture(t);
  const unexpected = () => assert.fail("Invalid inputs must not reach Apple tools");
  assert.throws(() => signMacosCli({ ...options, identity: "-" }, unexpected), /Developer ID/);
  rmSync(join(options.directory, "rkdevtool-mcp"));
  assert.throws(() => signMacosCli(options, unexpected), /ENOENT/);
});

test("branch builds sign and verify both tools without contacting Apple notarization", (t) => {
  const calls = [];
  const options = fixture(t);
  signMacosCli(options, (program, args) => calls.push({ program, args }));
  const signed = calls.filter(({ args }) => args.includes("--sign"));
  const verified = calls.filter(({ args }) => args.includes("--verify"));
  assert.equal(signed.length, 2);
  assert.equal(verified.length, 2);
  for (const { program, args } of signed) {
    assert.equal(program, "codesign");
    assert.ok(args.includes(options.identity));
    assert.ok(args.includes("runtime"));
    assert.ok(
      args.indexOf("--sign") < args.indexOf("--options"),
      "codesign silently ignores --options when it precedes --sign",
    );
    assert.ok(args.includes("--timestamp"));
    assert.ok(args.includes(options.keychain));
  }
  assert.ok(calls.every(({ program }) => program === "codesign"));
});

test("accepted submissions contain both signed executables and verify each online ticket", (t) => {
  const options = fixture(t);
  const events = [];
  let archive;
  signMacosCli({ ...options, notarize: true }, (program, args) => {
    if (program === "codesign" && args.includes("--sign")) {
      writeFileSync(args.at(-1), "signed");
      events.push("signed");
    } else if (program === "zip") {
      archive = args[1];
      assert.deepEqual(
        args.slice(2).map((path) => readFileSync(path, "utf8")),
        ["signed", "signed"],
      );
      assert.equal(args.length, 4, "Only the two release tools belong in the notarization ZIP");
      events.push("archive");
    } else if (program === "xcrun") {
      assert.ok(args.includes("rkdevtool-cli"));
      assert.ok(args.includes(options.keychain));
      if (args[1] === "submit") {
        assert.ok(args.includes("--wait"));
        events.push("submit");
        return JSON.stringify({ id: "submission-id", status: "Accepted" });
      }
      events.push("log");
    } else if (args.includes("--check-notarization")) {
      assert.ok(args.includes("-R=notarized"));
      events.push("ticket");
    }
  });
  assert.deepEqual(events, ["signed", "signed", "archive", "submit", "log", "ticket", "ticket"]);
  assert.equal(existsSync(dirname(archive)), false, "The submission ZIP must be cleaned up");
});

for (const status of ["Invalid", "In Progress", undefined]) {
  test(`a ${status ?? "missing"} notarization status blocks release and retrieves diagnostics`, (t) => {
    const options = fixture(t);
    let archive;
    let logged = false;
    assert.throws(
      () =>
        signMacosCli({ ...options, notarize: true }, (program, args) => {
          if (program === "zip") archive = args[1];
          if (program === "xcrun" && args[1] === "submit")
            return JSON.stringify({ id: "rejected-submission", status });
          if (program === "xcrun" && args[1] === "log") logged = true;
          assert.ok(!args.includes("--check-notarization"));
        }),
      /not accepted/,
    );
    assert.equal(logged, true);
    assert.equal(existsSync(dirname(archive)), false);
  });
}

test("a failed submission command remains a failure even if stdout claims acceptance", (t) => {
  const options = fixture(t);
  let logged = false;
  assert.throws(
    () =>
      signMacosCli({ ...options, notarize: true }, (program, args) => {
        if (program === "xcrun" && args[1] === "submit") {
          throw Object.assign(new Error("notarytool failed"), {
            stdout: JSON.stringify({ id: "failed-submission", status: "Accepted" }),
          });
        }
        if (program === "xcrun" && args[1] === "log") logged = true;
        assert.ok(!args.includes("--check-notarization"));
      }),
    /not accepted/,
  );
  assert.equal(logged, true);
});

test("failed signature or ticket verification cannot complete a release", (t) => {
  const options = fixture(t);
  for (const ticket of [false, true]) {
    assert.throws(
      () =>
        signMacosCli({ ...options, notarize: true }, (program, args) => {
          if (program === "xcrun" && args[1] === "submit")
            return JSON.stringify({ id: "submission-id", status: "Accepted" });
          if (program === "codesign" && args.includes("--verify")) {
            if (args.includes("--check-notarization") === ticket) {
              throw new Error("verification failed");
            }
          }
        }),
      /verification failed/,
    );
  }
});
