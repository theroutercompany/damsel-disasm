// Run/cancel state and failure messages of app.js under `node --test`.
// app.js is imported as it is served; see helpers.test.mjs.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const MiB = 1024 * 1024;

// The run button and the busy bar follow the workbench phase.
test("run_becomes_cancel", async () => {
  const { runControlState } = await loadApp();

  assert.deepEqual(runControlState("idle"), {
    busy: false,
    action: "run",
    label: "Disassemble",
  });
  for (const phase of ["uploading", "decoding"]) {
    assert.deepEqual(runControlState(phase), {
      busy: true,
      action: "cancel",
      label: "Cancel (Esc)",
    });
  }
  // A phase this helper does not know leaves the button usable.
  assert.equal(runControlState(undefined).action, "run");
});

test("image_not_found_offers_reopen", async () => {
  const { describeRequestFailure } = await loadApp();

  const failure = describeRequestFailure({
    action: "disasm",
    status: 404,
    payload: { code: "image_not_found", message: "image not found: 9" },
    fileName: "arm64-symbolized",
  });
  assert.equal(failure.message, "The server no longer holds arm64-symbolized.");
  assert.match(failure.fix, /Load the file again/);
  assert.equal(failure.recovery, "reload-file");

  // Without a file name the message still says what is missing.
  const unnamed = describeRequestFailure({
    action: "disasm",
    status: 404,
    payload: { code: "image_not_found", message: "image not found: 9" },
  });
  assert.equal(unnamed.message, "The server no longer holds the loaded binary.");
  assert.equal(unnamed.recovery, "reload-file");
});

test("refused_session_points_to_printed_url", async () => {
  const { describeRequestFailure } = await loadApp();

  const failure = describeRequestFailure({
    action: "upload",
    status: 401,
    payload: { code: "unauthorized", message: "missing or wrong session token" },
    fileName: "big.bin",
    fileSize: 130 * MiB,
  });
  assert.match(failure.message, /session token/);
  assert.match(failure.fix, /URL that `damsel ui` printed/);
  assert.match(failure.fix, /#token=/);
  assert.equal(failure.recovery, null);
});

test("unreachable_server_says_how_to_restart", async () => {
  const { describeRequestFailure } = await loadApp();

  // Status 0: the request got no response at all.
  const failure = describeRequestFailure({ action: "disasm", status: 0, payload: null });
  assert.equal(failure.message, "The damsel server did not answer.");
  assert.match(failure.fix, /`damsel ui` is still running/);
  assert.match(failure.fix, /start it again/);
  assert.equal(failure.recovery, null);
});

test("oversized_upload_names_the_limit", async () => {
  const { describeRequestFailure } = await loadApp();

  // The server answers an upload over its limit with `upload_error`, or
  // the browser sees the connection close before any answer arrives.
  const answered = describeRequestFailure({
    action: "upload",
    status: 400,
    payload: { code: "upload_error", message: "failed to read uploaded file" },
    fileName: "big.bin",
    fileSize: 130 * MiB,
  });
  const dropped = describeRequestFailure({
    action: "upload",
    status: 0,
    payload: null,
    fileName: "big.bin",
    fileSize: 130 * MiB,
  });
  for (const failure of [answered, dropped]) {
    assert.equal(
      failure.message,
      "big.bin is 130 MiB; the server accepts uploads up to 128 MiB.",
    );
    assert.match(failure.fix, /`damsel disasm/);
    assert.equal(failure.recovery, "choose-file");
  }

  // One byte over the limit must not read as "128 MiB ... up to 128 MiB".
  const justOver = describeRequestFailure({
    action: "upload",
    status: 0,
    payload: null,
    fileName: "edge.bin",
    fileSize: 128 * MiB + 1,
  });
  assert.match(justOver.message, /^edge\.bin is 128\.1 MiB;/);

  // A file within the limit is not blamed on its size.
  const small = describeRequestFailure({
    action: "upload",
    status: 0,
    payload: null,
    fileName: "small.bin",
    fileSize: MiB,
  });
  assert.equal(small.message, "The damsel server did not answer.");
});

test("rejected_file_offers_another_file", async () => {
  const { describeRequestFailure } = await loadApp();

  const failure = describeRequestFailure({
    action: "upload",
    status: 400,
    payload: {
      code: "unsupported_input",
      message: "unsupported input kind: unrecognized Mach-O magic",
    },
    fileName: "notes.txt",
    fileSize: 11,
  });
  assert.equal(
    failure.message,
    "Could not load notes.txt: unsupported input kind: unrecognized Mach-O magic.",
  );
  assert.match(failure.fix, /Mach-O/);
  assert.equal(failure.recovery, "choose-file");
});

test("other_errors_keep_the_server_code", async () => {
  const { describeRequestFailure } = await loadApp();

  assert.deepEqual(
    describeRequestFailure({
      action: "disasm",
      status: 404,
      payload: { code: "symbol_not_found", message: "symbol not found: _x" },
      fileName: "arm64-symbolized",
    }),
    { message: "symbol_not_found: symbol not found: _x", fix: null, recovery: null },
  );
  assert.deepEqual(describeRequestFailure({ action: "disasm", status: 502, payload: null }), {
    message: "Request failed with status 502.",
    fix: null,
    recovery: null,
  });
});
