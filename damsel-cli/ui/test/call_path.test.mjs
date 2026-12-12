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
  // A bad path is dropped; the others are kept. A hop needs an address, a
  // name that is text or null, and a site on every step but the last.
  for (const badPath of [
    null,
    { length: 0, origin: "from", steps: [] },
    path([step("nope", "a", "0x1"), step("0x2", "b", null)]),
    path([step("0x1", "a", null), step("0x2", "b", null)]),
    path([step("0x1", 7, "0x1"), step("0x2", "b", null)]),
    path([step("0x1", "a", "0x1"), step("0x2", "b", "0x3")]),
  ]) {
    const some = callPathAnswer(answer([good, badPath]));
    assert.equal(some.paths.length, 1, JSON.stringify(badPath));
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
