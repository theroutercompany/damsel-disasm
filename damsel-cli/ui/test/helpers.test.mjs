// Pure helpers of app.js under `node --test` (Node 22.7 or newer).
//
// app.js is the page's module script. It is imported here as it is served:
// no build step, no framework, no stand-in for the page. Outside a page it
// defines its functions and wires nothing up.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("address_helpers", async () => {
  const { formatAddress, addressBigInt } = await loadApp();

  assert.equal(formatAddress(0x100000460), "0x100000460");
  assert.equal(formatAddress("4294968416"), "0x100000460");
  assert.equal(formatAddress(" 0x10 "), "0x10");
  assert.equal(formatAddress(0n), "0x0");
  // The full unsigned 64-bit range survives; a JS number would round it.
  assert.equal(formatAddress("18446744073709551615"), "0xffffffffffffffff");
  assert.equal(formatAddress("0xFFFF_FFFF_FFFF_FFFF"), "0xffffffffffffffff");
  assert.equal(formatAddress("0x1_0000_0000_0000_0000"), "n/a");
  assert.equal(formatAddress(-1), "n/a");
  assert.equal(formatAddress(1.5), "n/a");
  assert.equal(formatAddress(null), "n/a");
  assert.equal(formatAddress(undefined), "n/a");
  assert.equal(formatAddress(""), "n/a");
  assert.equal(formatAddress("main"), "n/a");
  assert.equal(formatAddress("0x"), "n/a");

  assert.equal(addressBigInt(" 0x10 "), 16n);
  assert.equal(addressBigInt("16"), 16n);
  assert.equal(addressBigInt(16), 16n);
  assert.equal(addressBigInt(16n), 16n);
  assert.equal(addressBigInt(-16n), null);
  assert.equal(addressBigInt("-16"), null);
  assert.equal(addressBigInt({}), null);
});

test("escape_html", async () => {
  const { escapeHtml } = await loadApp();

  assert.equal(
    escapeHtml(`<a href="x">'&'</a>`),
    "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;",
  );
  assert.equal(escapeHtml("&amp;"), "&amp;amp;");
  assert.equal(escapeHtml(42), "42");
});

test("format_value", async () => {
  const { formatValue } = await loadApp();

  assert.equal(formatValue(null), "null");
  assert.equal(formatValue(undefined), "null");
  assert.equal(formatValue(16), "0x10");
  assert.equal(formatValue(1.5), "1.5");
  assert.equal(formatValue(true), "true");
  assert.equal(formatValue("x0"), "x0");
  assert.equal(formatValue([1, "sp", false]), "[0x1, sp, false]");
  assert.equal(formatValue({ base: "x8" }), '{"base":"x8"}');
});
