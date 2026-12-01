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
