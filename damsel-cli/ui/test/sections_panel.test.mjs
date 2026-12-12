// The sections panel of the image (#527) under `node --test`: a table over
// the sections route. These are its pure parts; the DOM is built from them
// in app.js.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const section = (name, extra = {}) => ({
  name,
  segment: "__TEXT",
  address: "0x100000000",
  size: "0x1000",
  fileSize: "0x1000",
  fileBacked: "file",
  note: null,
  read: true,
  write: false,
  execute: true,
  entropy: 5.5,
  sampled: false,
  ...extra,
});

test("sections_request_names_the_image_route", async () => {
  const { sectionsRequest } = await loadApp();

  assert.equal(sectionsRequest("7"), "/api/images/7/sections");
  assert.equal(sectionsRequest("a b/c"), "/api/images/a%20b%2Fc/sections");
});

test("sections_answer_is_checked_and_kept_as_the_server_sent_it", async () => {
  const { sectionsAnswer } = await loadApp();
  const file = { size: "0x64", entropy: 4.2, sampled: false };

  const answer = sectionsAnswer({ sections: [section("__text")], file });
  assert.equal(answer.sections.length, 1);
  assert.equal(answer.sections[0].name, "__text");
  assert.deepEqual(answer.file, { size: 100n, entropy: 4.2, sampled: false });
  assert.equal(answer.sections[0].size, 0x1000n);
  assert.equal(answer.sections[0].fileBacked, "file");
  assert.equal(answer.skipped, 0);

  // What is not an answer at all.
  for (const bad of [null, "x", {}, { sections: {} }]) {
    assert.equal(sectionsAnswer(bad), null, JSON.stringify(bad));
  }
  // A bad row is skipped and counted; the others are kept.
  for (const badRow of [
    null,
    section("a", { address: 4096 }),
    section("a", { size: "4096" }),
    section("a", { size: 4096 }),
    section("a", { size: "0x" }),
    section("a", { size: "0x10000000000000000" }),
    section("a", { fileSize: -1 }),
    section("", {}),
  ]) {
    const kept = sectionsAnswer({ sections: [section("one"), badRow, section("two")], file });
    assert.deepEqual(
      kept.sections.map((entry) => entry.name),
      ["one", "two"],
      JSON.stringify(badRow),
    );
    assert.equal(kept.skipped, 1);
  }
  // The whole-file figures may be absent.
  assert.equal(sectionsAnswer({ sections: [section("a")] })?.file, null);
});

test("a_size_past_two_to_the_53_is_kept_exactly_and_does_not_blank_the_panel", async () => {
  const { sectionsAnswer, sectionSizeText, sectionRangeText } = await loadApp();

  const huge = "0x1000000000000001";
  const answer = sectionsAnswer({
    sections: [section("big", { size: huge, fileSize: "0x0", fileBacked: "unreadable" }), section("ok")],
    file: { size: huge, entropy: null, sampled: false },
  });
  assert.equal(answer.sections.length, 2);
  assert.equal(answer.sections[0].size, 0x1000000000000001n);
  assert.equal(answer.file.size, 0x1000000000000001n);
  assert.equal(sectionSizeText(0x1000000000000001n), "1.0 EiB");
  assert.equal(sectionRangeText("0x1000", 0x1000000000000001n), "0x1000–0x1000000000001001");
});

test("a_section_says_how_its_bytes_are_backed", async () => {
  const { sectionsAnswer, sectionBackingText } = await loadApp();

  const answer = sectionsAnswer({
    sections: [
      section("a"),
      section("b", { fileBacked: "zero-fill", fileSize: "0x0", entropy: null }),
      section("c", { fileBacked: "unreadable", fileSize: "0x0", entropy: null }),
      section("d", { fileBacked: "something new" }),
      section("e", { note: "read-only after relocation" }),
    ],
  });
  assert.deepEqual(
    answer.sections.map((entry) => entry.fileBacked),
    ["file", "zero-fill", "unreadable", "file", "file"],
  );
  assert.equal(answer.sections[4].note, "read-only after relocation");
  assert.equal(sectionBackingText(answer.sections[0]), "4.0 KiB in file");
  assert.equal(sectionBackingText(answer.sections[1]), "zero-fill, no file bytes");
  assert.equal(sectionBackingText(answer.sections[2]), "bytes not readable from the file");
  assert.notEqual(sectionBackingText(answer.sections[1]), sectionBackingText(answer.sections[2]));
});

test("section_flags_read_rwx_with_a_dash_for_each_missing_one", async () => {
  const { sectionFlags } = await loadApp();

  assert.equal(sectionFlags({ read: true, write: false, execute: true }), "r-x");
  assert.equal(sectionFlags({ read: true, write: true, execute: false }), "rw-");
  assert.equal(sectionFlags({ read: false, write: false, execute: false }), "---");
  assert.equal(sectionFlags({ read: true, write: true, execute: true }), "rwx");
  // Where the image does not say, a question mark, not a guess.
  assert.equal(sectionFlags({ read: true, write: null, execute: true }), "r?x");
});

test("entropy_is_marked_packed_above_seven_point_two", async () => {
  const { entropyLevel, ENTROPY_PACKED } = await loadApp();

  assert.equal(ENTROPY_PACKED, 7.2);
  assert.equal(entropyLevel(null), "none");
  assert.equal(entropyLevel(0), "low");
  assert.equal(entropyLevel(7.2), "normal", "the limit itself is not over it");
  assert.equal(entropyLevel(7.2001), "packed");
  assert.equal(entropyLevel(8), "packed");
  assert.equal(entropyLevel(5.9), "normal");
});

test("entropy_text_is_a_number_or_a_dash_and_a_sample_says_so", async () => {
  const { entropyText, entropyFraction } = await loadApp();

  assert.equal(entropyText(null, false), "—");
  assert.equal(entropyText(0, false), "0.00");
  assert.equal(entropyText(7.31234, false), "7.31");
  assert.equal(entropyText(7.31234, true), "~7.31");

  assert.equal(entropyFraction(null), 0);
  assert.equal(entropyFraction(4), 0.5);
  assert.equal(entropyFraction(8), 1);
  assert.equal(entropyFraction(9), 1, "a bar never overflows");
  assert.equal(entropyFraction(-1), 0);
});

test("section_range_and_size_texts", async () => {
  const { sectionRangeText, sectionSizeText } = await loadApp();

  assert.equal(sectionRangeText("0x1000", 0x20n), "0x1000–0x1020");
  assert.equal(sectionRangeText("0x1000", 0n), "0x1000");
  assert.equal(sectionSizeText(0n), "0");
  assert.equal(sectionSizeText(512n), "512 B");
  assert.equal(sectionSizeText(0x1800n), "6.0 KiB");
  assert.equal(sectionSizeText(3n * 1024n * 1024n), "3.0 MiB");
});

test("sections_status_text_counts_sections_and_packed_ones", async () => {
  const { sectionsStatusText } = await loadApp();

  assert.equal(sectionsStatusText(null), "");
  assert.equal(sectionsStatusText({ sections: [], file: null }), "The image has no sections.");
  const two = { sections: [section("a"), section("b", { entropy: 7.9 })], file: null };
  assert.equal(sectionsStatusText(two), "2 sections · 1 likely compressed or encrypted");
  const one = { sections: [section("a")], file: { size: 10n, entropy: 2, sampled: false } };
  assert.equal(sectionsStatusText(one), "1 section · file 2.00 bits per byte");
});

test("skipped_rows_are_counted_in_the_status_line", async () => {
  const { sectionsStatusText } = await loadApp();

  const answer = { sections: [section("a")], file: null, skipped: 2 };
  assert.equal(sectionsStatusText(answer), "1 section · 2 rows not shown");
  assert.equal(sectionsStatusText({ sections: [], file: null, skipped: 1 }), "No section could be shown · 1 row not shown");
});

test("sections_command_is_on_e_and_needs_an_image", async () => {
  const { SHORTCUTS, commandAvailability } = await loadApp();
  const command = SHORTCUTS.find((entry) => entry.action === "sections");

  assert.ok(command, "the table has a sections command");
  assert.deepEqual(command.match, [{ key: "e" }]);
  assert.equal(commandAvailability(command, { image: false }).available, false);
  assert.equal(commandAvailability(command, { image: true }).available, true);
});
