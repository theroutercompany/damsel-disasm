// The exports half of the imports panel (#526) under `node --test`: the same
// virtual list over the exports route. These are its pure parts; the DOM is
// built from them in app.js.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

const loadApp = () => import("../app.js");

const entry = (name, extra = {}) => ({
  name,
  address: "0x100000460",
  kind: "code",
  section: "__text",
  ...extra,
});

test("exports_request_asks_for_a_page_with_the_filter", async () => {
  const { exportsRequest, IMPORTS_PAGE } = await loadApp();

  assert.equal(
    exportsRequest("7"),
    `/api/images/7/exports?limit=${IMPORTS_PAGE}&offset=0`,
  );
  assert.equal(
    exportsRequest("a b", { filter: "str&len=1", offset: 200, limit: 50 }),
    "/api/images/a%20b/exports?limit=50&offset=200&q=str%26len%3D1",
  );
  // The cap and the floor are the imports route's.
  assert.equal(
    exportsRequest("7", { offset: -5, limit: 100000 }),
    "/api/images/7/exports?limit=1000&offset=0",
  );
  assert.equal(
    exportsRequest("7", { offset: Number.NaN, limit: 0 }),
    "/api/images/7/exports?limit=1&offset=0",
  );
});

test("exports_page_takes_the_answer_of_the_route_as_a_list_page", async () => {
  const { exportsPage } = await loadApp();

  const page = exportsPage({
    exports: [entry("_main"), entry("_abs", { address: "0x1234", kind: null, section: null })],
    total: 9,
    offset: 0,
    limit: 100,
  });
  assert.equal(page.total, 9);
  assert.equal(page.next, null, "the pages are read by position");
  assert.equal(page.sort, null);
  assert.deepEqual(
    page.rows.map((row) => row.name),
    ["_main", "_abs"],
  );
  assert.equal(page.rows[0].address, "0x100000460");
  assert.equal(page.rows[0].kind, "code");
  assert.equal(page.rows[0].section, "__text");
  assert.equal(page.rows[1].kind, null);
  assert.equal(page.rows[1].section, null);

  // Entries the panel cannot use are left out; a kind it does not know is
  // none; an address that is no 0x text is none.
  const odd = exportsPage({
    exports: [entry("ok"), { name: 5 }, null, entry("bad", { address: "100", kind: "weird" })],
    total: 4,
  });
  assert.deepEqual(
    odd.rows.map((row) => row.name),
    ["ok", "bad"],
  );
  assert.equal(odd.rows[1].address, null);
  assert.equal(odd.rows[1].kind, null);
  for (const answer of [null, 3, "x", {}, { exports: "no", total: 1 }, { exports: [] }]) {
    assert.equal(exportsPage(answer), null, JSON.stringify(answer));
  }
  assert.equal(exportsPage({ exports: [], total: -1 }), null);
  // The answer of the imports route is not an answer of this one.
  assert.equal(exportsPage({ imports: [], total: 0 }), null);
});

test("export_row_parts_show_text_and_never_markup", async () => {
  const { exportRowParts } = await loadApp();

  const parts = exportRowParts(entry("_main"));
  assert.equal(parts.address, "0x100000460");
  assert.equal(parts.name, "_main");
  assert.equal(parts.detail, "code · __text");
  assert.match(parts.title, /_main/);
  assert.match(parts.title, /__text/);

  // A versioned symbol shows its version after the name.
  const versioned = exportRowParts(entry("foo", { version: "VERS_1" }));
  assert.equal(versioned.name, "foo@VERS_1");
  assert.match(versioned.title, /foo@VERS_1/);
  assert.equal(exportRowParts(entry("foo", { version: null })).name, "foo");
  const hostileVersion = exportRowParts(entry("foo", { version: "V‮\n" }));
  assert.ok(!hostileVersion.name.includes("‮") && !hostileVersion.name.includes("\n"));

  const bare = exportRowParts(entry("_abs", { kind: null, section: null }));
  assert.equal(bare.detail, "");
  const dataOnly = exportRowParts(entry("_d", { section: null, kind: "data" }));
  assert.equal(dataOnly.detail, "data");

  // A name and a section are the binary's own text: escaped.
  const hostile = exportRowParts(entry("a‮b\nc", { section: "s‮\n" }));
  assert.ok(!hostile.name.includes("‮") && !hostile.name.includes("\n"));
  assert.ok(!hostile.detail.includes("‮") && !hostile.detail.includes("\n"));
});

test("exports_count_text_says_what_the_list_holds", async () => {
  const { exportsCountText } = await loadApp();

  assert.equal(exportsCountText({ total: null, loading: true }), "Reading the exports…");
  assert.equal(exportsCountText({ total: null }), "");
  assert.equal(exportsCountText({ total: 0 }), "The image has no exports.");
  assert.equal(exportsCountText({ total: 1 }), "1 export");
  assert.equal(exportsCountText({ total: 1234 }), "1,234 exports");
  assert.equal(exportsCountText({ total: 0, filter: "zz" }), "No export matches");
  assert.equal(exportsCountText({ total: 2, filter: "sum" }), "2 match");
});

test("the_imports_panel_has_two_modes_and_only_the_segmented_control_switches", async () => {
  const { IMPORTS_MODES, importsModeLabel } = await loadApp();

  assert.deepEqual([...IMPORTS_MODES], ["imports", "exports"]);
  // Tab is not a switch: it must be free to leave the list, so the
  // control's two buttons are the only way, and they are in the tab order.
  const here = import.meta.dirname;
  const html = readFileSync(join(here, "..", "index.html"), "utf8");
  const buttons = html.match(/<button[^>]*data-imports-mode="[^"]*"[^>]*>/g) ?? [];
  assert.equal(buttons.length, 2);
  for (const button of buttons) {
    assert.match(button, /aria-pressed=/);
    assert.doesNotMatch(button, /tabindex="-1"/);
    assert.doesNotMatch(button, /Tab switches/);
  }
  const app = readFileSync(join(here, "..", "app.js"), "utf8");
  assert.doesNotMatch(app, /nextImportsMode/);
  assert.equal(importsModeLabel("imports"), "Imports");
  assert.equal(importsModeLabel("exports"), "Exports");
});

test("no_new_shortcut_key_is_taken_for_the_exports", async () => {
  const { SHORTCUTS } = await loadApp();

  assert.equal(SHORTCUTS.filter((command) => command.action === "imports").length, 1);
  assert.equal(
    SHORTCUTS.filter(
      (command) => /export/i.test(command.action) && command.action !== "export-function-listing",
    ).length,
    0,
    "the switch is inside the panel",
  );
});

test("the_export_open_action_goes_to_the_address", async () => {
  const { exportOpenAction } = await loadApp();

  assert.equal(exportOpenAction({ address: "0x10" }), "goto");
  assert.equal(exportOpenAction({ address: "0x10", project: true }), "goto", "an export is not a slot");
  assert.equal(exportOpenAction({ address: null }), "none");
});

test("a_default_version_shows_two_at_signs_and_a_hidden_one_shows_one", async () => {
  const { exportsPage, exportRowParts } = await loadApp();

  const page = exportsPage({
    exports: [
      entry("foo", { version: "VERS_1", versionDefault: false }),
      entry("foo", { version: "VERS_2", versionDefault: true }),
      entry("bar", { version: null, versionDefault: true }),
      entry("baz", { version: "V", versionDefault: "yes" }),
    ],
    total: 4,
  });
  assert.deepEqual(
    page.rows.map((row) => row.versionDefault),
    [false, true, false, false],
  );
  assert.equal(exportRowParts(page.rows[0]).name, "foo@VERS_1");
  assert.equal(exportRowParts(page.rows[1]).name, "foo@@VERS_2");
  assert.match(exportRowParts(page.rows[1]).title, /foo@@VERS_2/);
  // No version, no `@`, whatever else the row says.
  assert.equal(exportRowParts(page.rows[2]).name, "bar");
  // An answer of an older server has no field: one `@`, as before.
  assert.equal(exportRowParts(entry("foo", { version: "VERS_1" })).name, "foo@VERS_1");
});
