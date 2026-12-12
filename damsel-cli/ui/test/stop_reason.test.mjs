// The listing header names why a listing stopped in words, not with the
// server's identifier (CSS upper-cases it, so `TargetRangeEnd` read as
// `TARGETRANGEEND`).
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("stop_reason_label", async () => {
  const { stopReasonLabel } = await loadApp();
  assert.equal(stopReasonLabel("InstructionLimitReached"), "row limit reached");
  assert.equal(stopReasonLabel("TargetRangeEnd"), "end of range");
  assert.equal(stopReasonLabel("DecodeError"), "decode error");
  assert.equal(stopReasonLabel(undefined), "");
});
