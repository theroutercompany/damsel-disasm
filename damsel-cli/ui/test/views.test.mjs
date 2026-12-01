// Copy formats of a row, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("copy_formats", async () => {
  const { copyText, COPY_KINDS, bytesFromHexRows } = await loadApp();

  const instruction = {
    address: "0xfffffff007004004",
    size: 4,
    opcode: 0xd10083ff,
    rendered: "sub sp, sp, #0x20",
  };
  const context = {
    bytes: ["ff", "83", "00", "d1"],
    permalink: "http://127.0.0.1:4000/#/a/0xfffffff007004004",
  };

  assert.equal(copyText("address", instruction, context), "0xfffffff007004004");
  assert.equal(copyText("instruction", instruction, context), "sub sp, sp, #0x20");
  assert.equal(
    copyText("row", instruction, context),
    "0xfffffff007004004  0xd10083ff  sub sp, sp, #0x20",
  );
  assert.equal(copyText("bytes", instruction, context), "ff 83 00 d1");
  assert.equal(copyText("c-array", instruction, context), "{ 0xff, 0x83, 0x00, 0xd1 }");
  assert.equal(copyText("permalink", instruction, context), context.permalink);

  // A numeric address from an older server gives the same text.
  assert.equal(copyText("address", { ...instruction, address: 0x100000460 }, context), "0x100000460");

  // Nothing to copy is null, never an empty or made-up string.
  assert.equal(copyText("bytes", instruction, { ...context, bytes: null }), null);
  assert.equal(copyText("bytes", instruction, { ...context, bytes: [] }), null);
  assert.equal(copyText("c-array", instruction, { ...context, bytes: null }), null);
  assert.equal(copyText("permalink", instruction, { ...context, permalink: "" }), null);
  assert.equal(copyText("address", { ...instruction, address: "main" }, context), null);
  assert.equal(copyText("address", null, context), null);
  assert.equal(copyText("unknown", instruction, context), null);
  // Bytes that are not two hex digits are refused.
  assert.equal(copyText("bytes", instruction, { ...context, bytes: ["ff", "<b>"] }), null);

  assert.deepEqual(COPY_KINDS, ["address", "instruction", "row", "bytes", "c-array", "permalink"]);
  for (const kind of COPY_KINDS) {
    assert.equal(typeof copyText(kind, instruction, context), "string", kind);
  }

  // The hex route answers in rows of 16; an instruction can span two rows.
  assert.deepEqual(
    bytesFromHexRows({ rows: [{ hex: ["ff", "83"] }, { hex: ["00", "d1", "c0"] }] }, 4),
    ["ff", "83", "00", "d1"],
  );
  // Fewer bytes than the instruction has is no answer.
  assert.equal(bytesFromHexRows({ rows: [{ hex: ["ff"] }] }, 4), null);
  assert.equal(bytesFromHexRows({}, 4), null);
  assert.equal(bytesFromHexRows(null, 4), null);
  assert.equal(bytesFromHexRows({ rows: [{ hex: ["ff", "83", "00", "d1"] }] }, 0), null);
});

test("hover_preview_cached", async () => {
  const { createPreviewCache, previewRequest, previewLines, PREVIEW_ROWS } = await loadApp();

  assert.equal(PREVIEW_ROWS, 8);
  assert.deepEqual(previewRequest("0x1000004a0"), {
    target: { kind: "address", value: "0x1000004a0" },
    window: { limit: "8" },
    options: { includeAnnotations: false, includeValueFlow: false, includeAnalysis: false },
  });

  const calls = [];
  let fail = false;
  const cache = createPreviewCache(async (address) => {
    calls.push(address);
    if (fail) {
      throw new Error("server away");
    }
    return { address };
  }, 3);

  // One request per address, also while the first is still under way.
  const [first, second] = await Promise.all([cache.get("0x10"), cache.get("0x10")]);
  assert.deepEqual(first, { address: "0x10" });
  assert.equal(second, first);
  assert.equal(await cache.get("0x10"), first);
  assert.equal(await cache.get(0x10), first);
  assert.deepEqual(calls, ["0x10"]);

  // A failure gives null and is asked again the next time.
  fail = true;
  assert.equal(await cache.get("0x20"), null);
  fail = false;
  assert.deepEqual(await cache.get("0x20"), { address: "0x20" });
  assert.deepEqual(calls, ["0x10", "0x20", "0x20"]);

  // No address, no request.
  assert.equal(await cache.get("main"), null);
  assert.equal(calls.length, 3);

  // The cache holds a few answers; the one unused the longest goes first.
  await cache.get("0x30");
  await cache.get("0x10");
  await cache.get("0x40");
  assert.equal(calls.length, 5);
  await cache.get("0x10");
  await cache.get("0x30");
  await cache.get("0x40");
  assert.equal(calls.length, 5);
  await cache.get("0x20");
  assert.equal(calls.length, 6);

  // Another image starts from nothing: an answer that was held is asked for
  // again.
  cache.clear();
  await cache.get("0x40");
  assert.equal(calls.length, 7);

  // An answer that arrives after `clear` is not kept for the next image.
  let release;
  const slow = createPreviewCache(
    (address) =>
      new Promise((resolve) => {
        calls.push(`slow ${address}`);
        release = () => resolve({ address });
      }),
  );
  const early = slow.get("0x50");
  await Promise.resolve();
  slow.clear();
  const late = slow.get("0x50");
  await Promise.resolve();
  release();
  assert.notEqual(late, early);
  assert.equal(calls.filter((call) => call === "slow 0x50").length, 2);

  // A failure that arrives late does not drop a newer answer for the address.
  let reject;
  let attempt = 0;
  const flaky = createPreviewCache((address) => {
    attempt += 1;
    return attempt === 1
      ? new Promise((_, no) => {
          reject = () => no(new Error("late"));
        })
      : Promise.resolve({ address, attempt });
  });
  const failing = flaky.get("0x60");
  await Promise.resolve();
  flaky.clear();
  const fresh = await flaky.get("0x60");
  reject();
  assert.equal(await failing, null);
  assert.equal(await flaky.get("0x60"), fresh);
  assert.equal(attempt, 2);

  // What the popover shows: at most 8 rows of address and text.
  const payload = {
    instructions: Array.from({ length: 12 }, (_, n) => ({
      address: 0x1000 + n * 4,
      rendered: n === 0 ? "sub sp, sp, #0x10" : `nop ; ${n}`,
    })),
  };
  const lines = previewLines(payload);
  assert.equal(lines.length, 8);
  assert.deepEqual(lines[0], { address: "0x1000", text: "sub sp, sp, #0x10" });
  assert.deepEqual(lines[7], { address: "0x101c", text: "nop ; 7" });
  assert.deepEqual(previewLines({ instructions: [] }), []);
  assert.deepEqual(previewLines(null), []);
  assert.deepEqual(previewLines({ instructions: [null, { address: "main" }, { address: 4 }] }), [
    { address: "0x4", text: "" },
  ]);
});

test("operand_highlight", async () => {
  const { tokenizeRendered, operandKey, renderRenderedText } = await loadApp();

  // w8 and x8 are one register; so are the named forms of x29, x30, sp, zr.
  assert.equal(operandKey("x8"), "x8");
  assert.equal(operandKey("w8"), "x8");
  assert.equal(operandKey("W8"), "x8");
  assert.equal(operandKey("x30"), "x30");
  assert.equal(operandKey("lr"), "x30");
  assert.equal(operandKey("fp"), "x29");
  assert.equal(operandKey("w29"), "x29");
  assert.equal(operandKey("wsp"), "sp");
  assert.equal(operandKey("sp"), "sp");
  assert.equal(operandKey("wzr"), "xzr");
  // Not registers: other names are themselves, by exact case.
  assert.equal(operandKey("x31"), "x31");
  assert.equal(operandKey("w31"), "w31");
  // Names that every object has are plain names too.
  assert.equal(operandKey("constructor"), "constructor");
  assert.equal(operandKey("__proto__"), "__proto__");
  assert.equal(operandKey("toString"), "toString");
  assert.equal(operandKey("w8x"), "w8x");
  assert.equal(operandKey("_objc_msgSend"), "_objc_msgSend");
  assert.equal(operandKey("rax"), "rax");

  // The mnemonic is not an operand; numbers and punctuation are not either.
  const tokens = tokenizeRendered("ldr w8, [sp, #0xc]");
  assert.deepEqual(tokens, [
    { text: "ldr", key: null },
    { text: " ", key: null },
    { text: "w8", key: "x8" },
    { text: ", [", key: null },
    { text: "sp", key: "sp" },
    { text: ", #0xc]", key: null },
  ]);
  // The text is kept exactly.
  for (const text of [
    "bl _objc_msgSend",
    "stp fp, lr, [sp, #0x10]",
    "b.ne 0x1000004a0",
    "mov x8, #-16",
    "adrp x0, 0x100004000 ; page",
    "ret",
    "",
    "movq %rax, -0x8(%rbp)",
  ]) {
    assert.equal(tokenizeRendered(text).map((token) => token.text).join(""), text, text);
  }
  const keys = (text) =>
    tokenizeRendered(text)
      .map((token) => token.key)
      .filter((key) => key !== null);
  assert.deepEqual(keys("bl _objc_msgSend"), ["_objc_msgSend"]);
  assert.deepEqual(keys("stp fp, lr, [sp, #0x10]"), ["x29", "x30", "sp"]);
  assert.deepEqual(keys("b.ne 0x1000004a0"), []);
  assert.deepEqual(keys("mov x8, #-16"), ["x8"]);
  assert.deepEqual(keys("ret"), []);
  assert.deepEqual(keys("movq %rax, -0x8(%rbp)"), ["rax", "rbp"]);
  assert.deepEqual(keys("bl -[Greeter greet:]"), ["Greeter", "greet"]);
  assert.deepEqual(keys(42), []);

  // Every use of the picked register is marked, in either width.
  const html = renderRenderedText("add w0, w8, #0x5", "x8");
  assert.equal(
    html,
    'add <span class="operand" data-operand="x0">w0</span>, ' +
      '<span class="operand is-highlighted" data-operand="x8">w8</span>, #0x5',
  );
  assert.ok(renderRenderedText("ldr x8, [x8]", "x8").split("is-highlighted").length === 3);
  assert.ok(!renderRenderedText("ldr x9, [x10]", "x8").includes("is-highlighted"));
  assert.ok(!renderRenderedText("ldr x9, [x10]", null).includes("is-highlighted"));
  // Text from the binary is escaped.
  assert.equal(
    renderRenderedText("bl <b>&x", null),
    'bl &lt;<span class="operand" data-operand="b">b</span>&gt;&amp;<span class="operand" data-operand="x">x</span>',
  );
});
