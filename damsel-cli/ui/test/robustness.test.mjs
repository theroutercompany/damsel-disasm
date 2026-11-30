// Run/cancel state (WEB-F24) and failure messages (WEB-F27) of app.js under
// `node --test`. app.js runs in a bare context, as in helpers.test.mjs.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const app = vm.createContext({});
vm.runInContext(readFileSync(new URL("../app.js", import.meta.url), "utf8"), app, {
  filename: "app.js",
});

const MiB = 1024 * 1024;

// Results are objects of the app.js context: copy them into this realm
// before a deep comparison.
const runControl = (phase) => ({ ...app.runControlState(phase) });
const failure = (...args) => ({ ...app.describeRequestFailure(...args) });

test("run_becomes_cancel", () => {
  assert.deepEqual(runControl("idle"), { label: "Disassemble", cancels: false, busy: false });
  assert.deepEqual(runControl("uploading"), { label: "Disassemble", cancels: false, busy: true });
  assert.deepEqual(runControl("decoding"), { label: "Cancel (Esc)", cancels: true, busy: true });
});

test("image_not_found_offers_reopen", () => {
  const result = failure(404, { code: "image_not_found", message: "image not found: 9" });
  assert.equal(result.reopen, true);
  assert.match(result.message, /no longer holds the loaded binary/);
  assert.match(result.fix, /Re-open the file/);
});

test("refused_session_points_to_printed_url", () => {
  const result = failure(401, { code: "unauthorized", message: "missing or wrong session token" });
  assert.equal(result.reopen, false);
  assert.match(result.message, /session/);
  assert.match(result.fix, /URL that `damsel ui` printed/);
  assert.match(result.fix, /#token=/);
});

test("unreachable_server_says_restart", () => {
  const result = failure(0, null);
  assert.equal(result.reopen, false);
  assert.match(result.message, /did not answer/);
  assert.match(result.fix, /Start `damsel ui` again/);
});

test("oversized_upload_names_the_limit", () => {
  // The server answers 400 `upload_error`, or the connection drops first.
  const answered = failure(400, { code: "upload_error", message: "failed to read uploaded file" }, 130 * MiB);
  const dropped = failure(0, null, 130 * MiB);
  for (const result of [answered, dropped]) {
    assert.match(result.message, /130 MiB/);
    assert.match(result.message, /128 MiB upload limit/);
    assert.match(result.fix, /damsel disasm/);
  }
  // A file within the limit is not blamed on its size.
  assert.doesNotMatch(failure(0, null, 1 * MiB).message, /limit/);
});

test("non_macho_upload_offers_reopen", () => {
  const result = failure(400, {
    code: "unsupported_input",
    message: "unsupported input kind: unrecognized Mach-O magic",
  }, 20);
  assert.equal(result.reopen, true);
  assert.match(result.message, /could not be loaded: unsupported input kind: unrecognized Mach-O magic/);
  assert.match(result.fix, /arm64 Mach-O/);
});

test("other_errors_keep_the_server_code", () => {
  assert.deepEqual(failure(404, { code: "symbol_not_found", message: "symbol not found: _x" }), {
    message: "symbol_not_found: symbol not found: _x",
    fix: null,
    reopen: false,
  });
  assert.deepEqual(failure(502, null), {
    message: "Request failed with status 502.",
    fix: null,
    reopen: false,
  });
});
