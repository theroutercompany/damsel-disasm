// The graph view of app.js under `node --test`: the model read from the
// server's answer, the layers, the back edges, the layout (no two boxes
// overlap, edges leave and enter their blocks, the same input gives the
// same drawing), the bound that switches to the list, the keys between
// blocks, pan and zoom, the requests and the failures, the entry of the
// command table, and that the page builds the drawing from DOM calls.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const hex = (n) => `0x${n.toString(16)}`;

// A block of the server's answer. Its address is `0x1000 + 0x10 * n`.
const at = (n) => hex(0x1000 + 0x10 * n);
const block = (n, terminator = "return", targets = []) => ({
  id: n,
  address: at(n),
  statements: 3 + n,
  terminator,
  targets: targets.map(at),
});
const edge = (from, to, kind = "branch") => ({ from: at(from), to: at(to), kind });
const answer = (blocks, edges, name = "_f") => ({ function: name, blocks, edges });

// Shapes with names: blocks are numbered in address order.
const chain = () =>
  answer(
    [block(0, "branch", [1]), block(1, "branch", [2]), block(2)],
    [edge(0, 1), edge(1, 2)],
  );
const diamond = () =>
  answer(
    [block(0, "cond_branch", [2, 1]), block(1, "branch", [3]), block(2, "branch", [3]), block(3)],
    [edge(0, 2, "taken"), edge(0, 1, "fallthrough"), edge(1, 3), edge(2, 3)],
  );
// 0 -> 1 (header) -> 2 (body) -> 1; 1 -> 3 (exit)
const loop = () =>
  answer(
    [
      block(0, "branch", [1]),
      block(1, "cond_branch", [3, 2]),
      block(2, "branch", [1]),
      block(3),
    ],
    [edge(0, 1), edge(1, 3, "taken"), edge(1, 2, "fallthrough"), edge(2, 1)],
  );
// 0 -> 1; 2 jumps to 1 and nothing reaches 2; 3 is alone.
const unreachable = () =>
  answer(
    [block(0, "branch", [1]), block(1), block(2, "branch", [1]), block(3)],
    [edge(0, 1), edge(2, 1)],
  );

// A graph with `count` blocks in a line, to cross the bound.
const line = (count) =>
  answer(
    Array.from({ length: count }, (_, n) =>
      n + 1 < count ? block(n, "branch", [n + 1]) : block(n),
    ),
    Array.from({ length: count - 1 }, (_, n) => edge(n, n + 1)),
  );

// A small seeded generator, so that the graphs below are the same on every
// run: blocks that end in a return, a jump or a conditional branch to any
// block, so that loops, self loops, unreachable blocks and long edges occur.
function random(seed) {
  let value = seed >>> 0 || 1;
  return (limit) => {
    value = (Math.imul(value, 1664525) + 1013904223) >>> 0;
    return value % limit;
  };
}

function randomGraph(seed, size) {
  const next = random(seed);
  const blocks = [];
  const edges = [];
  for (let n = 0; n < size; n += 1) {
    const kind = next(3);
    const targets = [];
    if (kind === 1) {
      targets.push(next(size));
      edges.push(edge(n, targets[0]));
    } else if (kind === 2) {
      // Mostly forward, sometimes back: that is how code looks.
      const forward = n + 1 + next(Math.max(size - n - 1, 1));
      const first = forward < size ? forward : next(size);
      let second = next(size);
      if (second === first) {
        second = (second + 1) % size;
      }
      targets.push(first, second);
      edges.push(edge(n, first, "taken"), edge(n, second, "fallthrough"));
    }
    blocks.push(
      block(n, ["return", "branch", "cond_branch"][kind], targets),
    );
  }
  return answer(blocks, edges, `random_${seed}`);
}

// The contents of a block as the layout sizes it.
const content = (model, lines = (n) => 1 + (n % 7)) =>
  new Map(
    model.nodes.map((node, n) => [
      node.id,
      {
        lines: Array.from({ length: lines(n) }, (_, i) => `mov x${i}, x${i + 1}`),
        more: 0,
      },
    ]),
  );

const inside = (point, box) =>
  point.x >= box.x - 1e-6 &&
  point.x <= box.x + box.width + 1e-6 &&
  point.y >= box.y - 1e-6 &&
  point.y <= box.y + box.height + 1e-6;

// True if a horizontal or vertical segment goes through the inside of the
// box (touching its border is not through).
function crosses(a, b, box) {
  const left = box.x;
  const right = box.x + box.width;
  const top = box.y;
  const bottom = box.y + box.height;
  const eps = 1e-6;
  if (Math.abs(a.x - b.x) < eps) {
    const x = a.x;
    const low = Math.min(a.y, b.y);
    const high = Math.max(a.y, b.y);
    return x > left + eps && x < right - eps && high > top + eps && low < bottom - eps;
  }
  if (Math.abs(a.y - b.y) < eps) {
    const y = a.y;
    const low = Math.min(a.x, b.x);
    const high = Math.max(a.x, b.x);
    return y > top + eps && y < bottom - eps && high > left + eps && low < right - eps;
  }
  return true; // a slanted segment is not drawn by the layout
}

test("graph_model_reads_the_servers_answer", async () => {
  const { graphModel } = await loadApp();

  const model = graphModel(diamond());
  assert.equal(model.name, "_f");
  assert.deepEqual(
    model.nodes.map((node) => node.id),
    [at(0), at(1), at(2), at(3)],
  );
  assert.equal(model.entry, at(0));
  assert.equal(model.nodes[0].statements, 3);
  assert.equal(model.nodes[0].terminator, "cond_branch");
  assert.deepEqual(
    model.edges.map((entry) => [entry.from, entry.to, entry.kind]),
    [
      [at(0), at(2), "taken"],
      [at(0), at(1), "fallthrough"],
      [at(1), at(3), "branch"],
      [at(2), at(3), "branch"],
    ],
  );

  // The entry is the first block of the answer; the nodes are in address order.
  const shuffled = answer([block(2), block(0, "branch", [2]), block(1)], [edge(0, 2)]);
  const reordered = graphModel(shuffled);
  assert.deepEqual(
    reordered.nodes.map((node) => node.id),
    [at(0), at(1), at(2)],
  );
  assert.equal(reordered.entry, at(2));

  // Addresses are read in their normal form.
  const spelled = answer(
    [{ ...block(0, "branch", [1]), address: "0x001000" }, block(1)],
    [{ from: "0x001000", to: "0x1010", kind: "branch" }],
  );
  assert.deepEqual(graphModel(spelled).nodes.map((node) => node.id), [at(0), at(1)]);
  assert.equal(graphModel(spelled).edges.length, 1);

  // What is not usable is left out, and an answer without blocks is no model.
  const rough = answer(
    [block(0, "branch", [1]), block(1), block(1), { address: "nope" }, null],
    [edge(0, 1), edge(0, 1), { from: at(0) }, null, { from: "0x9", to: at(1), kind: "taken" }],
  );
  const kept = graphModel(rough);
  assert.deepEqual(kept.nodes.map((node) => node.id), [at(0), at(1)]);
  assert.equal(kept.edges.length, 1);
  assert.equal(graphModel(answer([], [])), null);
  assert.equal(graphModel(null), null);
  assert.equal(graphModel({}), null);
});

test("graph_model_places_an_edge_that_lands_inside_a_block", async () => {
  const { graphModel } = await loadApp();

  // The server's blocks do not start at every target: a jump to 0x1018
  // lands inside the block that starts at 0x1010.
  const inner = answer(
    [block(0, "branch", [1]), block(1), block(2)],
    [
      { from: at(0), to: "0x1018", kind: "taken" },
      { from: at(1), to: "0x2000", kind: "branch" },
      { from: at(1), to: "0x0f00", kind: "branch" },
    ],
  );
  const model = graphModel(inner);
  const first = model.edges.find((entry) => entry.from === at(0));
  assert.equal(first.to, at(1));
  assert.equal(first.at, "0x1018");
  // A target before the first block or past the last one is outside the
  // function, unless the listing shows that the last block runs to it.
  assert.deepEqual(
    model.outside.map((entry) => [entry.from, entry.to]),
    [
      [at(1), "0x2000"],
      [at(1), "0xf00"],
    ],
  );
  assert.equal(model.edges.length, 1);

  const reach = answer([block(0, "branch", [2]), block(2)], [
    { from: at(0), to: hex(0x1028), kind: "branch" },
  ]);
  // The block at 0x1020 holds 0x1020 .. 0x102c here.
  const listing = [
    { address: hex(0x1020), size: 4, mnemonic: "mov", rendered: "mov x0, x1", labels: [] },
    { address: hex(0x1024), size: 4, mnemonic: "mov", rendered: "mov x1, x2", labels: [] },
    { address: hex(0x1028), size: 4, mnemonic: "mov", rendered: "mov x2, x3", labels: [] },
    { address: hex(0x102c), size: 4, mnemonic: "ret", rendered: "ret", labels: [] },
  ];
  assert.equal(graphModel(reach).edges.length, 0);
  const withListing = graphModel(reach, listing);
  assert.equal(withListing.edges.length, 1);
  assert.equal(withListing.edges[0].to, at(2));
});

test("graph_layers_of_a_chain_a_diamond_a_loop_and_an_unreachable_block", async () => {
  const { graphModel, graphLayers } = await loadApp();
  const layersOf = (shape) => {
    const { layer } = graphLayers(graphModel(shape));
    return [...layer].sort(([a], [b]) => (BigInt(a) < BigInt(b) ? -1 : 1)).map(([, value]) => value);
  };

  assert.deepEqual(layersOf(chain()), [0, 1, 2]);
  assert.deepEqual(layersOf(diamond()), [0, 1, 1, 2]);
  assert.deepEqual(layersOf(loop()), [0, 1, 2, 2]);

  // A block that nothing reaches goes after the layers of the reachable
  // ones, and an edge from it into the function goes up.
  const found = graphLayers(graphModel(unreachable()));
  assert.deepEqual(
    [...found.layer].map(([, value]) => value),
    [0, 1, 2, 2],
  );
  assert.deepEqual([...found.reachable].sort(), [at(0), at(1)]);

  // The longest path decides: 0 -> 1 -> 2 -> 3 and 0 -> 3 puts 3 in layer 3.
  const skip = answer(
    [block(0, "cond_branch", [1, 3]), block(1, "branch", [2]), block(2, "branch", [3]), block(3)],
    [edge(0, 1, "fallthrough"), edge(0, 3, "taken"), edge(1, 2), edge(2, 3)],
  );
  assert.deepEqual(layersOf(skip), [0, 1, 2, 3]);

  // Unreachable blocks are layered among themselves, below the rest.
  const two = answer(
    [block(0), block(1, "branch", [2]), block(2, "branch", [3]), block(3)],
    [edge(1, 2), edge(2, 3)],
  );
  assert.deepEqual(layersOf(two), [0, 1, 2, 3]);
  // A cycle that nothing reaches is placed too.
  const cycle = answer(
    [block(0), block(1, "branch", [2]), block(2, "branch", [1])],
    [edge(1, 2), edge(2, 1)],
  );
  assert.deepEqual(layersOf(cycle), [0, 1, 2]);
});

test("graph_back_edges_are_found", async () => {
  const { graphModel, graphBackEdges } = await loadApp();
  const pairs = (shape) =>
    graphBackEdges(graphModel(shape)).map((entry) => [entry.from, entry.to]);

  assert.deepEqual(pairs(chain()), []);
  assert.deepEqual(pairs(diamond()), []);
  assert.deepEqual(pairs(loop()), [[at(2), at(1)]]);

  // A block that jumps to itself.
  const spin = answer(
    [block(0, "branch", [0]), block(1)],
    [edge(0, 0), edge(0, 1)],
  );
  assert.deepEqual(pairs(spin), [[at(0), at(0)]]);

  // Two loops, one inside the other: both ends of the inner and the outer.
  const nested = answer(
    [
      block(0, "branch", [1]),
      block(1, "cond_branch", [2, 5]),
      block(2, "cond_branch", [3, 4]),
      block(3, "branch", [2]),
      block(4, "branch", [1]),
      block(5),
    ],
    [
      edge(0, 1),
      edge(1, 2, "fallthrough"),
      edge(1, 5, "taken"),
      edge(2, 3, "fallthrough"),
      edge(2, 4, "taken"),
      edge(3, 2),
      edge(4, 1),
    ],
  );
  assert.deepEqual(pairs(nested).sort(), [
    [at(3), at(2)],
    [at(4), at(1)],
  ]);

  // The edge from an unreachable block into the function is drawn upward,
  // so it is listed too.
  assert.deepEqual(pairs(unreachable()), [[at(2), at(1)]]);

  // A jump over blocks that is not a loop is no back edge.
  const forward = answer(
    [block(0, "cond_branch", [1, 3]), block(1, "branch", [2]), block(2, "branch", [3]), block(3)],
    [edge(0, 1, "fallthrough"), edge(0, 3, "taken"), edge(1, 2), edge(2, 3)],
  );
  assert.deepEqual(pairs(forward), []);
});

test("graph_layout_is_in_layers_and_no_two_boxes_overlap", async () => {
  const { graphModel, graphLayout } = await loadApp();

  for (const [name, shape] of [
    ["chain", chain()],
    ["diamond", diamond()],
    ["loop", loop()],
    ["unreachable", unreachable()],
  ]) {
    const model = graphModel(shape);
    const layout = graphLayout(model, { content: content(model) });
    assert.equal(layout.boxes.length, model.nodes.length, name);
    for (const first of layout.boxes) {
      assert.ok(first.width > 0 && first.height > 0, name);
      assert.ok(first.x >= 0 && first.y >= 0, `${name}: inside the page`);
      assert.ok(first.x + first.width <= layout.width, `${name}: width holds the box`);
      assert.ok(first.y + first.height <= layout.height, `${name}: height holds the box`);
    }
    for (const [i, first] of layout.boxes.entries()) {
      for (const second of layout.boxes.slice(i + 1)) {
        const apart =
          first.x + first.width <= second.x ||
          second.x + second.width <= first.x ||
          first.y + first.height <= second.y ||
          second.y + second.height <= first.y;
        assert.ok(apart, `${name}: ${first.id} and ${second.id} do not overlap`);
      }
    }
  }

  // Blocks of a layer are in one row, left to right in the order of the
  // layout's own `layers`, with room between them.
  const model = graphModel(diamond());
  const layout = graphLayout(model, { content: content(model) });
  assert.deepEqual(layout.layers.map((ids) => ids.length), [1, 2, 1]);
  const [, middle] = layout.layers;
  const [left, right] = middle.map((id) => layout.boxes.find((box) => box.id === id));
  assert.ok(left.x + left.width < right.x);
  assert.equal(left.layer, 1);
  assert.equal(right.layer, 1);
  // The entry is on top and the exit below.
  const byId = (id) => layout.boxes.find((box) => box.id === id);
  assert.ok(byId(at(0)).y < left.y);
  assert.ok(left.y + left.height < byId(at(3)).y);
  // The blocks of the middle layer sit under the entry and over the exit.
  const centre = (box) => box.x + box.width / 2;
  const mid = (centre(left) + centre(right)) / 2;
  assert.ok(Math.abs(mid - centre(byId(at(0)))) < 2);
  assert.ok(Math.abs(mid - centre(byId(at(3)))) < 2);

  // Bigger blocks are bigger boxes: the size follows the lines.
  const tall = new Map(model.nodes.map((node) => [node.id, { lines: ["a"], more: 0 }]));
  tall.set(at(1), { lines: Array.from({ length: 10 }, () => "mov x0, x1"), more: 3 });
  const sized = graphLayout(model, { content: tall });
  assert.ok(sized.boxes.find((box) => box.id === at(1)).height > sized.boxes.find((box) => box.id === at(2)).height);
  const wide = new Map(model.nodes.map((node) => [node.id, { lines: ["a"], more: 0 }]));
  wide.set(at(2), { lines: ["x".repeat(40)], more: 0 });
  const widened = graphLayout(model, { content: wide });
  assert.ok(widened.boxes.find((box) => box.id === at(2)).width > widened.boxes.find((box) => box.id === at(1)).width);
  // Measured sizes win over the estimate.
  const measured = graphLayout(model, { content: wide, metrics: { char: 20 } });
  assert.ok(measured.boxes.find((box) => box.id === at(2)).width > widened.boxes.find((box) => box.id === at(2)).width);
});

test("graph_layout_of_random_graphs_keeps_boxes_apart_and_edges_on_their_blocks", async () => {
  const { graphModel, graphLayout } = await loadApp();

  let loops = 0;
  let back = 0;
  for (let seed = 1; seed <= 80; seed += 1) {
    const size = 2 + (seed % 37);
    const model = graphModel(randomGraph(seed, size));
    const layout = graphLayout(model, { content: content(model, (n) => 1 + ((n * 7 + seed) % 12)) });
    const boxes = new Map(layout.boxes.map((box) => [box.id, box]));
    assert.equal(boxes.size, model.nodes.length, `seed ${seed}`);

    for (const [i, first] of layout.boxes.entries()) {
      for (const second of layout.boxes.slice(i + 1)) {
        const apart =
          first.x + first.width <= second.x ||
          second.x + second.width <= first.x ||
          first.y + first.height <= second.y ||
          second.y + second.height <= first.y;
        assert.ok(apart, `seed ${seed}: ${first.id} and ${second.id}`);
      }
    }

    assert.equal(layout.edges.length, model.edges.length, `seed ${seed}`);
    for (const drawn of layout.edges) {
      const source = boxes.get(drawn.from);
      const target = boxes.get(drawn.to);
      const { points } = drawn;
      assert.ok(points.length >= 2, `seed ${seed}: ${drawn.from} to ${drawn.to}`);
      // It leaves the bottom of its block and arrives at the top of its target.
      const start = points[0];
      const end = points[points.length - 1];
      assert.ok(inside(start, source), `seed ${seed}: starts on ${drawn.from}`);
      assert.ok(Math.abs(start.y - (source.y + source.height)) < 1e-6, `seed ${seed}: leaves the bottom`);
      assert.ok(inside(end, target), `seed ${seed}: ends on ${drawn.to}`);
      assert.ok(Math.abs(end.y - target.y) < 1e-6, `seed ${seed}: arrives at the top`);
      // Straight segments, none of them through the inside of a box.
      for (let p = 1; p < points.length; p += 1) {
        for (const box of layout.boxes) {
          assert.ok(
            !crosses(points[p - 1], points[p], box),
            `seed ${seed}: ${drawn.from} to ${drawn.to} goes through ${box.id}`,
          );
        }
      }
      // Every point is on the page.
      for (const point of points) {
        assert.ok(point.x >= 0 && point.x <= layout.width, `seed ${seed}: x on the page`);
        assert.ok(point.y >= 0 && point.y <= layout.height, `seed ${seed}: y on the page`);
      }
      if (drawn.back) {
        back += 1;
        if (drawn.from === drawn.to) {
          loops += 1;
        }
      }
    }
  }
  // The generator did make loops: the check above saw them.
  assert.ok(back > 50, `back edges seen: ${back}`);
  assert.ok(loops > 0, `self loops seen: ${loops}`);
});

test("graph_layout_is_the_same_for_the_same_input", async () => {
  const { graphModel, graphLayout } = await loadApp();

  for (const shape of [diamond(), loop(), unreachable(), randomGraph(7, 30), randomGraph(11, 25)]) {
    const model = graphModel(shape);
    const first = graphLayout(model, { content: content(model) });
    const second = graphLayout(graphModel(structuredClone(shape)), { content: content(model) });
    assert.deepEqual(first, second);
    assert.equal(JSON.stringify(first), JSON.stringify(second));
  }

  // The order the server lists the blocks in does not move a block, except
  // for the entry, which is the first.
  const shape = randomGraph(5, 20);
  const reversed = { ...shape, blocks: [shape.blocks[0], ...shape.blocks.slice(1).reverse()] };
  const a = graphModel(shape);
  const b = graphModel(reversed);
  assert.deepEqual(a.nodes, b.nodes);
  assert.deepEqual(
    graphLayout(a, { content: content(a) }).boxes,
    graphLayout(b, { content: content(b) }).boxes,
  );
});

test("graph_layout_puts_a_loop_back_edge_on_the_side", async () => {
  const { graphModel, graphLayout } = await loadApp();

  const model = graphModel(loop());
  const layout = graphLayout(model, { content: content(model) });
  const backEdge = layout.edges.find((entry) => entry.from === at(2) && entry.to === at(1));
  const forward = layout.edges.filter((entry) => entry !== backEdge);
  assert.equal(backEdge.back, true);
  assert.equal(backEdge.kind, "branch");
  assert.ok(forward.every((entry) => entry.back === false));
  const right = Math.max(...layout.boxes.map((box) => box.x + box.width));
  // Part of its route runs to the right of every box.
  assert.ok(backEdge.points.some((point) => point.x > right));
  // The others stay between the boxes.
  assert.ok(forward.every((entry) => entry.points.every((point) => point.x <= right + 1e-6)));
  // The kinds are kept for the drawing.
  assert.deepEqual(
    forward.map((entry) => entry.kind).sort(),
    ["branch", "fallthrough", "taken"],
  );
});

test("graph_plan_switches_to_the_list_above_the_bound", async () => {
  const { GRAPH_MAX_BLOCKS, graphModel, graphPlan } = await loadApp();

  assert.equal(GRAPH_MAX_BLOCKS, 300);
  const drawn = graphPlan(graphModel(line(GRAPH_MAX_BLOCKS)));
  assert.equal(drawn.mode, "graph");
  assert.equal(drawn.layout.boxes.length, GRAPH_MAX_BLOCKS);

  const over = graphPlan(graphModel(line(GRAPH_MAX_BLOCKS + 1)));
  assert.equal(over.mode, "list");
  assert.equal(over.reason, "too_many_blocks");
  assert.match(over.message, /301/);
  assert.match(over.message, /300/);
  assert.equal(over.rows.length, GRAPH_MAX_BLOCKS + 1);

  // The same input is drawn or listed the same way.
  assert.deepEqual(graphPlan(graphModel(line(5))), graphPlan(graphModel(line(5))));

  // A layout that cannot be made is the list too: a function whose edges
  // would need more crossings of layers than the page lays out.
  const jumps = 250;
  const blocks = [];
  const edges = [];
  for (let n = 0; n < jumps; n += 1) {
    const targets = [];
    for (const step of [1, 2, 3, 150]) {
      if (n + step < jumps) {
        targets.push(n + step);
        edges.push(edge(n, n + step, "taken"));
      }
    }
    blocks.push(block(n, "cond_branch", targets));
  }
  const heavy = graphPlan(graphModel(answer(blocks, edges)));
  assert.equal(heavy.mode, "list");
  assert.equal(heavy.reason, "layout_too_large");
  assert.ok(heavy.rows.length === jumps);

  // A model that breaks the layout is the list, with the reason said.
  const broken = graphModel(chain());
  broken.edges.push(null);
  const failed = graphPlan(broken);
  assert.equal(failed.mode, "list");
  assert.equal(failed.reason, "layout_failed");

  assert.equal(graphPlan(null).mode, "list");
  assert.equal(graphPlan(null).reason, "no_blocks");
});

test("graph_list_rows_name_each_block_and_its_successors", async () => {
  const { graphModel, graphListRows } = await loadApp();

  const rows = graphListRows(graphModel(loop()));
  assert.equal(rows.length, 4);
  assert.deepEqual(rows[1], {
    id: at(1),
    address: at(1),
    size: "4 statements",
    terminator: "cond_branch",
    successors: [
      { to: at(3), kind: "taken", back: false },
      { to: at(2), kind: "fallthrough", back: false },
    ],
    outside: [],
  });
  assert.deepEqual(rows[2].successors, [{ to: at(1), kind: "branch", back: true }]);
  assert.deepEqual(rows[3].successors, []);
  assert.equal(rows[0].size, "3 statements");
  const one = graphListRows(graphModel(answer([{ ...block(0), statements: 1 }], [])));
  assert.equal(one[0].size, "1 statement");
});

test("graph_content_takes_a_blocks_rows_from_the_listing", async () => {
  const { graphModel, graphContent, GRAPH_BLOCK_LINES } = await loadApp();

  const row = (address, mnemonic, rendered = mnemonic, labels = []) => ({
    address: hex(address),
    size: 4,
    mnemonic,
    rendered,
    labels,
  });
  const listing = [
    row(0x1000, "mov", "mov x0, x1", ["_f"]),
    row(0x1004, "cmp", "cmp x0, #0"),
    row(0x1008, "b.eq", "b.eq 0x1010"),
    row(0x100c, "add", "add x0, x0, #1"),
    row(0x1010, "mov", "mov x1, x2"),
    row(0x1014, "ret", "ret"),
    row(0x1018, "nop", "nop"),
    row(0x101c, "mov", "mov x3, x4", ["_g"]),
  ];
  const model = graphModel(
    answer(
      [
        { id: 0, address: "0x1000", statements: 4, terminator: "cond_branch", targets: ["0x1010", "0x100c"] },
        { id: 1, address: "0x1010", statements: 2, terminator: "return", targets: [] },
      ],
      [{ from: "0x1000", to: "0x1010", kind: "taken" }],
    ),
    listing,
  );
  const held = graphContent(model, listing);
  assert.deepEqual(held.get("0x1000"), {
    lines: ["mov x0, x1", "cmp x0, #0", "b.eq 0x1010", "add x0, x0, #1"],
    more: 0,
    rows: 4,
  });
  // The last block runs to its return, not to the next function.
  assert.deepEqual(held.get("0x1010"), { lines: ["mov x1, x2", "ret"], more: 0, rows: 2 });

  // A long block shows its first lines and counts the rest.
  const many = Array.from({ length: 40 }, (_, n) => row(0x2000 + 4 * n, "mov", `mov x${n}, x0`));
  many.push(row(0x2000 + 160, "ret"));
  const big = graphModel(answer([{ ...block(0), address: "0x2000" }], []), many);
  const long = graphContent(big, many).get("0x2000");
  assert.equal(GRAPH_BLOCK_LINES, 12);
  assert.equal(long.lines.length, GRAPH_BLOCK_LINES);
  assert.equal(long.lines[0], "mov x0, x0");
  assert.equal(long.more, 41 - GRAPH_BLOCK_LINES);
  assert.equal(long.rows, 41);
  // The limit is a parameter.
  assert.equal(graphContent(big, many, 3).get("0x2000").lines.length, 3);

  // A block that the listing does not hold has no lines, and says so.
  const absent = graphContent(model, []);
  assert.deepEqual(absent.get("0x1000"), { lines: [], more: 0, rows: null });
  assert.deepEqual(graphContent(model, null).get("0x1010"), { lines: [], more: 0, rows: null });

  // Text is cut to a width the box can show.
  const wide = [row(0x3000, "ret", `ret ${"x".repeat(200)}`)];
  const cut = graphContent(graphModel(answer([{ ...block(0), address: "0x3000" }], []), wide), wide);
  const text = cut.get("0x3000").lines[0];
  assert.ok(text.length < 100);
  assert.ok(text.endsWith("…"));
});

test("graph_cursor_block_is_the_block_that_holds_the_row", async () => {
  const { graphModel, graphBlockAt } = await loadApp();

  const model = graphModel(diamond());
  assert.equal(graphBlockAt(model, "0x1000"), at(0));
  assert.equal(graphBlockAt(model, "0x1014"), at(1));
  assert.equal(graphBlockAt(model, "0x1020"), at(2));
  assert.equal(graphBlockAt(model, "0x1038"), at(3));
  // Before the function, or no row: none.
  assert.equal(graphBlockAt(model, "0xfff"), null);
  assert.equal(graphBlockAt(model, null), null);
  assert.equal(graphBlockAt(null, "0x1000"), null);
});

test("graph_keys_move_along_edges_and_between_siblings", async () => {
  const { graphModel, graphLayers, graphLayout, graphNeighbor } = await loadApp();

  const model = graphModel(diamond());
  const layout = graphLayout(model, { content: content(model) });
  const [left, right] = layout.layers[1];
  assert.equal(graphNeighbor(model, layout, at(0), "ArrowRight"), null);
  // Down goes to a successor: the one nearest below.
  assert.ok([left, right].includes(graphNeighbor(model, layout, at(0), "ArrowDown")));
  // Up goes to a predecessor.
  assert.equal(graphNeighbor(model, layout, at(3), "ArrowUp") !== null, true);
  assert.equal(graphNeighbor(model, layout, at(0), "ArrowUp"), null);
  assert.equal(graphNeighbor(model, layout, at(3), "ArrowDown"), null);
  // Left and right are the blocks beside it in its layer.
  assert.equal(graphNeighbor(model, layout, left, "ArrowRight"), right);
  assert.equal(graphNeighbor(model, layout, right, "ArrowLeft"), left);
  assert.equal(graphNeighbor(model, layout, left, "ArrowLeft"), null);
  assert.equal(graphNeighbor(model, layout, right, "ArrowRight"), null);

  // Every block that the entry reaches can be reached with the four arrows,
  // and every block at all with PageDown and PageUp, which go to the next
  // and the previous block in address order.
  const walk = (m, l, keys) => {
    const seen = new Set([m.entry]);
    const queue = [m.entry];
    while (queue.length) {
      const id = queue.shift();
      for (const key of keys) {
        const next = graphNeighbor(m, l, id, key);
        if (next !== null && !seen.has(next)) {
          seen.add(next);
          queue.push(next);
        }
      }
    }
    return seen;
  };
  for (const shape of [loop(), unreachable(), randomGraph(3, 25), randomGraph(9, 33), randomGraph(21, 40)]) {
    const m = graphModel(shape);
    const l = graphLayout(m, { content: content(m) });
    const reached = graphLayers(m).reachable;
    const arrows = walk(m, l, ["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight"]);
    for (const id of reached) {
      assert.ok(arrows.has(id), `${shape.function}: ${id} by the arrows`);
    }
    const paged = walk(m, l, ["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "PageDown", "PageUp"]);
    assert.equal(paged.size, m.nodes.length, shape.function);
  }
  assert.equal(graphNeighbor(model, layout, at(0), "PageDown"), at(1));
  assert.equal(graphNeighbor(model, layout, at(1), "PageUp"), at(0));
  assert.equal(graphNeighbor(model, layout, at(3), "PageDown"), null);
  assert.equal(graphNeighbor(model, layout, at(0), "PageUp"), null);

  // A loop's back edge counts: from the latch, Down is the header.
  const looped = graphModel(loop());
  const drawn = graphLayout(looped, { content: content(looped) });
  assert.equal(graphNeighbor(looped, drawn, at(2), "ArrowDown"), at(1));
  // Keys that are not arrows, and blocks that are not there: nothing.
  assert.equal(graphNeighbor(looped, drawn, at(2), "Enter"), null);
  assert.equal(graphNeighbor(looped, drawn, "0x1", "ArrowDown"), null);
});

test("graph_pan_and_zoom_keep_the_point_under_the_pointer", async () => {
  const { GRAPH_ZOOM, graphCenterOn, graphPan, graphZoomAt } = await loadApp();

  assert.ok(GRAPH_ZOOM.min < 1 && GRAPH_ZOOM.max > 1);
  const view = { x: 10, y: 20, k: 1 };

  // A point of the drawing under the pointer stays there.
  const pointer = { x: 300, y: 200 };
  const world = { x: (pointer.x - view.x) / view.k, y: (pointer.y - view.y) / view.k };
  const zoomed = graphZoomAt(view, 2, pointer);
  assert.equal(zoomed.k, 2);
  assert.ok(Math.abs(zoomed.x + world.x * zoomed.k - pointer.x) < 1e-9);
  assert.ok(Math.abs(zoomed.y + world.y * zoomed.k - pointer.y) < 1e-9);

  // The zoom is held between its limits, and the view stays put at a limit.
  assert.equal(graphZoomAt(view, 1e6, pointer).k, GRAPH_ZOOM.max);
  assert.equal(graphZoomAt(view, 1e-6, pointer).k, GRAPH_ZOOM.min);
  const atMax = { x: 5, y: 5, k: GRAPH_ZOOM.max };
  assert.deepEqual(graphZoomAt(atMax, 2, pointer), atMax);
  assert.deepEqual(graphZoomAt(view, 0, pointer), view);
  assert.deepEqual(graphZoomAt(view, Number.NaN, pointer), view);

  assert.deepEqual(graphPan(view, 5, -7), { x: 15, y: 13, k: 1 });

  // Centring puts the middle of a box in the middle of the area.
  const box = { x: 100, y: 400, width: 60, height: 40 };
  const centred = graphCenterOn(box, { width: 800, height: 600 }, 1);
  assert.equal(centred.k, 1);
  assert.equal(centred.x + (box.x + box.width / 2) * centred.k, 400);
  assert.equal(centred.y + (box.y + box.height / 2) * centred.k, 300);
  const closer = graphCenterOn(box, { width: 800, height: 600 }, 2);
  assert.equal(closer.x + (box.x + box.width / 2) * 2, 400);
  assert.equal(graphCenterOn(null, { width: 800, height: 600 }, 1), null);
});

test("graph_keys_in_the_view_are_read_by_one_function", async () => {
  const { graphKeyAction } = await loadApp();

  assert.deepEqual(graphKeyAction("+"), { action: "zoom", factor: 1.25 });
  assert.deepEqual(graphKeyAction("="), { action: "zoom", factor: 1.25 });
  assert.deepEqual(graphKeyAction("-"), { action: "zoom", factor: 0.8 });
  assert.deepEqual(graphKeyAction("_"), { action: "zoom", factor: 0.8 });
  assert.deepEqual(graphKeyAction("0"), { action: "reset" });
  assert.deepEqual(graphKeyAction("Enter"), { action: "go" });
  assert.deepEqual(graphKeyAction("ArrowDown"), { action: "move", key: "ArrowDown" });
  assert.deepEqual(graphKeyAction("PageDown"), { action: "move", key: "PageDown" });
  assert.deepEqual(graphKeyAction("PageUp"), { action: "move", key: "PageUp" });
  assert.deepEqual(graphKeyAction("ArrowLeft", { shift: true }), { action: "pan", dx: 80, dy: 0 });
  assert.deepEqual(graphKeyAction("ArrowUp", { shift: true }), { action: "pan", dx: 0, dy: 80 });
  assert.deepEqual(graphKeyAction("ArrowDown", { shift: true }), { action: "pan", dx: 0, dy: -80 });
  assert.deepEqual(graphKeyAction("ArrowRight", { shift: true }), { action: "pan", dx: -80, dy: 0 });
  // Escape is the page's: it closes the layer on top, which is this view.
  assert.equal(graphKeyAction("Escape"), null);
  assert.equal(graphKeyAction("d"), null);
  assert.equal(graphKeyAction("f"), null);
  assert.equal(graphKeyAction("ArrowDown", { ctrl: true }), null);
  assert.equal(graphKeyAction("Enter", { alt: true }), null);
  assert.equal(graphKeyAction("+", { meta: true }), null);
});

test("graph_request_goes_to_the_project_or_to_the_image", async () => {
  const { graphRequest } = await loadApp();

  // A project answers by the address of the function.
  assert.deepEqual(
    graphRequest({ project: "projects/one.damsel", imageId: "7", name: "_main", address: "0x1000" }),
    { url: "/api/projects/projects%2Fone.damsel/cfg/0x1000", init: {} },
  );
  // Without one, the image route, like the pseudocode: the symbol, and the
  // address the symbol starts at.
  const image = graphRequest({ project: null, imageId: "7", name: "_main", address: "0x1000" });
  assert.equal(image.url, "/api/images/7/cfg");
  assert.equal(image.init.method, "POST");
  assert.deepEqual(JSON.parse(image.init.body), {
    target: { kind: "symbol", value: "_main" },
    window: { from: "0x1000" },
    options: {},
  });
  assert.deepEqual(image.init.headers, { "Content-Type": "application/json" });
  // Neither: no request.
  assert.equal(graphRequest({ project: null, imageId: null, name: "_main", address: "0x1" }), null);
  assert.equal(graphRequest({ project: null, imageId: "7", name: null, address: null }), null);
});

test("graph_failures_say_what_happened", async () => {
  const { graphFailure } = await loadApp();

  const tooLarge = graphFailure(400, {
    code: "function_too_large",
    message: "function at 0x1000 is over the limits: more than 16384 instructions",
  });
  assert.equal(tooLarge.state, "too-large");
  assert.equal(tooLarge.retry, false);
  assert.match(tooLarge.message, /too large to draw/i);
  assert.ok(tooLarge.message.includes("more than 16384 instructions"));

  for (const code of ["function_not_found", "symbol_not_found"]) {
    const missing = graphFailure(404, { code, message: "symbol not found: x" });
    assert.equal(missing.state, "not-function");
    assert.equal(missing.retry, false);
    assert.match(missing.message, /no function/i);
  }

  // Anything else may pass: the reader can ask again.
  const server = graphFailure(500, { code: "store_error", message: "failed to list" });
  assert.equal(server.state, "failed");
  assert.equal(server.retry, true);
  assert.match(server.message, /could not be read/i);
  assert.equal(graphFailure(0, null).state, "failed");
  assert.equal(graphFailure(400, { code: "invalid_args", message: "nope" }).state, "failed");
  assert.equal(graphFailure(400, null).state, "failed");
});

test("graph_command_is_in_the_table_and_its_key_is_free", async () => {
  const { SHORTCUTS, shortcutAction, shortcutKeys, renderShortcutOverlay, paletteRows } =
    await loadApp();

  const command = SHORTCUTS.find((entry) => entry.action === "graph");
  assert.ok(command, "the table has a graph command");
  assert.deepEqual(command.match, [{ key: "f" }]);
  assert.match(command.title, /graph/i);
  assert.match(command.description, /graph/i);
  assert.equal(typeof command.run, "function");
  assert.equal(command.available({ image: false, rows: false }) !== null, true);
  assert.equal(command.available({ image: true, rows: false }) !== null, true);
  assert.equal(
    command.available({ image: true, rows: true, project: "none", references: false, target: false }),
    null,
  );

  // No other command starts with the same key. `f` as the second key of the
  // `c` chord (copy the function as text) is another key press.
  for (const other of SHORTCUTS) {
    if (other.action === "graph") {
      continue;
    }
    assert.ok(
      other.match[0].key.toLowerCase() !== "f",
      `${other.action} does not start with f`,
    );
  }
  assert.deepEqual(shortcutAction("f"), { action: "graph", prefix: null });
  assert.deepEqual(shortcutAction("F"), { action: "graph", prefix: null });
  // The key does nothing in a text field, with a modifier, or while a
  // dialog of the page is open, as the other keys.
  assert.deepEqual(shortcutAction("f", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("f", { ctrl: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("f", { modal: true }), { action: null, prefix: null });
  // After `c`, f is the second key of the copy-function chord only; after
  // any other first key it is nothing.
  assert.deepEqual(shortcutAction("f", { prefix: "c" }), { action: "copy-function-listing", prefix: null });
  assert.deepEqual(shortcutAction("f", { prefix: "x" }), { action: null, prefix: null });

  // The help list and the palette read the entry.
  assert.deepEqual(shortcutKeys(command), ["f"]);
  assert.ok(renderShortcutOverlay().includes(command.description));
  const rows = paletteRows({
    query: "graph",
    ctx: { image: true, rows: true, project: "none", references: false, target: false },
  });
  assert.ok(rows.some((row) => row.kind === "command" && row.action === "graph" && row.available));
});

test("escape_and_other_keys_before_the_graph_view_are_unchanged", async () => {
  const { shortcutAction } = await loadApp();

  // The table's other keys answer as before.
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
  assert.deepEqual(shortcutAction("c"), { action: null, prefix: "c" });
  assert.deepEqual(shortcutAction("a", { prefix: "c" }), { action: "copy-address", prefix: null });
  assert.deepEqual(shortcutAction("ArrowLeft", { alt: true }), { action: "back", prefix: null });
  // In a modal only the help key acts, and Escape.
  assert.deepEqual(shortcutAction("d", { modal: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("Escape", { modal: true }), { action: "cancel", prefix: null });
  assert.deepEqual(shortcutAction("?", { modal: true }), { action: "help", prefix: null });
});

test("graph_view_is_built_from_dom_calls_and_labelled", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  // Every function that draws the view builds nodes and sets text; none
  // makes markup from a name or an instruction.
  const drawing = [
    "svgNode",
    "drawGraph",
    "drawGraphList",
    "drawGraphBlock",
    "drawGraphEdge",
    "showGraphState",
    "openGraph",
    "closeGraph",
  ];
  for (const name of drawing) {
    const start = script.indexOf(`function ${name}(`);
    assert.ok(start >= 0, `app.js has ${name}`);
    const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
    assert.doesNotMatch(body, /innerHTML|insertAdjacentHTML|outerHTML|document\.write/, name);
  }
  assert.match(script, /createElementNS\(\s*"http:\/\/www\.w3\.org\/2000\/svg"/);

  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  assert.match(page, /id="graph-overlay"[^>]*hidden/s);
  assert.match(page, /role="dialog"[^>]*aria-modal="true"[^>]*aria-labelledby="graph-title"/s);
  assert.match(page, /id="graph-title"/);
  assert.match(page, /id="graph-button"/);
  assert.match(page, /id="graph-button"[^>]*aria-controls="graph-overlay"/s);
  assert.match(page, /id="graph-status"[^>]*role="status"/s);
  assert.match(page, /id="graph-retry"/);
  assert.match(page, /id="graph-close"/);
  assert.match(page, /id="graph-list"/);
});

test("graph_fit_shows_the_whole_drawing_up_to_scale_one", async () => {
  const { GRAPH_ZOOM, graphFit } = await loadApp();

  const area = { width: 800, height: 600 };
  // Larger than the area: scaled down, in the middle.
  const big = graphFit({ width: 1600, height: 1000 }, area);
  assert.equal(big.k, 0.5);
  assert.equal(big.x, 0);
  assert.equal(big.y, (600 - 500) / 2);
  // Smaller: not scaled up, in the middle.
  const small = graphFit({ width: 400, height: 200 }, area);
  assert.deepEqual(small, { x: 200, y: 200, k: 1 });
  // Never below the zoom limit.
  assert.equal(graphFit({ width: 100000, height: 100000 }, area).k, GRAPH_ZOOM.min);
  // An empty drawing is no division by zero.
  assert.ok(Number.isFinite(graphFit({ width: 0, height: 0 }, area).k));
});

test("graph_tag_takes_room_in_the_title_line_and_labels_name_the_block", async () => {
  const { graphModel, graphLayout, graphBlockLabel } = await loadApp();

  const model = graphModel(chain());
  const plain = new Map(model.nodes.map((node) => [node.id, { lines: [], more: 0, rows: 0 }]));
  const tagged = new Map(plain);
  tagged.set(at(0), { lines: [], more: 0, rows: 0, tag: "a much longer tag than the title" });
  const widthOf = (layout, id) => layout.boxes.find((box) => box.id === id).width;
  assert.ok(
    widthOf(graphLayout(model, { content: tagged }), at(0)) >
      widthOf(graphLayout(model, { content: plain }), at(0)),
  );

  const layout = graphLayout(model, { content: plain });
  const [first, second] = model.nodes;
  assert.equal(
    graphBlockLabel(first, { lines: ["ret"], more: 0, rows: 1 }, layout, true),
    "Block 0x1000, 1 instruction, 1 successor, 0 predecessors, holds the row selected in the listing",
  );
  assert.equal(
    graphBlockLabel(second, { lines: [], more: 0, rows: null }, layout, false),
    "Block 0x1010, 4 statements, 1 successor, 1 predecessor",
  );
});

// --- Review fixes: a hard cap, linear work, layers, keys and edge styles.

// A model of `count` blocks in the shape `graphModel` returns, built by hand
// so that it does not pass through the cap: each block has `fan` edges to the
// blocks after it.
const bigModel = (count, fan) => {
  const nodes = Array.from({ length: count }, (_, n) => ({
    id: at(n),
    address: at(n),
    statements: 1,
    terminator: "branch",
  }));
  const edges = [];
  for (let n = 0; n < count; n += 1) {
    for (let step = 1; step <= fan; step += 1) {
      if (n + step < count) {
        edges.push({ from: at(n), to: at(n + step), kind: "branch", at: at(n + step) });
      }
    }
  }
  return { name: "_big", nodes, edges, outside: [], entry: at(0) };
};

const timed = (work) => {
  const start = performance.now();
  const result = work();
  return { result, ms: performance.now() - start };
};

test("graph_a_hostile_answer_is_capped_before_any_work_is_done", async () => {
  const { graphModel, graphPlan, graphListRows, GRAPH_HARD_BLOCKS, GRAPH_HARD_EDGES } = await loadApp();
  assert.equal(GRAPH_HARD_BLOCKS, 4096);
  assert.equal(GRAPH_HARD_EDGES, 16384);

  // 10,000 blocks and 100,000 edges, as one answer.
  const count = 10000;
  const payload = answer(
    Array.from({ length: count }, (_, n) => block(n, "branch", [])),
    Array.from({ length: 100000 }, (_, n) => edge(n % count, (n * 7 + 1) % count)),
  );
  const made = timed(() => {
    const model = graphModel(payload);
    return { model, plan: graphPlan(model), rows: graphListRows(model) };
  });
  assert.ok(made.ms < 500, `the capped answer is dealt with at once (${made.ms.toFixed(0)} ms)`);
  assert.deepEqual(made.result.model.tooLarge, { blocks: count, edges: 100000 });
  assert.equal(made.result.model.nodes.length, 0);
  assert.equal(made.result.plan.mode, "list");
  assert.equal(made.result.plan.reason, "too_large");
  assert.deepEqual(made.result.plan.rows, []);
  assert.match(made.result.plan.message, /10000 blocks/);
  assert.match(made.result.plan.message, /100000 edges/);
  assert.deepEqual(made.result.rows, []);

  // Either count alone is enough, and the cap itself is still let through.
  const fewBlocks = answer([block(0)], Array.from({ length: GRAPH_HARD_EDGES + 1 }, () => edge(0, 0)));
  assert.ok(graphModel(fewBlocks).tooLarge);
  const atCap = graphModel(line(GRAPH_HARD_BLOCKS));
  assert.equal(atCap.tooLarge, undefined);
  assert.equal(atCap.nodes.length, GRAPH_HARD_BLOCKS);
  assert.equal(graphPlan(atCap).reason, "too_many_blocks");
});

test("graph_list_rows_and_layers_do_work_in_proportion_to_the_size", async () => {
  const { graphListRows, graphLayers, graphBackEdges } = await loadApp();
  const model = bigModel(10000, 10);
  assert.equal(model.edges.length > 99000, true);
  const rows = timed(() => graphListRows(model));
  assert.ok(rows.ms < 1000, `list rows of 10000 blocks and ~100000 edges (${rows.ms.toFixed(0)} ms)`);
  assert.equal(rows.result.length, 10000);
  assert.equal(rows.result[0].successors.length, 10);
  assert.equal(rows.result[9999].successors.length, 0);
  const layers = timed(() => graphLayers(model));
  assert.ok(layers.ms < 1500, `layers of the same (${layers.ms.toFixed(0)} ms)`);
  assert.equal(layers.result.layer.get(at(9999)), 9999);
  assert.equal(graphBackEdges(model).length, 0);
});

test("graph_a_command_from_the_palette_closes_the_graph_unless_it_belongs_to_it", async () => {
  const { SHORTCUTS, commandKeepsGraph, paletteRowKeepsGraph } = await loadApp();
  // One rule: the graph itself, the help list and Escape keep the view.
  assert.deepEqual(
    SHORTCUTS.filter((entry) => commandKeepsGraph(entry.action)).map((entry) => entry.action).sort(),
    ["cancel", "graph", "help"],
  );
  for (const action of ["bookmark", "references", "calls", "strings", "hex", "next-function", "goto", "rename"]) {
    assert.equal(commandKeepsGraph(action), false, action);
  }
  assert.equal(commandKeepsGraph("no-such-command"), false);
  // Names and addresses of the palette go elsewhere, so they close it too.
  assert.equal(paletteRowKeepsGraph({ kind: "command", action: "graph" }), true);
  assert.equal(paletteRowKeepsGraph({ kind: "command", action: "bookmark" }), false);
  assert.equal(paletteRowKeepsGraph({ kind: "name", name: "_main" }), false);
  assert.equal(paletteRowKeepsGraph({ kind: "address", address: "0x1000" }), false);
  assert.equal(paletteRowKeepsGraph(null), false);
});

test("graph_escape_closes_the_layer_on_top", async () => {
  const { graphEscapeLayer } = await loadApp();
  assert.equal(graphEscapeLayer({}), "graph");
  assert.equal(graphEscapeLayer({ help: false, goto: false, note: false }), "graph");
  assert.equal(graphEscapeLayer({ help: true }), "help");
  assert.equal(graphEscapeLayer({ goto: true }), "goto");
  assert.equal(graphEscapeLayer({ note: true }), "note");
  // Help, the go-to box and the note box sit above the view; the go-to
  // box and the note box above the help list is not asked for, help first.
  assert.equal(graphEscapeLayer({ help: true, goto: true, note: true }), "help");
  assert.equal(graphEscapeLayer({ goto: true, note: true }), "goto");
});

test("graph_keys_that_would_scroll_the_page_are_the_views", async () => {
  const { graphKeyAction, graphNeighbor, graphLayout, graphModel } = await loadApp();
  assert.deepEqual(graphKeyAction("Home"), { action: "move", key: "Home" });
  assert.deepEqual(graphKeyAction("End"), { action: "move", key: "End" });
  assert.deepEqual(graphKeyAction(" "), { action: "none" });
  assert.equal(graphKeyAction("Home", { ctrl: true }), null);
  assert.equal(graphKeyAction(" ", { alt: true }), null);

  const model = graphModel(diamond());
  const layout = graphLayout(model, {});
  // Home is the entry block, End the last block in address order.
  assert.equal(graphNeighbor(model, layout, at(3), "Home"), at(0));
  assert.equal(graphNeighbor(model, layout, at(1), "End"), at(3));
});

test("graph_edge_kinds_differ_in_their_line_and_the_legend_says_the_same", async () => {
  const { GRAPH_EDGE_STYLES, graphEdgeStyle, graphLegend } = await loadApp();
  const kinds = ["taken", "fallthrough", "branch"];
  // Each kind has a line of its own, apart from its colour.
  const lines = kinds.map((kind) => GRAPH_EDGE_STYLES[kind].dash);
  assert.equal(new Set(lines).size, 3, "the three dash patterns differ");
  for (const kind of kinds) {
    assert.deepEqual(graphEdgeStyle(kind, false), { kind, dash: GRAPH_EDGE_STYLES[kind].dash, start: false });
    // A back edge keeps the line of its kind and adds a mark at its start.
    assert.deepEqual(graphEdgeStyle(kind, true), { kind, dash: GRAPH_EDGE_STYLES[kind].dash, start: true });
  }
  // An unknown kind is drawn as an unconditional edge.
  assert.equal(graphEdgeStyle("odd", false).kind, "branch");
  // The legend is made from the same table: one item for each kind, and
  // one for back edges that shows the mark and names where they run.
  const legend = graphLegend();
  assert.deepEqual(legend.map((item) => item.kind + (item.back ? "+back" : "")), [
    "taken",
    "fallthrough",
    "branch",
    "branch+back",
  ]);
  for (const item of legend) {
    assert.equal(item.dash, GRAPH_EDGE_STYLES[item.kind].dash);
    assert.equal(item.start, item.back);
  }
  assert.match(legend[3].label, /back edge/);
  assert.match(legend[3].label, /right/);
  assert.ok(legend.every((item) => typeof item.label === "string" && item.label !== ""));
});

test("graph_page_locks_the_scroll_behind_it_and_closes_on_navigation_it_did_not_start", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  const css = await readFile(new URL("../styles.css", import.meta.url), "utf8");
  // The root does not scroll while the view is open, and the lock is lifted
  // when it closes.
  assert.match(css, /html\.graph-open\s*\{[^}]*overflow:\s*hidden/s);
  assert.match(script, /classList\.add\("graph-open"\)/);
  assert.match(script, /classList\.remove\("graph-open"\)/);
  // A new place from the browser's Back or a hash change is not the view's.
  assert.match(script, /addEventListener\("popstate",\s*closeGraph\)/);
  assert.match(script, /addEventListener\("hashchange",\s*closeGraph\)/);
});
