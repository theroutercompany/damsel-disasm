// The command palette of app.js under `node --test`: the subsequence
// scorer and the marks it gives, the rows of each kind and the order
// between kinds, the commands that cannot run, the one command table that
// the palette and the help overlay read, and the key that opens it.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

// What the page knows when the palette opens, in the words of the table's
// availability checks.
const ready = { image: true, rows: true, project: "ready", references: true, target: true };
const bare = { image: false, rows: false, project: "none", references: false, target: false };

const kindsOf = (rows) => rows.map((row) => row.kind);

// The help overlay of the page before the palette: every key and every line
// of text, in order. The palette reads the same table, so none of it may
// change.
const HELP_BEFORE = [
  ["?", "Show or hide this list"],
  ["Alt ←", "Go back to the previous location"],
  ["Alt →", "Go forward again"],
  [
    "Esc",
    "Cancel the running request, close this list, the references or a menu, clear the marked operand",
  ],
  ["g", "Go to an address, a symbol or section:offset"],
  ["h", "Show or hide the bytes around the selected row"],
  ["d", "Show or hide the pseudocode of the function of the selected row"],
  ["]", "Select the next function start in the listing"],
  ["[", "Select the previous function start in the listing"],
  ["Space", "Add or remove a bookmark on the selected row"],
  ["x", "List the references to the selected row (project only)"],
  [
    "s",
    "Show or hide the strings of the project (project only); in the list, Enter goes to a string and x lists its uses",
  ],
  [
    "k",
    "Show or hide the callers and callees of the function of the selected row (project only); in the list, → opens a row, Enter goes to a function and Shift+Enter to its first call",
  ],
  [".", "Go to the next reference of the list"],
  [",", "Go to the previous reference of the list"],
  ["n", "Rename the function of the selected row (project only)"],
  [";", "Comment on the function of the selected row (project only)"],
  ["u", "Undo the newest rename, comment or tag (also Ctrl+Z or Cmd+Z)"],
  ["/", "Go to the filter of the listing"],
  ["c a", "Copy the address of the selected row"],
  ["c i", "Copy the instruction text"],
  ["c r", "Copy the whole row"],
  ["c b", "Copy the bytes of the instruction"],
  ["c c", "Copy the bytes as a C array"],
  ["c p", "Copy a link to the selected row"],
];

test("subsequence_match_gives_the_matched_ranges", async () => {
  const { subsequenceMatch, matchParts } = await loadApp();

  // Characters, not code units; each range is `[start, end)`.
  assert.deepEqual(subsequenceMatch("gt", "Go to").ranges, [
    [0, 1],
    [3, 4],
  ]);
  // Case does not matter, and neither does a space in the query.
  assert.deepEqual(subsequenceMatch("GO TO", "go to").ranges, [
    [0, 2],
    [3, 5],
  ]);
  assert.deepEqual(subsequenceMatch("copy", "Copy address").ranges, [[0, 4]]);
  // The match is the tightest one that ends where the first match ends.
  assert.deepEqual(subsequenceMatch("ab", "a_xxab").ranges, [[4, 6]]);
  // A character outside the basic plane is one character.
  assert.deepEqual(subsequenceMatch("b", "a\u{1f600}b").ranges, [[2, 3]]);
  // The letters of the query in the wrong order, or not all there: no match.
  assert.equal(subsequenceMatch("ba", "ab"), null);
  assert.equal(subsequenceMatch("xyz", "Copy address"), null);
  assert.equal(subsequenceMatch("aa", "a"), null);
  // An empty query matches everything and marks nothing.
  assert.deepEqual(subsequenceMatch("", "anything"), { score: 0, ranges: [] });
  assert.deepEqual(subsequenceMatch("  ", "anything"), { score: 0, ranges: [] });
  // The ranges are the ones matchParts reads, and they join to the text.
  const text = "Show or hide hex bytes";
  const match = subsequenceMatch("shb", text);
  const parts = matchParts(text, match.ranges);
  assert.equal(parts.map((part) => part.text).join(""), text);
  assert.deepEqual(
    parts.filter((part) => part.marked).map((part) => part.text),
    ["S", "h", "b"],
  );
});

test("subsequence_match_scores_the_better_match_higher", async () => {
  const { subsequenceMatch } = await loadApp();
  const score = (query, text) => subsequenceMatch(query, text).score;

  // Characters in a row beat characters spread out.
  assert.ok(score("abc", "abc x") > score("abc", "a_b_c"));
  assert.ok(score("hex", "Show hex bytes") > score("hex", "Hide the extra bytes"));
  // The start of the text beats the middle of a word.
  assert.ok(score("co", "Copy") > score("co", "Decode"));
  // The start of a word beats the middle of a word.
  assert.ok(score("ma", "_main") > score("ma", "format"));
  // The same match in a shorter text beats a longer one.
  assert.ok(score("copy", "Copy") > score("copy", "Copy the address of the row"));
  // A tie is a tie: the same text scores the same.
  assert.equal(score("go", "Go to"), score("go", "Go to"));
});

test("command_table_has_one_entry_per_command", async () => {
  const { SHORTCUTS } = await loadApp();

  assert.equal(SHORTCUTS.length, 37);
  assert.equal(new Set(SHORTCUTS.map((command) => command.action)).size, SHORTCUTS.length);
  for (const command of SHORTCUTS) {
    assert.equal(typeof command.action, "string");
    assert.ok(command.title.length > 0, `${command.action} has a title`);
    assert.ok(command.title.length <= 40, `${command.action} has a short title`);
    assert.ok(command.description.length > 0, `${command.action} has a description`);
    assert.ok(Array.isArray(command.match) && command.match.length > 0);
    assert.equal(typeof command.run, "function", `${command.action} runs`);
    assert.equal(typeof command.available, "function", `${command.action} says when it can run`);
    // The check answers null (it can run) or the reason, for any state.
    for (const state of [ready, bare]) {
      const answer = command.available(state);
      assert.ok(answer === null || (typeof answer === "string" && answer !== ""), command.action);
    }
    // The keys are read from `match`, not repeated.
    assert.equal(command.keys, undefined);
  }
  // A title names one command.
  assert.equal(new Set(SHORTCUTS.map((command) => command.title)).size, SHORTCUTS.length);
});

test("commands_that_cannot_run_say_why", async () => {
  const { SHORTCUTS, commandAvailability } = await loadApp();
  const command = (action) => SHORTCUTS.find((entry) => entry.action === action);

  // Everything can run when the page has a file, a listing and a project.
  for (const entry of SHORTCUTS) {
    assert.deepEqual(commandAvailability(entry, ready), { available: true, reason: null });
  }
  // Without a file, a listing or a project, what needs one does not.
  const bareAnswers = Object.fromEntries(
    SHORTCUTS.map((entry) => [entry.action, commandAvailability(entry, bare)]),
  );
  const always = ["help", "back", "forward", "cancel", "filter"];
  for (const action of always) {
    assert.equal(bareAnswers[action].available, true, action);
  }
  for (const entry of SHORTCUTS.filter((entry) => !always.includes(entry.action))) {
    const answer = bareAnswers[entry.action];
    assert.equal(answer.available, false, entry.action);
    assert.ok(typeof answer.reason === "string" && answer.reason.length > 0, entry.action);
  }
  assert.match(bareAnswers.goto.reason, /binary/i);
  assert.match(bareAnswers["copy-row"].reason, /binary/i);
  assert.match(bareAnswers.strings.reason, /--project/);

  // With a file, the listing is the next thing that is missing.
  const file = { ...bare, image: true };
  assert.equal(commandAvailability(command("goto"), file).available, true);
  assert.match(commandAvailability(command("hex"), file).reason, /listing/i);
  assert.match(commandAvailability(command("copy-bytes"), file).reason, /listing/i);
  assert.match(commandAvailability(command("bookmark"), file).reason, /listing/i);

  // A project that is not the one of the loaded file is another reason.
  const other = { ...ready, project: "other" };
  const reason = commandAvailability(command("strings"), other).reason;
  assert.ok(reason.length > 0);
  assert.notEqual(reason, commandAvailability(command("strings"), { ...ready, project: "none" }).reason);
  assert.equal(commandAvailability(command("hex"), other).available, true);

  // A project without a function at the row cannot rename or comment there.
  const noFunction = { ...ready, target: false };
  assert.equal(commandAvailability(command("rename"), noFunction).available, false);
  assert.equal(commandAvailability(command("comment"), noFunction).available, false);
  assert.equal(commandAvailability(command("strings"), noFunction).available, true);

  // The step keys need the list of references.
  const closed = { ...ready, references: false };
  for (const action of ["next-reference", "previous-reference"]) {
    assert.equal(commandAvailability(command(action), closed).available, false, action);
    assert.match(commandAvailability(command(action), closed).reason, /references/i);
  }
  assert.equal(commandAvailability(command("references"), closed).available, true);
});

test("palette_opens_on_commands_and_recent_places", async () => {
  const { paletteRows, SHORTCUTS, shortcutKeys, PALETTE_LIMITS } = await loadApp();
  const recent = Array.from({ length: 12 }, (_, index) => ({
    address: `0x${(0x1000 + index * 16).toString(16)}`,
    label: `_f${index}`,
    time: index,
  }));
  const bookmarks = [{ address: "0x4000", label: "a mark" }];
  const names = [{ name: "_main", ranges: [[0, 1]] }];

  const rows = paletteRows({ query: "", ctx: ready, bookmarks, recent, names });
  const commands = rows.filter((row) => row.kind === "command");
  // Every command, in the order of the table, with its keys.
  assert.deepEqual(
    commands.map((row) => row.action),
    SHORTCUTS.map((command) => command.action),
  );
  assert.deepEqual(
    commands.map((row) => row.keys),
    SHORTCUTS.map((command) => shortcutKeys(command)),
  );
  assert.deepEqual(
    commands.map((row) => row.title),
    SHORTCUTS.map((command) => command.title),
  );
  // Then the newest recent places, as many as the limit. No bookmarks, no
  // names: they come with a query.
  const places = rows.filter((row) => row.kind === "recent");
  assert.equal(places.length, PALETTE_LIMITS.recent);
  assert.deepEqual(
    places.map((row) => row.address),
    recent.slice(0, PALETTE_LIMITS.recent).map((place) => place.address),
  );
  assert.deepEqual(new Set(kindsOf(rows)), new Set(["command", "recent"]));
  // A blank query is an empty query.
  assert.deepEqual(paletteRows({ query: "   ", ctx: ready, bookmarks, recent, names }), rows);
});

test("palette_keeps_a_fixed_order_between_kinds", async () => {
  const { paletteRows, PALETTE_KINDS } = await loadApp();
  assert.deepEqual(PALETTE_KINDS, ["command", "bookmark", "recent", "name"]);

  const bookmarks = [
    { address: "0x1000", label: "copy of main" },
    { address: "0x2000", label: "copy" },
  ];
  const recent = [
    { address: "0x3000", label: "_copy_in", time: 3 },
    { address: "0x4000", label: "copy", time: 2 },
  ];
  const names = [
    { name: "memcpy", ranges: [[0, 1]] },
    { name: "copyfile", ranges: [[0, 4]] },
  ];
  const rows = paletteRows({ query: "copy", ctx: ready, bookmarks, recent, names });
  const order = kindsOf(rows);
  // Commands, then bookmarks, then recent places, then names; whatever the
  // scores, a name is never above a command.
  const rank = (kind) => PALETTE_KINDS.indexOf(kind);
  assert.deepEqual(
    order,
    [...order].sort((a, b) => rank(a) - rank(b)),
  );
  assert.deepEqual(new Set(order), new Set(PALETTE_KINDS));
  // The same order for any other query and any other state of the page.
  for (const query of ["c", "co", "a", "0x", "e"]) {
    for (const ctx of [ready, bare]) {
      const kinds = kindsOf(paletteRows({ query, ctx, bookmarks, recent, names }));
      assert.deepEqual(
        kinds,
        [...kinds].sort((a, b) => rank(a) - rank(b)),
        query,
      );
    }
  }
});

test("palette_ranks_commands_by_match_and_marks_them", async () => {
  const { paletteRows, matchParts } = await loadApp();

  const rows = paletteRows({ query: "hex", ctx: ready, bookmarks: [], recent: [], names: [] });
  assert.ok(rows.length > 0);
  assert.equal(rows[0].kind, "command");
  assert.equal(rows[0].action, "hex");
  assert.deepEqual(
    matchParts(rows[0].title, rows[0].ranges)
      .filter((part) => part.marked)
      .map((part) => part.text),
    ["hex"],
  );
  // Only commands that hold the letters in order are listed, best first.
  for (const row of rows) {
    assert.ok(row.ranges.length > 0, row.action);
  }
  const scores = rows.map((row) => row.score);
  assert.deepEqual(
    scores,
    [...scores].sort((a, b) => b - a),
  );
  // A command is found by its name, and a typo that is no subsequence finds none.
  assert.equal(
    paletteRows({ query: "go to", ctx: ready, bookmarks: [], recent: [], names: [] })[0].action,
    "goto",
  );
  assert.deepEqual(
    paletteRows({ query: "qqq", ctx: ready, bookmarks: [], recent: [], names: [] }),
    [],
  );
});

test("palette_shows_commands_that_cannot_run_in_their_place", async () => {
  const { paletteRows } = await loadApp();
  const rank = (ctx) =>
    paletteRows({ query: "str", ctx, bookmarks: [], recent: [], names: [] }).map(
      (row) => row.action,
    );

  const without = paletteRows({
    query: "strings",
    ctx: bare,
    bookmarks: [],
    recent: [],
    names: [],
  });
  const row = without.find((entry) => entry.action === "strings");
  assert.equal(row.available, false);
  assert.match(row.reason, /--project/);
  // The rank does not depend on what can run: the order is the same.
  assert.deepEqual(rank(bare), rank(ready));
  const withProject = paletteRows({
    query: "strings",
    ctx: ready,
    bookmarks: [],
    recent: [],
    names: [],
  }).find((entry) => entry.action === "strings");
  assert.equal(withProject.available, true);
  assert.equal(withProject.reason, null);
});

test("palette_ranks_bookmarks_and_places_by_label_and_address", async () => {
  const { paletteRows, matchParts } = await loadApp();
  const bookmarks = [
    { address: "0x1000", label: "main entry" },
    { address: "0x2000", label: "unrelated" },
  ];
  const recent = [
    { address: "0x3000", label: "format", time: 5 },
    { address: "0x2100", label: "_main", time: 4 },
    { address: "0x2200", label: "", time: 3 },
  ];
  const marked = (text, ranges) =>
    matchParts(text, ranges)
      .filter((part) => part.marked)
      .map((part) => part.text);

  const rows = paletteRows({ query: "ma", ctx: bare, bookmarks, recent, names: [] });
  const mine = rows.filter((row) => row.kind === "bookmark");
  assert.deepEqual(
    mine.map((row) => row.address),
    ["0x1000"],
  );
  assert.deepEqual(marked("main entry", mine[0].labelRanges), ["ma"]);
  // The start of a word ranks above the middle of one, whatever the age.
  const places = rows.filter((row) => row.kind === "recent");
  assert.deepEqual(
    places.map((row) => row.address),
    ["0x2100", "0x3000"],
  );
  assert.deepEqual(marked("_main", places[0].labelRanges), ["ma"]);
  assert.deepEqual(places[0].addressRanges, []);

  // An address is found by its digits, and the marks are on the address.
  const byAddress = paletteRows({
    query: "0x22",
    ctx: bare,
    bookmarks,
    recent,
    names: [],
  }).filter((row) => row.kind !== "command");
  assert.deepEqual(
    byAddress.map((row) => row.address),
    ["0x2200"],
  );
  assert.deepEqual(marked("0x2200", byAddress[0].addressRanges), ["0x22"]);
  assert.deepEqual(byAddress[0].labelRanges, []);

  // A place that is bookmarked is listed once, as the bookmark.
  const twice = paletteRows({
    query: "main",
    ctx: bare,
    bookmarks: [{ address: "0x2100", label: "the main" }],
    recent,
    names: [],
  });
  assert.deepEqual(
    twice.filter((row) => row.address === "0x2100").map((row) => row.kind),
    ["bookmark"],
  );
});

test("palette_holds_names_as_text_in_the_servers_order", async () => {
  const { paletteRows } = await loadApp();
  const names = [
    { name: "zeta", ranges: [[0, 1]] },
    { name: "<img src=x onerror=alert(1)>&amp;", ranges: [[1, 4]] },
    { name: "alpha", ranges: [] },
  ];

  const rows = paletteRows({ query: "a", ctx: bare, bookmarks: [], recent: [], names });
  const found = rows.filter((row) => row.kind === "name");
  // Not re-ranked, not re-sorted, not filtered: the server's order and marks.
  assert.deepEqual(
    found.map((row) => [row.name, row.ranges]),
    names.map((entry) => [entry.name, entry.ranges]),
  );
  // The name is the file's own text, kept as it is.
  assert.equal(found[1].name, "<img src=x onerror=alert(1)>&amp;");
  assert.equal(new Set(found.map((row) => row.key)).size, found.length);
  // A name is not asked for with an empty query.
  assert.deepEqual(
    paletteRows({ query: "", ctx: bare, bookmarks: [], recent: [], names }).filter(
      (row) => row.kind === "name",
    ),
    [],
  );
});

test("palette_keeps_bookmark_notes_as_given", async () => {
  const { paletteRows } = await loadApp();
  const note = "<b>bold</b> & \"quoted\"";
  const rows = paletteRows({
    query: "bold",
    ctx: bare,
    bookmarks: [{ address: "0x1000", label: note }],
    recent: [],
    names: [],
  });
  const mark = rows.find((row) => row.kind === "bookmark");
  assert.equal(mark.label, note);
  // The marks are ranges into the note's characters, not markup around them.
  assert.deepEqual(mark.labelRanges, [[3, 7]]);
  assert.equal(Object.keys(mark).some((key) => /html|markup/i.test(key)), false);
});

test("palette_lists_a_limited_number_of_each_local_kind", async () => {
  const { paletteRows, PALETTE_LIMITS } = await loadApp();
  const many = Array.from({ length: 80 }, (_, index) => ({
    address: `0x${(0x1000 + index).toString(16)}`,
    label: `item ${index}`,
    time: index,
  }));
  const rows = paletteRows({ query: "item", ctx: ready, bookmarks: many, recent: many, names: [] });
  assert.equal(rows.filter((row) => row.kind === "bookmark").length, PALETTE_LIMITS.bookmark);
  // A place listed as a bookmark is not listed again as a recent place.
  const shown = new Set(rows.filter((row) => row.kind === "bookmark").map((row) => row.address));
  const places = rows.filter((row) => row.kind === "recent");
  assert.equal(places.length, PALETTE_LIMITS.recent);
  assert.equal(places.some((row) => shown.has(row.address)), false);
  const alone = paletteRows({ query: "item", ctx: ready, bookmarks: [], recent: many, names: [] });
  assert.equal(alone.filter((row) => row.kind === "recent").length, PALETTE_LIMITS.recent);
  assert.ok(PALETTE_LIMITS.bookmark > 0 && PALETTE_LIMITS.recent > 0 && PALETTE_LIMITS.command > 0);
});

test("palette_names_are_asked_with_the_symbol_search", async () => {
  const { PALETTE_NAME_LIMIT, SYMBOL_SEARCH_LIMIT, symbolSearchRequest } = await loadApp();

  assert.ok(Number.isInteger(PALETTE_NAME_LIMIT));
  assert.ok(PALETTE_NAME_LIMIT > 0 && PALETTE_NAME_LIMIT <= SYMBOL_SEARCH_LIMIT);
  assert.equal(
    symbolSearchRequest("img 1", "mal", PALETTE_NAME_LIMIT),
    `/api/images/img%201/symbols?q=mal&mode=fuzzy&limit=${PALETTE_NAME_LIMIT}`,
  );
});

test("palette_key_is_ctrl_k_or_cmd_k", async () => {
  const { isPaletteKey, shortcutAction } = await loadApp();

  assert.equal(isPaletteKey({ key: "k", ctrlKey: true }), true);
  assert.equal(isPaletteKey({ key: "k", metaKey: true }), true);
  // Caps Lock does not change the key.
  assert.equal(isPaletteKey({ key: "K", ctrlKey: true }), true);
  assert.equal(isPaletteKey({ key: "k" }), false);
  assert.equal(isPaletteKey({ key: "j", ctrlKey: true }), false);
  // Other chords on the same letter belong to the browser or to the page.
  assert.equal(isPaletteKey({ key: "k", ctrlKey: true, shiftKey: true }), false);
  assert.equal(isPaletteKey({ key: "k", ctrlKey: true, altKey: true }), false);
  assert.equal(isPaletteKey({ key: "k", ctrlKey: true, isComposing: true }), false);
  // The page's own `k` is unchanged, and the chord is no shortcut of the table.
  assert.deepEqual(shortcutAction("k"), { action: "calls", prefix: null });
  assert.deepEqual(shortcutAction("k", { ctrl: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("k", { meta: true }), { action: null, prefix: null });
});

test("help_overlay_and_palette_read_one_table", async () => {
  const { SHORTCUTS, shortcutKeys, renderShortcutOverlay, paletteRows } = await loadApp();

  // The overlay lists what it listed before the palette, in the same order.
  const html = renderShortcutOverlay();
  const rows = [
    ...html.matchAll(/<div class="shortcut-row">\s*<dt>(.*?)<\/dt>\s*<dd>(.*?)<\/dd>/gs),
  ].map((match) => [
    [...match[1].matchAll(/<kbd>(.*?)<\/kbd>/g)].map((key) => key[1]).join(" "),
    match[2],
  ]);
  // The minimap's command is the one addition among them; every other
  // key and line is as it was, in the same order.
  const minimapRow = rows.find((row) => row[0] === "m");
  assert.ok(minimapRow, "the list has the minimap's key");
  assert.match(minimapRow[1], /minimap|strip/i);
  // So is the byte search's, on `b`.
  const findRow = rows.find((row) => row[0] === "b");
  assert.ok(findRow, "the list has the byte search's key");
  assert.match(findRow[1], /byte/i);
  // And the instruction search's, on `a`.
  const insnRow = rows.find((row) => row[0] === "a");
  assert.ok(insnRow, "the list has the instruction search's key");
  assert.match(insnRow[1], /instruction/i);
  // And the call path's, on `p`.
  const pathRow = rows.find((row) => row[0] === "p");
  assert.ok(pathRow, "the list has the call path's key");
  assert.match(pathRow[1], /call path|shortest/i);
  assert.deepEqual(
    rows
      .filter(
        (row) => row !== minimapRow && row !== findRow && row !== insnRow && row !== pathRow,
      )
      .slice(0, HELP_BEFORE.length),
    HELP_BEFORE,
  );
  // The other additions are the graph command, the function list, the imports, the sections, the
  // annotations (`t`), the image overview, the byte search (`b`), the instruction search (`a`) and the call path (`p`), all taken out above, the two
  // export commands (copy as text, the export menu), then the palette's own key.
  assert.equal(rows.length, HELP_BEFORE.length + 13);
  assert.equal(rows[rows.length - 1][0], "Ctrl K");
  assert.match(rows[rows.length - 1][1], /palette/i);

  // The same table gives the palette's commands: the same actions, keys and
  // titles that the overlay lists, so the two cannot drift apart.
  const commands = paletteRows({
    query: "",
    ctx: ready,
    bookmarks: [],
    recent: [],
    names: [],
  }).filter((row) => row.kind === "command");
  assert.deepEqual(
    commands.map((row) => row.keys.join(" ")),
    rows.slice(0, SHORTCUTS.length).map((row) => row[0]),
  );
  assert.deepEqual(
    commands.map((row) => row.keys),
    SHORTCUTS.map((command) => shortcutKeys(command)),
  );
});

test("palette_is_built_from_text_nodes_and_labelled", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  for (const name of ["paletteRowNode", "renderPalette", "openPalette", "closePalette"]) {
    const start = script.indexOf(`function ${name}(`);
    assert.ok(start >= 0, `app.js has ${name}`);
    const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
    assert.doesNotMatch(body, /innerHTML|insertAdjacentHTML|outerHTML/, name);
  }
  // The marks come from the helper of the symbol list, not from a second one.
  const start = script.indexOf("function paletteRowNode(");
  const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
  assert.match(body, /appendMatchParts/);

  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  assert.match(page, /id="palette-overlay"[^>]*hidden/s);
  assert.match(page, /role="dialog"[^>]*aria-label="Command palette"|aria-label="Command palette"[^>]*role="dialog"/s);
  assert.match(page, /id="palette-input"[^>]*role="combobox"|role="combobox"[^>]*id="palette-input"/s);
  assert.match(page, /id="palette-list"[^>]*role="listbox"|role="listbox"[^>]*id="palette-list"/s);
  assert.match(page, /id="palette-button"/);
  assert.match(page, /aria-controls="palette-list"/);
  assert.match(page, /aria-expanded="false"/);
});

test("palette_reset_drops_what_belongs_to_the_file_that_goes", async () => {
  const { paletteCleared } = await loadApp();
  const box = {
    rows: [{ kind: "name", key: "name:old" }],
    active: "name:old",
    query: "zz",
    names: [{ name: "old", ranges: [] }],
    status: "1 name matches.",
    message: "Load a binary first.",
    opener: null,
    search: { cancel() {} },
  };
  const copy = structuredClone({ ...box, search: null });
  const next = paletteCleared({ ...box });
  // The names, their count line, the message and the chosen row go.
  assert.deepEqual(next.names, []);
  assert.equal(next.status, "");
  assert.equal(next.message, "");
  assert.equal(next.active, null);
  // What the reader typed stays, and the box given is not changed.
  assert.equal(next.query, "zz");
  assert.equal(next.search, box.search);
  assert.deepEqual({ ...box, search: null }, copy);
});

test("palette_is_reset_wherever_the_other_suggestions_are", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  for (const name of ["forgetImage", "adoptImage"]) {
    const start = script.indexOf(`function ${name}(`);
    const body = script.slice(start, script.indexOf("\n}\n", start));
    assert.match(body, /suggest\.symbol\?\.clear\(\)/, name);
    assert.match(body, /resetPalette\(\)/, name);
  }
});
