// The pure helpers of the "Find bytes" panel of app.js under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("find_bytes_pattern_is_checked_like_the_server", async () => {
  const { parseBytePattern } = await loadApp();
  assert.deepEqual(parseBytePattern("48 8b ?? 24 ?? c3"), { bytes: 6, error: null });
  assert.deepEqual(parseBytePattern("488b??24"), { bytes: 4, error: null });
  assert.deepEqual(parseBytePattern("  FF  83\t00 D1 "), { bytes: 4, error: null });
  // Nothing to ask yet is no error to show.
  assert.deepEqual(parseBytePattern(""), { bytes: 0, error: null });
  assert.deepEqual(parseBytePattern("   "), { bytes: 0, error: null });
  for (const [text, word] of [
    ["ff 8", /odd/i],
    ["abc", /odd/i],
    ["4 8b", /odd/i],
    ["zz 00", /hex/i],
    ["?", /\?\?/],
    ["?? ??", /fixed/i],
    [Array(257).fill("00").join(" "), /256/],
  ]) {
    const checked = parseBytePattern(text);
    assert.equal(checked.bytes, 0, text);
    assert.match(checked.error, word, text);
  }
  assert.equal(parseBytePattern(Array(256).fill("00").join(" ")).error, null);
});

test("find_bytes_request_pages_by_address", async () => {
  const { findBytesRequest, FIND_BYTES_PAGE } = await loadApp();
  assert.equal(FIND_BYTES_PAGE, 100);
  assert.ok(FIND_BYTES_PAGE <= 1000, "the server cuts a page at 1000");
  assert.equal(
    findBytesRequest("7", { pattern: "48 8b ?? c3" }),
    "/api/images/7/find-bytes?pattern=48+8b+%3F%3F+c3&limit=100",
  );
  assert.equal(
    findBytesRequest("7", {
      pattern: "ff 83",
      section: "__TEXT:__text",
      after: "0X100000BE0",
      limit: 20,
    }),
    "/api/images/7/find-bytes?pattern=ff+83&limit=20&section=__TEXT%3A__text&after=0x100000be0",
  );
  // What is no address is not sent.
  assert.equal(
    findBytesRequest("a b", { pattern: "00", after: "main" }),
    "/api/images/a%20b/find-bytes?pattern=00&limit=100",
  );
});

test("find_bytes_page_keeps_what_the_panel_can_use", async () => {
  const { findBytesPage } = await loadApp();
  const page = findBytesPage({
    matches: [
      {
        address: "0X100000BE0",
        section: "__TEXT:__text",
        function: { name: "_exported_sum", address: "0x100000be0" },
      },
      { address: "0x100000c04", section: ".text", function: null },
      { address: "0x100000c08", section: ".text" },
      { address: "nowhere", section: ".text" },
    ],
    truncated: true,
    next: "0x100000c08",
    scanned: 4096,
    stopped: "scan_limit",
  });
  assert.deepEqual(page, {
    matches: [
      {
        address: "0x100000be0",
        section: "__TEXT:__text",
        function: { name: "_exported_sum", address: "0x100000be0" },
      },
      { address: "0x100000c04", section: ".text", function: null },
      { address: "0x100000c08", section: ".text", function: null },
    ],
    truncated: true,
    next: "0x100000c08",
    scanned: 4096,
    stopped: "scan_limit",
  });
  const last = findBytesPage({ matches: [], truncated: false, next: null });
  assert.deepEqual(last, { matches: [], truncated: false, next: null, scanned: null, stopped: null });
  // A page that says it goes on and names no place cannot be continued.
  assert.equal(findBytesPage({ matches: [], truncated: true, next: null }).truncated, false);
  assert.equal(findBytesPage(null), null);
  assert.equal(findBytesPage({ error: {} }), null);
});

test("find_bytes_row_and_status_text", async () => {
  const { findBytesWhere, findBytesStatus } = await loadApp();
  const at = { address: "0x100000be8", section: "__TEXT:__text" };
  assert.equal(
    findBytesWhere({ ...at, function: { name: "_exported_sum", address: "0x100000be0" } }),
    "_exported_sum+0x8",
  );
  assert.equal(
    findBytesWhere({ ...at, function: { name: "_exported_sum", address: "0x100000be8" } }),
    "_exported_sum",
  );
  assert.equal(findBytesWhere({ ...at, function: null }), "");

  assert.equal(findBytesStatus({ shown: 0, truncated: false, stopped: null }), "No match.");
  assert.equal(findBytesStatus({ shown: 1, truncated: false, stopped: null }), "1 match.");
  assert.equal(findBytesStatus({ shown: 12, truncated: false, stopped: null }), "12 matches.");
  assert.equal(
    findBytesStatus({ shown: 100, truncated: true, stopped: "limit" }),
    "100 matches so far. More may follow.",
  );
  // A scan that the server cut short is not an answer that there is no more.
  assert.match(
    findBytesStatus({ shown: 0, truncated: true, stopped: "scan_limit" }),
    /^No match in the part searched\./,
  );
  assert.match(findBytesStatus({ shown: 3, truncated: true, stopped: "scan_limit" }), /searched/);
});

test("find_bytes_is_one_entry_of_the_shortcut_table", async () => {
  const { SHORTCUTS } = await loadApp();
  const entry = SHORTCUTS.find((shortcut) => shortcut.action === "find-bytes");
  assert.ok(entry, "the table lists Find bytes");
  assert.deepEqual(entry.match, [{ key: "b" }]);
  assert.equal(typeof entry.title, "string");
  assert.equal(typeof entry.description, "string");
  const keys = SHORTCUTS.filter((shortcut) => shortcut.match.length === 1 && !shortcut.match[0].alt)
    .map((shortcut) => shortcut.match[0].key);
  assert.equal(keys.filter((key) => key === "b").length, 1, "b is taken once");
});

test("find_bytes_pattern_splits_on_ascii_whitespace_only", async () => {
  const { parseBytePattern } = await loadApp();
  // The server splits on ASCII whitespace: a no-break space or an ideographic
  // space is no separator, so the group is no byte and the box says so.
  for (const space of [" ", "　", " ", "\v"]) {
    const checked = parseBytePattern(`48${space}8b`);
    assert.equal(checked.bytes, 0, JSON.stringify(space));
    assert.ok(checked.error !== null, JSON.stringify(space));
  }
  assert.deepEqual(parseBytePattern("48\t8b\n??\r00\f01"), { bytes: 5, error: null });
});

test("find_bytes_page_holds_an_address_once", async () => {
  const { findBytesPage } = await loadApp();
  const page = findBytesPage({
    matches: [
      { address: "0x1000", section: ".a" },
      { address: "0x1000", section: ".b" },
      { address: "0x1001", section: ".b" },
    ],
    truncated: false,
    next: null,
  });
  assert.deepEqual(
    page.matches.map((match) => match.address),
    ["0x1000", "0x1001"],
  );
});

test("find_bytes_the_first_match_of_a_later_page_is_selected", async () => {
  const { findBytesAfterPage } = await loadApp();
  const row = (address) => ({ address, section: "__TEXT:__text", function: null });
  const box = { rows: [], next: null, truncated: true, stopped: null };
  // A page the scan limit cut short, with no match: nothing to select.
  const empty = findBytesAfterPage(box, { matches: [], next: "0x2000", truncated: true, stopped: "scan_limit" });
  assert.equal(empty.selectFirst, false);
  Object.assign(box, empty.box);
  // More brings the first match: the first row is selected.
  const first = findBytesAfterPage(box, { matches: [row("0x3000")], next: "0x4000", truncated: true, stopped: "limit" });
  assert.equal(first.selectFirst, true);
  Object.assign(box, first.box);
  const later = findBytesAfterPage(box, { matches: [row("0x5000")], next: null, truncated: false, stopped: null });
  assert.equal(later.selectFirst, false);
  assert.deepEqual(later.box.rows.map((r) => r.address), ["0x3000", "0x5000"]);
});

test("find_bytes_a_search_the_reader_ended_says_so", async () => {
  const { findBytesStatus, findBytesAfterStop } = await loadApp();
  assert.match(findBytesStatus({ shown: 0, truncated: true, stopped: "user" }), /^Search stopped\./);
  assert.doesNotMatch(findBytesStatus({ shown: 0, truncated: true, stopped: "user" }), /server stops/);
  assert.match(findBytesStatus({ shown: 2, truncated: true, stopped: "user" }), /2 matches/);
  assert.deepEqual(findBytesAfterStop({ query: { pattern: "0f a2" }, truncated: false, stopped: null }), {
    loading: false,
    truncated: true,
    stopped: "user",
  });
  assert.deepEqual(findBytesAfterStop({ query: null, truncated: false, stopped: null }), {});
});
