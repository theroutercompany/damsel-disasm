// Pure helpers of app.js under `node --test`. app.js is a plain browser
// script, so it runs here in a bare context (no DOM, no window) and its
// top-level function declarations are read from that context's global.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const app = vm.createContext({});
vm.runInContext(readFileSync(new URL("../app.js", import.meta.url), "utf8"), app, {
  filename: "app.js",
});

test("address_helpers", () => {
  assert.equal(app.formatAddress(0x100000460), "0x100000460");
  assert.equal(app.formatAddress("4294968416"), "0x100000460");
  assert.equal(app.formatAddress("0xFFFF_FFFF_FFFF_FFFF"), "0xffffffffffffffff");
  assert.equal(app.formatAddress("0x1_0000_0000_0000_0000"), "n/a");
  assert.equal(app.formatAddress(-1), "n/a");
  assert.equal(app.formatAddress(1.5), "n/a");
  assert.equal(app.formatAddress(null), "n/a");
  assert.equal(app.formatAddress("main"), "n/a");

  assert.equal(app.addressBigInt(" 0x10 "), 16n);
  assert.equal(app.addressBigInt(16n), 16n);
  assert.equal(app.addressBigInt(-16n), null);
  assert.equal(app.addressBigInt({}), null);
});

test("escape_html", () => {
  assert.equal(
    app.escapeHtml(`<a href="x">'&'</a>`),
    "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;",
  );
  assert.equal(app.escapeHtml(42), "42");
});
