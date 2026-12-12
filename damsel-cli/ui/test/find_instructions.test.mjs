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

test("find_instructions_goes_on_by_itself_after_a_budget_stop_with_too_few_rows", async () => {
  const { findInstructionsContinues, FIND_INSTRUCTIONS_MAX_CONTINUATIONS, FIND_INSTRUCTIONS_PAGE } =
    await loadApp();
  assert.equal(FIND_INSTRUCTIONS_MAX_CONTINUATIONS, 40);
  const stop = { complete: false, stopped: "budget", held: 3, wanted: FIND_INSTRUCTIONS_PAGE, continuations: 0 };
  assert.equal(findInstructionsContinues(stop), true);
  assert.equal(findInstructionsContinues({ ...stop, held: 0 }), true);
  // The page is full: More is the reader's.
  assert.equal(findInstructionsContinues({ ...stop, held: FIND_INSTRUCTIONS_PAGE }), false);
  // A page that ended on the limit, or the end of the code, is not a budget stop.
  assert.equal(findInstructionsContinues({ ...stop, stopped: "limit" }), false);
  assert.equal(findInstructionsContinues({ ...stop, complete: true, stopped: null }), false);
  // A hard cap on the requests that one search makes by itself.
  assert.equal(findInstructionsContinues({ ...stop, continuations: 39 }), true);
  assert.equal(findInstructionsContinues({ ...stop, continuations: 40 }), false);
  // After More the page wants the rows it held and a page more.
  assert.equal(
    findInstructionsContinues({ ...stop, held: 150, wanted: 100 + FIND_INSTRUCTIONS_PAGE }),
    true,
  );
});

test("find_instructions_progress_says_how_much_code_was_searched", async () => {
  const { findInstructionsProgress } = await loadApp();
  const sections = [
    { name: ".plt", address: "0x1000", size: "0x1000", executable: true },
    { name: ".data", address: "0x2000", size: "0x1000", executable: false },
    { name: ".text", address: "0x3000", size: "0x3000", executable: true },
  ];
  // Data is not code; the cursor is an address.
  assert.deepEqual(findInstructionsProgress("0x3800", sections, ""), { searched: 0x1800, total: 0x4000 });
  assert.deepEqual(findInstructionsProgress("0x1010", sections, ""), { searched: 0x10, total: 0x4000 });
  assert.deepEqual(findInstructionsProgress("0x3800", sections, ".text"), { searched: 0x800, total: 0x3000 });
  assert.deepEqual(findInstructionsProgress("0x9000", sections, ""), { searched: 0x4000, total: 0x4000 });
  assert.equal(findInstructionsProgress("nonsense", sections, ""), null);
  assert.equal(findInstructionsProgress("0x3800", [], ""), null);
});

test("find_instructions_live_status_is_said_once_and_the_progress_is_a_separate_text", async () => {
  const { findInstructionsSearching, findInstructionsProgressText } = await loadApp();
  // The live line does not change with the progress: it is announced at the
  // start of a search and not at every request.
  assert.equal(findInstructionsSearching(), "Searching\u2026 Stop ends the search.");
  assert.equal(
    findInstructionsSearching({ searched: 12 * 1048576, total: 64 * 1048576 }),
    findInstructionsSearching({ searched: 13 * 1048576, total: 64 * 1048576 }),
  );
  // The progress is the text of an element that is not live.
  assert.equal(
    findInstructionsProgressText({ searched: 12 * 1048576, total: 64 * 1048576 }),
    "12 MiB of 64 MiB of code searched.",
  );
  assert.equal(findInstructionsProgressText(null), "");
});

test("find_instructions_resting_status_keeps_the_progress", async () => {
  const { findInstructionsStatus } = await loadApp();
  const progress = { searched: 16 * 1048576, total: 64 * 1048576 };
  const cap = findInstructionsStatus({ shown: 3, complete: false, stopped: "budget", progress });
  assert.match(cap, /3 instructions/);
  assert.match(cap, /16 MiB of 64 MiB searched/);
  assert.match(cap, /More may follow/);
  const none = findInstructionsStatus({ shown: 0, complete: false, stopped: "budget", progress });
  assert.match(none, /^No instruction found in the part searched/);
  assert.match(none, /16 MiB of 64 MiB searched/);
  // A page that ended on the limit has the figure too; a finished search and a
  // failure do not.
  assert.match(
    findInstructionsStatus({ shown: 100, complete: false, stopped: "limit", progress }),
    /16 MiB of 64 MiB searched/,
  );
  assert.equal(findInstructionsStatus({ shown: 2, complete: true, stopped: null, progress }), "2 instructions.");
  assert.equal(
    findInstructionsStatus({ shown: 2, complete: false, stopped: "budget", failed: true, progress }),
    "",
  );
  // Without a figure the line is as before.
  assert.doesNotMatch(findInstructionsStatus({ shown: 3, complete: false, stopped: "budget" }), /MiB/);
});

test("find_instructions_failure_is_not_next_to_no_instruction_found", async () => {
  const { findInstructionsStatus } = await loadApp();
  assert.equal(findInstructionsStatus({ shown: 0, complete: true, stopped: null, failed: true }), "");
  assert.equal(findInstructionsStatus({ shown: 4, complete: false, stopped: "limit", failed: true }), "");
  assert.equal(findInstructionsStatus({ shown: 0, complete: true, stopped: null }), "No instruction found.");
});

test("find_instructions_answer_that_is_not_json_is_not_unreachable", async () => {
  const { readFindInstructionsResponse } = await loadApp();
  const notJson = { ok: true, json: async () => { throw new SyntaxError("Unexpected token <"); } };
  const read = await readFindInstructionsResponse(notJson);
  assert.equal(read.page, null);
  assert.equal(read.failure, "The server did not answer with matches.");
  const wrong = await readFindInstructionsResponse({ ok: true, json: async () => ({ hello: 1 }) });
  assert.equal(wrong.page, null);
  assert.equal(wrong.failure, "The server did not answer with matches.");
  const good = await readFindInstructionsResponse({
    ok: true,
    json: async () => ({ matches: [], complete: true, next: null, scanned: 3, stopped: null }),
  });
  assert.equal(good.failure, null);
  assert.deepEqual(good.page.matches, []);
});

test("find_instructions_list_keys_fold_case_and_leave_a_chord_alone", async () => {
  const { findInstructionsStep, findInstructionsListKey } = await loadApp();
  // Shift or Caps Lock: N and P are n and p.
  assert.equal(findInstructionsStep(3, 0, "N"), 1);
  assert.equal(findInstructionsStep(3, 0, "P"), 2);
  assert.equal(findInstructionsListKey("N", { prefix: null }), "n");
  assert.equal(findInstructionsListKey("p", { prefix: null }), "p");
  assert.equal(findInstructionsListKey("ArrowDown", { prefix: null }), "ArrowDown");
  // A pending `c` is the first key of a chord (`c p`): the key is the chord's.
  assert.equal(findInstructionsListKey("p", { prefix: "c" }), null);
  assert.equal(findInstructionsListKey("n", { prefix: "c" }), null);
  assert.equal(findInstructionsListKey("ArrowDown", { prefix: "c" }), null);
});

test("find_instructions_hint_says_how_immediates_and_operands_are_written", async () => {
  const { FIND_INSTRUCTIONS_HINT } = await loadApp();
  assert.match(FIND_INSTRUCTIONS_HINT, /#0x/);
  assert.match(FIND_INSTRUCTIONS_HINT, /\*/);
});

test("find_instructions_a_page_that_goes_on_leaves_the_live_status_alone", async () => {
  const { findInstructionsAfterPage, findInstructionsLine, findInstructionsSearching } = await loadApp();
  const sections = [{ name: ".text", address: "0x1000", size: "0x100000", executable: true }];
  const box = {
    loading: true,
    query: { q: "svc", section: "" },
    rows: [],
    next: null,
    complete: false,
    stopped: "budget",
    message: "",
    wanted: 100,
    continuations: 0,
  };
  // The live region as the render writes it: only a change is a write.
  let written = 0;
  let status = "";
  const render = () => {
    const line = findInstructionsLine(box, sections);
    if (line !== status) {
      status = line;
      written += 1;
    }
  };
  render();
  assert.equal(status, findInstructionsSearching());
  const writesAtStart = written;
  for (let page = 1; page <= 16; page += 1) {
    const step = findInstructionsAfterPage(box, {
      matches: [],
      next: `0x${(0x1000 + page * 0x1000).toString(16)}`,
      complete: false,
      stopped: "budget",
    }, true);
    Object.assign(box, step.box);
    render();
    assert.equal(step.continues, true);
    assert.equal(box.loading, true, "the search is still on its way between its requests");
  }
  assert.equal(written, writesAtStart, "no write to the live region between requests");
  // The end of the search is the one more write.
  const last = findInstructionsAfterPage(box, { matches: [], next: null, complete: true, stopped: null }, true);
  Object.assign(box, last.box);
  render();
  assert.equal(last.continues, false);
  assert.equal(box.loading, false);
  assert.equal(written, writesAtStart + 1);
  assert.equal(status, "No instruction found.");
});

test("find_instructions_a_page_rests_when_the_search_does_not_go_on", async () => {
  const { findInstructionsAfterPage, FIND_INSTRUCTIONS_MAX_CONTINUATIONS, FIND_INSTRUCTIONS_PAGE } =
    await loadApp();
  const box = { rows: [], wanted: FIND_INSTRUCTIONS_PAGE, continuations: 0, loading: true };
  const budget = { matches: [], next: "0x2000", complete: false, stopped: "budget" };
  assert.equal(findInstructionsAfterPage(box, budget, true).continues, true);
  // The panel was closed: nothing goes on.
  const closed = findInstructionsAfterPage(box, budget, false);
  assert.equal(closed.continues, false);
  assert.equal(closed.box.loading, false);
  // The cap of requests by itself.
  const capped = findInstructionsAfterPage(
    { ...box, continuations: FIND_INSTRUCTIONS_MAX_CONTINUATIONS },
    budget,
    true,
  );
  assert.equal(capped.continues, false);
  assert.equal(capped.box.loading, false);
  // A full page rests at the limit.
  const full = findInstructionsAfterPage(
    box,
    {
      matches: Array.from({ length: FIND_INSTRUCTIONS_PAGE }, (_, i) => ({ address: `0x${i + 1}` })),
      next: "0x3000",
      complete: false,
      stopped: "limit",
    },
    true,
  );
  assert.equal(full.continues, false);
  assert.equal(full.box.rows.length, FIND_INSTRUCTIONS_PAGE);
});

test("find_instructions_the_first_match_of_a_later_page_is_selected", async () => {
  const { findInstructionsAfterPage } = await loadApp();
  const row = (address) => ({ address, text: "cpuid", section: ".text", function: null });
  const box = {
    loading: true,
    query: { q: "cpuid", section: "" },
    rows: [],
    next: "0x400000",
    complete: false,
    stopped: "budget",
    message: "",
    wanted: 100,
    continuations: 3,
  };
  // Empty pages on the way: nothing to select yet.
  const empty = findInstructionsAfterPage(box, { matches: [], next: "0x500000", complete: false, stopped: "budget" }, true);
  assert.equal(empty.selectFirst, false);
  Object.assign(box, empty.box);
  // The first match arrives on a later page: the first row is selected.
  const first = findInstructionsAfterPage(box, { matches: [row("0x600000")], next: "0x700000", complete: false, stopped: "budget" }, true);
  assert.equal(first.selectFirst, true);
  Object.assign(box, first.box);
  // Later matches leave the selection where the reader has it.
  const more = findInstructionsAfterPage(box, { matches: [row("0x800000")], next: null, complete: true, stopped: null }, true);
  assert.equal(more.selectFirst, false);
});

test("find_instructions_a_stopped_search_says_the_reader_stopped_it", async () => {
  const { findInstructionsLine } = await loadApp();
  const sections = [{ name: ".text", address: "0x1000", size: "0x100000", executable: true }];
  const box = {
    loading: false,
    query: { q: "cpuid", section: "" },
    rows: [],
    next: "0x41000",
    complete: false,
    stopped: "user",
    message: "",
  };
  const none = findInstructionsLine(box, sections);
  assert.match(none, /^Search stopped\./);
  assert.match(none, /256 KiB of 1 MiB searched/);
  assert.match(none, /More goes on\.$/);
  assert.doesNotMatch(none, /server stops/);
  const some = findInstructionsLine({ ...box, rows: [{ address: "0x1" }] }, sections);
  assert.match(some, /^Search stopped\./);
  assert.match(some, /1 instruction/);
  // The server's own cut is told as before.
  assert.match(findInstructionsLine({ ...box, stopped: "budget" }, sections), /server stops a search/);
});

test("find_instructions_stop_turns_a_budget_stop_into_the_readers", async () => {
  const { findInstructionsAfterStop } = await loadApp();
  const held = { query: { q: "cpuid", section: "" }, complete: false, stopped: "budget", loading: true };
  assert.deepEqual(findInstructionsAfterStop(held), { loading: false, stopped: "user" });
  // A finished search, or none, has nothing to stop.
  assert.deepEqual(findInstructionsAfterStop({ ...held, complete: true }), {});
  assert.deepEqual(findInstructionsAfterStop({ ...held, query: null }), {});
});
