// The listing filter, saved filters and appearance settings of app.js under
// `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

function fakeStorage(initial = {}) {
  const store = new Map(Object.entries(initial));
  return {
    store,
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
  };
}

const instructions = [
  {
    address: "0x1000004a0",
    mnemonic: "sub",
    rendered: "sub sp, sp, #0x10",
    operands: ["sp", "sp", "#0x10"],
    references: [],
    annotations: [],
  },
  {
    address: "0x1000004a4",
    mnemonic: "bl",
    rendered: "bl 0x100000520",
    operands: ["0x100000520"],
    references: [{ type: "call", target: "0x100000520", symbol: "_objc_msgSend" }],
    annotations: [{ kind: "objc", selector: "greet:" }],
  },
  {
    address: 0x1000004a8,
    mnemonic: "svc",
    rendered: "svc #0x80",
    operands: ["#0x80"],
    references: [{ type: "data", label: "syscall gate" }],
  },
  { address: "0x1000004ac", mnemonic: "ret", rendered: "ret" },
];

test("filter_matches", async () => {
  const { filterInstructions } = await loadApp();

  const all = [0, 1, 2, 3];
  assert.deepEqual(filterInstructions(instructions, ""), all);
  assert.deepEqual(filterInstructions(instructions, "   "), all);
  assert.deepEqual(filterInstructions(instructions, null), all);
  // Mnemonic, operand, address, symbol, label and annotation text.
  assert.deepEqual(filterInstructions(instructions, "svc"), [2]);
  assert.deepEqual(filterInstructions(instructions, "SVC"), [2]);
  assert.deepEqual(filterInstructions(instructions, "sp"), [0]);
  assert.deepEqual(filterInstructions(instructions, "0x1000004a8"), [2]);
  assert.deepEqual(filterInstructions(instructions, "objc_msgsend"), [1]);
  assert.deepEqual(filterInstructions(instructions, "gate"), [2]);
  assert.deepEqual(filterInstructions(instructions, "greet:"), [1]);
  assert.deepEqual(filterInstructions(instructions, "0x100000520"), [1]);
  // Every word has to match, in any order and in any field.
  assert.deepEqual(filterInstructions(instructions, "bl greet"), [1]);
  assert.deepEqual(filterInstructions(instructions, "greet bl"), [1]);
  assert.deepEqual(filterInstructions(instructions, "bl svc"), []);
  assert.deepEqual(filterInstructions(instructions, "#0x"), [0, 2]);
  assert.deepEqual(filterInstructions(instructions, "nothing-here"), []);
  // The address matches in each form the listing can show it in.
  const sections = [{ name: "__TEXT:__text", shortName: "__text", address: "0x100000460", size: 256 }];
  assert.deepEqual(filterInstructions(instructions, "0x00000001000004a8", sections), [2]);
  assert.deepEqual(filterInstructions(instructions, "__text+0x48", sections), [2]);
  assert.deepEqual(filterInstructions(instructions, "__TEXT+0x4", sections), [0, 1, 2, 3]);
  assert.deepEqual(filterInstructions(instructions, "__text+0x48"), []);
  // A number under an address key of a reference matches as hex.
  assert.deepEqual(
    filterInstructions([{ address: 4, rendered: "b", references: [{ target: 4096, size: 77 }] }], "0x1000"),
    [0],
  );
  assert.deepEqual(
    filterInstructions([{ address: 4, rendered: "b", references: [{ target: 4096, size: 77 }] }], "77"),
    [],
  );
  // Rows that are not instructions never match and never throw.
  assert.deepEqual(filterInstructions([null, {}, instructions[3]], "ret"), [2]);
  assert.deepEqual(filterInstructions(undefined, "ret"), []);
});

test("selection_follows_filter", async () => {
  const { selectionAfterFilter } = await loadApp();

  // The selected row stays if it shows; else the first shown row is taken.
  assert.equal(selectionAfterFilter([0, 1, 2, 3], 2), 2);
  assert.equal(selectionAfterFilter([1, 3], 3), 3);
  assert.equal(selectionAfterFilter([1, 3], 0), 1);
  assert.equal(selectionAfterFilter([1, 3], -1), 1);
  // No row shows: nothing is selected, so a copy has no hidden row to act on.
  assert.equal(selectionAfterFilter([], 2), -1);
});

test("saved_filter", async () => {
  const { saveFilter, removeFilter, loadFilters, storeFilters, FILTER_LIMIT } = await loadApp();

  let list = [];
  list = saveFilter(list, "syscalls", "svc");
  list = saveFilter(list, " calls ", "  bl  ");
  assert.deepEqual(list, [
    { name: "syscalls", query: "svc" },
    { name: "calls", query: "bl" },
  ]);
  // Saving under a name again replaces that filter, in place.
  list = saveFilter(list, "syscalls", "svc #0x80");
  assert.deepEqual(list, [
    { name: "syscalls", query: "svc #0x80" },
    { name: "calls", query: "bl" },
  ]);
  // No name or no text saves nothing.
  assert.equal(saveFilter(list, "", "svc"), list);
  assert.equal(saveFilter(list, "empty", "   "), list);
  assert.equal(saveFilter(list, null, "svc"), list);

  assert.deepEqual(removeFilter(list, "syscalls"), [{ name: "calls", query: "bl" }]);
  assert.deepEqual(removeFilter(list, "unknown"), list);

  // The list is bounded; the oldest filter makes room.
  assert.equal(FILTER_LIMIT, 20);
  let many = [];
  for (let n = 1; n <= 25; n += 1) {
    many = saveFilter(many, `f${n}`, `q${n}`);
  }
  assert.equal(many.length, 20);
  assert.equal(many[0].name, "f6");
  assert.equal(many.at(-1).name, "f25");

  // Recalled after a reload.
  const storage = fakeStorage();
  storeFilters(storage, list);
  assert.deepEqual(loadFilters(storage), list);
  assert.deepEqual(loadFilters(fakeStorage()), []);
  assert.deepEqual(loadFilters(null), []);
  assert.deepEqual(
    loadFilters({
      getItem: () => {
        throw new Error("blocked");
      },
    }),
    [],
  );
  assert.doesNotThrow(() => storeFilters(null, list));
  // Stored data of another form is dropped entry by entry.
  assert.deepEqual(
    loadFilters(
      fakeStorage({
        "damsel-filters": JSON.stringify([
          { name: "ok", query: "bl" },
          { name: "", query: "x" },
          { name: "n", query: 5 },
          null,
          "text",
        ]),
      }),
    ),
    [{ name: "ok", query: "bl" }],
  );
  assert.deepEqual(loadFilters(fakeStorage({ "damsel-filters": '{"a":1}' })), []);
  // More than the limit in storage: the newest are kept, without extra fields.
  const stored = Array.from({ length: 30 }, (_, n) => ({ name: `f${n}`, query: "q", extra: n }));
  const loaded = loadFilters(fakeStorage({ "damsel-filters": JSON.stringify(stored) }));
  assert.equal(loaded.length, 20);
  assert.deepEqual(loaded[0], { name: "f10", query: "q" });
});

test("settings_apply_tokens", async () => {
  const { appearanceTokens, applyAppearance, DEFAULT_SETTINGS, FONT_SIZES } = await loadApp();

  assert.deepEqual(FONT_SIZES, [12, 13, 14, 15, 16, 17, 18]);
  assert.deepEqual(appearanceTokens(DEFAULT_SETTINGS, false), {
    theme: "dark",
    fontSize: "15px",
    density: "comfortable",
  });
  assert.deepEqual(
    appearanceTokens({ theme: "light", fontSize: 12, density: "compact" }, false),
    { theme: "light", fontSize: "12px", density: "compact" },
  );
  // "system" follows the browser.
  assert.equal(appearanceTokens({ ...DEFAULT_SETTINGS, theme: "system" }, true).theme, "light");
  assert.equal(appearanceTokens({ ...DEFAULT_SETTINGS, theme: "system" }, false).theme, "dark");
  // Values out of range fall back to the defaults.
  assert.deepEqual(appearanceTokens({ theme: "pink", fontSize: 99, density: "airy" }, true), {
    theme: "dark",
    fontSize: "15px",
    density: "comfortable",
  });
  assert.deepEqual(appearanceTokens({}, false), {
    theme: "dark",
    fontSize: "15px",
    density: "comfortable",
  });

  // The tokens land on the page: theme and density as attributes, the font
  // size as a CSS variable.
  const properties = new Map();
  const root = {
    dataset: {},
    style: { setProperty: (name, value) => properties.set(name, value) },
  };
  const body = { dataset: { theme: "dark" } };
  applyAppearance({ theme: "light", fontSize: 13, density: "compact" }, { root, body, prefersLight: false });
  assert.equal(root.dataset.theme, "light");
  assert.equal(body.dataset.theme, "light");
  assert.equal(body.dataset.density, "compact");
  assert.equal(properties.get("--base-font-size"), "13px");
});

// --- WEB-F20: the strings browser of a bound project.

test("strings_browser_pages", async () => {
  const { stringsRequest, stringsPage, stringsHeld, STRINGS_PAGE, STRINGS_HELD, STRING_CLASSES } =
    await loadApp();

  // One page at a time from the server, never all of them; a page goes on
  // after the last address of the one before and keeps the class asked for.
  assert.equal(STRINGS_PAGE, 200);
  assert.ok(STRINGS_PAGE <= 1000, "the server cuts a page at 1000");
  assert.equal(
    stringsRequest("/projects/a b.damsel", {}),
    "/api/projects/%2Fprojects%2Fa%20b.damsel/strings?limit=200",
  );
  assert.equal(
    stringsRequest("p", { after: "0x1036", cls: "format" }),
    "/api/projects/p/strings?limit=200&after=0x1036&class=format",
  );
  assert.equal(
    stringsRequest("p", { after: "0X00FFFFFFF007004000", cls: "", limit: 5 }),
    "/api/projects/p/strings?limit=5&after=0xfffffff007004000",
  );
  // What is no address or no class is not sent.
  assert.equal(stringsRequest("p", { after: "main", cls: "a&b=c" }), "/api/projects/p/strings?limit=200");
  assert.deepEqual(STRING_CLASSES.map((entry) => entry.value), ["url", "path", "format", "selector_like"]);
  for (const entry of STRING_CLASSES) {
    assert.equal(typeof entry.label, "string");
  }

  // The answer of the route, as the page keeps it.
  const answer = {
    count: 3,
    total: 546,
    next: "0x1036",
    strings: [
      {
        address: "0x1001",
        kind: "utf8",
        object: "string:0x1001",
        text: "__libc_start_main",
        truncated: false,
        length: 17,
        encoding: "utf8",
        class: null,
        section: ".dynstr",
      },
      { address: "0xFFFFFFF007004000", text: "https://example.com/x", truncated: true, class: "url", section: "__TEXT:__cstring", encoding: "utf8", length: 4000 },
      { address: "0x1036", text: null, truncated: false, class: "path", section: null },
      { address: "nowhere", text: "dropped" },
      null,
    ],
  };
  const page = stringsPage(answer);
  assert.equal(page.next, "0x1036");
  assert.equal(page.total, 546);
  assert.deepEqual(
    page.strings.map((entry) => [entry.address, entry.text, entry.truncated, entry.section, entry.class]),
    [
      ["0x1001", "__libc_start_main", false, ".dynstr", null],
      ["0xfffffff007004000", "https://example.com/x", true, "__TEXT:__cstring", "url"],
      ["0x1036", null, false, null, "path"],
    ],
  );
  // The last page has no next; an answer of another form is no page.
  assert.equal(stringsPage({ ...answer, next: null }).next, null);
  assert.equal(stringsPage({ ...answer, total: "many" }).total, null);
  for (const unusable of [null, undefined, "x", {}, { strings: "x" }]) {
    assert.equal(stringsPage(unusable), null);
  }

  // Pages add up in address order; a row the panel has is not added twice.
  const row = (n) => ({ address: `0x${(0x1000 + n).toString(16)}`, text: `s${n}` });
  let held = stringsHeld(null, { strings: [row(1), row(2)], next: "0x1002", total: 5 });
  assert.deepEqual(held.rows.map((entry) => entry.text), ["s1", "s2"]);
  assert.equal(held.dropped, 0);
  held = stringsHeld(held, { strings: [row(2), row(3)], next: null, total: 5 });
  assert.deepEqual(held.rows.map((entry) => entry.text), ["s1", "s2", "s3"]);
  // The panel holds a bounded window: the oldest rows make room and are counted.
  assert.equal(STRINGS_HELD, 2000);
  let window = null;
  for (let start = 0; start < 2400; start += 200) {
    window = stringsHeld(window, {
      strings: Array.from({ length: 200 }, (_, n) => row(start + n)),
      next: null,
      total: 2400,
    });
  }
  assert.equal(window.rows.length, STRINGS_HELD);
  assert.equal(window.dropped, 400);
  assert.equal(window.rows[0].text, "s400");
  assert.equal(window.rows.at(-1).text, "s2399");
  assert.equal(stringsHeld(null, { strings: [row(1), row(2), row(3)] }, 2).dropped, 1);
});

test("strings_browser_shows_hostile_text_as_text", async () => {
  const { stringDisplay } = await loadApp();

  assert.equal(stringDisplay("hello"), "hello");
  assert.equal(stringDisplay("hello", true), "hello…");
  assert.equal(stringDisplay(null), null);
  assert.equal(stringDisplay(7), null);
  // Markup stays characters: the page writes this with textContent.
  assert.equal(stringDisplay("<img src=x onerror=alert(1)>"), "<img src=x onerror=alert(1)>");
  // Control characters and characters that reorder or hide text are shown
  // as escapes, so that a string cannot look like another one.
  assert.equal(stringDisplay("a\nb\tc\rd"), "a\\nb\\tc\\rd");
  assert.equal(stringDisplay("x\u0000y\u001b[2Jz\u007f"), "x\\u{0}y\\u{1b}[2Jz\\u{7f}");
  assert.equal(stringDisplay("abc\u202edcba"), "abc\\u{202e}dcba");
  assert.equal(stringDisplay("a\u200bb\u2066c\u2069\ufeff"), "a\\u{200b}b\\u{2066}c\\u{2069}\\u{feff}");
  // A backslash in the string is doubled, so an escape is never ambiguous.
  assert.equal(stringDisplay("C:\\n"), "C:\\\\n");
  // Ordinary text of other scripts is left as it is.
  assert.equal(stringDisplay("grüße 日本 \u{1f600}"), "grüße 日本 \u{1f600}");

  // The panel draws its rows with text nodes only.
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  const start = script.indexOf("function renderStrings(");
  assert.ok(start >= 0, "app.js has renderStrings");
  const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
  assert.doesNotMatch(body, /innerHTML|insertAdjacentHTML|outerHTML/);
  assert.match(body, /textContent/);
});

test("strings_browser_filters_loaded_rows", async () => {
  const { filterStrings, stringsStatus } = await loadApp();

  const rows = [
    { address: "0x1001", text: "__libc_start_main", section: ".dynstr", class: null },
    { address: "0x19658", text: "sort_files", section: ".rodata", class: null },
    { address: "0x197e0", text: "usage: %s [OPTION]", section: ".rodata", class: "format" },
    { address: "0x19800", text: null, section: ".rodata", class: "path" },
    { address: "0x19900", text: "two\nlines", section: ".rodata", class: null },
  ];
  assert.deepEqual(filterStrings(rows, ""), [0, 1, 2, 3, 4]);
  assert.deepEqual(filterStrings(rows, "  "), [0, 1, 2, 3, 4]);
  assert.deepEqual(filterStrings(rows, null), [0, 1, 2, 3, 4]);
  // Text, address, section and class; every word, in any order and case.
  assert.deepEqual(filterStrings(rows, "SORT"), [1]);
  assert.deepEqual(filterStrings(rows, "0x1965"), [1]);
  assert.deepEqual(filterStrings(rows, "dynstr"), [0]);
  assert.deepEqual(filterStrings(rows, "format"), [2]);
  assert.deepEqual(filterStrings(rows, "rodata %s"), [2]);
  assert.deepEqual(filterStrings(rows, "%s rodata"), [2]);
  assert.deepEqual(filterStrings(rows, "path"), [3]);
  assert.deepEqual(filterStrings(rows, "nothing-here"), []);
  // The text matches as the panel shows it.
  assert.deepEqual(filterStrings(rows, "two\\nlines"), [4]);

  // The status says what is loaded and that the filter is on loaded rows only.
  assert.equal(
    stringsStatus({ held: 200, dropped: 0, total: 546, shown: 200, filter: "" }),
    "Strings 1–200 of 546",
  );
  assert.equal(
    stringsStatus({ held: 2000, dropped: 400, total: 2400, shown: 12, filter: "sort" }),
    "Strings 401–2400 of 2400 · 12 of the 2000 loaded match the filter",
  );
  assert.equal(
    stringsStatus({ held: 3, dropped: 0, total: 3, shown: 3, filter: "", cls: "format" }),
    "Format strings 1–3 of 3",
  );
  assert.equal(stringsStatus({ held: 0, dropped: 0, total: 0, shown: 0, filter: "" }), "The project has no strings.");
  assert.equal(
    stringsStatus({ held: 0, dropped: 0, total: 0, shown: 0, filter: "", cls: "url" }),
    "The project has no URL strings.",
  );
  // Without a total from the server the count of loaded rows is still said.
  assert.equal(stringsStatus({ held: 5, dropped: 0, total: null, shown: 5, filter: "" }), "Strings 1–5");
});

test("strings_browser_keys_and_used_by", async () => {
  const { shortcutAction, SHORTCUTS, shortcutKeys, stringsStep, usedByText, xrefList } = await loadApp();

  // `s` shows or hides the panel; it waits like the other keys.
  const strings = SHORTCUTS.find((shortcut) => shortcut.action === "strings");
  assert.ok(strings, "a shortcut opens the strings");
  assert.deepEqual(shortcutKeys(strings), ["s"]);
  assert.match(strings.description, /project only/);
  assert.equal(shortcutAction("s").action, "strings");
  assert.equal(shortcutAction("S").action, "strings");
  assert.equal(shortcutAction("s", { typing: true }).action, null);
  assert.equal(shortcutAction("s", { modal: true }).action, null);
  assert.equal(shortcutAction("s", { ctrl: true }).action, null);
  assert.equal(shortcutAction("s", { meta: true }).action, null);
  // No other shortcut uses the key.
  assert.equal(SHORTCUTS.filter((shortcut) => shortcut.match[0].key === "s").length, 1);

  // Moving in the list: arrows, page keys and the ends.
  assert.equal(stringsStep(10, 3, "ArrowDown"), 4);
  assert.equal(stringsStep(10, 9, "ArrowDown"), 9);
  assert.equal(stringsStep(10, 3, "ArrowUp"), 2);
  assert.equal(stringsStep(10, 0, "ArrowUp"), 0);
  assert.equal(stringsStep(10, 3, "Home"), 0);
  assert.equal(stringsStep(10, 3, "End"), 9);
  assert.equal(stringsStep(30, 3, "PageDown", 10), 13);
  assert.equal(stringsStep(30, 25, "PageDown", 10), 29);
  assert.equal(stringsStep(30, 5, "PageUp", 10), 0);
  // Nothing selected yet: the first row.
  assert.equal(stringsStep(10, -1, "ArrowDown"), 0);
  assert.equal(stringsStep(10, -1, "ArrowUp"), 0);
  assert.equal(stringsStep(0, -1, "ArrowDown"), null);
  assert.equal(stringsStep(10, 3, "x"), null);

  // The used-by count is the number of places the xrefs route lists.
  const answer = {
    xrefs: [
      { from: "0xf896", kind: "data", to: "data:0x19648" },
      { from: "0xF896", kind: "read", to: "data:0x19648" },
      { from: "0x58bf", kind: "data", to: "data:0x19648" },
    ],
  };
  assert.equal(xrefList(answer).length, 2);
  assert.equal(usedByText(2), "2 uses");
  assert.equal(usedByText(1), "1 use");
  assert.equal(usedByText(0), "no uses");
  // Not counted yet, or the count failed.
  assert.equal(usedByText(undefined), "");
  assert.equal(usedByText(null), "");
});

test("strings_browser_keeps_its_place_when_rows_drop", async () => {
  const { stringsAnchor, stringsSelectionAfterDrop } = await loadApp();

  const rows = (from, to) =>
    Array.from({ length: to - from }, (_, n) => ({ address: `0x${(0x1000 + from + n).toString(16)}` }));
  // The window moved on by 200 rows: the row in view stays in view.
  const held = rows(200, 2200);
  assert.equal(stringsAnchor("0x17b9", held), "0x17b9");
  // The row in view was let go: the first row held takes its place.
  assert.equal(stringsAnchor("0x1010", held), "0x10c8");
  assert.equal(stringsAnchor(null, held), "0x10c8");
  assert.equal(stringsAnchor("0x1010", []), null);

  // The chosen row stays chosen while it is held and shown.
  const shown = held.map((_, index) => index);
  assert.equal(stringsSelectionAfterDrop("0x17b9", held, shown, "0x1800"), "0x17b9");
  // It was let go: the row in view is chosen, not silently the first one.
  assert.equal(stringsSelectionAfterDrop("0x1010", held, shown, "0x1800"), "0x1800");
  // A row the filter hides is no choice; the first shown row is.
  assert.equal(stringsSelectionAfterDrop("0x1010", held, [5, 6], "0x1800"), "0x10cd");
  assert.equal(stringsSelectionAfterDrop("0x17b9", held, [5, 6], "0x1800"), "0x10cd");
  assert.equal(stringsSelectionAfterDrop("0x1010", held, [], "0x1800"), null);
  assert.equal(stringsSelectionAfterDrop(null, held, shown, "0x1800"), "0x1800");
});

test("strings_browser_space_belongs_to_the_list", async () => {
  const { SPACE_KEEPERS } = await loadApp();

  // Space in an element that takes it itself never toggles the listing's
  // bookmark; the strings list is a listbox.
  const keepers = SPACE_KEEPERS.split(",").map((part) => part.trim());
  for (const kind of ["button", "a", "input", "select", "summary", "[role='button']", "[role='listbox']"]) {
    assert.ok(keepers.includes(kind), kind);
  }
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  assert.match(script, /closest\(SPACE_KEEPERS\)/);
});

test("strings_browser_escapes_every_label", async () => {
  const { stringDisplay, stringRowParts, filterStrings } = await loadApp();

  // More characters that show as nothing, or change how text around them
  // shows, are escapes too.
  for (const code of [
    0x034f, 0x115f, 0x1160, 0x17b4, 0x180b, 0x180e, 0x2800, 0x206a, 0x206f, 0x3164, 0xfe00, 0xfe0f,
    0xffa0, 0xfff9, 0xe0100,
  ]) {
    const character = String.fromCodePoint(code);
    assert.equal(stringDisplay(`a${character}b`), `a\\u{${code.toString(16)}}b`, code.toString(16));
  }
  // Ordinary letters, spaces and emoji stay.
  assert.equal(stringDisplay("a b\u00e9\u4e2d\u{1f600}"), "a b\u00e9\u4e2d\u{1f600}");

  // A row's section and class are the binary's text as well.
  const parts = stringRowParts(
    {
      address: "0x1030",
      text: "x\u202ey",
      truncated: true,
      section: "<i>sec</i>\u202e",
      class: "odd\u202eclass",
    },
    3,
  );
  assert.deepEqual(parts, {
    address: "0x1030",
    section: "<i>sec</i>\\u{202e}",
    class: "odd\\u{202e}class",
    uses: "3 uses",
    text: "x\\u{202e}y…",
  });
  assert.equal(stringRowParts({ address: "0x1", text: null, section: null, class: "format" }).class, "format");
  assert.equal(stringRowParts({ address: "0x1", text: null, section: null, class: null }).class, null);
  assert.equal(stringRowParts({ address: "0x1", text: null, section: null, class: null }).text, null);
  assert.equal(stringRowParts({ address: "0x1", text: "t", section: null, class: null }).section, "");
  // The filter matches the section as it is shown.
  assert.deepEqual(
    filterStrings([{ address: "0x1", text: "t", section: "a\u202eb", class: null }], "a\\u{202e}b"),
    [0],
  );
});

test("strings_browser_keeps_emoji_and_mongolian_selectors", async () => {
  const { stringDisplay } = await loadApp();
  const cp = (...codes) => String.fromCodePoint(...codes);
  const kept = (...codes) => assert.equal(stringDisplay(cp(...codes)), cp(...codes), codes.map((c) => c.toString(16)).join(" "));

  // One presentation selector right after an emoji base is ordinary text:
  // a heart, a warning sign, a keycap digit, a flag with a pride sign.
  kept(0x49, 0x20, 0x2764, 0xfe0f, 0x20, 0x69, 0x74);
  kept(0x26a0, 0xfe0f);
  kept(0x31, 0xfe0f, 0x20e3);
  kept(0x23, 0xfe0f, 0x20e3);
  kept(0x2764, 0xfe0e);
  // A joiner between two pictographs builds one emoji: a family, a flag, a
  // person with a skin tone at work.
  kept(0x1f468, 0x200d, 0x1f469, 0x200d, 0x1f467);
  kept(0x1f3f3, 0xfe0f, 0x200d, 0x1f308);
  kept(0x1f469, 0x1f3fd, 0x200d, 0x1f4bb);
  // A Mongolian free variation selector right after a Mongolian letter.
  kept(0x1820, 0x180b);
  kept(0x1828, 0x180c);
  kept(0x1822, 0x180f);

  // Everywhere else they stay visible, runs included, so that no text can
  // be hidden in them.
  assert.equal(stringDisplay(cp(0x2764, 0xfe0f, 0xfe0f)), `${cp(0x2764, 0xfe0f)}\\u{fe0f}`);
  assert.equal(stringDisplay(cp(0x2764, 0xfe00)), `${cp(0x2764)}\\u{fe00}`);
  assert.equal(stringDisplay(cp(0x41, 0xfe01, 0xfe02)), "A\\u{fe01}\\u{fe02}");
  assert.equal(stringDisplay(cp(0x61, 0xfe0f, 0x62)), "a\\u{fe0f}b");
  assert.equal(stringDisplay(cp(0xfe0f)), "\\u{fe0f}");
  assert.equal(stringDisplay(cp(0x2764, 0xe0100)), `${cp(0x2764)}\\u{e0100}`);
  assert.equal(stringDisplay(cp(0x61, 0x200d, 0x62)), "a\\u{200d}b");
  assert.equal(stringDisplay(cp(0x1f468, 0x200d)), `${cp(0x1f468)}\\u{200d}`);
  assert.equal(stringDisplay(cp(0x200d, 0x1f469)), `\\u{200d}${cp(0x1f469)}`);
  assert.equal(stringDisplay(cp(0x1f468, 0x200d, 0x200d, 0x1f469)), `${cp(0x1f468)}\\u{200d}\\u{200d}${cp(0x1f469)}`);
  assert.equal(stringDisplay(cp(0x31, 0x200d, 0x1f469)), `1\\u{200d}${cp(0x1f469)}`);
  assert.equal(stringDisplay(cp(0x1820, 0x180b, 0x180c)), `${cp(0x1820, 0x180b)}\\u{180c}`);
  assert.equal(stringDisplay(cp(0x1820, 0x180e)), `${cp(0x1820)}\\u{180e}`);
  assert.equal(stringDisplay(cp(0x61, 0x180b)), "a\\u{180b}");
  assert.equal(stringDisplay(cp(0x2764, 0x180b)), `${cp(0x2764)}\\u{180b}`);
});
