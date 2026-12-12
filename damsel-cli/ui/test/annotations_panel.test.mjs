// The pure parts of the annotations panel (WEB-F39) of app.js under
// `node --test`: the request, the page the route answers, the row text, the
// count line, the export, the keys and the wiring of the panel in the page.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

// The names the panel exports; a name that is missing fails the test with it.
const loadApp = async () =>
  new Proxy(await import("../app.js"), {
    get(app, name) {
      if (name === "then" || typeof name === "symbol") {
        return app[name];
      }
      assert.ok(name in app, `app.js exports ${String(name)}`);
      return app[name];
    },
  });
const appSource = () => readFileSync(join(import.meta.dirname, "..", "app.js"), "utf8");
const pageSource = () => readFileSync(join(import.meta.dirname, "..", "index.html"), "utf8");

const entry = (kind, value, extra = {}) => ({
  object: "function:0x1000004b8",
  address: "0x1000004b8",
  kind,
  value,
  actor: "ui",
  deletable: true,
  functionAddress: "0x1000004b8",
  functionName: kind === "rename" ? value : "_main",
  symbolName: "_main",
  ...extra,
});

test("annotations_request_asks_for_a_page_with_the_filter_and_the_kind", async () => {
  const { annotationsRequest, ANNOTATIONS_PAGE } = await loadApp();

  assert.equal(ANNOTATIONS_PAGE, 100);
  assert.equal(annotationsRequest("7"), "/api/images/7/annotations?limit=100&offset=0");
  assert.equal(
    annotationsRequest("a b", { filter: "x&y=1", kind: "comment", offset: 200, limit: 50 }),
    "/api/images/a%20b/annotations?limit=50&offset=200&q=x%26y%3D1&kind=comment",
  );
  // What the route would refuse is not sent.
  assert.equal(
    annotationsRequest("7", { kind: "bogus", offset: -5, limit: 100000 }),
    "/api/images/7/annotations?limit=1000&offset=0",
  );
  assert.equal(
    annotationsRequest("7", { kind: "all", offset: Number.NaN, limit: 0 }),
    "/api/images/7/annotations?limit=1&offset=0",
  );
});

test("annotations_page_takes_the_answer_of_the_route", async () => {
  const { annotationsPage } = await loadApp();

  const page = annotationsPage({
    annotations: [
      entry("rename", "entry"),
      entry("comment", "parses the arguments"),
      entry("tag", "seen", { deletable: false }),
      // Not usable: no text, a kind the page does not know, a bad shape.
      entry("comment", ""),
      entry("bogus", "x"),
      null,
      "text",
      // An object that is no address has none to go to.
      entry("comment", "on a section", { object: "section:x", address: null, functionAddress: null }),
    ],
    total: 12,
    offset: 4,
    limit: 100,
  });
  assert.equal(page.total, 12);
  assert.equal(page.next, null);
  assert.deepEqual(
    page.rows.map((row) => [row.kind, row.value, row.address, row.deletable]),
    [
      ["rename", "entry", "0x1000004b8", true],
      ["comment", "parses the arguments", "0x1000004b8", true],
      ["tag", "seen", "0x1000004b8", false],
      ["comment", "on a section", null, true],
    ],
  );
  assert.equal(page.rows[0].functionName, "entry");
  assert.equal(page.rows[0].symbolName, "_main");

  for (const bad of [null, "x", {}, { annotations: {}, total: 1 }, { annotations: [], total: -1 }, { annotations: [] }]) {
    assert.equal(annotationsPage(bad), null, JSON.stringify(bad));
  }
  // An address that is no "0x.." text is none.
  const odd = annotationsPage({ annotations: [entry("comment", "c", { address: "main" })], total: 1 });
  assert.equal(odd.rows[0].address, null);
});

test("annotation_row_text_escapes_what_hides_or_reorders_text", async () => {
  const { annotationRowParts } = await loadApp();

  const parts = annotationRowParts(entry("rename", "ent‮ry\u0007", { symbolName: "_ma​in" }));
  assert.equal(parts.kind, "rename");
  assert.equal(parts.address, "0x1000004b8");
  assert.equal(parts.text, "ent\\u{202e}ry\\u{7}");
  assert.equal(parts.function, "ent\\u{202e}ry\\u{7}");
  assert.ok(!/[‮\u0007​]/.test(parts.title), parts.title);

  // A comment keeps its line breaks as escapes: a row is one line.
  const comment = annotationRowParts(entry("comment", "one\ntwo\tthree"));
  assert.equal(comment.text, "one\\ntwo\\tthree");
  assert.equal(comment.function, "_main");

  // A function without a name is named by its address, as the listing does.
  const unnamed = annotationRowParts(
    entry("comment", "c", { functionName: null, symbolName: null }),
  );
  assert.equal(unnamed.function, "sub_1000004b8");
  // No address, no function.
  const none = annotationRowParts(
    entry("comment", "c", { address: null, functionAddress: null, functionName: null, symbolName: null }),
  );
  assert.equal(none.address, "");
  assert.equal(none.function, "");
});

test("annotations_count_line_says_what_the_list_holds", async () => {
  const { annotationsCountText } = await loadApp();

  assert.equal(annotationsCountText({ loading: true }), "Reading the annotations…");
  assert.equal(annotationsCountText({}), "");
  assert.equal(annotationsCountText({ total: 1 }), "1 annotation");
  assert.equal(annotationsCountText({ total: 1234 }), "1,234 annotations");
  assert.match(annotationsCountText({ total: 0 }), /no renames or comments/i);
  assert.match(annotationsCountText({ total: 0 }), /n/);
  assert.equal(annotationsCountText({ total: 0, filter: "zz" }), "No annotation matches");
  assert.equal(annotationsCountText({ total: 0, kind: "comment" }), "No annotation matches");
  assert.equal(annotationsCountText({ total: 3, filter: "a" }), "3 match");
  assert.equal(annotationsCountText({ total: 3, kind: "rename" }), "3 match");
});

test("annotations_need_a_project_and_say_how_to_open_one", async () => {
  const { annotationsNeedText } = await loadApp();

  assert.equal(annotationsNeedText({ project: { name: "p" }, shown: true }), null);
  const none = annotationsNeedText({ project: null, shown: false });
  assert.match(none, /need a project/i);
  assert.match(none, /damsel ui --project/);
  assert.match(none, /analyze/);
  const other = annotationsNeedText({ project: { name: "demo" }, shown: false });
  assert.match(other, /demo/);
  assert.match(other, /another file/i);
});

test("annotation_body_is_what_the_existing_routes_take", async () => {
  const { annotationBody } = await loadApp();

  assert.deepEqual(annotationBody(entry("comment", "text")), {
    function: "0x1000004b8",
    kind: "comment",
    value: "text",
  });
  // The function that holds the note is named by its own address.
  assert.deepEqual(annotationBody(entry("rename", "n", { address: "0x1000004BC" })), {
    function: "0x1000004bc",
    kind: "rename",
    value: "n",
  });
  assert.equal(annotationBody(entry("comment", "c", { address: null })), null);
});

test("annotations_export_is_markdown_and_json", async () => {
  const { annotationsMarkdown, annotationsJson, annotationsExportName } = await loadApp();
  const rows = [
    entry("rename", "entry"),
    entry("comment", "a | b\nsecond *line* <b>x</b>", { address: "0x1000004c0", functionAddress: "0x1000004c0" }),
    entry("comment", "no address", { address: null, functionAddress: null, functionName: null }),
  ];

  const markdown = annotationsMarkdown(rows, { project: "demo" });
  const lines = markdown.split("\n");
  assert.equal(lines[0], "# Annotations of demo");
  assert.ok(markdown.includes("3 annotations"));
  const table = lines.filter((line) => line.startsWith("|"));
  assert.equal(table.length, 2 + rows.length);
  assert.equal(table[0], "| Kind | Address | Function | Text |");
  assert.match(table[2], /^\| rename \| 0x1000004b8 \| entry \| entry \|$/);
  // A cell cannot break the table or write markup.
  assert.ok(table[3].includes("a \\| b\\\\nsecond"), table[3]);
  assert.ok(!table[3].includes("<b>"), table[3]);
  assert.ok(!table[3].includes("*line*"), table[3]);
  for (const line of table) {
    assert.equal(line.replace(/\\\|/g, "").split("|").length, 6, line);
  }

  const json = JSON.parse(annotationsJson(rows, { project: "demo" }));
  assert.equal(json.project, "demo");
  assert.equal(json.count, 3);
  assert.deepEqual(json.annotations[1], {
    kind: "comment",
    address: "0x1000004c0",
    function: "_main",
    functionAddress: "0x1000004c0",
    text: "a | b\nsecond *line* <b>x</b>",
    actor: "ui",
  });
  assert.equal(json.annotations[2].address, null);

  assert.equal(annotationsExportName("demo", "md"), "demo-annotations.md");
  assert.equal(annotationsExportName("a/b:c d", "json"), "a-b-c-d-annotations.json");
  assert.equal(annotationsExportName("", "json"), "annotations.json");
});

test("annotations_keys_move_open_and_delete", async () => {
  const { annotationsKeyAction } = await loadApp();

  assert.deepEqual(annotationsKeyAction("ArrowDown"), { move: 1 });
  assert.deepEqual(annotationsKeyAction("ArrowUp"), { move: -1 });
  assert.deepEqual(annotationsKeyAction("PageDown"), { move: "page-down" });
  assert.deepEqual(annotationsKeyAction("PageUp"), { move: "page-up" });
  assert.deepEqual(annotationsKeyAction("Home"), { move: "first" });
  assert.deepEqual(annotationsKeyAction("End"), { move: "last" });
  assert.deepEqual(annotationsKeyAction("Enter"), { act: "open" });
  assert.deepEqual(annotationsKeyAction("Delete"), { act: "delete" });
  assert.deepEqual(annotationsKeyAction("Backspace"), { act: "delete" });
  assert.equal(annotationsKeyAction("a"), null);
  assert.equal(annotationsKeyAction("Delete", { ctrl: true }), null);
  assert.equal(annotationsKeyAction("Enter", { alt: true }), null);
});

test("annotations_have_their_own_key_in_the_one_shortcut_table", async () => {
  const { SHORTCUTS, shortcutAction, commandAvailability } = await loadApp();

  const command = SHORTCUTS.find((entry) => entry.action === "annotations");
  assert.ok(command, "the table has the annotations");
  assert.deepEqual(command.match, [{ key: "t" }]);
  assert.match(command.title, /annotations/i);
  assert.match(command.description, /rename/i);
  assert.match(command.description, /comment/i);
  assert.match(command.description, /project/i);
  // `t` is no one else's key.
  const sharing = SHORTCUTS.filter((entry) => entry.match[0].key === "t");
  assert.deepEqual(sharing.map((entry) => entry.action), ["annotations"]);
  assert.deepEqual(shortcutAction("t"), { action: "annotations", prefix: null });
  assert.deepEqual(shortcutAction("T"), { action: "annotations", prefix: null });
  assert.deepEqual(shortcutAction("t", { typing: true }), { action: null, prefix: null });
  // The panel needs a file; without a project it opens and says so itself.
  const bare = { image: false, rows: false, project: "none", target: false, references: false };
  assert.match(commandAvailability(command, bare).reason, /binary/i);
  assert.equal(commandAvailability(command, { ...bare, image: true }).available, true);
  assert.equal(commandAvailability(command, { ...bare, image: true, project: "ready" }).available, true);
});

test("annotations_panel_is_wired_into_the_page_like_the_other_panels", () => {
  const app = appSource();
  const page = pageSource();

  for (const id of [
    "annotations-button",
    "annotations-pane",
    "annotations-close",
    "annotations-filter",
    "annotations-kind",
    "annotations-status",
    "annotations-message",
    "annotations-list",
    "annotations-export-md",
    "annotations-export-json",
    "annotations-hint",
  ]) {
    assert.ok(page.includes(`id="${id}"`), `${id} is in the page`);
    assert.ok(app.includes(`"${id}"`), `${id} is read by the script`);
  }
  assert.match(page, /id="annotations-pane"[^>]*\bhidden\b/);

  const body = (name) => {
    const start = app.indexOf(`function ${name}(`);
    assert.ok(start >= 0, `${name} exists`);
    const next = app.indexOf("\n}\n", start);
    return app.slice(start, next);
  };
  // The panel resets with the file and the project of the page ...
  for (const name of ["forgetImage", "adoptImage", "restorePlace"]) {
    assert.ok(body(name).includes("forgetAnnotations()"), `${name} forgets the annotations`);
  }
  // ... closes the other panels and is closed by them ...
  for (const name of [
    "toggleAnnotations",
    "toggleOverview",
    "toggleFindBytes",
    "toggleFindInstructions",
    "toggleSections",
    "toggleImports",
    "toggleStrings",
    "toggleFunctions",
  ]) {
    const text = body(name);
    if (name === "toggleAnnotations") {
      for (const other of [
        "closeOverview",
        "closeFindBytes",
        "closeFindInstructions",
        "closeSections",
        "closeImports",
        "closeStrings",
        "closeFunctions",
      ]) {
        assert.ok(text.includes(`${other}()`), `the annotations close ${other}`);
      }
    } else {
      assert.ok(text.includes("closeAnnotations()"), `${name} closes the annotations`);
    }
  }
  // ... Esc closes it, requests can be given up, and no markup is built.
  assert.ok(body("cancelLayers").includes("escapeInAnnotations()"));
  assert.ok(app.includes("new AbortController()"));
  const panel = app.slice(app.indexOf("// --- The annotations panel (WEB-F39)"));
  assert.ok(panel.length > 1000, "the panel's code is in one marked block");
  const block = panel.slice(0, panel.indexOf("// --- ", 10) > 0 ? panel.indexOf("// --- ", 10) : undefined);
  assert.ok(!/innerHTML|insertAdjacentHTML|outerHTML/.test(block), "no markup is written");
  assert.ok(block.includes("textContent"));
});
