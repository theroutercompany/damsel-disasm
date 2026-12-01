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
