// The image overview panel (WEB-F37) under `node --test`: the request, the
// answer as the panel holds it, the facts it lists (what is unknown is said
// to be unknown, nothing is made up), the key in the shared command table,
// and the places where the panel is reset. The DOM is built from these in
// app.js.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const loadApp = () => import("../app.js");
const readScript = () => readFile(new URL("../app.js", import.meta.url), "utf8");

// What the route sends for an ELF PIE.
const elfAnswer = () => ({
  format: "ELF",
  architecture: "x86_64",
  fileType: "PIE executable",
  entryPoint: "0x1080",
  imageBase: "0x0",
  buildId: { kind: "GNU build ID", value: "f2f845d3dbdeff9c77efea91c36a2264207cd4c2" },
  installName: null,
  libraries: [
    { name: "libm.so.6", kind: "needed", weak: null },
    { name: "libc.so.6", kind: "needed", weak: null },
  ],
  librariesTruncated: false,
  rpaths: [{ path: "/opt/damsel/lib", kind: "runpath" }],
  interpreter: "/lib64/ld-linux-x86-64.so.2",
  stripped: false,
  symbols: 38,
  counts: { sections: 31, segments: 13, functions: 12, imports: 4, exports: 2 },
  codeSignature: null,
  minimumOs: null,
  sdk: null,
});

// What the route sends for a Mach-O executable.
const machoAnswer = () => ({
  format: "Mach-O",
  architecture: "arm64",
  fileType: "PIE executable",
  entryPoint: "0x1000005b8",
  imageBase: "0x100000000",
  buildId: { kind: "LC_UUID", value: "B49BD322-134C-353F-AAB0-9276B07D4A58" },
  installName: null,
  libraries: [
    { name: "/usr/lib/libSystem.B.dylib", kind: "load", weak: false },
    { name: "/usr/lib/libfoo.dylib", kind: "weak", weak: true },
    { name: "/usr/lib/libbar.dylib", kind: "reexport", weak: false },
  ],
  librariesTruncated: false,
  rpaths: [{ path: "@loader_path/../Frameworks", kind: "rpath" }],
  interpreter: null,
  stripped: true,
  symbols: 4,
  counts: { sections: 8, segments: 5, functions: 3, imports: 6, exports: 2 },
  codeSignature: true,
  minimumOs: { platform: "macOS", version: "13.0" },
  sdk: "26.4",
});

// A format-neutral answer in which the loader gave nothing.
const emptyAnswer = (format) => ({
  format,
  architecture: null,
  fileType: null,
  entryPoint: null,
  imageBase: null,
  buildId: null,
  installName: null,
  libraries: [],
  librariesTruncated: false,
  rpaths: [],
  interpreter: null,
  stripped: null,
  symbols: null,
  counts: { sections: null, segments: null, functions: null, imports: null, exports: null },
  codeSignature: null,
  minimumOs: null,
  sdk: null,
});

const fact = (facts, id) => {
  const found = facts.find((entry) => entry.id === id);
  assert.ok(found, `a fact ${id} in ${facts.map((entry) => entry.id)}`);
  return found;
};

test("overview_request_names_the_image_and_encodes_it", async () => {
  const { overviewRequest } = await loadApp();
  assert.equal(overviewRequest("a1"), "/api/images/a1/overview");
  assert.equal(overviewRequest("a/b?c"), "/api/images/a%2Fb%3Fc/overview");
});

test("overview_answer_keeps_a_good_answer_and_drops_what_is_not_one", async () => {
  const { overviewAnswer } = await loadApp();
  assert.equal(overviewAnswer(null), null);
  assert.equal(overviewAnswer("text"), null);
  assert.equal(overviewAnswer([]), null);
  assert.equal(overviewAnswer({}), null);
  assert.equal(overviewAnswer({ format: 3 }), null);
  const kept = overviewAnswer(elfAnswer());
  assert.equal(kept.format, "ELF");
  assert.equal(kept.libraries.length, 2);
  // A field of the wrong kind is unknown, not an error and not a guess.
  const bad = overviewAnswer({
    ...elfAnswer(),
    entryPoint: 4224,
    imageBase: "not an address",
    stripped: "yes",
    symbols: -1,
    libraries: "libc",
    rpaths: [{ kind: "runpath" }, 7, { path: "/ok", kind: "runpath" }],
    counts: { sections: "31", segments: 1.5, functions: null, imports: 4, exports: 2 },
  });
  assert.equal(bad.entryPoint, null);
  assert.equal(bad.imageBase, null);
  assert.equal(bad.stripped, null);
  assert.equal(bad.symbols, null);
  assert.deepEqual(bad.libraries, []);
  assert.deepEqual(bad.rpaths, [{ path: "/ok", kind: "runpath" }]);
  assert.deepEqual(bad.counts, {
    sections: null,
    segments: null,
    functions: null,
    imports: 4,
    exports: 2,
  });
});

test("elf_facts_list_what_the_route_says_and_the_entry_goes_to_its_address", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const facts = overviewFacts(overviewAnswer(elfAnswer()));
  assert.equal(fact(facts, "format").text, "ELF");
  assert.equal(fact(facts, "architecture").text, "x86_64");
  assert.equal(fact(facts, "fileType").text, "PIE executable");
  assert.equal(fact(facts, "entryPoint").text, "0x1080");
  assert.equal(fact(facts, "entryPoint").address, "0x1080");
  assert.equal(fact(facts, "imageBase").text, "0x0");
  // The image base is not a place to go to.
  assert.equal(fact(facts, "imageBase").address, null);
  const build = fact(facts, "buildId");
  assert.equal(build.label, "Build ID");
  assert.equal(build.text, "f2f845d3dbdeff9c77efea91c36a2264207cd4c2");
  assert.deepEqual(fact(facts, "libraries").items, ["libm.so.6", "libc.so.6"]);
  assert.equal(fact(facts, "libraries").text, "2");
  assert.deepEqual(fact(facts, "rpaths").items, ["/opt/damsel/lib (runpath)"]);
  assert.equal(fact(facts, "interpreter").text, "/lib64/ld-linux-x86-64.so.2");
  assert.equal(fact(facts, "stripped").text, "no");
  assert.equal(fact(facts, "symbols").text, "38");
  assert.equal(fact(facts, "sections").text, "31");
  assert.equal(fact(facts, "segments").text, "13");
  assert.equal(fact(facts, "functions").text, "12");
  assert.equal(fact(facts, "imports").text, "4");
  assert.equal(fact(facts, "exports").text, "2");
  // What only a Mach-O says is not asked of an ELF.
  for (const id of ["codeSignature", "minimumOs", "sdk"]) {
    assert.equal(
      facts.some((entry) => entry.id === id),
      false,
      id,
    );
  }
});

test("macho_facts_mark_weak_and_reexported_libraries_and_say_the_versions", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const facts = overviewFacts(overviewAnswer(machoAnswer()));
  assert.equal(fact(facts, "format").text, "Mach-O");
  const build = fact(facts, "buildId");
  assert.equal(build.label, "UUID");
  assert.equal(build.text, "B49BD322-134C-353F-AAB0-9276B07D4A58");
  assert.deepEqual(fact(facts, "libraries").items, [
    "/usr/lib/libSystem.B.dylib",
    "/usr/lib/libfoo.dylib (weak)",
    "/usr/lib/libbar.dylib (re-exported)",
  ]);
  assert.equal(fact(facts, "libraries").text, "3");
  assert.deepEqual(fact(facts, "rpaths").items, ["@loader_path/../Frameworks"]);
  assert.equal(fact(facts, "stripped").text, "yes");
  assert.equal(fact(facts, "codeSignature").text, "present");
  assert.equal(fact(facts, "minimumOs").text, "macOS 13.0");
  assert.equal(fact(facts, "sdk").text, "26.4");
  // An executable's interpreter is an ELF fact.
  assert.equal(
    facts.some((entry) => entry.id === "interpreter"),
    false,
  );
  const unsigned = overviewFacts(overviewAnswer({ ...machoAnswer(), codeSignature: false }));
  assert.equal(fact(unsigned, "codeSignature").text, "absent");
});

test("what_the_loader_cannot_give_is_shown_as_unknown_and_nothing_is_made_up", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  for (const format of ["ELF", "Mach-O"]) {
    const facts = overviewFacts(overviewAnswer(emptyAnswer(format)));
    for (const id of [
      "architecture",
      "fileType",
      "entryPoint",
      "imageBase",
      "buildId",
      "stripped",
      "symbols",
      "sections",
      "segments",
      "functions",
      "imports",
      "exports",
    ]) {
      const entry = fact(facts, id);
      assert.equal(entry.text, "unknown", `${format} ${id}`);
      assert.equal(entry.unknown, true, `${format} ${id}`);
      assert.equal(entry.address, null, `${format} ${id}`);
    }
    // No libraries is a list with nothing in it, not an unknown.
    assert.deepEqual(fact(facts, "libraries").items, []);
    assert.equal(fact(facts, "libraries").text, "none");
  }
  const macho = overviewFacts(overviewAnswer(emptyAnswer("Mach-O")));
  for (const id of ["codeSignature", "minimumOs", "sdk"]) {
    assert.equal(fact(macho, id).text, "unknown", id);
  }
  // An ELF with no PT_INTERP has none; one whose text could not be read does not say.
  const none = overviewFacts(overviewAnswer(emptyAnswer("ELF")));
  assert.equal(fact(none, "interpreter").text, "none");
  const unread = overviewFacts(overviewAnswer({ ...emptyAnswer("ELF"), interpreter: "" }));
  assert.equal(fact(unread, "interpreter").text, "unknown");
  assert.equal(fact(unread, "interpreter").unknown, true);
});

test("a_cut_list_of_libraries_says_it_was_cut", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const answer = overviewAnswer({
    ...machoAnswer(),
    librariesTruncated: true,
  });
  const libraries = fact(overviewFacts(answer), "libraries");
  assert.match(libraries.text, /3\+|more|cut/i);
});

test("an_empty_list_that_is_incomplete_is_not_shown_as_none", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const answer = overviewAnswer({
    ...machoAnswer(),
    libraries: [],
    librariesTruncated: true,
    rpaths: [],
    rpathsTruncated: true,
  });
  const facts = overviewFacts(answer);
  for (const id of ["libraries", "rpaths"]) {
    const row = fact(facts, id);
    assert.notEqual(row.text, "none", `${id}: an incomplete empty list is not "none"`);
    assert.match(row.text, /unknown|incomplete/i, id);
  }
  const complete = overviewFacts(
    overviewAnswer({ ...machoAnswer(), libraries: [], rpaths: [] }),
  );
  assert.equal(fact(complete, "libraries").text, "none");
  assert.equal(fact(complete, "rpaths").text, "none");
});

test("names_from_the_binary_are_shown_with_their_hidden_characters_written_out", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const answer = overviewAnswer({
    ...elfAnswer(),
    libraries: [{ name: "lib\u0007‮evil.so", kind: "needed", weak: null }],
    rpaths: [{ path: "/tmp/<img src=x onerror=1>\n", kind: "rpath" }],
    interpreter: "/lib/ld\u0000.so",
  });
  const facts = overviewFacts(answer);
  const [library] = fact(facts, "libraries").items;
  assert.doesNotMatch(library, /[\u0007‮]/);
  assert.match(library, /\\u\{7\}/);
  assert.match(library, /\\u\{202e\}/);
  const [rpath] = fact(facts, "rpaths").items;
  assert.doesNotMatch(rpath, /\n/);
  assert.match(rpath, /\\n/);
  assert.doesNotMatch(fact(facts, "interpreter").text, /\u0000/);
});

test("the_overview_key_is_o_and_is_in_the_one_command_table", async () => {
  const { SHORTCUTS, shortcutAction, shortcutKeys } = await loadApp();
  const command = SHORTCUTS.find((entry) => entry.action === "overview");
  assert.ok(command, "the table has the overview command");
  assert.deepEqual(shortcutKeys(command), ["o"]);
  // No other command starts on `o`.
  assert.equal(SHORTCUTS.filter((entry) => entry.match[0].key === "o").length, 1);
  assert.deepEqual(shortcutAction("o"), { action: "overview", prefix: null });
  assert.deepEqual(shortcutAction("O"), { action: "overview", prefix: null });
  assert.deepEqual(shortcutAction("o", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("o", { ctrl: true }), { action: null, prefix: null });
  assert.match(command.title, /overview/i);
  assert.ok(command.title.length <= 40);
  assert.match(command.description, /format|architecture|library|libraries/i);
  // It needs an image, as the panels of the image do.
  const ready = { image: true, rows: false, project: "none", references: false, target: false };
  const bare = { image: false, rows: false, project: "none", references: false, target: false };
  assert.equal(command.available(ready), null);
  assert.equal(typeof command.available(bare), "string");
});

// The functions of the panel, found in the script by name.
const bodyOf = (script, name) => {
  const start = script.indexOf(`function ${name}(`);
  assert.ok(start >= 0, `app.js has ${name}`);
  const next = script.indexOf("\nfunction ", start + 1);
  const nextAsync = script.indexOf("\nasync function ", start + 1);
  const ends = [next, nextAsync].filter((at) => at > 0);
  return script.slice(start, Math.min(...ends));
};

test("the_panel_is_reset_where_the_image_changes", async () => {
  const script = await readScript();
  for (const name of ["forgetImage", "adoptImage"]) {
    assert.match(bodyOf(script, name), /forgetOverview\(\)/, name);
  }
  // restorePlace forgets it on both of its paths (a newer launch, and its own).
  const restore = script.slice(script.indexOf("async function restorePlace("));
  const body = restore.slice(0, restore.indexOf("\n}\n"));
  assert.equal((body.match(/forgetOverview\(\)/g) ?? []).length, 2);
  // The panel gives way to the others, and they to it.
  for (const name of [
    "toggleStrings",
    "toggleFunctions",
    "toggleFindBytes",
    "toggleImports",
    "toggleSections",
  ]) {
    assert.match(bodyOf(script, name), /closeOverview\(\)/, name);
  }
  assert.match(bodyOf(script, "toggleOverview"), /closeSections\(\)/);
  // Escape closes it like the other panels.
  assert.match(script, /escapeInOverview\(\)/);
});

test("the_panel_asks_with_an_abortable_request_and_writes_text_only", async () => {
  const script = await readScript();
  assert.match(bodyOf(script, "readOverview"), /AbortController/);
  assert.match(bodyOf(script, "abortOverviewRequest"), /\.abort\(\)/);
  assert.match(bodyOf(script, "forgetOverview"), /abortOverviewRequest\(\)/);
  for (const name of [
    "overviewFacts",
    "overviewRow",
    "renderOverview",
    "readOverview",
    "toggleOverview",
    "closeOverview",
    "forgetOverview",
  ]) {
    assert.doesNotMatch(
      bodyOf(script, name),
      /innerHTML|insertAdjacentHTML|outerHTML|document\.write/,
      name,
    );
  }
  // The strings of the binary go through the one display helper.
  assert.match(bodyOf(script, "overviewShown"), /stringDisplay\(/);
  assert.match(bodyOf(script, "overviewFacts"), /overviewShown\(/);
  assert.match(bodyOf(script, "overviewStatusText"), /overviewShown\(/);
});

test("the_page_has_the_panel_and_its_button", async () => {
  const html = await readFile(new URL("../index.html", import.meta.url), "utf8");
  for (const id of [
    "overview-button",
    "overview-pane",
    "overview-close",
    "overview-status",
    "overview-message",
    "overview-retry",
    "overview-list",
  ]) {
    assert.match(html, new RegExp(`id="${id}"`), id);
  }
  assert.match(html, /title="[^"]*\(o\)"/);
});

// A crafted Mach-O: 1000 dylib names and 1000 rpaths of 4096 hidden bytes
// froze the page for seconds on `o`.
const hugeAnswer = () => ({
  ...machoAnswer(),
  libraries: Array.from({ length: 1000 }, () => ({
    name: "\u0001".repeat(4096),
    kind: "load",
    weak: false,
  })),
  librariesTruncated: true,
  rpaths: Array.from({ length: 1000 }, () => ({ path: "\u0001".repeat(4096), kind: "rpath" })),
  rpathsTruncated: true,
});

test("a_huge_answer_is_cut_per_item_and_per_list_before_it_is_shown", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const started = performance.now();
  const facts = overviewFacts(overviewAnswer(hugeAnswer()));
  const took = performance.now() - started;
  for (const id of ["libraries", "rpaths"]) {
    const { items, more } = fact(facts, id);
    assert.ok(items.length <= 200, `${id}: ${items.length} items`);
    assert.equal(items.length + more, 1000, `${id}: the rest is counted`);
    for (const item of items) {
      // 256 characters of the file, each at most `\u{10ffff}` once written out.
      assert.ok(item.length <= 256 * 10 + 1, `${id}: an item of ${item.length} characters`);
      assert.match(item, /…/);
    }
  }
  assert.ok(took < 1000, `built in ${took} ms`);
});

test("the_list_row_says_how_many_more_there_are", async () => {
  const script = await readScript();
  assert.match(bodyOf(script, "overviewRow"), /more/);
  const { overviewAnswer, overviewFacts } = await loadApp();
  const small = fact(overviewFacts(overviewAnswer(machoAnswer())), "libraries");
  assert.equal(small.more, 0);
});

test("an_unchanged_answer_is_not_built_again", async () => {
  const { overviewNeedsRender } = await loadApp();
  const answer = { format: "ELF" };
  const shown = { answer, failure: "", loading: false };
  assert.equal(overviewNeedsRender(null, { answer, failure: "", loading: false }), true);
  assert.equal(overviewNeedsRender(shown, { answer, failure: "", loading: false }), false);
  assert.equal(overviewNeedsRender(shown, { answer: { ...answer }, failure: "", loading: false }), true);
  assert.equal(overviewNeedsRender(shown, { answer, failure: "", loading: true }), true);
  assert.equal(overviewNeedsRender(shown, { answer, failure: "no", loading: false }), true);
});

test("the_status_line_writes_out_the_hidden_characters_of_the_format_and_architecture", async () => {
  const { overviewAnswer, overviewStatusText } = await loadApp();
  const answer = overviewAnswer({ ...elfAnswer(), format: "ELF\u0007‮", architecture: "x86\n64" });
  const text = overviewStatusText(answer);
  assert.doesNotMatch(text, /[\u0007‮\n]/);
  assert.match(text, /\\u\{7\}/);
  assert.equal(overviewStatusText(overviewAnswer(elfAnswer())), "ELF · x86_64");
  assert.equal(overviewStatusText(null), "");
});

test("the_format_and_architecture_rows_write_out_hidden_characters_too", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  const facts = overviewFacts(overviewAnswer({ ...elfAnswer(), format: "ELF\u0007" }));
  assert.doesNotMatch(fact(facts, "format").text, /\u0007/);
});

test("a_library_kind_that_is_a_property_of_object_is_no_mark", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  for (const kind of ["constructor", "__proto__", "toString", "hasOwnProperty"]) {
    const answer = overviewAnswer({
      ...elfAnswer(),
      libraries: [{ name: "libx.so", kind, weak: null }],
    });
    const [item] = fact(overviewFacts(answer), "libraries").items;
    assert.equal(item, "libx.so", kind);
  }
  const [marked] = fact(
    overviewFacts(overviewAnswer({ ...machoAnswer(), libraries: [{ name: "/a", kind: "reexport", weak: false }] })),
    "libraries",
  ).items;
  assert.equal(marked, "/a (re-exported)");
});

test("the_symbols_row_says_what_the_count_is", async () => {
  const { overviewAnswer, overviewFacts } = await loadApp();
  assert.equal(fact(overviewFacts(overviewAnswer(elfAnswer())), "symbols").label, "Symbols kept");
});
