// The ranked symbol search of app.js under `node --test`: the marked parts
// of a name, the request, the answer, the count line, the keys and the
// debounce with its guard against old answers.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const joined = (parts) => parts.map((part) => part.text).join("");
const marked = (parts) => parts.filter((part) => part.marked).map((part) => part.text);

test("match_parts_split_a_name_by_ranges", async () => {
  const { matchParts } = await loadApp();

  assert.deepEqual(
    matchParts("malloc", [
      [0, 1],
      [2, 3],
      [5, 6],
    ]),
    [
      { text: "m", marked: true },
      { text: "a", marked: false },
      { text: "l", marked: true },
      { text: "lo", marked: false },
      { text: "c", marked: true },
    ],
  );
  // A run of several characters is one part; so is a whole name.
  assert.deepEqual(matchParts("strcpy", [[0, 5]]), [
    { text: "strcp", marked: true },
    { text: "y", marked: false },
  ]);
  assert.deepEqual(matchParts("abc", [[0, 3]]), [{ text: "abc", marked: true }]);
  // Ranges that touch stay one marked part.
  assert.deepEqual(
    matchParts("abcd", [
      [1, 2],
      [2, 3],
    ]),
    [
      { text: "a", marked: false },
      { text: "bc", marked: true },
      { text: "d", marked: false },
    ],
  );
  // No ranges, or none given: the name unmarked. No name: no parts.
  assert.deepEqual(matchParts("abc", []), [{ text: "abc", marked: false }]);
  assert.deepEqual(matchParts("abc"), [{ text: "abc", marked: false }]);
  assert.deepEqual(matchParts("", [[0, 1]]), []);
});

test("match_parts_count_characters_not_code_units", async () => {
  const { matchParts } = await loadApp();

  // U+1F600 is two UTF-16 code units and one character.
  const name = "a\u{1f600}b\u{10348}c";
  const parts = matchParts(name, [
    [1, 2],
    [4, 5],
  ]);
  assert.deepEqual(parts, [
    { text: "a", marked: false },
    { text: "\u{1f600}", marked: true },
    { text: "b\u{10348}", marked: false },
    { text: "c", marked: true },
  ]);
  assert.equal(joined(parts), name);
  // A range never cuts a character in half.
  assert.deepEqual(matchParts("\u{1f600}\u{1f600}", [[1, 2]]), [
    { text: "\u{1f600}", marked: false },
    { text: "\u{1f600}", marked: true },
  ]);
  // Markup characters are characters like any other.
  assert.deepEqual(marked(matchParts("std::vector<int&>", [[11, 13]])), ["<i"]);
});

test("match_parts_ignore_bad_ranges", async () => {
  const { matchParts } = await loadApp();

  const name = "malloc";
  const plain = [{ text: name, marked: false }];
  // Out of bounds, empty, reversed, negative, fractional, not numbers.
  for (const range of [
    [6, 7],
    [5, 7],
    [0, 99],
    [2, 2],
    [3, 1],
    [-1, 2],
    [0.5, 2],
    [0, 1.5],
    ["0", "1"],
    [0],
    [],
    [Number.NaN, 2],
    [0, Number.POSITIVE_INFINITY],
    null,
    undefined,
    "01",
    7,
    { 0: 0, 1: 1 },
  ]) {
    assert.deepEqual(matchParts(name, [range]), plain, JSON.stringify(range) ?? "undefined");
  }
  // Ranges that are not a list at all.
  for (const ranges of [null, undefined, 3, "x", {}, [[]]]) {
    assert.deepEqual(matchParts(name, ranges), plain);
  }
  // Out of order or overlapping: the range that goes back is ignored, the
  // others stay.
  assert.deepEqual(
    marked(
      matchParts(name, [
        [2, 3],
        [0, 1],
        [5, 6],
      ]),
    ),
    ["l", "c"],
  );
  assert.deepEqual(
    marked(
      matchParts(name, [
        [0, 3],
        [2, 4],
        [4, 5],
      ]),
    ),
    ["mal", "o"],
  );
  // A good range next to a bad one is still marked, and the text is whole.
  const mixed = matchParts(name, [
    [0, 1],
    [4, 40],
    null,
    [5, 6],
  ]);
  assert.deepEqual(marked(mixed), ["m", "c"]);
  assert.equal(joined(mixed), name);
  // A name that is not text gives no parts and no exception.
  for (const bad of [null, undefined, 7, {}, ["a"]]) {
    assert.deepEqual(matchParts(bad, [[0, 1]]), []);
  }
});

test("symbol_search_request_asks_in_fuzzy_mode", async () => {
  const { SYMBOL_SEARCH_LIMIT, symbolSearchRequest } = await loadApp();

  assert.equal(SYMBOL_SEARCH_LIMIT, 50);
  assert.equal(
    symbolSearchRequest("img-1", "mlc"),
    "/api/images/img-1/symbols?q=mlc&mode=fuzzy&limit=50",
  );
  // The query is trimmed and encoded; so is the image id.
  assert.equal(
    symbolSearchRequest("a/b", "  operator<< &\u{1f600} ", 7),
    `/api/images/a%2Fb/symbols?q=operator%3C%3C+%26${encodeURIComponent("\u{1f600}")}&mode=fuzzy&limit=7`,
  );
});

test("symbol_search_answer_keeps_the_server_order", async () => {
  const { symbolSearchAnswer } = await loadApp();

  const answer = symbolSearchAnswer({
    mode: "fuzzy",
    symbols: [
      { name: "malloc", score: 56, ranges: [[0, 1]] },
      { name: "_mlock", score: 40, ranges: [[1, 3]] },
      { name: "aaa", score: 90, ranges: [] },
    ],
    count: 3,
    total: 120,
    truncated: false,
  });
  // The order is the server's, whatever the scores and names say.
  assert.deepEqual(
    answer.rows.map((row) => row.name),
    ["malloc", "_mlock", "aaa"],
  );
  assert.deepEqual(answer.rows[1].ranges, [[1, 3]]);
  assert.equal(answer.total, 120);
  assert.equal(answer.truncated, false);

  // Rows without a name are left out; ranges that are no list become none.
  const odd = symbolSearchAnswer({
    symbols: [{ name: "a", ranges: "x" }, { name: 3 }, null, "b", { name: "" }, { name: "c" }],
    total: "many",
    truncated: 1,
  });
  assert.deepEqual(odd.rows, [
    { name: "a", ranges: [] },
    { name: "c", ranges: [] },
  ]);
  // A total that is no count, or smaller than the list: the list's length.
  assert.equal(odd.total, 2);
  assert.equal(odd.truncated, false);
  assert.equal(symbolSearchAnswer({ symbols: [{ name: "a" }], total: 0 }).total, 1);
  assert.equal(symbolSearchAnswer({ symbols: [], total: 0, truncated: true }).truncated, true);

  // No answer of this kind.
  for (const bad of [null, undefined, 3, "x", [], {}, { symbols: "a" }]) {
    assert.equal(symbolSearchAnswer(bad), null);
  }
});

test("symbol_count_text_tells_total_and_cut", async () => {
  const { symbolCountText } = await loadApp();

  const rows = (count) => Array.from({ length: count }, (_, index) => ({ name: `n${index}` }));
  assert.equal(symbolCountText({ rows: [], total: 0, truncated: false }), "No name matches.");
  assert.equal(symbolCountText({ rows: rows(1), total: 1, truncated: false }), "1 name matches.");
  assert.equal(symbolCountText({ rows: rows(7), total: 7, truncated: false }), "7 names match.");
  // The list is cut at the limit: the best of all that match.
  assert.equal(
    symbolCountText({ rows: rows(50), total: 1234, truncated: false }),
    "The best 50 of 1234 names that match.",
  );
  // The server did not match every name of the file.
  assert.equal(
    symbolCountText({ rows: rows(50), total: 1234, truncated: true }),
    "The best 50 of 1234 names that match. Not every name of the file was searched.",
  );
  assert.equal(
    symbolCountText({ rows: [], total: 0, truncated: true }),
    "No name matches. Not every name of the file was searched.",
  );
  assert.equal(symbolCountText(null), "");
});

test("suggest_step_moves_with_the_arrow_and_page_keys", async () => {
  const { suggestStep } = await loadApp();

  // With no row chosen, a key starts at the first row.
  assert.equal(suggestStep(5, null, "ArrowDown"), 0);
  assert.equal(suggestStep(5, null, "ArrowUp"), 0);
  assert.equal(suggestStep(5, 0, "ArrowDown"), 1);
  assert.equal(suggestStep(5, 4, "ArrowDown"), 4);
  assert.equal(suggestStep(5, 0, "ArrowUp"), 0);
  assert.equal(suggestStep(30, 2, "PageDown"), 12);
  assert.equal(suggestStep(30, 12, "PageUp"), 2);
  // Home and End move the caret in the field, not the row.
  assert.equal(suggestStep(5, 2, "Home"), null);
  assert.equal(suggestStep(5, 2, "End"), null);
  assert.equal(suggestStep(5, 2, "a"), null);
  assert.equal(suggestStep(0, null, "ArrowDown"), null);
});

// Timers that run when the test says so.
function fakeTimers() {
  let next = 1;
  const waiting = new Map();
  return {
    waiting,
    set(work, delay) {
      const id = next++;
      waiting.set(id, { work, delay });
      return id;
    },
    clear(id) {
      waiting.delete(id);
    },
    fire() {
      const due = [...waiting.values()];
      waiting.clear();
      for (const { work } of due) {
        work();
      }
    },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

test("symbol_search_debounces_typing", async () => {
  const { SYMBOL_SEARCH_DELAY, createSymbolSearch } = await loadApp();

  const timers = fakeTimers();
  const asked = [];
  const shown = [];
  const search = createSymbolSearch({
    ask: async (query) => {
      asked.push(query);
      return { rows: [{ name: query, ranges: [] }], total: 1, truncated: false };
    },
    show: (answer, query) => shown.push([answer?.rows[0].name ?? null, query]),
    timers,
  });

  search.type("m");
  search.type("ml");
  search.type("mlc");
  // Nothing is asked while the keys come, and one timer waits.
  assert.deepEqual(asked, []);
  assert.equal(timers.waiting.size, 1);
  assert.equal([...timers.waiting.values()][0].delay, SYMBOL_SEARCH_DELAY);
  timers.fire();
  await settle();
  assert.deepEqual(asked, ["mlc"]);
  assert.deepEqual(shown, [["mlc", "mlc"]]);

  // The query is trimmed; the same text typed again is asked again.
  search.type("  strcp ");
  timers.fire();
  await settle();
  assert.deepEqual(asked, ["mlc", "strcp"]);
});

test("symbol_search_drops_an_old_answer", async () => {
  const { createSymbolSearch } = await loadApp();

  const timers = fakeTimers();
  const calls = [];
  const shown = [];
  const search = createSymbolSearch({
    ask: (query, signal) => {
      const call = { query, signal, ...deferred() };
      calls.push(call);
      return call.promise;
    },
    show: (answer, query) => shown.push([answer, query]),
    timers,
  });

  search.type("a");
  timers.fire();
  search.type("ab");
  timers.fire();
  assert.deepEqual(
    calls.map((call) => call.query),
    ["a", "ab"],
  );
  // The older request is given up when the newer one starts.
  assert.equal(calls[0].signal.aborted, true);
  assert.equal(calls[1].signal.aborted, false);

  // The newer answer comes first, the older one late: only the newer shows.
  const newer = { rows: [{ name: "ab", ranges: [] }], total: 1, truncated: false };
  const older = { rows: [{ name: "a", ranges: [] }], total: 1, truncated: false };
  calls[1].resolve(newer);
  await settle();
  calls[0].resolve(older);
  await settle();
  assert.deepEqual(shown, [[newer, "ab"]]);

  // An answer that comes after the user typed on is dropped too, before the
  // next request has started.
  search.type("abc");
  timers.fire();
  search.type("abcd");
  calls[2].resolve(older);
  await settle();
  assert.equal(shown.length, 1);
  // A request that fails for an old query says nothing either.
  timers.fire();
  search.type("abcde");
  calls[3].reject(new Error("gone"));
  await settle();
  assert.equal(shown.length, 1);
});

test("symbol_search_empty_query_and_failures_show_nothing", async () => {
  const { createSymbolSearch } = await loadApp();

  const timers = fakeTimers();
  const calls = [];
  const shown = [];
  const search = createSymbolSearch({
    ask: (query, signal) => {
      const call = { query, signal, ...deferred() };
      calls.push(call);
      return call.promise;
    },
    show: (answer, query) => shown.push([answer, query]),
    timers,
  });

  // An empty query asks nothing and clears the list at once.
  search.type("   ");
  assert.equal(timers.waiting.size, 0);
  assert.deepEqual(shown, [[null, ""]]);

  // Emptying the field drops the wait and the request in flight.
  search.type("m");
  search.type("");
  assert.equal(timers.waiting.size, 0);
  search.type("ml");
  timers.fire();
  search.type("");
  assert.equal(calls[0].signal.aborted, true);
  calls[0].resolve({ rows: [], total: 0, truncated: false });
  await settle();
  assert.deepEqual(shown, [
    [null, ""],
    [null, ""],
    [null, ""],
  ]);

  // The request of the current query fails, or has no answer: nothing shows.
  search.type("x");
  timers.fire();
  calls[1].reject(new Error("unreachable"));
  await settle();
  assert.deepEqual(shown[3], [null, "x"]);
  search.type("y");
  timers.fire();
  calls[2].resolve(null);
  await settle();
  assert.deepEqual(shown[4], [null, "y"]);

  // cancel() gives up the wait and the answer without showing anything.
  search.type("z");
  search.cancel();
  assert.equal(timers.waiting.size, 0);
  search.type("zz");
  timers.fire();
  search.cancel();
  assert.equal(calls[3].signal.aborted, true);
  calls[3].resolve({ rows: [{ name: "zz", ranges: [] }], total: 1, truncated: false });
  await settle();
  assert.equal(shown.length, 5);
});

test("suggestions_are_drawn_with_text_nodes", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  for (const name of ["appendMatchParts", "createSuggestBox"]) {
    const start = script.indexOf(`function ${name}(`);
    assert.ok(start >= 0, `app.js has ${name}`);
    const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
    assert.doesNotMatch(body, /innerHTML|insertAdjacentHTML|outerHTML/, name);
  }
  const start = script.indexOf("function appendMatchParts(");
  const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
  assert.match(body, /createTextNode/);
  // The page no longer fills a datalist with names.
  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  assert.doesNotMatch(page, /<datalist/);
  assert.match(page, /id="symbol-suggestions"[^>]*role="listbox"/s);
  assert.match(page, /id="goto-suggestions"[^>]*role="listbox"/s);
});
