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
  assert.match(failure.fix, /ELF64/);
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

// A click event's `detail` counts the clicks of one multi-click (1, 2, 3 ...)
// and is 0 for keyboard activation. runClickAction(phase, clickCount,
// lastActedClickCount) decides what a click on the run button does;
// lastActedClickCount is the count of the last click that was acted on.
test("second_click_of_a_double_click_is_ignored", async () => {
  const { runClickAction } = await loadApp();

  // A single click runs, or cancels the request in flight.
  assert.equal(runClickAction("idle", 1, null), "run");
  assert.equal(runClickAction("decoding", 1, 1), "cancel");
  assert.equal(runClickAction("uploading", 1, 1), "cancel");
  // The second click of a double click does nothing: it does not cancel a
  // decode that is still running and does not repeat one that has finished.
  assert.equal(runClickAction("decoding", 2, 1), "ignore");
  assert.equal(runClickAction("idle", 2, 1), "ignore");
  // A third quick click is a decision again, and the fourth is its echo.
  assert.equal(runClickAction("decoding", 3, 1), "cancel");
  assert.equal(runClickAction("idle", 4, 3), "ignore");
  // Keyboard activation is never ignored, whatever came before it.
  assert.equal(runClickAction("idle", 0, null), "run");
  assert.equal(runClickAction("decoding", 0, 0), "cancel");
  assert.equal(runClickAction("decoding", 0, 1), "cancel");
  // A mouse click after a keyboard activation is a first click.
  assert.equal(runClickAction("decoding", 1, 0), "cancel");
});

// A held Enter key repeats `keydown`, and each repeat would click the
// focused run button again.
test("held_enter_is_one_activation", async () => {
  const { isKeyRepeatActivation } = await loadApp();

  assert.equal(isKeyRepeatActivation("Enter", true), true);
  assert.equal(isKeyRepeatActivation("Enter", false), false);
  // Other held keys keep their default action (Tab still moves the focus).
  assert.equal(isKeyRepeatActivation("Tab", true), false);
  assert.equal(isKeyRepeatActivation("Escape", true), false);
});

// createRequestSlot(onPhase) holds the one request the page waits for.
// run(phase, work) reports `phase`, and reports "idle" when the work ends,
// however it ends.
test("request_slot_resets_the_phase_on_every_exit", async () => {
  const { createRequestSlot } = await loadApp();
  const phases = [];
  const slot = createRequestSlot((phase) => phases.push(phase));

  assert.equal(await slot.run("decoding", async () => "result"), "result");
  assert.deepEqual(phases, ["decoding", "idle"]);

  // The work throws: the error reaches the caller and the phase is reset.
  phases.length = 0;
  await assert.rejects(
    slot.run("decoding", async () => {
      throw new Error("render failed");
    }),
    /render failed/,
  );
  await assert.rejects(
    slot.run("uploading", () => {
      throw new Error("threw before the first await");
    }),
    /before the first await/,
  );
  assert.deepEqual(phases, ["decoding", "idle", "uploading", "idle"]);

  // cancel() aborts the request in flight; the phase is reset.
  phases.length = 0;
  const cancelled = slot.run(
    "uploading",
    (request) =>
      new Promise((resolve, reject) => {
        request.signal.addEventListener("abort", () => reject(request.signal.reason));
      }),
  );
  slot.cancel();
  await assert.rejects(cancelled, { name: "AbortError" });
  assert.deepEqual(phases, ["uploading", "idle"]);

  // With nothing in flight cancel() does nothing.
  slot.cancel();
  assert.deepEqual(phases, ["uploading", "idle"]);
});

test("request_slot_newer_request_replaces_the_older", async () => {
  const { createRequestSlot } = await loadApp();
  const phases = [];
  const slot = createRequestSlot((phase) => phases.push(phase));
  const held = [];
  const hold = (request) => new Promise((resolve) => held.push({ request, resolve }));

  const older = slot.run("uploading", hold);
  const newer = slot.run("decoding", hold);
  assert.equal(held[0].request.signal.aborted, true);
  assert.equal(held[1].request.signal.aborted, false);
  assert.equal(slot.isCurrent(held[0].request), false);
  assert.equal(slot.isCurrent(held[1].request), true);

  // The older request ends late: the newer one keeps its phase.
  held[0].resolve("older");
  assert.equal(await older, "older");
  assert.deepEqual(phases, ["uploading", "decoding"]);

  held[1].resolve("newer");
  assert.equal(await newer, "newer");
  assert.deepEqual(phases, ["uploading", "decoding", "idle"]);
  assert.equal(slot.isCurrent(held[1].request), false);
});

// A place chosen in the listing that is already drawn supersedes a decode
// still on its way: drop(phase) ends such a request without a word, so that
// the answer of the decode cannot replace the listing afterwards.
test("request_slot_drops_a_decode_in_flight_without_a_word", async () => {
  const { createRequestSlot } = await loadApp();
  const phases = [];
  const slot = createRequestSlot((phase) => phases.push(phase));
  const held = [];
  const hold = (request) => new Promise((resolve) => held.push({ request, resolve }));

  // Nothing in flight: nothing to drop.
  assert.equal(slot.drop("decoding"), false);
  assert.deepEqual(phases, []);

  const decode = slot.run("decoding", hold);
  assert.equal(slot.drop("decoding"), true);
  assert.equal(held[0].request.signal.aborted, true);
  // The request no longer counts as the one the page waits for, so the
  // code that shows "Decode cancelled" (it asks isCurrent) stays quiet.
  assert.equal(slot.isCurrent(held[0].request), false);
  assert.deepEqual(phases, ["decoding", "idle"]);
  // It ends late: no second "idle".
  held[0].resolve(null);
  assert.equal(await decode, null);
  assert.deepEqual(phases, ["decoding", "idle"]);
  // Dropped twice: the second time there is nothing.
  assert.equal(slot.drop("decoding"), false);
});

test("request_slot_drop_leaves_an_upload_and_a_newer_decode_alone", async () => {
  const { createRequestSlot } = await loadApp();
  const phases = [];
  const slot = createRequestSlot((phase) => phases.push(phase));
  const held = [];
  const hold = (request) => new Promise((resolve) => held.push({ request, resolve }));

  // An upload is not a decode: choosing a row does not stop it.
  const upload = slot.run("uploading", hold);
  assert.equal(slot.drop("decoding"), false);
  assert.equal(held[0].request.signal.aborted, false);
  assert.equal(slot.isCurrent(held[0].request), true);
  assert.deepEqual(phases, ["uploading"]);
  slot.cancel();
  held[0].resolve(null);
  await upload;

  // A decode dropped, then a new one started: the older one ending late
  // does not put the page to idle under the newer one.
  phases.length = 0;
  held.length = 0;
  const older = slot.run("decoding", hold);
  slot.drop("decoding");
  const newer = slot.run("decoding", hold);
  held[0].resolve(null);
  await older;
  assert.equal(slot.isCurrent(held[1].request), true);
  assert.deepEqual(phases, ["decoding", "idle", "decoding"]);
  held[1].resolve("answer");
  assert.equal(await newer, "answer");
  assert.deepEqual(phases, ["decoding", "idle", "decoding", "idle"]);
});

// Every way to a row of the listing goes through selectInstruction: the
// keys, the click, the go-to box and the strip. The drop is made there, so
// that none of them can be overridden by an earlier, slower decode.
test("a_row_chosen_in_the_listing_drops_the_decode_in_flight", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  const start = script.indexOf("function selectInstruction(index) {");
  assert.ok(start >= 0, "selectInstruction is in app.js");
  const body = script.slice(start, script.indexOf("\n}\n", start));
  assert.match(body, /requests\.drop\("decoding"\)/);
  // It acts before the row is drawn as the place.
  assert.ok(body.indexOf("requests.drop") < body.indexOf("renderDisasm()"));
});

// The first three causes carry the server's real answers for an x86_64
// Mach-O, a truncated Mach-O and an empty file; `load_error` is the
// server's code for any other load failure.
test("rejected_file_hint_is_true_for_the_cause", async () => {
  const { describeRequestFailure } = await loadApp();
  const rejected = (code, message) =>
    describeRequestFailure({
      action: "upload",
      status: 400,
      payload: { code, message },
      fileName: "sample",
      fileSize: 4096,
    });

  // A Mach-O for another architecture, a damaged Mach-O, an empty file and
  // any other load failure: the server's message is the cause. The hint
  // must not suggest that the file is not a Mach-O.
  const causes = [
    [
      "unsupported_architecture",
      "unsupported thin architecture (cputype=0x1000007, subtype=0x3); only arm64/arm64e are supported",
    ],
    [
      "malformed_input",
      "malformed fat binary: thin Mach-O parse error: Buffer is too short for 17 load commands",
    ],
    ["invalid_args", "uploaded file is empty"],
    ["load_error", "object parse error: Invalid Mach-O load command"],
    // An ELF for a machine the server does not decode, and a damaged ELF.
    [
      "unsupported_architecture",
      "unsupported ELF machine 243; damsel reads ELF64 for x86_64 and arm64",
    ],
    ["malformed_input", "malformed ELF payload: Invalid ELF section header offset/size/alignment"],
  ];
  for (const [code, message] of causes) {
    assert.deepEqual(rejected(code, message), {
      message: `Could not load sample: ${message}.`,
      fix: "Choose another file.",
      recovery: "choose-file",
    });
  }

  // Not a file the page can load (neither format, or a 32-bit ELF): say
  // what it can load.
  for (const cause of [
    "unsupported input kind: unrecognized Mach-O magic",
    "32-bit ELF is not supported; damsel reads ELF64",
  ]) {
    assert.deepEqual(rejected("unsupported_input", cause), {
      message: `Could not load sample: ${cause}.`,
      fix: "The web UI loads Mach-O binaries for arm64 or arm64e and ELF64 binaries for arm64 or x86_64. Choose another file.",
      recovery: "choose-file",
    });
  }
});

// The server limits the whole upload request: the file and the multipart
// framing around it. A file at the limit is refused like a larger one.
test("upload_at_the_limit_names_the_limit", async () => {
  const { describeRequestFailure } = await loadApp();
  const refused = (fileSize) =>
    describeRequestFailure({
      action: "upload",
      status: 400,
      payload: {
        code: "upload_error",
        message: "failed to read uploaded file: Error parsing `multipart/form-data` request",
      },
      fileName: "exact.bin",
      fileSize,
    });

  for (const fileSize of [128 * MiB, 128 * MiB - 1024]) {
    const failure = refused(fileSize);
    assert.equal(
      failure.message,
      "exact.bin is 128 MiB, at the server's upload limit of 128 MiB. The limit counts the whole upload request, not only the file.",
    );
    assert.match(failure.fix, /`damsel disasm/);
    assert.equal(failure.recovery, "choose-file");
  }

  // Clearly under the limit: the size is not the cause; keep the server's answer.
  assert.equal(
    refused(128 * MiB - 8192).message,
    "upload_error: failed to read uploaded file: Error parsing `multipart/form-data` request",
  );

  // At the limit, but no answer at all: only that is known.
  const unanswered = describeRequestFailure({
    action: "upload",
    status: 0,
    payload: null,
    fileName: "exact.bin",
    fileSize: 128 * MiB,
  });
  assert.equal(unanswered.message, "The damsel server did not answer.");
});

test("size_is_not_blamed_for_another_refusal", async () => {
  const { describeRequestFailure } = await loadApp();

  // The server refused the request for another reason and said so.
  const failure = describeRequestFailure({
    action: "upload",
    status: 403,
    payload: {
      code: "forbidden_origin",
      message: "requests from other web origins are not accepted",
    },
    fileName: "big.bin",
    fileSize: 130 * MiB,
  });
  assert.deepEqual(failure, {
    message: "forbidden_origin: requests from other web origins are not accepted",
    fix: null,
    recovery: null,
  });
});
