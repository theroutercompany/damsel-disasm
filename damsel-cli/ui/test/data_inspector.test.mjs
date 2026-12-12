// The data inspector (#509) under `node --test`: the selected bytes read as
// typed values. These are its pure parts; the DOM is built from them in
// app.js.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const sections = [
  { name: "__TEXT:__text", address: "0x100000000", size: "0x100" },
  { name: "__DATA:__got", address: "0x100008000", size: "0x40" },
];

const row = (rows, id) => rows.find((entry) => entry.id === id);
const texts = (entry) => entry.values.map((value) => value.text);

test("data_endianness_defaults_to_little_for_every_supported_target", async () => {
  const { dataEndianness } = await loadApp();
  for (const architecture of ["arm64", "arm64e", "x86_64", "aarch64", undefined, null]) {
    assert.equal(dataEndianness(architecture), "little");
  }
});

test("data_integers_read_each_width_in_both_byte_orders", async () => {
  const { readInteger } = await loadApp();
  const bytes = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
  assert.equal(readInteger(bytes, 1, false, true), 1n);
  assert.equal(readInteger(bytes, 2, false, true), 0x0201n);
  assert.equal(readInteger(bytes, 2, false, false), 0x0102n);
  assert.equal(readInteger(bytes, 4, false, true), 0x04030201n);
  assert.equal(readInteger(bytes, 4, false, false), 0x01020304n);
  assert.equal(readInteger(bytes, 8, false, true), 0x0807060504030201n);
  assert.equal(readInteger(bytes, 8, false, false), 0x0102030405060708n);
});

test("data_integers_signed_values_are_negative_when_the_top_bit_is_set", async () => {
  const { readInteger } = await loadApp();
  assert.equal(readInteger([0xff], 1, true, true), -1n);
  assert.equal(readInteger([0x80], 1, true, true), -128n);
  assert.equal(readInteger([0x00, 0x80], 2, true, true), -32768n);
  assert.equal(readInteger([0x80, 0x00], 2, true, false), -32768n);
  assert.equal(readInteger([0xff, 0xff, 0xff, 0xff], 4, true, true), -1n);
  assert.equal(readInteger([0xff, 0xff, 0xff, 0xff], 4, false, true), 4294967295n);
});

test("data_integers_beyond_2_pow_53_stay_exact", async () => {
  const { readInteger } = await loadApp();
  const max = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
  assert.equal(readInteger(max, 8, false, true), 18446744073709551615n);
  assert.equal(readInteger(max, 8, true, true), -1n);
  // 2^53 + 1 is not representable as a Number.
  const odd = [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00];
  assert.equal(readInteger(odd, 8, false, true), 9007199254740993n);
  const low = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80];
  assert.equal(readInteger(low, 8, true, true), -9223372036854775808n);
});

test("data_integers_with_too_few_bytes_are_null", async () => {
  const { readInteger } = await loadApp();
  assert.equal(readInteger([1, 2, 3], 4, false, true), null);
  assert.equal(readInteger([], 1, false, true), null);
  assert.equal(readInteger([1, 2, 3, 4, 5, 6, 7], 8, false, true), null);
});

test("data_floats_decode_both_widths_and_byte_orders", async () => {
  const { readFloat, formatFloat } = await loadApp();
  assert.equal(readFloat([0x00, 0x00, 0x80, 0x3f], 4, true), 1);
  assert.equal(readFloat([0x3f, 0x80, 0x00, 0x00], 4, false), 1);
  assert.equal(readFloat([0, 0, 0, 0, 0, 0, 0xf0, 0x3f], 8, true), 1);
  assert.equal(readFloat([0x3f, 0xf0, 0, 0, 0, 0, 0, 0], 8, false), 1);
  assert.equal(readFloat([0, 0, 0xc0, 0x3f], 4, true), 1.5);
  assert.equal(formatFloat(1, 4), "1");
  assert.equal(formatFloat(-2.5, 8), "-2.5");
  // 0.1f is not 0.1, but it prints as the float32 it is.
  assert.equal(formatFloat(readFloat([0xcd, 0xcc, 0xcc, 0x3d], 4, true), 4), "0.1");
  assert.equal(readFloat([1, 2, 3], 4, true), null);
});

test("data_floats_name_nan_infinities_and_negative_zero", async () => {
  const { readFloat, formatFloat } = await loadApp();
  assert.equal(formatFloat(readFloat([0x00, 0x00, 0xc0, 0x7f], 4, true), 4), "NaN");
  assert.equal(formatFloat(readFloat([0x00, 0x00, 0x80, 0x7f], 4, true), 4), "Infinity");
  assert.equal(formatFloat(readFloat([0x00, 0x00, 0x80, 0xff], 4, true), 4), "-Infinity");
  assert.equal(formatFloat(readFloat([0, 0, 0, 0, 0, 0, 0xf8, 0x7f], 8, true), 8), "NaN");
  assert.equal(formatFloat(readFloat([0, 0, 0, 0, 0, 0, 0xf0, 0xff], 8, true), 8), "-Infinity");
  assert.equal(formatFloat(readFloat([0, 0, 0, 0, 0, 0, 0, 0x80], 8, true), 8), "-0");
});

test("data_string_preview_stops_at_nul_and_escapes", async () => {
  const { cstringPreview } = await loadApp();
  const hello = [...Buffer.from("hi\n\"\\\tz")].concat([0, 0x41]);
  const preview = cstringPreview(hello);
  assert.equal(preview.text, 'hi\\n\\"\\\\\\tz');
  assert.equal(preview.length, 7);
  assert.equal(preview.terminated, true);
  assert.equal(preview.truncated, false);
  // Bytes that are not printable ASCII are escaped, never passed through.
  assert.equal(cstringPreview([0x3c, 0x01, 0xff, 0x7f, 0x00]).text, "<\\x01\\xff\\x7f");
  assert.equal(cstringPreview([0x00, 0x41]).text, "");
  assert.equal(cstringPreview([0x00, 0x41]).terminated, true);
});

test("data_string_preview_is_capped_at_64_bytes", async () => {
  const { cstringPreview } = await loadApp();
  const long = new Array(100).fill(0x61);
  const preview = cstringPreview(long);
  assert.equal(preview.text.length, 64);
  assert.equal(preview.truncated, true);
  assert.equal(preview.terminated, false);
  const exact = cstringPreview(new Array(10).fill(0x62));
  assert.equal(exact.truncated, false);
  assert.equal(exact.terminated, false);
  assert.equal(cstringPreview([]).text, "");
});

test("data_pointer_target_names_the_section_a_value_lands_in", async () => {
  const { pointerTarget } = await loadApp();
  assert.deepEqual(pointerTarget(0x100008010n, sections, null), {
    section: "__DATA:__got",
    symbol: null,
    address: "0x100008010",
  });
  assert.equal(pointerTarget(0x100008040n, sections, null), null);
  assert.equal(pointerTarget(0xffffffffffffffffn, sections, null), null);
  assert.equal(pointerTarget(0n, sections, null), null);
  // Size is exclusive at the end, inclusive at the start.
  assert.equal(pointerTarget(0x100000000n, sections, null).section, "__TEXT:__text");
  assert.equal(pointerTarget(0x1000000ffn, sections, null).section, "__TEXT:__text");
  assert.equal(pointerTarget(0x100000100n, sections, null), null);
});

test("data_pointer_target_names_a_function_that_starts_there", async () => {
  const { pointerTarget } = await loadApp();
  const functions = [{ name: "_main", address: "0x100000040" }];
  assert.equal(pointerTarget(0x100000040n, sections, functions).symbol, "_main");
  assert.equal(pointerTarget(0x100000044n, sections, functions).symbol, null);
});

test("data_request_asks_for_64_bytes_inside_the_section", async () => {
  const { dataRequest } = await loadApp();
  assert.deepEqual(dataRequest("0x100008000", sections), { address: "0x100008000", length: 64 });
  // Near the end of a section only what is left.
  assert.deepEqual(dataRequest("0x100008030", sections), { address: "0x100008030", length: 16 });
  assert.equal(dataRequest("0x200000000", sections), null);
  assert.equal(dataRequest("n/a", sections), null);
  assert.equal(dataRequest("0x100008000", null), null);
});

test("data_bytes_come_from_the_hex_route_answer", async () => {
  const { dataBytes } = await loadApp();
  const payload = { address: "0x100008000", length: 4, data: Buffer.from([1, 2, 255, 0]).toString("base64") };
  assert.deepEqual(dataBytes(payload), [1, 2, 255, 0]);
  assert.equal(dataBytes(null), null);
  assert.equal(dataBytes({ address: "0x1", data: "!!!" }), null);
});

test("data_rows_decode_the_bytes_in_the_chosen_order", async () => {
  const { dataRows } = await loadApp();
  const bytes = [0x00, 0x00, 0x80, 0x3f, 0xff, 0xff, 0xff, 0xff, 0x41, 0x42, 0x43, 0x00, 0, 0, 0, 0];
  const little = dataRows(bytes, { little: true, sections, functions: null });
  assert.deepEqual(texts(row(little, "uint8")), ["0", "0x00"]);
  assert.deepEqual(texts(row(little, "int32")), ["1065353216", "0x3f800000"]);
  assert.deepEqual(texts(row(little, "uint16")), ["0", "0x0000"]);
  assert.equal(texts(row(little, "float32"))[0], "1");
  assert.deepEqual(texts(row(little, "uint64")), ["18446744070479937536", "0xffffffff3f800000"]);
  assert.deepEqual(texts(row(little, "int64")), ["-3229614080", "0xffffffff3f800000"]);
  const big = dataRows(bytes, { little: false, sections, functions: null });
  assert.deepEqual(texts(row(big, "uint32")), ["32831", "0x0000803f"]);
});

test("data_rows_negative_signed_values_show_twos_complement_hex", async () => {
  const { dataRows } = await loadApp();
  const bytes = [0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];
  const rows = dataRows(bytes, { little: true, sections, functions: null });
  assert.deepEqual(texts(row(rows, "int8")), ["-2", "0xfe"]);
  assert.deepEqual(texts(row(rows, "int16")), ["-2", "0xfffe"]);
  assert.deepEqual(texts(row(rows, "int32")), ["-2", "0xfffffffe"]);
  assert.deepEqual(texts(row(rows, "int64")), ["-2", "0xfffffffffffffffe"]);
});

test("data_rows_say_what_is_missing_when_the_bytes_run_out", async () => {
  const { dataRows } = await loadApp();
  const rows = dataRows([1, 2, 3], { little: true, sections, functions: null });
  assert.deepEqual(texts(row(rows, "uint16")), ["513", "0x0201"]);
  assert.equal(row(rows, "uint32").values.length, 0);
  assert.match(row(rows, "uint32").short, /needs 4 bytes.*3/);
  assert.match(row(rows, "float64").short, /needs 8 bytes.*3/);
  assert.match(row(rows, "pointer").short, /needs 8 bytes/);
  assert.equal(row(dataRows([], { little: true, sections, functions: null }), "uint8").short !== undefined, true);
});

test("data_rows_pointer_links_to_an_address_inside_the_image", async () => {
  const { dataRows } = await loadApp();
  const into = [0x10, 0x80, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
  const rows = dataRows(into, { little: true, sections, functions: null });
  const pointer = row(rows, "pointer");
  assert.equal(pointer.values[0].text, "0x100008010");
  assert.equal(pointer.values[0].jump, "0x100008010");
  assert.match(pointer.note, /__DATA:__got/);
  // The same bytes, read the other way, land nowhere: no link.
  const flipped = dataRows(into, { little: false, sections, functions: null });
  assert.equal(row(flipped, "pointer").values[0].jump, undefined);
  assert.equal(row(flipped, "pointer").note, "");
});

test("data_rows_include_the_string_preview", async () => {
  const { dataRows } = await loadApp();
  const rows = dataRows([...Buffer.from("ok\n"), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], {
    little: true,
    sections,
    functions: null,
  });
  assert.equal(row(rows, "string").values[0].text, '"ok\\n"');
});

// A read that failed for a reason that may pass (no answer, a server error)
// is read again when the row is selected again; a refusal (4xx) is kept.
test("data_read_retries_only_a_failure_that_may_pass", async () => {
  const { dataReadIsFinal } = await loadApp();
  assert.equal(dataReadIsFinal(200), true);
  assert.equal(dataReadIsFinal(404), true);
  assert.equal(dataReadIsFinal(400), true);
  assert.equal(dataReadIsFinal(500), false);
  assert.equal(dataReadIsFinal(503), false);
  assert.equal(dataReadIsFinal(null), false);
});
