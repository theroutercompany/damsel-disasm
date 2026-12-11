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
  size: 0x1000,
  fileSize: 0x1000,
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
  const file = { size: 100, entropy: 4.2, sampled: false };

  const answer = sectionsAnswer({ sections: [section("__text")], file });
  assert.equal(answer.sections.length, 1);
  assert.equal(answer.sections[0].name, "__text");
  assert.deepEqual(answer.file, file);

  for (const bad of [
    null,
    "x",
    {},
    { sections: {} },
    { sections: [null], file },
    { sections: [section("a", { address: 4096 })], file },
    { sections: [section("a", { size: "4096" })], file },
    { sections: [section("", {})], file },
  ]) {
    assert.equal(sectionsAnswer(bad), null, JSON.stringify(bad));
  }
  // The whole-file figures may be absent.
  assert.equal(sectionsAnswer({ sections: [section("a")] })?.file, null);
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

  assert.equal(sectionRangeText("0x1000", 0x20), "0x1000–0x1020");
  assert.equal(sectionRangeText("0x1000", 0), "0x1000");
  assert.equal(sectionSizeText(0), "0");
  assert.equal(sectionSizeText(512), "512 B");
  assert.equal(sectionSizeText(0x1800), "6.0 KiB");
  assert.equal(sectionSizeText(3 * 1024 * 1024), "3.0 MiB");
});

test("sections_status_text_counts_sections_and_packed_ones", async () => {
  const { sectionsStatusText } = await loadApp();

  assert.equal(sectionsStatusText(null), "");
  assert.equal(sectionsStatusText({ sections: [], file: null }), "The image has no sections.");
  const two = { sections: [section("a"), section("b", { entropy: 7.9 })], file: null };
  assert.equal(sectionsStatusText(two), "2 sections · 1 likely compressed or encrypted");
  const one = { sections: [section("a")], file: { size: 10, entropy: 2, sampled: false } };
  assert.equal(sectionsStatusText(one), "1 section · file 2.00 bits per byte");
});

test("sections_command_is_on_e_and_needs_an_image", async () => {
  const { SHORTCUTS, commandAvailability } = await loadApp();
  const command = SHORTCUTS.find((entry) => entry.action === "sections");

  assert.ok(command, "the table has a sections command");
  assert.deepEqual(command.match, [{ key: "e" }]);
  assert.equal(commandAvailability(command, { image: false }).available, false);
  assert.equal(commandAvailability(command, { image: true }).available, true);
});
