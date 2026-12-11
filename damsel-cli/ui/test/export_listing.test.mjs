// Exporting the listing of a function as text or Markdown (#510) under
// `node --test`: the pure parts. The page builds its chords, its palette
// command and its download from them.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const row = (address, bytes, rendered, extra = {}) => ({
  address,
  size: bytes.length / 2,
  opcode: 0,
  rendered,
  bytes,
  labels: [],
  ...extra,
});

const MAIN = [
  row("0x100000460", "ff8300d1", "sub sp, sp, #0x20", { labels: ["_main"] }),
  row("0x100000464", "fd7b01a9", "stp fp, lr, [sp, #0x10]"),
  row("0x100000468", "c0035fd6", "ret"),
];

const header = { file: "a.out", architecture: "arm64", name: "_main" };

test("text_listing_has_a_header_labels_and_aligned_columns", async () => {
  const { formatListing } = await loadApp();
  const result = formatListing({ ...header, rows: MAIN });
  assert.equal(result.ok, true);
  assert.equal(result.count, 3);
  assert.deepEqual(result.text.split("\n"), [
    "; file: a.out",
    "; architecture: arm64",
    "; function: _main (3 instructions)",
    "",
    "_main:",
    "0x100000460  ff8300d1  sub sp, sp, #0x20",
    "0x100000464  fd7b01a9  stp fp, lr, [sp, #0x10]",
    "0x100000468  c0035fd6  ret",
    "",
  ]);
});

test("bytes_of_different_lengths_keep_the_instruction_column_aligned", async () => {
  const { formatListing } = await loadApp();
  const rows = [
    row("0x1000", "55", "push rbp", { labels: ["_f"] }),
    row("0x1001", "4889e5", "mov rbp, rsp"),
    row("0x1004", "c3", "ret"),
  ];
  const lines = formatListing({ ...header, architecture: "x86_64", name: "_f", rows }).text.split("\n");
  const body = lines.filter((line) => line.startsWith("0x"));
  assert.deepEqual(body, [
    "0x1000  55      push rbp",
    "0x1001  4889e5  mov rbp, rsp",
    "0x1004  c3      ret",
  ]);
});

test("a_row_without_bytes_still_lines_up", async () => {
  const { formatListing } = await loadApp();
  const rows = [row("0x10", "", "nop", { size: 4 }), row("0x14", "c0035fd6", "ret")];
  const body = formatListing({ ...header, rows }).text.split("\n").filter((l) => l.startsWith("0x"));
  assert.deepEqual(body, ["0x10  --        nop", "0x14  c0035fd6  ret"]);
});

test("labels_renames_comments_and_tags_come_from_the_notes", async () => {
  const { formatListing } = await loadApp();
  const notes = new Map([
    [
      "0x100000460",
      { rename: "entry", comments: ["first line\nsecond line", "another"], tags: ["hot"] },
    ],
  ]);
  const lines = formatListing({
    ...header,
    rows: MAIN,
    notes,
    functionStarts: new Set(["0x100000460"]),
  }).text.split("\n");
  const at = lines.indexOf("entry:");
  assert.ok(at > 0, "the rename is the label");
  assert.deepEqual(lines.slice(at - 0, at + 7), [
    "entry:",
    "; was: _main",
    "; first line",
    "; second line",
    "; another",
    "; tag: hot",
    "0x100000460  ff8300d1  sub sp, sp, #0x20",
  ]);
});

test("control_characters_in_names_and_comments_are_escaped", async () => {
  const { formatListing } = await loadApp();
  const rows = [
    row("0x10", "c0035fd6", "ret\u001b[31m", { labels: ["evil\u0007\nname", "‮gnp"] }),
  ];
  const notes = new Map([["0x10", { rename: null, comments: ["tab\there\u0000end"], tags: [] }]]);
  const result = formatListing({ file: "a\u001b.out", architecture: "arm64", name: "x\ry", rows, notes });
  assert.equal(result.ok, true);
  // Nothing but the line breaks of the listing and no raw control byte.
  assert.doesNotMatch(result.text, /[\u0000-\u0009\u000b-\u001f\u007f‮]/);
  assert.match(result.text, /evil\\u\{7\}\\nname:/);
  assert.match(result.text, /\\u\{202e\}gnp:/);
  assert.match(result.text, /; tab\\there\\u\{0\}end/);
  assert.match(result.text, /ret\\u\{1b\}\[31m/);
  assert.match(result.text, /; file: a\\u\{1b\}\.out/);
  assert.match(result.text, /; function: x\\ry/);
});

test("markdown_is_a_fenced_block_that_backticks_cannot_close", async () => {
  const { formatListing } = await loadApp();
  const plain = formatListing({ ...header, rows: MAIN, format: "markdown" }).text.split("\n");
  assert.equal(plain[0], "```asm");
  assert.equal(plain[plain.length - 1], "```");
  assert.ok(plain.includes("0x100000468  c0035fd6  ret"));

  const rows = [row("0x10", "c0035fd6", "ret ``` `x` ````", { labels: ["a`b```c"] })];
  const lines = formatListing({ ...header, rows, format: "markdown" }).text.split("\n");
  const fence = lines[0].match(/^`+/)[0];
  assert.ok(fence.length >= 5, "longer than the longest run of backticks inside");
  assert.equal(lines[0], `${fence}asm`);
  assert.equal(lines[lines.length - 1], fence);
  for (const inner of lines.slice(1, -1)) {
    assert.ok(!inner.includes(fence), "no inner line closes the block");
  }
});

test("text_is_the_default_and_an_unknown_format_is_text", async () => {
  const { formatListing } = await loadApp();
  const a = formatListing({ ...header, rows: MAIN });
  assert.equal(formatListing({ ...header, rows: MAIN, format: "text" }).text, a.text);
  assert.equal(formatListing({ ...header, rows: MAIN, format: "nonsense" }).text, a.text);
});

test("a_listing_above_the_bound_is_refused_with_a_message", async () => {
  const { formatListing, LISTING_LIMIT } = await loadApp();
  assert.equal(LISTING_LIMIT, 20000);
  const make = (count) =>
    Array.from({ length: count }, (_, at) => row(`0x${(0x1000 + at * 4).toString(16)}`, "c0035fd6", "ret"));
  const fine = formatListing({ ...header, rows: make(LISTING_LIMIT) });
  assert.equal(fine.ok, true);
  assert.equal(fine.count, LISTING_LIMIT);
  const over = formatListing({ ...header, rows: make(LISTING_LIMIT + 1) });
  assert.equal(over.ok, false);
  assert.equal("text" in over, false);
  assert.match(over.message, /20,000/);
  assert.match(over.message, /_main/);
});

test("nothing_to_export_is_said", async () => {
  const { formatListing } = await loadApp();
  for (const rows of [[], null, undefined]) {
    const result = formatListing({ ...header, rows });
    assert.equal(result.ok, false);
    assert.match(result.message, /nothing|no instructions/i);
  }
});

test("file_name_is_file_dash_function_with_unsafe_characters_replaced", async () => {
  const { listingFileName } = await loadApp();
  assert.equal(listingFileName("arm64-symbolized", "_main"), "arm64-symbolized-_main.s");
  assert.equal(listingFileName("a b/c", "std::foo<int>"), "a_b_c-std__foo_int_.s");
  assert.equal(listingFileName("..\\x:y", "?*|\"\u0000z"), "_x_y-_____z.s");
  assert.equal(listingFileName("", ""), "listing.s");
  assert.equal(listingFileName("a.out", ""), "a.out.s");
  const long = listingFileName("f".repeat(300), "g".repeat(300));
  assert.ok(long.length <= 120 && long.endsWith(".s"));
});

const rowsOf = (...addresses) => addresses.map((address) => row(address, "c0035fd6", "ret"));

test("the_extent_of_a_function_runs_to_the_next_function_of_the_project", async () => {
  const { listingExtent } = await loadApp();
  const instructions = rowsOf("0x100", "0x104", "0x108", "0x10c");
  instructions[0].labels = ["_a"];
  instructions[2].labels = ["_b"];
  const functions = [
    { address: "0x100", name: "_a" },
    { address: "0x108", name: "_b" },
  ];
  assert.deepEqual(listingExtent(instructions, 1, [], functions, new Map()), {
    name: "_a",
    start: "0x100",
    end: "0x108",
    capOnly: false,
  });
  // The last function has no end the page knows.
  assert.deepEqual(listingExtent(instructions, 3, [], functions, new Map()), {
    name: "_b",
    start: "0x108",
    end: null,
    capOnly: false,
  });
});

test("without_a_project_the_extent_runs_to_the_next_label", async () => {
  const { listingExtent } = await loadApp();
  const instructions = rowsOf("0x100", "0x104", "0x108", "0x10c");
  instructions[0].labels = ["_a"];
  instructions[2].labels = ["_b"];
  assert.deepEqual(listingExtent(instructions, 1, [], null, new Map()), {
    name: "_a",
    start: "0x100",
    end: "0x108",
    capOnly: false,
  });
  assert.deepEqual(listingExtent(instructions, 3, [], null, new Map()), {
    name: "_b",
    start: "0x108",
    end: null,
    capOnly: false,
  });
});

test("a_row_in_no_function_has_no_extent", async () => {
  const { listingExtent } = await loadApp();
  assert.equal(listingExtent(rowsOf("0x100"), 0, [], null, new Map()), null);
  assert.equal(listingExtent([], 0, [], null, new Map()), null);
  assert.equal(listingExtent(null, 0, [], null, new Map()), null);
});

test("trimming_keeps_the_rows_from_the_start_up_to_the_end", async () => {
  const { trimListing } = await loadApp();
  const rows = rowsOf("0x100", "0x104", "0x108", "0x10c");
  assert.deepEqual(
    trimListing(rows, "0x100", "0x108").map((r) => r.address),
    ["0x100", "0x104"],
  );
  assert.deepEqual(
    trimListing(rows, "0x104", null).map((r) => r.address),
    ["0x104", "0x108", "0x10c"],
  );
  // Without an end the next label ends the function.
  rows[2].labels = ["_next"];
  assert.deepEqual(
    trimListing(rows, "0x100", null).map((r) => r.address),
    ["0x100", "0x104"],
  );
  assert.deepEqual(trimListing([], "0x100", null), []);
});

test("the_end_of_the_section_ends_a_function_that_nothing_else_ends", async () => {
  const { listingExtent } = await loadApp();
  const instructions = rowsOf("0x100", "0x104", "0x108");
  instructions[0].labels = ["_a"];
  const sections = [{ name: "__TEXT:__text", address: "0x100", size: "0x8" }];
  assert.deepEqual(listingExtent(instructions, 1, sections, null, new Map()), {
    name: "_a",
    start: "0x100",
    end: "0x108",
    capOnly: true,
  });
  // A label that comes earlier still wins.
  instructions[1].labels = ["_b"];
  assert.equal(listingExtent(instructions, 0, sections, null, new Map()).end, "0x104");
});

test("a_section_end_is_only_a_cap_when_no_label_or_function_ends_the_function", async () => {
  const { listingExtent, trimListing } = await loadApp();
  // The window ends inside the function: no later label is loaded.
  const instructions = rowsOf("0x100", "0x104");
  instructions[0].labels = ["_a"];
  const sections = [{ name: ".text", address: "0x100", size: "0x10000" }];
  const extent = listingExtent(instructions, 1, sections, null, new Map());
  assert.equal(extent.end, "0x10100");
  assert.equal(extent.capOnly, true);
  // With a project the next function (or the section end) is the known end.
  const project = listingExtent(instructions, 1, sections, [{ address: "0x100", name: "_a" }], new Map());
  assert.equal(project.capOnly, false);
  // Rows fetched later: a label before the cap still ends the function.
  const fetched = rowsOf("0x100", "0x104", "0x108", "0x10c");
  fetched[0].labels = ["_a"];
  fetched[2].labels = ["_b"];
  assert.deepEqual(
    trimListing(fetched, "0x100", "0x10100", true).map((r) => r.address),
    ["0x100", "0x104"],
  );
  // A known end is not cut by a label inside the function.
  assert.deepEqual(
    trimListing(fetched, "0x100", "0x10c", false).map((r) => r.address),
    ["0x100", "0x104", "0x108"],
  );
});

test("a_file_name_has_no_leading_dots", async () => {
  const { listingFileName } = await loadApp();
  assert.equal(listingFileName(".bashrc", "main"), "bashrc-main.s");
  assert.equal(listingFileName("...", "main"), "main.s");
  assert.equal(listingFileName("...", "..."), "listing.s");
  assert.equal(listingFileName("a.out", ".x"), "a.out-x.s");
});

test("an_export_is_current_only_for_the_image_it_started_on", async () => {
  const { exportIsCurrent } = await loadApp();
  const started = { imageId: "img-1", fileName: "a", architecture: "arm64" };
  assert.equal(exportIsCurrent(started, { imageId: "img-1" }), true);
  assert.equal(exportIsCurrent(started, { imageId: "img-2" }), false);
  assert.equal(exportIsCurrent(started, { imageId: null }), false);
  assert.equal(exportIsCurrent({ imageId: null }, { imageId: null }), false);
});
