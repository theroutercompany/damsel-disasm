// The imports panel of the image (#493) under `node --test`: a virtual list
// over the imports route, filtered by the server. These are its pure parts;
// the DOM is built from them in app.js.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const entry = (name, extra = {}) => ({
  name,
  library: "/usr/lib/libSystem.B.dylib",
  address: "0x100008018",
  lazy: true,
  weak: false,
  ...extra,
});

test("imports_request_asks_for_a_page_with_the_filter", async () => {
  const { importsRequest, IMPORTS_PAGE } = await loadApp();

  assert.ok(IMPORTS_PAGE > 0 && IMPORTS_PAGE <= 1000, "the route refuses more than 1000");
  assert.equal(
    importsRequest("7"),
    `/api/images/7/imports?limit=${IMPORTS_PAGE}&offset=0`,
  );
  // The filter is the server's: sent as typed, encoded.
  assert.equal(
    importsRequest("a b", { filter: "str&len=1", offset: 200, limit: 50 }),
    "/api/images/a%20b/imports?limit=50&offset=200&q=str%26len%3D1",
  );
  // Nothing the server would refuse is sent.
  assert.equal(
    importsRequest("7", { offset: -5, limit: 100000 }),
    "/api/images/7/imports?limit=1000&offset=0",
  );
  assert.equal(
    importsRequest("7", { offset: Number.NaN, limit: 0 }),
    "/api/images/7/imports?limit=1&offset=0",
  );
});

test("imports_page_takes_the_answer_of_the_route_as_a_list_page", async () => {
  const { importsPage } = await loadApp();

  const page = importsPage({
    imports: [entry("_puts"), entry("ext", { library: null, lazy: null, address: null })],
    total: 9,
    offset: 0,
    limit: 100,
  });
  assert.equal(page.total, 9);
  assert.equal(page.next, null, "the pages are read by position");
  assert.equal(page.sort, null);
  assert.deepEqual(
    page.rows.map((row) => row.name),
    ["_puts", "ext"],
  );
  assert.equal(page.rows[0].address, "0x100008018");
  assert.equal(page.rows[1].library, null);
  assert.equal(page.rows[1].address, null);
  assert.equal(page.rows[1].lazy, null);

  // Entries the panel cannot use are left out; an answer of another form
  // is none.
  const odd = importsPage({
    imports: [entry("ok"), { name: 5 }, null, entry("bad", { address: "100" })],
    total: 4,
  });
  assert.deepEqual(
    odd.rows.map((row) => row.name),
    ["ok", "bad"],
  );
  assert.equal(odd.rows[1].address, null, "an address that is no 0x text is none");
  for (const answer of [null, 3, "x", {}, { imports: "no", total: 1 }, { imports: [] }]) {
    assert.equal(importsPage(answer), null, JSON.stringify(answer));
  }
  assert.equal(importsPage({ imports: [], total: -1 }), null);
});

test("import_row_parts_show_text_and_never_markup", async () => {
  const { importRowParts } = await loadApp();

  const parts = importRowParts(entry("_puts", { weak: true }));
  assert.equal(parts.address, "0x100008018");
  assert.equal(parts.name, "_puts");
  assert.equal(parts.library, "libSystem.B.dylib", "the file name of the library");
  assert.deepEqual(parts.flags, ["lazy", "weak"]);
  assert.match(parts.title, /_puts/);
  assert.match(parts.title, /\/usr\/lib\/libSystem\.B\.dylib/);

  // Where the image does not say, the row does not guess.
  const bare = importRowParts(entry("ext", { library: null, lazy: null, address: null }));
  assert.equal(bare.address, "");
  assert.equal(bare.library, "");
  assert.deepEqual(bare.flags, []);

  // A name is the binary's own text: what hides or reorders text is escaped.
  const hostile = importRowParts(entry("a‮b\nc"));
  assert.ok(!hostile.name.includes("‮"));
  assert.ok(!hostile.name.includes("\n"));
});

test("imports_count_text_says_what_the_list_holds", async () => {
  const { importsCountText } = await loadApp();

  assert.equal(importsCountText({ total: null, loading: true }), "Reading the imports…");
  assert.equal(importsCountText({ total: null }), "");
  assert.equal(importsCountText({ total: 0 }), "The image has no imports.");
  assert.equal(importsCountText({ total: 1 }), "1 import");
  assert.equal(importsCountText({ total: 1234 }), "1,234 imports");
  assert.equal(importsCountText({ total: 0, filter: "zz" }), "No import matches");
  assert.equal(importsCountText({ total: 2, filter: "stack" }), "2 match");
});

test("import_open_action_lists_references_or_goes_to_the_address", async () => {
  const { importOpenAction } = await loadApp();

  // With a project: the references to the slot; shift goes to it instead.
  assert.equal(importOpenAction({ address: "0x10", project: true }), "references");
  assert.equal(importOpenAction({ address: "0x10", project: true, shift: true }), "goto");
  // Without one the only thing to do is to go there.
  assert.equal(importOpenAction({ address: "0x10", project: false }), "goto");
  // No address: nothing to list or to go to.
  assert.equal(importOpenAction({ address: null, project: true }), "none");
  assert.equal(importOpenAction({ address: null, project: false }), "none");
});

test("the_i_key_is_in_the_shortcut_table_once", async () => {
  const { SHORTCUTS, shortcutAction } = await loadApp();

  const imports = SHORTCUTS.filter((command) => command.action === "imports");
  assert.equal(imports.length, 1);
  assert.deepEqual(imports[0].match, [{ key: "i" }]);
  assert.ok(imports[0].title && imports[0].description, "help and the palette list it");
  assert.deepEqual(shortcutAction("i"), { action: "imports", prefix: null });
  // `c i` still copies the instruction.
  assert.deepEqual(shortcutAction("i", { prefix: "c" }), { action: "copy-instruction", prefix: null });
  // No other single key is the same.
  const same = SHORTCUTS.filter(
    (command) => command.match.length === 1 && command.match[0].key === "i" && !command.match[0].alt,
  );
  assert.equal(same.length, 1);
});
