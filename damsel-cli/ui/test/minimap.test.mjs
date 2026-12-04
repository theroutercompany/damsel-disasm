// The minimap of app.js under `node --test`: the strip beside the listing
// that shows the section of the cursor from the coverage route. Only the
// pure helpers are tested here (the page draws them); the browser checks
// are in the change's notes.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

// A section of 100 bytes cut into 8 buckets, as the route answers it:
// `bucket_bytes` is ceil(100 / 8) = 13, so there are ceil(100 / 13) = 8
// buckets, the last one 9 bytes wide.
const SECTION = { name: ".text", start: 0x1000, end: 0x1064 };
function payload(overrides = {}) {
  const count = 8;
  const width = 13;
  const buckets = Array.from({ length: count }, (_, index) => ({
    start: `0x${(SECTION.start + index * width).toString(16)}`,
    end: `0x${Math.min(SECTION.start + (index + 1) * width, SECTION.end).toString(16)}`,
    functions: 0,
    function_bytes: 0,
    estimated_bytes: 0,
    xref_targets: 0,
    strings: 0,
  }));
  return {
    section: {
      name: SECTION.name,
      start: "0x1000",
      end: "0x1064",
      functions: 0,
      function_bytes: 0,
      estimated_bytes: 0,
      xref_targets: 0,
      strings: 0,
    },
    bucket_bytes: width,
    buckets,
    ...overrides,
  };
}

// A window with a history of its own, as far as the navigator reads it.
function fakeWindow() {
  const entries = [{ state: null, hash: "" }];
  let index = 0;
  const win = {
    location: { pathname: "/", search: "", hash: "" },
    addEventListener() {},
    history: {
      get state() {
        return entries[index].state;
      },
      pushState: (state, _title, url) => {
        entries.splice(index + 1);
        entries.push({ state, hash: url.slice(url.indexOf("#")) });
        index += 1;
        win.location.hash = entries[index].hash;
      },
      replaceState: (state, _title, url) => {
        const at = url.indexOf("#");
        entries[index] = { state, hash: at === -1 ? "" : url.slice(at) };
        win.location.hash = entries[index].hash;
      },
      back: () => {},
      forward: () => {},
    },
  };
  return { win, entries };
}

async function layoutOf(overrides) {
  const { minimapAnswer, minimapLayout } = await loadApp();
  const answer = minimapAnswer(payload(overrides));
  return { answer, layout: minimapLayout(answer) };
}

test("minimap_bucket_count_follows_the_height", async () => {
  const { minimapBucketCount, MINIMAP_PIXELS_PER_BUCKET, MINIMAP_MAX_BUCKETS } = await loadApp();

  // One bucket for each N pixels, from 1 to the route's most.
  assert.equal(MINIMAP_MAX_BUCKETS, 4096);
  assert.ok(MINIMAP_PIXELS_PER_BUCKET >= 2 && MINIMAP_PIXELS_PER_BUCKET <= 8);
  const per = MINIMAP_PIXELS_PER_BUCKET;
  assert.equal(minimapBucketCount(per * 100), 100);
  assert.equal(minimapBucketCount(per * 100 + per - 1), 100);
  assert.equal(minimapBucketCount(per * 150), 150);
  // A strip too short for one bucket still asks for one.
  assert.equal(minimapBucketCount(1), 1);
  assert.equal(minimapBucketCount(per - 1), 1);
  // A very tall strip is held to the route's bound.
  assert.equal(minimapBucketCount(per * 4096), 4096);
  assert.equal(minimapBucketCount(per * 4097), 4096);
  assert.equal(minimapBucketCount(1e9), 4096);
  // No usable height (hidden, not laid out, not a number): no request.
  for (const height of [0, -5, NaN, Infinity, null, undefined, "600"]) {
    assert.equal(minimapBucketCount(height), null, String(height));
  }
});

test("minimap_request_names_the_section_and_the_count", async () => {
  const { minimapUrl } = await loadApp();

  assert.equal(
    minimapUrl("/p/a b.damsel", ".text", 175),
    "/api/projects/%2Fp%2Fa%20b.damsel/coverage?section=.text&buckets=175",
  );
  // A name is escaped: a colon, a space, an ampersand or a hash cannot cut it.
  assert.equal(
    minimapUrl("p", "__TEXT:__text", 8),
    "/api/projects/p/coverage?section=__TEXT%3A__text&buckets=8",
  );
  assert.match(minimapUrl("p", "a&b#c d", 8), /section=a%26b%23c%20d&buckets=8$/);
  // Without a section: the list of sections.
  assert.equal(minimapUrl("p", null, null), "/api/projects/p/coverage");
});

test("minimap_answer_is_read_and_checked", async () => {
  const { minimapAnswer, minimapSections } = await loadApp();

  const answer = minimapAnswer(payload());
  assert.equal(answer.name, ".text");
  assert.equal(answer.start, 0x1000n);
  assert.equal(answer.end, 0x1064n);
  assert.equal(answer.bucketBytes, 13n);
  assert.equal(answer.buckets.length, 8);
  assert.deepEqual(answer.buckets[7], {
    start: 0x1000n + 91n,
    end: 0x1064n,
    functions: 0,
    functionBytes: 0,
    estimatedBytes: 0,
    xrefTargets: 0,
    strings: 0,
  });
  // An address above 2^53 stays exact.
  const high = payload();
  high.section.start = "0xffffffff80000001";
  high.section.end = "0xffffffff80000065";
  high.buckets = [
    {
      start: "0xffffffff80000001",
      end: "0xffffffff80000065",
      functions: 1,
      function_bytes: 100,
      estimated_bytes: 0,
      xref_targets: 0,
      strings: 0,
    },
  ];
  high.bucket_bytes = 100;
  assert.equal(minimapAnswer(high).start, 0xffffffff80000001n);

  // A section with no bytes has no buckets: a valid answer.
  const empty = minimapAnswer(payload({ bucket_bytes: 0, buckets: [] }));
  assert.equal(empty.buckets.length, 0);
  // Anything the page cannot use is no answer.
  for (const bad of [
    null,
    "text",
    {},
    { section: null, buckets: [] },
    payload({ bucket_bytes: -1 }),
    payload({ bucket_bytes: "13" }),
    payload({ buckets: "none" }),
    payload({ buckets: [{ start: "0x1", end: "0x0" }] }),
    payload({ buckets: Array.from({ length: 4097 }, () => payload().buckets[0]) }),
  ]) {
    assert.equal(minimapAnswer(bad), null, JSON.stringify(bad)?.slice(0, 60));
  }

  // The list of sections: name and range, bad entries left out.
  const list = minimapSections({
    sections: [
      { name: ".text", start: "0x1000", end: "0x1064" },
      { name: ".bss", start: "0x2000", end: "0x2000" },
      { name: 7, start: "0x1", end: "0x2" },
      { name: ".odd", start: "nope", end: "0x2" },
      null,
    ],
  });
  assert.deepEqual(list, [
    { name: ".text", start: 0x1000n, end: 0x1064n },
    { name: ".bss", start: 0x2000n, end: 0x2000n },
  ]);
  assert.deepEqual(minimapSections(null), []);
});

test("minimap_address_to_bucket_and_back_at_the_edges", async () => {
  const { layout } = await layoutOf();
  const { minimapBucketOf, minimapBucketStart, minimapBucketEnd, minimapAddressAt, minimapPixelOf } =
    await loadApp();

  assert.deepEqual(
    { start: layout.start, end: layout.end, bucketBytes: layout.bucketBytes, count: layout.count },
    { start: 0x1000n, end: 0x1064n, bucketBytes: 13n, count: 8 },
  );
  // The first and last byte of the section, and the bytes next to them.
  assert.equal(minimapBucketOf(layout, 0x1000n), 0);
  assert.equal(minimapBucketOf(layout, 0x1063n), 7);
  assert.equal(minimapBucketOf(layout, 0xfffn), null);
  assert.equal(minimapBucketOf(layout, 0x1064n), null);
  // The edges between buckets: the last byte of one, the first of the next.
  assert.equal(minimapBucketOf(layout, 0x100cn), 0);
  assert.equal(minimapBucketOf(layout, 0x100dn), 1);
  assert.equal(minimapBucketOf(layout, 0x1000n + 90n), 6);
  assert.equal(minimapBucketOf(layout, 0x1000n + 91n), 7);
  // Addresses as the page holds them, text or number.
  assert.equal(minimapBucketOf(layout, "0x100d"), 1);
  assert.equal(minimapBucketOf(layout, 0x100d), 1);
  assert.equal(minimapBucketOf(layout, "junk"), null);
  assert.equal(minimapBucketOf(layout, null), null);

  // The buckets tile the section; the last is shorter.
  assert.equal(minimapBucketStart(layout, 0), 0x1000n);
  assert.equal(minimapBucketEnd(layout, 0), 0x100dn);
  assert.equal(minimapBucketStart(layout, 7), 0x105bn);
  assert.equal(minimapBucketEnd(layout, 7), 0x1064n);
  assert.equal(minimapBucketStart(layout, 8), null);
  assert.equal(minimapBucketStart(layout, -1), null);
  for (let index = 0; index + 1 < layout.count; index += 1) {
    assert.equal(minimapBucketEnd(layout, index), minimapBucketStart(layout, index + 1));
  }
  // Every address of the section is in the bucket whose range holds it.
  for (let address = 0x1000n; address < 0x1064n; address += 1n) {
    const index = minimapBucketOf(layout, address);
    assert.ok(minimapBucketStart(layout, index) <= address, `start of ${address}`);
    assert.ok(address < minimapBucketEnd(layout, index), `end of ${address}`);
  }

  // A pixel of a strip of `height` pixels is an address: the first row is
  // the first byte, the last row is inside the section, never past its end.
  const height = 200;
  assert.equal(minimapAddressAt(layout, 0, height), "0x1000");
  assert.equal(minimapAddressAt(layout, height - 1, height), "0x1063");
  assert.equal(minimapAddressAt(layout, -3, height), "0x1000");
  assert.equal(minimapAddressAt(layout, height + 40, height), "0x1063");
  assert.equal(minimapAddressAt(layout, 0.9, height), "0x1000");
  assert.equal(minimapAddressAt(layout, NaN, height), null);
  assert.equal(minimapAddressAt(layout, 10, 0), null);
  // The pixel that a bucket starts on goes back to that bucket, and the
  // row before it to the bucket before: the click lands inside the bucket
  // that was drawn there.
  for (const height of [8, 100, 200, 333, 4000]) {
    for (let index = 0; index < layout.count; index += 1) {
      const from = minimapPixelOf(layout, minimapBucketStart(layout, index), height);
      const to = minimapPixelOf(layout, minimapBucketEnd(layout, index), height);
      assert.ok(from <= to, `bucket ${index} at ${height}`);
      for (const row of [from, Math.max(from, to - 1)]) {
        if (row < to) {
          assert.equal(
            minimapBucketOf(layout, minimapAddressAt(layout, row, height)),
            index,
            `row ${row} of ${height}`,
          );
        }
      }
    }
  }
  assert.equal(minimapPixelOf(layout, 0x1000n, 200), 0);
  assert.equal(minimapPixelOf(layout, 0x1064n, 200), 200);
  assert.equal(minimapPixelOf(layout, 0xfffn, 200), null);

  // A section with no bytes has no layout.
  assert.equal((await layoutOf({ bucket_bytes: 0, buckets: [] })).layout, null);

  // A section above 2^53 keeps its pixels exact.
  const { minimapLayout } = await loadApp();
  const big = minimapLayout({
    name: "x",
    start: 0xffffffff80000000n,
    end: 0xffffffff80000000n + 4096n,
    bucketBytes: 1024n,
    buckets: Array.from({ length: 4 }, () => ({})),
  });
  assert.equal(minimapAddressAt(big, 150, 300), "0xffffffff80000800");
  assert.equal(minimapAddressAt(big, 299, 300), "0xffffffff80000ff2");
});

test("minimap_shade_classes_for_known_estimated_and_empty_buckets", async () => {
  const { minimapShade } = await loadApp();
  const bucket = (functionBytes, estimatedBytes) => ({ functionBytes, estimatedBytes });

  // No function covers it: empty, nothing to draw.
  assert.deepEqual(minimapShade(bucket(0, 0), 100n), { kind: "empty", known: 0, estimated: 0 });
  // Bytes of stored bounds or symbol sizes only: known.
  assert.deepEqual(minimapShade(bucket(100, 0), 100n), { kind: "known", known: 1, estimated: 0 });
  assert.deepEqual(minimapShade(bucket(50, 0), 100n), { kind: "known", known: 0.5, estimated: 0 });
  // Bytes that rest on the next function start alone: estimated.
  assert.deepEqual(minimapShade(bucket(40, 40), 100n), {
    kind: "estimated",
    known: 0,
    estimated: 0.4,
  });
  // A mix keeps both parts, and the kind is the larger part's.
  assert.deepEqual(minimapShade(bucket(100, 25), 100n), {
    kind: "known",
    known: 0.75,
    estimated: 0.25,
  });
  assert.equal(minimapShade(bucket(100, 60), 100n).kind, "estimated");
  assert.equal(minimapShade(bucket(100, 50), 100n).kind, "estimated");
  assert.equal(minimapShade(bucket(100, 49), 100n).kind, "known");
  // Numbers the route could not give: never past the bucket, never negative.
  assert.deepEqual(minimapShade(bucket(500, 0), 100n), { kind: "known", known: 1, estimated: 0 });
  assert.deepEqual(minimapShade(bucket(100, 900), 100n), {
    kind: "estimated",
    known: 0,
    estimated: 1,
  });
  assert.equal(minimapShade(bucket(10, 0), 0n).kind, "empty");
  assert.equal(minimapShade(null, 100n).kind, "empty");
  // The three kinds are told apart by the kind, not only by a number.
  const kinds = [bucket(0, 0), bucket(10, 0), bucket(10, 10)].map(
    (entry) => minimapShade(entry, 100n).kind,
  );
  assert.equal(new Set(kinds).size, 3);
});

test("minimap_marks_for_the_window_cursor_and_bookmarks", async () => {
  const { layout } = await layoutOf();
  const { minimapMarks } = await loadApp();
  const height = 200;
  const marks = (input) => minimapMarks({ layout, height, ...input });

  // The cursor is one row; the window spans its rows; bookmarks are rows.
  const all = marks({
    window: { from: "0x1000", to: "0x1032" },
    cursor: "0x1019",
    bookmarks: ["0x1000", "0x1063", "0x1019"],
  });
  assert.deepEqual(all.cursor, 50);
  assert.deepEqual(all.window, { top: 0, bottom: 100 });
  assert.deepEqual(all.bookmarks, [0, 50, 198]);

  // Nothing of the section: no mark.
  assert.deepEqual(marks({ window: null, cursor: null, bookmarks: [] }), {
    window: null,
    cursor: null,
    bookmarks: [],
  });
  const away = marks({
    window: { from: "0x9000", to: "0x9100" },
    cursor: "0x9000",
    bookmarks: ["0x9000", "0xfff", "0x1064"],
  });
  assert.deepEqual(away, { window: null, cursor: null, bookmarks: [] });
  // A window that reaches over an end of the section is cut to it.
  assert.deepEqual(marks({ window: { from: "0xf00", to: "0x1010" }, cursor: null }).window, {
    top: 0,
    bottom: 32,
  });
  assert.deepEqual(marks({ window: { from: "0x1050", to: "0x2000" }, cursor: null }).window, {
    top: 160,
    bottom: 200,
  });
  // A window over the whole section covers the strip.
  assert.deepEqual(marks({ window: { from: "0x0", to: "0xffff" }, cursor: null }).window, {
    top: 0,
    bottom: 200,
  });
  // A window of one row is still a mark of one pixel at least.
  const thin = marks({ window: { from: "0x1030", to: "0x1030" }, cursor: null }).window;
  assert.ok(thin.bottom - thin.top >= 1);
  // Two bookmarks on one row are one mark; the order is top down.
  assert.deepEqual(marks({ height: 50, bookmarks: ["0x1062", "0x1063", "0x1000"] }).bookmarks, [
    0, 49,
  ]);
  // Garbage is no mark.
  assert.deepEqual(marks({ cursor: "n/a", bookmarks: ["junk", null] }).bookmarks, []);
  assert.equal(marks({ cursor: "n/a" }).cursor, null);
  // No layout, no marks.
  assert.deepEqual(minimapMarks({ layout: null, height, cursor: "0x1000", bookmarks: ["0x1000"] }), {
    window: null,
    cursor: null,
    bookmarks: [],
  });
});

test("minimap_window_is_the_rows_in_view", async () => {
  const { minimapVisibleRange } = await loadApp();
  // 100 rows of 20 pixels from y = 300; the viewport shows y 0..700.
  const rectOf = (index) => ({ top: 300 + index * 20, bottom: 320 + index * 20 });
  assert.deepEqual(minimapVisibleRange(100, rectOf, { top: 0, bottom: 700 }), {
    first: 0,
    last: 19,
  });
  // Scrolled: the rows above are above the viewport.
  const scrolled = (index) => ({ top: rectOf(index).top - 900, bottom: rectOf(index).bottom - 900 });
  assert.deepEqual(minimapVisibleRange(100, scrolled, { top: 0, bottom: 700 }), {
    first: 30,
    last: 64,
  });
  // A row cut by the edge counts; a row that only touches it does not.
  assert.deepEqual(minimapVisibleRange(100, rectOf, { top: 310, bottom: 340 }), {
    first: 0,
    last: 1,
  });
  assert.deepEqual(minimapVisibleRange(100, rectOf, { top: 320, bottom: 340 }), {
    first: 1,
    last: 1,
  });
  // Everything above, everything below, no rows, an empty clip: none.
  assert.equal(minimapVisibleRange(100, rectOf, { top: 5000, bottom: 5600 }), null);
  assert.equal(minimapVisibleRange(100, rectOf, { top: -500, bottom: 100 }), null);
  assert.equal(minimapVisibleRange(0, rectOf, { top: 0, bottom: 700 }), null);
  assert.equal(minimapVisibleRange(100, rectOf, { top: 400, bottom: 400 }), null);
  // Only the rows in view are measured, not all of them.
  let measured = 0;
  const counted = (index) => {
    measured += 1;
    return rectOf(index);
  };
  minimapVisibleRange(5000, counted, { top: 0, bottom: 700 });
  assert.ok(measured < 100, `measured ${measured} rows`);
});

test("minimap_words_for_a_bucket", async () => {
  const { layout, answer } = await layoutOf();
  const { minimapWords } = await loadApp();
  const bucket = {
    ...answer.buckets[2],
    functions: 3,
    functionBytes: 12,
    estimatedBytes: 6,
    xrefTargets: 5,
    strings: 1,
  };

  const text = minimapWords(".text", layout, 2, bucket);
  // Where it is, in the section's name and as addresses.
  assert.match(text, /\.text/);
  assert.match(text, /bucket 3 of 8/i);
  assert.match(text, /0x101a/);
  assert.match(text, /0x1027/);
  assert.match(text, /13 bytes/);
  // What was found, with the numbers.
  assert.match(text, /3 functions start/);
  assert.match(text, /cover 12 of 13 bytes/);
  assert.match(text, /6 of them estimated/);
  assert.match(text, /5 reference targets/);
  assert.match(text, /1 string\b/);
  // The estimate is said, not hinted at by a shade.
  assert.match(text, /estimated/i);

  // Singular and none read as words.
  const quiet = minimapWords(".text", layout, 7, answer.buckets[7]);
  assert.match(quiet, /bucket 8 of 8/i);
  assert.match(quiet, /no function/i);
  assert.match(quiet, /no reference target/i);
  assert.match(quiet, /no string/i);
  assert.doesNotMatch(quiet, /estimated/i);
  const one = minimapWords(".text", layout, 0, {
    ...answer.buckets[0],
    functions: 1,
    xrefTargets: 1,
    strings: 2,
    functionBytes: 13,
  });
  assert.match(one, /1 function starts?\b/);
  assert.match(one, /1 reference target\b/);
  assert.match(one, /2 strings/);
  // A bucket that is not there has no words; a name is plain text.
  assert.equal(minimapWords(".text", layout, 99, bucket), "");
  assert.match(minimapWords("<b>x</b>", layout, 0, answer.buckets[0]), /<b>x<\/b>/);
});

test("minimap_keys_move_by_bucket", async () => {
  const { minimapKeyStep } = await loadApp();

  const step = (key, index, count = 100) => minimapKeyStep(key, index, count);
  assert.deepEqual(step("ArrowDown", 10), { index: 11, go: false });
  assert.deepEqual(step("ArrowUp", 10), { index: 9, go: false });
  assert.deepEqual(step("ArrowRight", 10), { index: 11, go: false });
  assert.deepEqual(step("ArrowLeft", 10), { index: 9, go: false });
  // Paging is a screenful of buckets: more than one, fewer than all.
  const down = step("PageDown", 10).index;
  const up = step("PageUp", 50).index;
  assert.ok(down > 11 && down < 100, `page down to ${down}`);
  assert.ok(up < 49 && up >= 0, `page up to ${up}`);
  assert.equal(down - 10, 50 - up);
  // Home and End go to the first and the last bucket.
  assert.deepEqual(step("Home", 40), { index: 0, go: false });
  assert.deepEqual(step("End", 40), { index: 99, go: false });
  // No wrapping: the edge stays.
  assert.deepEqual(step("ArrowUp", 0), { index: 0, go: false });
  assert.deepEqual(step("ArrowDown", 99), { index: 99, go: false });
  assert.deepEqual(step("PageDown", 98), { index: 99, go: false });
  assert.deepEqual(step("PageUp", 3), { index: 0, go: false });
  // Enter goes to the bucket where it is.
  assert.deepEqual(step("Enter", 17), { index: 17, go: true });
  // A section of few buckets pages by at least one.
  assert.deepEqual(step("PageDown", 0, 3), { index: 1, go: false });
  // Keys the strip does not take, and a probe that is not set yet.
  assert.equal(step("a", 10), null);
  assert.equal(step("Tab", 10), null);
  assert.equal(step(" ", 10), null);
  assert.equal(minimapKeyStep("ArrowDown", 0, 0), null);
  assert.deepEqual(step("ArrowDown", null), { index: 0, go: false });
  assert.deepEqual(step("ArrowUp", null), { index: 99, go: false });
});

test("minimap_section_of_an_address_from_the_list", async () => {
  const { minimapSectionAt, minimapSections } = await loadApp();
  const list = minimapSections({
    sections: [
      { name: ".plt", start: "0x28000", end: "0x283e0" },
      { name: ".text", start: "0x28800", end: "0x1b0039" },
      { name: ".bss", start: "0x2056e0", end: "0x2056e0" },
      { name: ".again", start: "0x28800", end: "0x28900" },
    ],
  });

  assert.equal(minimapSectionAt(list, "0x28000"), ".plt");
  assert.equal(minimapSectionAt(list, "0x283df"), ".plt");
  // The end is outside; the gap between sections holds none.
  assert.equal(minimapSectionAt(list, "0x283e0"), null);
  assert.equal(minimapSectionAt(list, "0x28700"), null);
  // The first section of a range answers.
  assert.equal(minimapSectionAt(list, "0x28800"), ".text");
  assert.equal(minimapSectionAt(list, "0x1b0038"), ".text");
  assert.equal(minimapSectionAt(list, "0x1b0039"), null);
  // A section with no bytes holds nothing.
  assert.equal(minimapSectionAt(list, "0x2056e0"), null);
  assert.equal(minimapSectionAt(list, "junk"), null);
  assert.equal(minimapSectionAt([], "0x1"), null);
  assert.equal(minimapSectionAt(null, "0x1"), null);
});

test("minimap_holds_a_few_answers_by_section_and_count", async () => {
  const { createMinimapCache, minimapCacheKey } = await loadApp();

  // One answer for each project, section and count.
  assert.notEqual(minimapCacheKey("p", ".text", 100), minimapCacheKey("p", ".text", 101));
  assert.notEqual(minimapCacheKey("p", ".text", 100), minimapCacheKey("p", ".data", 100));
  assert.notEqual(minimapCacheKey("p", ".text", 100), minimapCacheKey("q", ".text", 100));
  // A name with the separator in it cannot pass for another key.
  assert.notEqual(minimapCacheKey("p", "a|1", 2), minimapCacheKey("p", "a", "1|2"));

  const cache = createMinimapCache(3);
  assert.equal(cache.get("a"), undefined);
  cache.set("a", 1);
  cache.set("b", 2);
  cache.set("c", 3);
  assert.equal(cache.size, 3);
  // The least recently used answer goes first; a read counts as use.
  assert.equal(cache.get("a"), 1);
  cache.set("d", 4);
  assert.equal(cache.size, 3);
  assert.equal(cache.get("b"), undefined);
  assert.equal(cache.get("a"), 1);
  assert.equal(cache.get("c"), 3);
  assert.equal(cache.get("d"), 4);
  // Setting a key again replaces it without growing.
  cache.set("d", 40);
  assert.equal(cache.size, 3);
  assert.equal(cache.get("d"), 40);
  cache.clear();
  assert.equal(cache.size, 0);
  assert.equal(cache.get("a"), undefined);
  // The bound is real even for a bound of one or a bad one.
  const tiny = createMinimapCache(1);
  tiny.set("a", 1);
  tiny.set("b", 2);
  assert.equal(tiny.size, 1);
  assert.equal(createMinimapCache(0).size, 0);
  const none = createMinimapCache(0);
  none.set("a", 1);
  assert.equal(none.size, 1);
});

test("minimap_answer_of_an_older_request_never_replaces_a_newer_one", async () => {
  const { createMinimapLatest } = await loadApp();

  const latest = createMinimapLatest();
  const first = latest.begin();
  assert.equal(latest.isCurrent(first), true);
  assert.equal(first.signal.aborted, false);
  // A newer request aborts the older one and takes its place.
  const second = latest.begin();
  assert.equal(first.signal.aborted, true);
  assert.equal(latest.isCurrent(first), false);
  assert.equal(latest.isCurrent(second), true);
  assert.equal(second.signal.aborted, false);
  // Cancelling (a file switch, hiding) leaves no request current.
  latest.cancel();
  assert.equal(second.signal.aborted, true);
  assert.equal(latest.isCurrent(second), false);
  assert.equal(latest.isCurrent(null), false);
  // Cancelling with nothing under way is harmless.
  assert.doesNotThrow(() => latest.cancel());
});

test("minimap_drag_makes_one_history_entry", async () => {
  const { createDragHistory, createNavigator } = await loadApp();

  // The ledger of one drag: the first place it lands on is a new entry,
  // every later one replaces that entry.
  let now = 1000;
  const drag = createDragHistory(() => now);
  assert.equal(drag.replacing(), false);
  assert.equal(drag.landed(), false);
  assert.equal(drag.replacing(), true);
  assert.equal(drag.landed(), true);
  assert.equal(drag.landed(), true);
  // A step that found its row in the listing made the entry itself.
  const other = createDragHistory(() => now);
  other.made();
  assert.equal(other.replacing(), true);
  // Released, the drag lives on briefly for the answer still on its way,
  // then it is over, and an unrelated jump is a new entry again.
  drag.release();
  now += 1000;
  assert.equal(drag.expired(), false);
  assert.equal(drag.landed(), true);
  now += 10_000;
  assert.equal(drag.expired(), true);
  assert.equal(drag.landed(), false);
  assert.equal(drag.replacing(), false);
  // A drag that was never released does not expire.
  const held = createDragHistory(() => now);
  now += 1e9;
  assert.equal(held.expired(), false);

  // On the browser history: one entry for the drag, whatever its length.
  const { win, entries } = fakeWindow();
  const places = createNavigator(win, () => {});
  places.visit("0x1000");
  // The drag starts on 0x1000: the first step pushes, the rest replace.
  const walk = createDragHistory(() => now);
  const arrive = (address) => places.visit(address, walk.landed());
  for (const address of ["0x2000", "0x2400", "0x2800", "0x3000"]) {
    arrive(address);
  }
  assert.equal(entries.length, 2);
  assert.equal(places.current(), "0x3000");
  // A replace does not mean a push of the same place twice.
  arrive("0x3000");
  assert.equal(entries.length, 2);
  // Without the flag, `visit` pushes as before.
  places.visit("0x4000");
  assert.equal(entries.length, 3);
  assert.equal(places.current(), "0x4000");
  // A replace on the entry the page was opened with, which has no place
  // yet, is a first visit: it adds no entry.
  const opened = fakeWindow();
  const first = createNavigator(opened.win, () => {});
  first.visit("0x5000", true);
  assert.equal(opened.entries.length, 1);
  assert.equal(first.current(), "0x5000");
});

test("minimap_drag_navigates_a_few_times_a_second", async () => {
  const { createDragStepper } = await loadApp();

  let now = 0;
  const timers = [];
  const sent = [];
  const stepper = createDragStepper({
    gap: 250,
    now: () => now,
    schedule: (run, wait) => {
      const timer = { run, at: now + wait, live: true };
      timers.push(timer);
      return timer;
    },
    cancel: (timer) => {
      timer.live = false;
    },
    go: (address) => sent.push([now, address]),
  });
  const advance = (to) => {
    while (now < to) {
      now += 10;
      for (const timer of timers) {
        if (timer.live && timer.at <= now) {
          timer.live = false;
          timer.run();
        }
      }
    }
  };

  // The press goes at once.
  stepper.move("0x1000");
  assert.deepEqual(sent, [[0, "0x1000"]]);
  // A move every 10 ms for two seconds: a few steps, not two hundred.
  for (let at = 10; at <= 2000; at += 10) {
    advance(at);
    stepper.move(`0x${(0x1000 + at).toString(16)}`);
  }
  assert.ok(sent.length >= 7, `${sent.length} steps`);
  assert.ok(sent.length <= 10, `${sent.length} steps`);
  for (let index = 1; index < sent.length; index += 1) {
    assert.ok(sent[index][0] - sent[index - 1][0] >= 250, "a step at most each 250 ms");
  }
  // The last position is sent when the drag ends, and only once.
  const before = sent.length;
  stepper.end();
  assert.equal(sent.length, before + 1);
  assert.equal(sent[sent.length - 1][1], "0x17d0");
  stepper.end();
  assert.equal(sent.length, before + 1);
  // No timer is left to send a place after the drag.
  advance(now + 2000);
  assert.equal(sent.length, before + 1);
  // A drag that ends on the place already sent sends nothing more.
  const quiet = [];
  const still = createDragStepper({
    gap: 250,
    now: () => now,
    schedule: () => ({}),
    cancel: () => {},
    go: (address) => quiet.push(address),
  });
  still.move("0x1");
  still.end();
  assert.deepEqual(quiet, ["0x1"]);
});

test("minimap_is_remembered_with_the_other_settings", async () => {
  const { DEFAULT_SETTINGS, loadSettings, saveSettings } = await loadApp();

  // Shown unless the reader hid it.
  assert.equal(DEFAULT_SETTINGS.minimap, true);
  const stored = {};
  const storage = {
    getItem: (key) => (key in stored ? stored[key] : null),
    setItem: (key, value) => {
      stored[key] = value;
    },
  };
  saveSettings(storage, { ...DEFAULT_SETTINGS, minimap: false });
  assert.equal(loadSettings(storage).minimap, false);
  saveSettings(storage, { ...DEFAULT_SETTINGS, minimap: true });
  assert.equal(loadSettings(storage).minimap, true);
  // Settings stored before the minimap existed keep working.
  const old = { ...DEFAULT_SETTINGS };
  delete old.minimap;
  stored["damsel-settings"] = JSON.stringify(old);
  assert.equal(loadSettings(storage).minimap, true);
  // A value that is no boolean is not taken.
  for (const bad of ["no", 0, null, []]) {
    stored["damsel-settings"] = JSON.stringify({ minimap: bad });
    assert.equal(loadSettings(storage).minimap, true, JSON.stringify(bad));
  }
});

test("minimap_command_is_one_entry_of_the_table", async () => {
  const { SHORTCUTS, shortcutAction, shortcutKeys, commandAvailability } = await loadApp();

  const command = SHORTCUTS.find((entry) => entry.action === "minimap");
  assert.ok(command, "the table has a minimap command");
  assert.match(command.title, /minimap/i);
  assert.ok(command.title.length <= 40);
  assert.match(command.description, /project/i);
  assert.equal(typeof command.run, "function");
  // A key that no other command and no other state takes.
  assert.deepEqual(shortcutKeys(command), ["m"]);
  assert.equal(
    SHORTCUTS.filter((entry) => entry.match[0].key === "m" && !entry.match[0].alt).length,
    1,
  );
  assert.deepEqual(shortcutAction("m"), { action: "minimap", prefix: null });
  assert.deepEqual(shortcutAction("M"), { action: "minimap", prefix: null });
  // Not while typing, with a modifier, in a dialog or after a first key.
  assert.deepEqual(shortcutAction("m", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("m", { ctrl: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("m", { modal: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("m", { prefix: "c" }), { action: null, prefix: null });
  // Without a project it says why; the palette shows the same words.
  const bare = { image: false, rows: false, project: "none", references: false, target: false };
  const answer = commandAvailability(command, bare);
  assert.equal(answer.available, false);
  assert.match(answer.reason, /--project/);
  const other = { ...bare, image: true, rows: true, project: "other" };
  assert.equal(commandAvailability(command, other).available, false);
  assert.notEqual(commandAvailability(command, other).reason, answer.reason);
  // With a project and a loaded file of it, it can run, with or without a row.
  const ready = { ...bare, image: true, project: "ready" };
  assert.equal(commandAvailability(command, ready).available, true);
});

test("minimap_keys_of_the_page_are_unchanged", async () => {
  const { shortcutAction } = await loadApp();

  const expected = {
    "?": "help",
    g: "goto",
    h: "hex",
    d: "pseudocode",
    "]": "next-function",
    "[": "previous-function",
    " ": "bookmark",
    x: "references",
    s: "strings",
    k: "calls",
    ".": "next-reference",
    ",": "previous-reference",
    n: "rename",
    ";": "comment",
    u: "undo-note",
    "/": "filter",
    Escape: "cancel",
  };
  for (const [key, action] of Object.entries(expected)) {
    assert.deepEqual(shortcutAction(key), { action, prefix: null }, key);
  }
  assert.deepEqual(shortcutAction("ArrowLeft", { alt: true }), { action: "back", prefix: null });
  assert.deepEqual(shortcutAction("ArrowRight", { alt: true }), { action: "forward", prefix: null });
  // The arrow keys that the strip takes are no shortcut of the page.
  for (const key of ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", "Enter"]) {
    assert.deepEqual(shortcutAction(key), { action: null, prefix: null }, key);
  }
});

test("minimap_is_in_the_page_and_built_without_html_strings", async () => {
  const { readFile } = await import("node:fs/promises");
  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  const styles = await readFile(new URL("../styles.css", import.meta.url), "utf8");

  // The strip is in the listing pane, hidden until there is a project, and
  // it can take the focus; the legend is text that the strip points at.
  const listing = page.slice(page.indexOf('data-component="instruction-surface"'));
  assert.match(listing, /id="minimap"[^>]*hidden/s);
  assert.match(listing, /id="minimap-strip"/);
  const strip = /<[^>]*id="minimap-strip"[^>]*>/s.exec(listing)[0];
  assert.match(strip, /role="slider"/);
  assert.match(strip, /tabindex="0"/);
  assert.match(strip, /aria-orientation="vertical"/);
  assert.match(strip, /aria-label="[^"]+"/);
  assert.match(strip, /aria-describedby="minimap-legend"/);
  assert.match(listing, /id="minimap-legend"/);
  assert.match(listing, /id="minimap-tip"/);
  // Two canvases: one for the numbers of the route, one for the marks.
  assert.equal((listing.match(/<canvas/g) ?? []).length, 2);
  assert.match(styles, /\.minimap-strip\b/);
  assert.match(styles, /prefers-color-scheme|data-theme/);

  // Names and numbers of the server are set as text, never as HTML.
  const from = script.indexOf("// --- The minimap.");
  const to = script.indexOf("// --- end of the minimap.");
  assert.ok(from >= 0 && to > from, "app.js marks the minimap block");
  const block = script.slice(from, to);
  assert.doesNotMatch(block, /innerHTML|insertAdjacentHTML|outerHTML/);
  assert.match(block, /textContent/);
  // Why a canvas and not a cell for each bucket.
  assert.match(block, /canvas/i);
  assert.match(block, /4096/);
});

// Where a click or a key lands must be a place that decodes to instructions.
// An address from a pixel is any byte of the bucket; on a fixed-width set
// it can be the middle of an instruction.
test("minimap_landing_is_aligned_on_arm64_and_never_below_the_section", async () => {
  const { minimapSnap } = await loadApp();
  const layout = { start: 0x100000460n, end: 0x100000560n, bucketBytes: 16n, count: 16 };

  for (const architecture of ["arm64", "arm64e"]) {
    const snap = (address) => minimapSnap({ address, layout, architecture, known: [] });
    // The case of the report: one byte past the start.
    assert.equal(snap("0x100000461"), "0x100000460");
    assert.equal(snap("0x100000462"), "0x100000460");
    assert.equal(snap("0x100000463"), "0x100000460");
    assert.equal(snap("0x100000464"), "0x100000464");
    assert.equal(snap("0x10000055f"), "0x10000055c");
    // The start itself stays.
    assert.equal(snap("0x100000460"), "0x100000460");
  }

  // A section that starts off the grid: aligned from its start, so the
  // result never falls below it.
  const odd = { start: 0x1003n, end: 0x1103n, bucketBytes: 16n, count: 16 };
  const snapOdd = (address) => minimapSnap({ address, layout: odd, architecture: "arm64", known: [] });
  assert.equal(snapOdd("0x1004"), "0x1003");
  assert.equal(snapOdd("0x1006"), "0x1003");
  assert.equal(snapOdd("0x1007"), "0x1007");
  assert.equal(snapOdd("0x1009"), "0x1007");
});

test("minimap_landing_keeps_the_raw_address_on_x86_64_and_when_unsure", async () => {
  const { minimapSnap } = await loadApp();
  const layout = { start: 0x401000n, end: 0x401100n, bucketBytes: 16n, count: 16 };

  // No alignment on x86_64: any byte can start an instruction.
  assert.equal(minimapSnap({ address: "0x401013", layout, architecture: "x86_64", known: [] }), "0x401013");
  // An architecture the page does not know, an address outside the section
  // and an address that is none: the address as it came.
  assert.equal(minimapSnap({ address: "0x401013", layout, architecture: null, known: [] }), "0x401013");
  assert.equal(minimapSnap({ address: "0x500001", layout, architecture: "arm64", known: [] }), "0x500001");
  assert.equal(minimapSnap({ address: "0x401013", layout: null, architecture: "arm64", known: [] }), "0x401013");
  assert.equal(minimapSnap({ address: null, layout, architecture: "arm64", known: [] }), null);
});

test("minimap_landing_prefers_a_place_the_page_knows_inside_the_bucket", async () => {
  const { minimapSnap } = await loadApp();
  // Buckets of 32 bytes: the bucket of 0x401013 is 0x401000 up to 0x401020.
  const layout = { start: 0x401000n, end: 0x401200n, bucketBytes: 32n, count: 16 };
  const known = ["0x400ff8", "0x401004", "0x401017", "0x401020", "0x401031"];

  // The nearest known place inside the bucket, on every architecture.
  for (const architecture of ["x86_64", "arm64", "arm64e"]) {
    assert.equal(minimapSnap({ address: "0x401013", layout, architecture, known }), "0x401017", architecture);
    assert.equal(minimapSnap({ address: "0x401006", layout, architecture, known }), "0x401004", architecture);
  }
  // Known places in the next bucket or the one before do not count: x86_64
  // keeps the address and arm64 aligns it.
  const outside = ["0x400ff8", "0x401020", "0x401031"];
  assert.equal(minimapSnap({ address: "0x401013", layout, architecture: "x86_64", known: outside }), "0x401013");
  assert.equal(minimapSnap({ address: "0x401013", layout, architecture: "arm64", known: outside }), "0x401010");
  // Two places the same distance away: the lower one, always the same.
  assert.equal(
    minimapSnap({ address: "0x401010", layout, architecture: "x86_64", known: ["0x401014", "0x40100c"] }),
    "0x40100c",
  );
  // A place the page names badly is skipped.
  assert.equal(
    minimapSnap({ address: "0x401013", layout, architecture: "x86_64", known: ["nonsense", null, "0x401014"] }),
    "0x401014",
  );
});

test("minimap_landing_is_exact_above_2_pow_53", async () => {
  const { minimapSnap } = await loadApp();
  const layout = {
    start: 0xfffffff000001000n,
    end: 0xfffffff000002000n,
    bucketBytes: 16n,
    count: 256,
  };
  const snap = (address, known = [], architecture = "arm64") =>
    minimapSnap({ address, layout, architecture, known });

  assert.equal(snap("0xfffffff000001003"), "0xfffffff000001000");
  assert.equal(snap("0xfffffff000001ffd"), "0xfffffff000001ffc");
  assert.equal(snap("0xfffffff000001013", ["0xfffffff000001018"]), "0xfffffff000001018");
  assert.equal(snap("0xfffffff000001013", [], "x86_64"), "0xfffffff000001013");
  // A place one byte apart is told from the next: Number() would not.
  assert.equal(
    snap("0xfffffff000001011", ["0xfffffff000001010", "0xfffffff000001012"], "x86_64"),
    "0xfffffff000001010",
  );
});
