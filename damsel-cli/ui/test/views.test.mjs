// Copy formats of a row, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("copy_formats", async () => {
  const { copyText, opcodeText, COPY_KINDS, bytesFromHexRows } = await loadApp();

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

  // An x86_64 row has no opcode word: the server sends 0 and the page
  // leaves it out.
  const wide = { address: "0x11a0", size: 5, opcode: 0, rendered: "mov eax, #0x14" };
  assert.equal(copyText("row", wide, { architecture: "x86_64" }), "0x11a0  mov eax, #0x14");
  assert.equal(opcodeText(wide, "x86_64"), "");
  assert.equal(opcodeText(instruction, "arm64"), "0xd10083ff");
  assert.equal(opcodeText({ ...instruction, opcode: 0 }, "arm64"), "0x0");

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

test("hex_highlights_selection", async () => {
  const { hexRequest, hexView, HEX_ROWS, shortcutAction } = await loadApp();

  assert.equal(HEX_ROWS, 8);
  const sections = [
    { name: "__TEXT:__text", shortName: "__text", address: 0x100000460, size: 0x200 },
    { name: "__TEXT:__const", shortName: "__const", address: "0x100000668", size: 20 },
  ];

  // Rows of 16 bytes on 16-byte borders, two rows before the selection.
  assert.deepEqual(hexRequest("0x1000004a4", sections), { address: "0x100000480", length: 128 });
  assert.deepEqual(hexRequest(0x1000004af, sections), { address: "0x100000480", length: 128 });
  assert.deepEqual(hexRequest("0x1000004b0", sections), { address: "0x100000490", length: 128 });
  // Not before the start of the section, not past its end.
  assert.deepEqual(hexRequest("0x100000464", sections), { address: "0x100000460", length: 128 });
  assert.deepEqual(hexRequest("0x10000065c", sections), { address: "0x100000630", length: 48 });
  assert.deepEqual(hexRequest("0x100000670", sections), { address: "0x100000668", length: 20 });
  // No section holds the address: nothing to ask for.
  assert.equal(hexRequest("0x10", sections), null);
  assert.equal(hexRequest("0x100000460", []), null);
  assert.equal(hexRequest("main", sections), null);
  assert.equal(hexRequest("0x100000460", undefined), null);

  const payload = {
    address: "0x100000480",
    rows: [
      {
        address: "0x100000480",
        hex: "ff 83 00 d1 fd 7b 01 a9 fd 43 00 91 48 65 6c 6c".split(" "),
        ascii: ".....{...C..Hell",
      },
      { address: "0x100000490", hex: ["6f", "00", "c0", "03"], ascii: "o..." },
    ],
  };
  // The held rows are enough while they hold every byte of the selected
  // instruction; then the server is not asked again.
  const { hexCovers } = await loadApp();
  assert.equal(hexCovers(payload, "0x100000480", 4), true);
  assert.equal(hexCovers(payload, 0x10000048e, 4), true);
  assert.equal(hexCovers(payload, "0x100000490", 4), true);
  assert.equal(hexCovers(payload, "0x100000492", 4), false);
  assert.equal(hexCovers(payload, "0x100000494", 4), false);
  assert.equal(hexCovers(payload, "0x10000047c", 4), false);
  assert.equal(hexCovers(payload, "0x100000493", undefined), true);
  assert.equal(hexCovers(payload, "main", 4), false);
  assert.equal(hexCovers(null, "0x100000480", 4), false);
  // Rows that do not follow one another do not hold an instruction between them.
  const gap = { rows: [payload.rows[0], { address: "0x1000004a0", hex: ["00", "00", "00", "00"] }] };
  assert.equal(hexCovers(gap, "0x10000048e", 4), false);
  assert.equal(hexCovers(gap, "0x1000004a0", 4), true);

  // The bytes of the selected instruction are marked, across a row border.
  const rows = hexView(payload, { address: "0x10000048e", size: 4 });
  assert.equal(rows.length, 2);
  assert.equal(rows[0].address, "0x100000480");
  assert.equal(rows[0].bytes.length, 16);
  assert.deepEqual(rows[0].bytes[0], { hex: "ff", char: ".", selected: false });
  assert.deepEqual(rows[0].bytes[12], { hex: "48", char: "H", selected: false });
  assert.deepEqual(rows[0].bytes[14], { hex: "6c", char: "l", selected: true });
  assert.deepEqual(rows[0].bytes[15], { hex: "6c", char: "l", selected: true });
  assert.deepEqual(
    rows[1].bytes.map((byte) => byte.selected),
    [true, true, false, false],
  );
  assert.equal(rows[1].address, "0x100000490");
  // Without a selection, or with one elsewhere, nothing is marked.
  for (const selection of [null, { address: "0x100000400", size: 4 }, { address: "main", size: 4 }]) {
    assert.ok(hexView(payload, selection).every((row) => row.bytes.every((byte) => !byte.selected)));
  }
  // An answer of another form gives no rows; a damaged row is left out.
  assert.deepEqual(hexView(null, null), []);
  assert.deepEqual(hexView({ rows: "x" }, null), []);
  assert.equal(hexView({ rows: [null, { address: "zz", hex: ["00"] }, payload.rows[1]] }, null).length, 1);
  // A byte that is not two hex digits is shown as it is not: "??".
  assert.deepEqual(hexView({ rows: [{ address: "0x10", hex: ["<b>"], ascii: "" }] }, null)[0].bytes, [
    { hex: "??", char: ".", selected: false },
  ]);

  assert.deepEqual(shortcutAction("h"), { action: "hex", prefix: null });
});

test("hex_rows_from_compact_answer", async () => {
  const { expandHex, hexView, hexCovers, bytesFromHexRows } = await loadApp();

  // The hex route answers the bytes in base64. 20 bytes from 0x100000480:
  // ff 83 00 d1 fd 7b 01 a9 fd 43 00 91 "Hell" "o" 00 c0 03
  const bytes = [
    0xff, 0x83, 0x00, 0xd1, 0xfd, 0x7b, 0x01, 0xa9, 0xfd, 0x43, 0x00, 0x91, 0x48, 0x65, 0x6c,
    0x6c, 0x6f, 0x00, 0xc0, 0x03,
  ];
  const answer = {
    address: "0x100000480",
    section: "__TEXT:__text",
    length: 20,
    data: Buffer.from(bytes).toString("base64"),
  };
  const expanded = expandHex(answer);
  assert.deepEqual(expanded.rows, [
    {
      address: "0x100000480",
      hex: "ff 83 00 d1 fd 7b 01 a9 fd 43 00 91 48 65 6c 6c".split(" "),
      ascii: ".....{...C..Hell",
    },
    { address: "0x100000490", hex: ["6f", "00", "c0", "03"], ascii: "o..." },
  ]);
  assert.equal(expanded.section, "__TEXT:__text");

  // The helpers of the hex pane and of the byte copy read the expanded form.
  assert.equal(hexCovers(expanded, "0x100000490", 4), true);
  assert.equal(hexCovers(expanded, "0x100000492", 4), false);
  assert.deepEqual(bytesFromHexRows(expanded, 4), ["ff", "83", "00", "d1"]);
  const rows = hexView(expanded, { address: "0x10000048e", size: 4 });
  assert.deepEqual(rows[0].bytes[14], { hex: "6c", char: "l", selected: true });
  assert.deepEqual(rows[1].bytes[1], { hex: "00", char: ".", selected: true });

  // A kernel address stays exact; a space is a printable character.
  const high = expandHex({ address: "0xfffffff007004100", data: Buffer.from(" ~\x7f").toString("base64") });
  assert.deepEqual(high.rows, [{ address: "0xfffffff007004100", hex: ["20", "7e", "7f"], ascii: " ~." }]);

  // No bytes: no rows. An answer in rows passes through as it is.
  assert.deepEqual(expandHex({ address: "0x10", data: "" }).rows, []);
  const inRows = { address: "0x10", rows: [{ address: "0x10", hex: ["00"], ascii: "." }] };
  assert.equal(expandHex(inRows), inRows);
  // Damaged answers give no rows instead of throwing.
  assert.deepEqual(expandHex({ address: "0x10", data: "!!!" }).rows, []);
  assert.deepEqual(expandHex({ address: "main", data: "AAAA" }).rows, []);
  assert.equal(expandHex(null), null);
});

// The decompile request names the function by its symbol and by the
// address of the row that starts it: an ELF can define one name at several
// addresses (static functions), and the address tells which one is meant.
test("pseudocode_request_names_the_function_start", async () => {
  const { pseudocodeRequest } = await loadApp();

  assert.deepEqual(pseudocodeRequest({ name: "usage", address: "0x4011d6" }), {
    target: { kind: "symbol", value: "usage" },
    window: { from: "0x4011d6" },
    options: {},
  });
});

test("pseudocode_follows_selection", async () => {
  const { pseudocodeTarget, pseudocodeView, pseudocodeRow, shortcutAction, loadSettings } =
    await loadApp();

  // The listing: two functions; rows carry the symbols at their address.
  const row = (address, labels = []) => ({ address, size: 4, labels });
  const listing = [
    row("0x100000460", ["_exported_sum"]),
    row("0x100000464"),
    row("0x1000004a0", ["_helper", "_helper_alias"]),
    row("0x1000004a4"),
    row("0x1000004b8", ["_main"]),
    row("0x1000004d0"),
  ];
  // The function of a row is the nearest symbol start at or above it.
  assert.deepEqual(pseudocodeTarget(listing, 0), { name: "_exported_sum", address: "0x100000460" });
  assert.deepEqual(pseudocodeTarget(listing, 1), { name: "_exported_sum", address: "0x100000460" });
  assert.deepEqual(pseudocodeTarget(listing, 3), { name: "_helper", address: "0x1000004a0" });
  assert.deepEqual(pseudocodeTarget(listing, 5), { name: "_main", address: "0x1000004b8" });
  // No symbol starts above the row, or there is no such row: no function.
  assert.equal(pseudocodeTarget([row("0x10"), row("0x14")], 1), null);
  assert.equal(pseudocodeTarget([{ address: "0x10", labels: "main" }], 0), null);
  // The first label that is a name counts.
  assert.deepEqual(pseudocodeTarget([{ address: "0x10", labels: [null, "", "_f"] }], 0), {
    name: "_f",
    address: "0x10",
  });
  assert.equal(pseudocodeTarget([{ address: "0x10", labels: [] }], 0), null);
  assert.equal(pseudocodeTarget(listing, -1), null);
  assert.equal(pseudocodeTarget(listing, 9), null);
  assert.equal(pseudocodeTarget(undefined, 0), null);

  // The answer of the pseudocode route as it is now (`checked_div` of an
  // x86_64 ELF): a line has the addresses of the instructions it stands
  // for, and `block`, the start of its basic block (null for the first and
  // last lines).
  const current = {
    function: "checked_div",
    lines: [
      { id: "201390.201390.signature.0", block: null, addresses: ["0x201390"], text: "fn checked_div() {" },
      { id: "201390.201390.stmt.0", block: "0x201390", addresses: ["0x201390"], text: "flags = (esi & esi);" },
      { id: "201390.201392.branch.0", block: "0x201390", addresses: ["0x201392"], text: "if ((esi & esi) == 0) { goto L_20139a; } else { goto L_201394; }" },
      { id: "201390.201394.label.0", block: "0x201394", addresses: ["0x201394"], text: "L_201394:" },
      { id: "201390.201394.stmt.0", block: "0x201394", addresses: ["0x201394"], text: "eax = edi;" },
      { id: "201390.201396.stmt.0", block: "0x201394", addresses: ["0x201396"], text: "/* unknown: cdq */" },
      { id: "201390.201396.stmt.1", block: "0x201394", addresses: ["0x201396"], text: "edx = unknown(cdq);" },
      { id: "201390.201397.stmt.0", block: "0x201394", addresses: ["0x201397"], text: "/* unknown: idiv esi */" },
      { id: "201390.201397.stmt.1", block: "0x201394", addresses: ["0x201397"], text: "eax = unknown(idiv);" },
      { id: "201390.201397.stmt.2", block: "0x201394", addresses: ["0x201397"], text: "edx = unknown(idiv);" },
      { id: "201390.201399.return.0", block: "0x201394", addresses: ["0x201399"], text: "return;" },
      { id: "201390.20139a.label.0", block: "0x20139a", addresses: ["0x20139a"], text: "L_20139a:" },
      { id: "201390.20139a.trap.0", block: "0x20139a", addresses: ["0x20139a"], text: "trap;" },
      { id: "201390.end", block: null, addresses: [], text: "}" },
    ],
  };
  const currentMarks = (address) => pseudocodeView(current, address).map((line) => line.mark);
  // The row of an instruction marks the lines that stand for it as exact
  // and the other lines of its block as block.
  assert.deepEqual(currentMarks("0x201396"), [
    "", "", "", "block", "block", "exact", "exact", "block", "block", "block", "block", "", "", "",
  ]);
  assert.deepEqual(currentMarks(0x201390), [
    "exact", "exact", "block", "", "", "", "", "", "", "", "", "", "", "",
  ]);
  assert.deepEqual(currentMarks("0x20139a"), [
    "", "", "", "", "", "", "", "", "", "", "", "exact", "exact", "",
  ]);
  // A row no line stands for (inside `idiv`) marks the block it is in.
  assert.deepEqual(currentMarks("0x201398"), [
    "", "", "", "block", "block", "block", "block", "block", "block", "block", "block", "", "", "",
  ]);
  assert.deepEqual(currentMarks("0x201380"), new Array(14).fill(""));
  assert.deepEqual(currentMarks(null), new Array(14).fill(""));
  // A line leads to the row of the instruction it stands for.
  const currentListing = [0x201390, 0x201392, 0x201394, 0x201396, 0x201397, 0x201399, 0x20139a].map(
    (value) => ({ address: `0x${value.toString(16)}` }),
  );
  const currentLines = pseudocodeView(current, null);
  assert.equal(pseudocodeRow(currentLines[5], currentListing), 3);
  assert.equal(pseudocodeRow(currentLines[2], currentListing), 1);
  assert.equal(pseudocodeRow(currentLines[13], currentListing), -1);

  // An if/else: `} else {` and `}` stand for the jumps that end the arms
  // and belong to the arms' blocks (an x86_64 diamond at 0x1000).
  const diamond = {
    function: "f",
    lines: [
      { id: "1000.1000.signature.0", block: null, addresses: ["0x1000"], text: "fn f() {" },
      { id: "1000.1000.stmt.0", block: "0x1000", addresses: ["0x1000"], text: "flags = (edi - 0x1);" },
      { id: "1000.1003.if.0", block: "0x1000", addresses: ["0x1003"], text: "if (edi == 0x1) {" },
      { id: "1000.100c.stmt.0", block: "0x100c", addresses: ["0x100c"], text: "eax = 0x3;" },
      { id: "1000.1011.else.0", block: "0x100c", addresses: ["0x1011"], text: "} else {" },
      { id: "1000.1005.stmt.0", block: "0x1005", addresses: ["0x1005"], text: "eax = 0x2;" },
      { id: "1000.100a.close.0", block: "0x1005", addresses: ["0x100a"], text: "}" },
      { id: "1000.1013.return.0", block: "0x1013", addresses: ["0x1013"], text: "return;" },
      { id: "1000.end", block: null, addresses: [], text: "}" },
    ],
  };
  const diamondMarks = (address) => pseudocodeView(diamond, address).map((line) => line.mark);
  assert.deepEqual(diamondMarks("0x1011"), ["", "", "", "block", "exact", "", "", "", ""]);
  assert.deepEqual(diamondMarks("0x100a"), ["", "", "", "", "", "block", "exact", "", ""]);
  assert.deepEqual(diamondMarks("0x1003"), ["", "block", "exact", "", "", "", "", "", ""]);

  // An older answer has no `block`: a line's first address is the start of
  // its basic block, and a call line also has the address of the call.
  const payload = {
    function: "_main",
    lines: [
      { text: "fn _main() {", addresses: ["0x1000004b8"] },
      { text: "sp = (sp - 0x20);", addresses: ["0x1000004b8"] },
      { text: "puts();", addresses: ["0x1000004b8", "0x1000004d0"] },
      { text: "w0 = 0x2;", addresses: ["0x1000004e0"] },
      { text: "sub_100000460();", addresses: ["0x1000004e0", "0x1000004e8"] },
      { text: "}", addresses: [] },
    ],
  };
  const marks = (address) => pseudocodeView(payload, address).map((line) => line.mark);
  // A row inside the first block marks the lines of that block.
  assert.deepEqual(marks("0x1000004bc"), ["block", "block", "block", "", "", ""]);
  assert.deepEqual(marks(0x1000004b8), ["block", "block", "block", "", "", ""]);
  // The row of a call marks the call line exactly, the rest of its block as block.
  assert.deepEqual(marks("0x1000004d0"), ["block", "block", "exact", "", "", ""]);
  assert.deepEqual(marks("0x1000004e8"), ["", "", "", "block", "exact", ""]);
  assert.deepEqual(marks("0x1000004e4"), ["", "", "", "block", "block", ""]);
  // A row before the function, or no row: nothing is marked.
  assert.deepEqual(marks("0x1000004a0"), ["", "", "", "", "", ""]);
  assert.deepEqual(marks(null), ["", "", "", "", "", ""]);
  // The text is kept; a damaged line is left out; another form gives no lines.
  assert.equal(pseudocodeView(payload, null)[2].text, "puts();");
  assert.equal(pseudocodeView({ lines: [{ text: 5 }, { text: "x", addresses: "0x10" }] }, null).length, 1);
  assert.deepEqual(pseudocodeView({ pseudocode: [] }, "0x10"), []);
  assert.deepEqual(pseudocodeView(null, "0x10"), []);

  // The row a line leads to: its call, else the start of its block; the
  // row has to be in the listing.
  const lines = pseudocodeView(payload, null);
  assert.equal(pseudocodeRow(lines[2], listing), 5);
  assert.equal(pseudocodeRow(lines[1], listing), 4);
  assert.equal(pseudocodeRow(lines[4], listing), -1);
  assert.equal(pseudocodeRow(lines[5], listing), -1);
  // A row that the listing filter hides is not led to (the listing would
  // select some other row instead).
  assert.equal(pseudocodeRow(lines[2], listing, [0, 4, 5]), 5);
  assert.equal(pseudocodeRow(lines[1], listing, [0, 5]), -1);
  assert.equal(pseudocodeRow(lines[1], listing, []), -1);
  // A row after the last block start counts to the last block: the answer
  // has no end address.
  assert.deepEqual(marks("0x100000500"), ["", "", "", "block", "block", ""]);

  assert.deepEqual(shortcutAction("d"), { action: "pseudocode", prefix: null });
  assert.deepEqual(shortcutAction("d", { typing: true }), { action: null, prefix: null });
  const stored = (value) => ({ getItem: () => JSON.stringify(value) });
  assert.equal(loadSettings(stored({ pseudocode: true })).pseudocode, true);
  assert.equal(loadSettings(stored({ pseudocode: "yes" })).pseudocode, false);
  assert.equal(loadSettings(stored({})).pseudocode, false);
});
