// The pure helpers of the "Find instructions" panel of app.js under
// `node --test` (WEB-F38).
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("find_instructions_query_is_checked_like_the_server", async () => {
  const { checkInstructionQuery, FIND_INSTRUCTIONS_MAX_QUERY, FIND_INSTRUCTIONS_MAX_WILDCARDS } =
    await loadApp();
  assert.equal(FIND_INSTRUCTIONS_MAX_QUERY, 128);
  assert.equal(FIND_INSTRUCTIONS_MAX_WILDCARDS, 8);
  assert.deepEqual(checkInstructionQuery("svc"), { query: "svc", error: null });
  assert.deepEqual(checkInstructionQuery("  mrs * tpidr_el0  "), {
    query: "mrs * tpidr_el0",
    error: null,
  });
  assert.deepEqual(checkInstructionQuery("call qword ptr [rip+*]"), {
    query: "call qword ptr [rip+*]",
    error: null,
  });
  // Nothing to ask yet is no error to show.
  assert.deepEqual(checkInstructionQuery(""), { query: "", error: null });
  assert.deepEqual(checkInstructionQuery("   "), { query: "", error: null });
  assert.match(checkInstructionQuery("a".repeat(129)).error, /128/);
  assert.equal(checkInstructionQuery("a".repeat(128)).error, null);
  assert.match(checkInstructionQuery("mov " + "*,".repeat(9)).error, /8/);
  assert.equal(checkInstructionQuery("mov " + "*,".repeat(8)).error, null);
  assert.match(checkInstructionQuery("mov\u0000x0").error, /control/i);
  assert.equal(checkInstructionQuery(null).query, "");
});

test("find_instructions_request_pages_by_address", async () => {
  const { findInstructionsRequest, FIND_INSTRUCTIONS_PAGE } = await loadApp();
  assert.equal(FIND_INSTRUCTIONS_PAGE, 100);
  assert.ok(FIND_INSTRUCTIONS_PAGE <= 1000, "the server cuts a page at 1000");
  assert.equal(
    findInstructionsRequest("7", { q: "mrs * tpidr_el0" }),
    "/api/images/7/find-instructions?q=mrs+*+tpidr_el0&limit=100",
  );
  assert.equal(
    findInstructionsRequest("7", {
      q: "blr x8",
      section: "__TEXT:__text",
      after: "0X100000BE0",
      limit: 20,
    }),
    "/api/images/7/find-instructions?q=blr+x8&limit=20&section=__TEXT%3A__text&after=0x100000be0",
  );
  // What is no address is not sent; an image id is escaped.
  assert.equal(
    findInstructionsRequest("a b", { q: "svc", after: "main" }),
    "/api/images/a%20b/find-instructions?q=svc&limit=100",
  );
});

test("find_instructions_page_keeps_what_the_panel_can_use", async () => {
  const { findInstructionsPage } = await loadApp();
  const page = findInstructionsPage({
    matches: [
      {
        address: "0X100000BE0",
        section: "__TEXT:__text",
        function: { name: "_exported_sum", address: "0x100000be0" },
        text: "svc #0x80",
      },
      { address: "0x100000c04", section: ".text", function: null, text: "svc #0x0" },
      { address: "0x100000c08", section: ".text", text: "svc #0x1" },
      { address: "0x100000c0c", section: ".text" },
      { address: "nowhere", section: ".text", text: "svc #0x2" },
    ],
    complete: false,
    next: "0x100000c08",
    scanned: 4096,
    stopped: "budget",
  });
  assert.deepEqual(page, {
    matches: [
      {
        address: "0x100000be0",
        section: "__TEXT:__text",
        function: { name: "_exported_sum", address: "0x100000be0" },
        text: "svc #0x80",
      },
      { address: "0x100000c04", section: ".text", function: null, text: "svc #0x0" },
      { address: "0x100000c08", section: ".text", function: null, text: "svc #0x1" },
      { address: "0x100000c0c", section: ".text", function: null, text: "" },
    ],
    complete: false,
    next: "0x100000c08",
    scanned: 4096,
    stopped: "budget",
  });
  const last = findInstructionsPage({ matches: [], complete: true, next: null });
  assert.deepEqual(last, { matches: [], complete: true, next: null, scanned: null, stopped: null });
  // A page that says it goes on and names no place cannot be continued.
  assert.equal(findInstructionsPage({ matches: [], complete: false, next: null }).complete, true);
  assert.equal(findInstructionsPage(null), null);
  assert.equal(findInstructionsPage({ error: {} }), null);
});

test("find_instructions_page_holds_an_address_once", async () => {
  const { findInstructionsPage } = await loadApp();
  const page = findInstructionsPage({
    matches: [
      { address: "0x1000", section: ".a", text: "nop" },
      { address: "0x1000", section: ".b", text: "nop" },
      { address: "0x1004", section: ".b", text: "nop" },
    ],
    complete: true,
    next: null,
  });
  assert.deepEqual(
    page.matches.map((match) => match.address),
    ["0x1000", "0x1004"],
  );
});

test("find_instructions_row_and_status_text", async () => {
  const { findInstructionsWhere, findInstructionsStatus } = await loadApp();
  const at = { address: "0x100000be8", section: "__TEXT:__text", text: "ret" };
  assert.equal(
    findInstructionsWhere({ ...at, function: { name: "_exported_sum", address: "0x100000be0" } }),
    "_exported_sum+0x8",
  );
  assert.equal(
    findInstructionsWhere({ ...at, function: { name: "_exported_sum", address: "0x100000be8" } }),
    "_exported_sum",
  );
  assert.equal(findInstructionsWhere({ ...at, function: null }), "");

  assert.equal(findInstructionsStatus({ shown: 0, complete: true, stopped: null }), "No instruction found.");
  assert.equal(findInstructionsStatus({ shown: 1, complete: true, stopped: null }), "1 instruction.");
  assert.equal(findInstructionsStatus({ shown: 12, complete: true, stopped: null }), "12 instructions.");
  assert.equal(
    findInstructionsStatus({ shown: 100, complete: false, stopped: "limit" }),
    "100 instructions so far. More may follow.",
  );
  // A search that the server cut short is not an answer that there is no more.
  assert.match(
    findInstructionsStatus({ shown: 0, complete: false, stopped: "budget" }),
    /^No instruction found in the part searched\./,
  );
  assert.match(findInstructionsStatus({ shown: 3, complete: false, stopped: "budget" }), /searched/);
});

test("find_instructions_n_and_p_step_through_the_results", async () => {
  const { findInstructionsStep } = await loadApp();
  // Like the references: the steps go round, and with nothing chosen yet n
  // is the first and p the last.
  assert.equal(findInstructionsStep(3, -1, "n"), 0);
  assert.equal(findInstructionsStep(3, -1, "p"), 2);
  assert.equal(findInstructionsStep(3, 0, "n"), 1);
  assert.equal(findInstructionsStep(3, 2, "n"), 0);
  assert.equal(findInstructionsStep(3, 0, "p"), 2);
  assert.equal(findInstructionsStep(3, 1, "p"), 0);
  assert.equal(findInstructionsStep(0, -1, "n"), null);
  // The arrows and the page keys move as in the other lists.
  assert.equal(findInstructionsStep(30, 5, "ArrowDown"), 6);
  assert.equal(findInstructionsStep(30, 5, "End"), 29);
  assert.equal(findInstructionsStep(30, 5, "x"), null);
});

test("find_instructions_is_one_entry_of_the_shortcut_table", async () => {
  const { SHORTCUTS } = await loadApp();
  const entry = SHORTCUTS.find((shortcut) => shortcut.action === "find-instructions");
  assert.ok(entry, "the table lists Find instructions");
  assert.deepEqual(entry.match, [{ key: "a" }]);
  assert.equal(typeof entry.title, "string");
  assert.ok(entry.title.length <= 40);
  assert.equal(typeof entry.description, "string");
  const keys = SHORTCUTS.filter((shortcut) => shortcut.match.length === 1 && !shortcut.match[0].alt)
    .map((shortcut) => shortcut.match[0].key);
  assert.equal(keys.filter((key) => key === "a").length, 1, "a is taken once");
});
