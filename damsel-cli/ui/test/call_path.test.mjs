// The call path panel (WEB-F40) under `node --test`: the shortest call paths
// between two functions, from the call-path route. These are the pure parts;
// the DOM is built from them in app.js.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const step = (address, name, site) => ({ address, name, site });
const path = (steps, origin = "from") => ({ length: steps.length - 1, origin, steps });
const answer = (paths, extra = {}) => ({
  from: "entry",
  to: "0x10",
  reverse: false,
  found: paths.length > 0,
  paths,
  complete: true,
  stopped: null,
  edges_visited: 12,
  index: { functions: 3, edges: 2, decoded: 40, complete: true },
  indirect_calls: "not_followed",
  ...extra,
});

test("call_path_request_names_the_image_route", async () => {
  const { callPathRequest } = await loadApp();

  assert.equal(
    callPathRequest("7", { from: "entry", to: "0x10", maxPaths: 5 }),
    "/api/images/7/call-path?from=entry&to=0x10&max_paths=5",
  );
  assert.equal(
    callPathRequest("a b/c", { from: "0x100000460", to: "0x1000004a0", maxPaths: 3 }),
    "/api/images/a%20b%2Fc/call-path?from=0x100000460&to=0x1000004a0&max_paths=3",
  );
  // Reverse asks who reaches the target: no source.
  assert.equal(
    callPathRequest("7", { from: "entry", to: "0x10", maxPaths: 5, reverse: true }),
    "/api/images/7/call-path?to=0x10&max_paths=5&reverse=1",
  );
});

test("call_path_answer_is_checked_and_addresses_are_normal", async () => {
  const { callPathAnswer } = await loadApp();
  const good = path(
    [step("0x1000004B8", "_main", "0x1000004dc"), step("0x1000004a0", "_helper", null)],
    "entry",
  );
  const kept = callPathAnswer(answer([good]));
  assert.equal(kept.found, true);
  assert.equal(kept.complete, true);
  assert.equal(kept.paths.length, 1);
  assert.equal(kept.paths[0].origin, "entry");
  assert.equal(kept.paths[0].length, 1);
  assert.deepEqual(
    kept.paths[0].steps.map((entry) => [entry.address, entry.name, entry.site]),
    [
      ["0x1000004b8", "_main", "0x1000004dc"],
      ["0x1000004a0", "_helper", null],
    ],
  );
  assert.equal(kept.index.edges, 2);

  // What is not an answer at all.
  for (const bad of [null, "x", 3, {}, { paths: {} }, answer([good], { found: "yes" })]) {
    assert.equal(callPathAnswer(bad), null, JSON.stringify(bad));
  }
  // A bad path makes the whole answer a malformed one (it is no "No path"):
  // a hop needs an address, a name that is text or null, and a site on
  // every step but the last.
  for (const badPath of [
    null,
    { length: 0, origin: "from", steps: [] },
    path([step("nope", "a", "0x1"), step("0x2", "b", null)]),
    path([step("0x1", "a", null), step("0x2", "b", null)]),
    path([step("0x1", 7, "0x1"), step("0x2", "b", null)]),
    path([step("0x1", "a", "0x1"), step("0x2", "b", "0x3")]),
  ]) {
    assert.equal(callPathAnswer(answer([good, badPath])), null, JSON.stringify(badPath));
  }
  // A cut search is kept as cut.
  const cut = callPathAnswer(answer([], { complete: false, stopped: "budget" }));
  assert.equal(cut.complete, false);
  assert.equal(cut.stopped, "budget");
});

test("call_path_status_says_what_was_found_and_what_was_cut", async () => {
  const { callPathAnswer, callPathStatusText } = await loadApp();
  const one = path([step("0x1", "a", "0x5"), step("0x2", "b", "0x6"), step("0x3", "c", null)]);
  const other = path([step("0x1", "a", "0x7"), step("0x4", "d", "0x8"), step("0x3", "c", null)]);

  assert.match(callPathStatusText(callPathAnswer(answer([one]))), /1 shortest path.*2 calls/);
  assert.match(callPathStatusText(callPathAnswer(answer([one, other]))), /2 shortest paths.*2 calls/);
  assert.match(
    callPathStatusText(callPathAnswer(answer([], { found: false }))),
    /No path of direct calls/,
  );
  assert.match(
    callPathStatusText(callPathAnswer(answer([], { complete: false, stopped: "budget" }))),
    /cut|bound/i,
  );
  assert.match(
    callPathStatusText(callPathAnswer(answer([one], { complete: false, stopped: "budget" }))),
    /cut|bound/i,
  );
  // Indirect calls are not followed, and the line says so when there is no path.
  assert.match(
    callPathStatusText(callPathAnswer(answer([], { found: false }))),
    /indirect/i,
  );
  assert.match(
    callPathStatusText(callPathAnswer(answer([one, other], { reverse: true }))),
    /reach/i,
  );
  assert.equal(callPathStatusText(null), "");
});

test("a_step_is_labelled_by_its_name_or_its_address_and_the_name_is_made_safe", async () => {
  const { callPathStepLabel } = await loadApp();

  assert.equal(callPathStepLabel({ address: "0x1000", name: "_main", site: null }), "_main");
  assert.equal(callPathStepLabel({ address: "0x1000", name: null, site: null }), "sub_1000");
  assert.equal(callPathStepLabel({ address: "0x1000", name: "", site: null }), "sub_1000");
  // The name is the binary's own text: what would hide or reorder text is escaped.
  const shown = callPathStepLabel({ address: "0x1000", name: "a‮b", site: null });
  assert.ok(!shown.includes("‮"));
  assert.match(shown, /202e/);
});

test("the_call_path_command_is_on_p_and_needs_an_image", async () => {
  const { SHORTCUTS, shortcutAction } = await loadApp();

  const command = SHORTCUTS.find((entry) => entry.action === "call-path");
  assert.ok(command, "the table has the call path command");
  assert.deepEqual(command.match, [{ key: "p" }]);
  assert.match(command.description, /call path|shortest/i);
  assert.equal(command.available({ image: false, rows: false, project: "none", references: false, target: false }) !== null, true);
  assert.equal(shortcutAction("p", {}).action, "call-path");
  // `c p` still copies the permalink.
  const first = shortcutAction("c", {});
  assert.equal(shortcutAction("p", { prefix: first.prefix }).action, "copy-permalink");
  // No other command is on `p` alone.
  assert.equal(
    SHORTCUTS.filter((entry) => entry.match.length === 1 && entry.match[0].key === "p").length,
    1,
  );
});

const building = (extra = {}, indexExtra = {}) =>
  answer([], {
    found: false,
    complete: false,
    stopped: "index_building",
    index: { functions: 0, edges: 10, decoded: 400000, complete: false, done: 2000000, total: 8000000, ...indexExtra },
    ...extra,
  });

test("call_path_answer_keeps_the_building_progress_the_more_flag_and_what_the_target_is", async () => {
  const { callPathAnswer } = await loadApp();
  const kept = callPathAnswer(building());
  assert.equal(kept.stopped, "index_building");
  assert.equal(kept.complete, false);
  assert.equal(kept.index.complete, false);
  assert.equal(kept.index.done, 2000000);
  assert.equal(kept.index.total, 8000000);
  assert.equal(kept.index.decoded, 400000);
  const one = path([step("0x1", "a", "0x5"), step("0x2", "b", null)]);
  const more = callPathAnswer(answer([one], { more: true, target_is: "export" }));
  assert.equal(more.more, true);
  assert.equal(more.targetIs, "export");
  const plain = callPathAnswer(answer([one]));
  assert.equal(plain.more, false);
  assert.equal(plain.targetIs, null);
  assert.equal(callPathAnswer(answer([one], { target_is: "weird" })).targetIs, null);
  // Origins the route names: main and init are known ones.
  const origins = ["entry", "main", "init", "export", "root"].map(
    (origin) => callPathAnswer(answer([path([step("0x1", "a", "0x5"), step("0x2", "b", null)], origin)])).paths[0].origin,
  );
  assert.deepEqual(origins, ["entry", "main", "init", "export", "root"]);
});

test("call_path_answer_shows_no_more_paths_than_were_asked_for", async () => {
  const { callPathAnswer } = await loadApp();
  const many = Array.from({ length: 7 }, (_, at) =>
    path([step("0x1", "a", "0x5"), step(`0x${(at + 2).toString(16)}`, "b", null)]),
  );
  assert.equal(callPathAnswer(answer(many), 5).paths.length, 5);
  assert.equal(callPathAnswer(answer(many.slice(0, 3)), 5).paths.length, 3);
  // The path count of an answer cut that way is more than was shown.
  assert.equal(callPathAnswer(answer(many), 5).more, true);
});

test("call_path_goes_on_by_itself_while_the_index_is_built_and_its_request_is_current", async () => {
  const { callPathContinues, callPathAnswer } = await loadApp();
  assert.equal(typeof callPathContinues, "function", "the page decides to ask again");
  const now = { ticket: 4, current: 4, image: "7", shown: "7", stalls: 0 };
  assert.equal(callPathContinues(callPathAnswer(building()), now), true);
  // A search made from a complete index does not ask again, cut or not.
  assert.equal(callPathContinues(callPathAnswer(answer([])), now), false);
  assert.equal(
    callPathContinues(callPathAnswer(answer([], { complete: false, stopped: "budget" })), now),
    false,
  );
  assert.equal(
    callPathContinues(callPathAnswer(answer([], { complete: false, stopped: "index_budget" })), now),
    false,
  );
  // Another request, Esc, a close or another file made the ticket old.
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, current: 5 }), false);
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, shown: "8" }), false);
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, shown: null }), false);
  // No answer, nothing to go on from.
  assert.equal(callPathContinues(null, now), false);
  // A server that does not move gives up after a few answers without progress.
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, stalls: 2 }), true);
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, stalls: 3 }), false);
});

test("call_path_progress_is_text_apart_from_the_live_status", async () => {
  const { callPathAnswer, callPathProgressText, callPathSearching } = await loadApp();
  assert.equal(typeof callPathProgressText, "function");
  assert.equal(typeof callPathSearching, "function");
  assert.equal(callPathProgressText(callPathAnswer(building())), "Indexing the code: 25% (1.9 MiB of 7.6 MiB).");
  assert.equal(
    callPathProgressText(callPathAnswer(building({}, { done: 4000000 }))),
    "Indexing the code: 50% (3.8 MiB of 7.6 MiB).",
  );
  assert.equal(callPathProgressText(callPathAnswer(building({}, { total: null, done: null }))), "Indexing the code\u2026");
  assert.equal(callPathProgressText(null), "");
  // The live line is the same at every request.
  assert.equal(callPathSearching(), callPathSearching(callPathAnswer(building())));
  assert.match(callPathSearching(), /Looking for/);
});

test("call_path_status_words_the_index_budget_more_and_what_the_target_is", async () => {
  const { callPathAnswer, callPathStatusText } = await loadApp();
  const one = path([step("0x1", "a", "0x5"), step("0x2", "b", null)]);
  const other = path([step("0x1", "a", "0x7"), step("0x3", "c", null)]);
  assert.match(
    callPathStatusText(callPathAnswer(answer([one, other], { more: true }), 2)),
    /2 of 2\+ shortest paths/,
  );
  assert.match(
    callPathStatusText(callPathAnswer(answer([one, other], { more: true, reverse: true }), 2)),
    /2 of 2\+ origins/,
  );
  assert.doesNotMatch(callPathStatusText(callPathAnswer(answer([one, other]))), /of 2\+/);
  // The code beyond the budget was not decoded.
  assert.match(
    callPathStatusText(callPathAnswer(answer([], { complete: false, stopped: "index_budget" }))),
    /only in part/,
  );
  // A target that is itself an entry is not "nothing reaches".
  const itself = callPathAnswer(answer([], { found: false, target_is: "export", reverse: true }));
  assert.match(callPathStatusText(itself), /itself (an )?(entry|exported)/i);
  assert.doesNotMatch(callPathStatusText(itself), /Nothing reaches/);
  const forward = callPathAnswer(answer([], { found: false, target_is: "entry" }));
  assert.match(callPathStatusText(forward), /itself (an )?(entry|exported)/i);
  assert.doesNotMatch(callPathStatusText(forward), /No path of direct calls/);
});

test("clearing_the_to_field_restores_the_function_under_the_cursor", async () => {
  const { callPathTargetTyped } = await loadApp();
  assert.equal(typeof callPathTargetTyped, "function");
  const offered = { address: "0x1000", label: "_main" };
  // Typed text that is not the offer is the reader's target.
  assert.equal(callPathTargetTyped("_helper", offered), true);
  assert.equal(callPathTargetTyped("0x1004", null), true);
  // An empty field gives the default target back, and so does the offer.
  assert.equal(callPathTargetTyped("", offered), false);
  assert.equal(callPathTargetTyped("   ", offered), false);
  assert.equal(callPathTargetTyped("_main", offered), false);
});

test("the_origin_of_a_path_is_named_for_every_kind", async () => {
  const { callPathOriginText } = await loadApp();
  assert.equal(typeof callPathOriginText, "function");
  assert.match(callPathOriginText("entry"), /entry point/);
  assert.match(callPathOriginText("main"), /main/);
  assert.match(callPathOriginText("init"), /constructor|initializer/i);
  assert.match(callPathOriginText("export"), /export/);
  assert.match(callPathOriginText("root"), /nothing calls/);
  assert.equal(callPathOriginText("from"), "");
});

test("the_hint_says_a_linear_sweep_may_read_data_in_code_as_calls", async () => {
  const { readFile } = await import("node:fs/promises");
  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  const hint = page.match(/id="call-path-hint">([^]*?)<\/p>/)?.[1] ?? "";
  assert.match(hint, /data in code|data inside code|data in the code/i);
});

// --- Second round: a server that does not progress, long paths, wording.

test("call_path_round_gives_up_on_a_server_whose_progress_is_not_real", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  assert.equal(typeof callPathRound, "function", "the page weighs each answer");
  const at = (done, total = 100) => callPathAnswer(building({}, { done, total }));
  const run = (dones, total) => {
    let tally;
    const verdicts = [];
    for (const done of dones) {
      tally = callPathRound(tally, at(done, total));
      verdicts.push(tally.stop);
    }
    return verdicts;
  };
  // A real climb goes on.
  assert.deepEqual(run([10, 20, 30, 40], 100), [null, null, null, null]);
  // `done` that rises past `total` is no progress: three of them stop it.
  assert.deepEqual(run([90, 101, 102, 103, 104], 100), [null, null, null, "stalled", "stalled"]);
  // `done` that alternates never beats its highest: it stalls too.
  assert.deepEqual(run([50, 10, 50, 10, 50, 10], 100), [null, null, null, "stalled", "stalled", "stalled"]);
  assert.deepEqual(run([40, 50, 40, 60, 40, 70, 40], 100).slice(0, 6), [null, null, null, null, null, null]);
});

test("call_path_round_caps_the_asks_at_a_safety_value_far_above_an_honest_build", async () => {
  const { callPathRound, callPathAnswer, callPathContinues } = await loadApp();
  assert.equal(typeof callPathRound, "function");
  // The tally says "rounds" at the safety value, which is not 200.
  const total = 1000000;
  let tally = { best: 0, total, stalls: 0, rounds: 4998 };
  tally = callPathRound(tally, callPathAnswer(building({}, { done: 5000, total })));
  assert.equal(tally.stop, null);
  tally = callPathRound(tally, callPathAnswer(building({}, { done: 10000, total })));
  assert.equal(tally.rounds, 5000);
  assert.equal(tally.stop, "rounds");
  const now = { ticket: 4, current: 4, image: "7", shown: "7", stalls: 0 };
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, rounds: 4999 }), true);
  assert.equal(callPathContinues(callPathAnswer(building()), { ...now, rounds: 5000 }), false);
});

test("an_honest_slow_build_of_a_thousand_small_real_steps_completes", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  const total = 1999999;
  const step = 1999; // total / 1000, rounded down
  let tally;
  let steps = 0;
  for (let done = step; ; done = Math.min(done + step, total)) {
    steps += 1;
    tally = callPathRound(tally, callPathAnswer(building({}, { done, total })));
    assert.equal(tally.stop, null, `gave up at step ${steps}`);
    if (done === total) {
      break;
    }
  }
  assert.ok(steps > 1000, `${steps} steps`);
});

test("a_server_that_creeps_forward_by_one_is_given_up_on_quickly", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  let tally;
  let asked = 0;
  while (tally?.stop === undefined || tally.stop === null) {
    asked += 1;
    assert.ok(asked < 1100, "never gave up");
    tally = callPathRound(tally, callPathAnswer(building({}, { done: asked, total: 1000000 })));
  }
  assert.equal(tally.stop, "stalled");
  assert.ok(asked <= 1003, `${asked} rounds`);
});

test("an_answer_whose_total_changes_is_no_progress", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  let tally;
  const verdicts = [];
  for (const [done, total] of [
    [100, 10000],
    [500, 20000],
    [900, 30000],
    [1300, 40000],
    [1700, 50000],
  ]) {
    tally = callPathRound(tally, callPathAnswer(building({}, { done, total })));
    verdicts.push(tally.stop);
  }
  // The first answer sets the total; the three that change it stop the page.
  assert.deepEqual(verdicts, [null, null, null, "stalled", "stalled"]);
});

test("a_path_longer_than_the_cap_is_drawn_with_an_elision", async () => {
  const { callPathVisibleSteps } = await loadApp();
  assert.equal(typeof callPathVisibleSteps, "function");
  const steps = (count) => Array.from({ length: count }, (_, at) => step(`0x${(at + 1).toString(16)}`, "f", `0x${(at + 1).toString(16)}`));
  const few = callPathVisibleSteps(steps(200));
  assert.equal(few.hidden, 0);
  assert.equal(few.head.length + few.tail.length, 200);
  const many = callPathVisibleSteps(steps(1000));
  assert.equal(many.head.length + many.tail.length, 200);
  assert.equal(many.hidden, 800);
  // Both ends stay: the origin and the target.
  assert.equal(many.head[0].address, "0x1");
  assert.equal(many.tail.at(-1).address, "0x3e8");
  assert.equal(callPathVisibleSteps(steps(3)).hidden, 0);
  const { callPathElisionText } = await loadApp();
  assert.equal(callPathElisionText(800), "… 800 more calls");
  assert.equal(callPathElisionText(1), "… 1 more call");
});

test("the_index_budget_does_not_promise_shorter_paths_when_the_shortest_has_no_calls", async () => {
  const { callPathAnswer, callPathStatusText } = await loadApp();
  const none = path([step("0x1", "a", null)]);
  const one = path([step("0x1", "a", "0x5"), step("0x2", "b", null)]);
  const cut = { complete: false, stopped: "index_budget" };
  const zero = callPathStatusText(callPathAnswer(answer([none], cut)));
  assert.doesNotMatch(zero, /shorter/);
  assert.match(zero, /other paths may exist/);
  assert.match(callPathStatusText(callPathAnswer(answer([one], cut))), /shorter paths may exist/);
  // With no path at all nothing is "shorter" either.
  const nothing = callPathStatusText(callPathAnswer(answer([], { ...cut, found: false })));
  assert.doesNotMatch(nothing, /shorter/);
  assert.match(nothing, /only in part/);
  // The search cut says "other paths" as well.
  assert.match(
    callPathStatusText(callPathAnswer(answer([none], { complete: false, stopped: "budget" }))),
    /other paths may exist/,
  );
});

test("a_path_the_server_elided_is_drawn_with_its_elision", async () => {
  const { callPathAnswer, callPathVisibleSteps } = await loadApp();
  const steps = Array.from({ length: 200 }, (_, at) => step(`0x${(at + 1).toString(16)}`, "f", at === 199 ? null : `0x${(at + 1).toString(16)}`));
  const kept = callPathAnswer(answer([{ length: 5000, origin: "entry", steps, elided: 4801 }]));
  assert.equal(kept.paths[0].length, 5000);
  const visible = callPathVisibleSteps(kept.paths[0].steps, kept.paths[0].elided);
  assert.equal(visible.hidden, 4801);
  assert.equal(visible.head.length, 100);
  assert.equal(visible.tail.length, 100);
});

// --- Fourth round: the stage of the build is progress.

test("a_build_that_stops_at_the_index_budget_is_followed_to_its_final_answer", async () => {
  const { callPathRound, callPathAnswer, callPathContinues } = await loadApp();
  const total = 8000000;
  const at = (done, stage) => callPathAnswer(building({}, { done, total, stage }));
  // Big and tiny decode steps alternate (a tiny one is under a thousandth of
  // `total`); the last two decode steps are tiny too (the budget was hit
  // there); then the resolve answer repeats `done`; then the final answer.
  const log = [
    at(1000000, "decode"),
    at(1000100, "decode"),
    at(2000000, "decode"),
    at(2000100, "decode"),
    at(3000000, "decode"),
    at(3000100, "decode"),
    at(3000200, "decode"),
    at(3000200, "resolve"),
  ];
  let tally;
  for (const [number, entry] of log.entries()) {
    tally = callPathRound(tally, entry);
    assert.equal(tally.stop, null, `gave up at answer ${number + 1}`);
  }
  const now = { ticket: 1, current: 1, image: "7", shown: "7", stalls: tally.stalls, rounds: tally.rounds };
  assert.equal(callPathContinues(log.at(-1), now), true, "asks for the final answer");
  const last = callPathAnswer(
    answer([], {
      found: false,
      complete: false,
      stopped: "index_budget",
      index: { functions: 3, edges: 2, decoded: 400000, complete: false, done: 3000200, total, stage: "done" },
    }),
  );
  tally = callPathRound(tally, last);
  assert.equal(tally.stop, null);
  assert.equal(callPathContinues(last, now), false);
});

test("an_answer_counts_as_progress_when_its_stage_advanced", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  const at = (done, stage) => callPathAnswer(building({}, { done, total: 1000, stage }));
  let tally = callPathRound(undefined, at(500, "decode"));
  tally = callPathRound(tally, at(500, "resolve"));
  assert.equal(tally.stalls, 0);
  tally = callPathRound(tally, at(500, "link"));
  assert.equal(tally.stalls, 0);
  // A final answer is progress whatever its numbers.
  const final = callPathAnswer(answer([], { found: false, complete: false, stopped: "index_budget", index: { done: 500, total: 1000, stage: "done" } }));
  assert.equal(callPathRound(tally, final).stalls, 0);
});

test("a_server_that_repeats_or_goes_back_in_stage_is_given_up_on_quickly", async () => {
  const { callPathRound, callPathAnswer } = await loadApp();
  const run = (stages) => {
    let tally;
    const verdicts = [];
    for (const stage of stages) {
      tally = callPathRound(tally, callPathAnswer(building({}, { done: 500, total: 1000, stage })));
      verdicts.push(tally.stop);
    }
    return verdicts;
  };
  // The same stage again and again, with the same `done`: three stalls after the first.
  assert.deepEqual(run(["resolve", "resolve", "resolve", "resolve", "resolve"]), [null, null, null, "stalled", "stalled"]);
  // A stage that goes back, or alternates, is no progress.
  assert.deepEqual(run(["link", "resolve", "link", "resolve", "link"]), [null, null, null, "stalled", "stalled"]);
  // A stage the page does not know is no progress either.
  assert.deepEqual(run(["resolve", "later", "later", "later"]), [null, null, null, "stalled"]);
});
