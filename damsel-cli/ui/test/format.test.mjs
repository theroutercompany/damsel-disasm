// Value formatting and session-token helpers of app.js under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

test("format_value_rules", async () => {
  const { formatValue } = await loadApp();

  // A count or a size is a decimal number, never an address.
  assert.equal(formatValue(1, "count"), "1");
  assert.equal(formatValue(16, "size"), "16");
  assert.equal(formatValue(16), "16");
  // A negative value keeps its sign.
  assert.equal(formatValue(-8, "displacement"), "-8");
  assert.equal(formatValue(-1, "addend"), "-1");
  assert.equal(formatValue(-1, "target_address"), "-1");
  // Address keys render as hex while the server still sends numbers.
  assert.equal(formatValue(0x100000460, "address"), "0x100000460");
  assert.equal(formatValue(16, "target"), "0x10");
  assert.equal(formatValue(16, "stub_address"), "0x10");
  assert.equal(formatValue(16, "class_pointer"), "0x10");
  assert.equal(formatValue(16, "pointer"), "0x10");
  assert.equal(formatValue(16, "table_base"), "0x10");
  assert.equal(formatValue(16, "base"), "0x10");
  assert.equal(formatValue(16, "target_stub"), "0x10");
  // Exact strings from the server pass through unchanged.
  assert.equal(formatValue("0xfffffff007004000", "address"), "0xfffffff007004000");
  assert.equal(formatValue("-9223372036854775808", "displacement"), "-9223372036854775808");
  assert.equal(formatValue("18446744073709551615", "value"), "18446744073709551615");
  // The key applies to the elements of a list.
  assert.equal(formatValue([16, 32], "targets"), "[16, 32]");
  assert.equal(formatValue([16, "sp", false], "address"), "[0x10, sp, false]");
  assert.equal(formatValue(1.5, "address"), "1.5");
  assert.equal(formatValue(null, "address"), "null");
  assert.equal(formatValue(true, "address"), "true");
  assert.equal(formatValue({ base: "x8" }, "address"), '{"base":"x8"}');
});

function fakeWindow(hash, stored = null) {
  const store = new Map(stored === null ? [] : [["damsel-token", stored]]);
  const replaced = [];
  return {
    replaced,
    store,
    location: { hash, pathname: "/", search: "?x=1" },
    sessionStorage: {
      getItem: (key) => (store.has(key) ? store.get(key) : null),
      setItem: (key, value) => store.set(key, value),
    },
    history: { replaceState: (_state, _title, url) => replaced.push(url) },
  };
}

test("token_read_on_hashchange", async () => {
  const { readSessionToken } = await loadApp();

  // At load: the token leaves the address bar and is kept for the tab.
  const atLoad = fakeWindow("#token=abc123");
  assert.equal(readSessionToken(atLoad), "abc123");
  assert.deepEqual(atLoad.replaced, ["/?x=1"]);
  assert.equal(atLoad.store.get("damsel-token"), "abc123");

  // Pasting the printed URL into the same tab changes only the fragment.
  // The new token replaces the stored one and the fragment is cleared.
  const pasted = fakeWindow("#token=def456", "abc123");
  assert.equal(readSessionToken(pasted), "def456");
  assert.deepEqual(pasted.replaced, ["/?x=1"]);
  assert.equal(pasted.store.get("damsel-token"), "def456");

  // A fragment without a token leaves the stored token and the URL alone.
  const other = fakeWindow("#section", "abc123");
  assert.equal(readSessionToken(other), "abc123");
  assert.deepEqual(other.replaced, []);

  const none = fakeWindow("");
  assert.equal(readSessionToken(none), null);

  // Storage that throws still yields the token from the fragment.
  const blocked = fakeWindow("#a=1&token=0f");
  blocked.sessionStorage.setItem = () => {
    throw new Error("blocked");
  };
  assert.equal(readSessionToken(blocked), "0f");
  assert.deepEqual(blocked.replaced, ["/?x=1"]);
});

test("hashchange_updates_the_token_requests_send", async () => {
  const { installTokenRefresh } = await loadApp();

  const win = fakeWindow("");
  const listeners = {};
  win.addEventListener = (name, listener) => {
    listeners[name] = listener;
  };
  const seen = [];
  installTokenRefresh(win, (token) => seen.push(token));
  assert.equal(typeof listeners.hashchange, "function");

  win.location.hash = "#token=aa11";
  listeners.hashchange();
  assert.deepEqual(seen, ["aa11"]);
  assert.deepEqual(win.replaced, ["/?x=1"]);

  // A fragment change without a token changes nothing.
  win.location.hash = "#elsewhere";
  listeners.hashchange();
  assert.deepEqual(seen, ["aa11"]);
});

test("recovered_values_show_hex", async () => {
  const { renderObjectBlock } = await loadApp();

  // A recovered register value is most often an address.
  const recovered = renderObjectBlock(
    "Recovered Values",
    [{ register: "x8", value: 0x100008000 }],
    ["value"],
  );
  assert.match(recovered, /0x100008000/);
  // An operand `value` stays decimal; `value_hex` sits beside it.
  const operands = renderObjectBlock("Operands", [{ type: "immediate_unsigned", value: 16 }]);
  assert.match(operands, />16</);
  assert.doesNotMatch(operands, /0x10/);
});

test("exact_operand_values_show_decimal", async () => {
  const { renderObjectBlock } = await loadApp();

  // The server sends a 64-bit operand value as an exact hex string. It is a
  // quantity, so it is shown in decimal, without loss above 2^53.
  const operands = renderObjectBlock(
    "Operands",
    [
      { type: "immediate_unsigned", value: "0x2a", value_hex: "0x2a" },
      { type: "immediate_unsigned", value: "0xffffffffffffffff" },
      { type: "immediate_signed", value: "-8" },
      { type: "label", target: "0xfffffff007004108", display: "0x10" },
    ],
    [],
    ["value"],
  );
  assert.match(operands, />42</);
  assert.match(operands, />18446744073709551615</);
  assert.match(operands, />-8</);
  // Only the named keys: an address and a display text stay as they are.
  assert.match(operands, />0xfffffff007004108</);
  assert.match(operands, />0x2a</);
  assert.match(operands, />0x10</);
  // A recovered value keeps its hex form.
  const recovered = renderObjectBlock("Recovered Values", [{ value: "0x100008000" }], ["value"]);
  assert.match(recovered, />0x100008000</);
});
