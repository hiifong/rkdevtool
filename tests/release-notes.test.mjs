import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { externalReleaseNotesUrl } from "../packages/ui/src/utils/releaseNotes.ts";

test("release notes accept only absolute HTTP and HTTPS destinations", () => {
  assert.equal(
    externalReleaseNotesUrl("https://github.com/hiifong/rkdevtool/releases/tag/v0.16.0"),
    "https://github.com/hiifong/rkdevtool/releases/tag/v0.16.0",
  );
  assert.equal(
    externalReleaseNotesUrl("HTTP://EXAMPLE.COM/path?q=a&b=2#notes"),
    "http://example.com/path?q=a&b=2#notes",
  );
  for (const value of [
    "",
    "/settings",
    "//example.com",
    "#notes",
    "javascript:alert(1)",
    "JaVaScRiPt:alert(1)",
    "java\nscript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "file:///etc/passwd",
    "mailto:user@example.com",
    "https://",
  ]) {
    assert.equal(externalReleaseNotesUrl(value), null, value);
  }
});
