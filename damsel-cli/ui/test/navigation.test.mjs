// Location, history, recent list, shortcuts and restored state of app.js
// under `node --test`. Every helper takes its window or storage as an
// argument, so the tests pass fakes and need no page.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

function fakeStorage(initial = {}) {
  const store = new Map(Object.entries(initial));
  return {
    store,
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
    removeItem: (key) => store.delete(key),
  };
}

const throwingStorage = {
  getItem: () => {
    throw new Error("blocked");
  },
  setItem: () => {
    throw new Error("blocked");
  },
  removeItem: () => {
    throw new Error("blocked");
  },
};

// A window with a real history stack, enough for pushState and popstate.
function fakeWindow(hash = "") {
  const listeners = {};
  const entries = [{ state: null, hash }];
  let index = 0;
  const win = {
    location: { pathname: "/", search: "", hash },
    addEventListener: (name, listener) => {
      listeners[name] = listener;
    },
    history: {
      get state() {
        return entries[index].state;
      },
      get length() {
        return entries.length;
      },
      pushState: (state, _title, url) => {
        entries.splice(index + 1);
        entries.push({ state, hash: url.slice(url.indexOf("#")) });
        index += 1;
        win.location.hash = entries[index].hash;
      },
      replaceState: (state, _title, url) => {
        const at = url.indexOf("#");
        entries[index] = { state, hash: at === -1 ? "" : url.slice(at) };
        win.location.hash = entries[index].hash;
      },
      back: () => move(-1),
      forward: () => move(1),
    },
  };
  function move(step) {
    if (index + step < 0 || index + step >= entries.length) {
      return;
    }
    index += step;
    win.location.hash = entries[index].hash;
    listeners.popstate?.({ state: entries[index].state });
  }
  return win;
}

test("hash_round_trip", async () => {
  const { formatLocationHash, parseLocationHash } = await loadApp();

  assert.equal(formatLocationHash("0x100000460"), "#/a/0x100000460");
  assert.equal(formatLocationHash(0x100000460), "#/a/0x100000460");
  // A kernel address keeps every bit.
  assert.equal(formatLocationHash("0xfffffff007004004"), "#/a/0xfffffff007004004");
  assert.equal(formatLocationHash("main"), "");
  assert.equal(formatLocationHash(null), "");

  for (const address of ["0x0", "0x100000460", "0xfffffff007004004", "0xffffffffffffffff"]) {
    assert.equal(parseLocationHash(formatLocationHash(address)), address);
  }
  assert.equal(parseLocationHash("#/a/0X100000460"), "0x100000460");
  assert.equal(parseLocationHash("#/a/0x00000460"), "0x460");

  // Anything else is not a location, the session token included.
  for (const hash of [
    "",
    "#",
    "#token=abc123",
    "#/a/",
    "#/a/main",
    "#/a/0x",
    "#/a/0x1g",
    "#/a/0x10/extra",
    "#/a/0x10000000000000000",
    "#/b/0x10",
    "/a/0x10",
  ]) {
    assert.equal(parseLocationHash(hash), null, hash);
  }
});

test("history_back_forward", async () => {
  const { createNavigator } = await loadApp();

  const win = fakeWindow("");
  const seen = [];
  const navigator = createNavigator(win, (address) => seen.push(address));

  // The first place takes over the entry the page was opened with.
  navigator.visit("0x1000");
  assert.equal(win.history.length, 1);
  assert.equal(win.location.hash, "#/a/0x1000");
  navigator.visit("0x2000");
  navigator.visit("0x3000");
  assert.equal(win.history.length, 3);
  assert.equal(win.location.hash, "#/a/0x3000");
  assert.equal(navigator.current(), "0x3000");

  // Visiting the place the page is already at adds no entry.
  navigator.visit("0x3000");
  navigator.visit(0x3000);
  assert.equal(win.history.length, 3);

  // Back and forward report the place and add no entry themselves.
  navigator.back();
  assert.deepEqual(seen, ["0x2000"]);
  navigator.visit("0x2000");
  assert.equal(win.history.length, 3);
  navigator.back();
  navigator.forward();
  navigator.forward();
  assert.deepEqual(seen, ["0x2000", "0x1000", "0x2000", "0x3000"]);
  // Forward at the newest entry does nothing.
  navigator.forward();
  assert.equal(seen.length, 4);

  // A jump after going back drops the forward entries, like a browser.
  navigator.back();
  navigator.visit("0x4000");
  assert.equal(win.history.length, 3);
  navigator.forward();
  assert.equal(seen.at(-1), "0x2000");
  assert.equal(navigator.current(), "0x4000");

  // An invalid address is not a place.
  navigator.visit("main");
  assert.equal(win.history.length, 3);
});

test("history_follows_a_typed_or_pasted_location", async () => {
  const { createNavigator } = await loadApp();

  // An entry made by the browser (a pasted link, an edited fragment) has no
  // state; the place comes from the fragment.
  const win = fakeWindow("#/a/0x1000");
  const seen = [];
  const navigator = createNavigator(win, (address) => seen.push(address));
  assert.equal(navigator.current(), "0x1000");
  win.history.pushState(null, "", "/#/a/0x5000");
  win.history.back();
  assert.deepEqual(seen, ["0x1000"]);
  win.history.forward();
  assert.deepEqual(seen, ["0x1000", "0x5000"]);

  // A fragment that is no location is ignored.
  win.history.pushState(null, "", "/#token=abc");
  win.history.back();
  win.history.forward();
  assert.deepEqual(seen, ["0x1000", "0x5000", "0x5000"]);
});

test("recent_capped_at_50", async () => {
  const { recordRecent, RECENT_LIMIT, loadRecent, saveRecent } = await loadApp();

  assert.equal(RECENT_LIMIT, 50);
  let list = [];
  for (let n = 1; n <= 60; n += 1) {
    list = recordRecent(list, { address: `0x${(n * 16).toString(16)}`, label: `f${n}`, time: n });
  }
  assert.equal(list.length, 50);
  // Newest first; the ten oldest fell off.
  assert.equal(list[0].label, "f60");
  assert.equal(list.at(-1).label, "f11");

  // Visiting a listed place again moves it to the front, with its new time.
  const again = recordRecent(list, { address: list[5].address, label: "again", time: 99 });
  assert.equal(again.length, 50);
  assert.deepEqual(again[0], { address: list[5].address, label: "again", time: 99 });
  assert.equal(again.filter((entry) => entry.address === list[5].address).length, 1);
  // The input list is not changed.
  assert.equal(list[0].label, "f60");

  // An entry without a valid address is not recorded.
  assert.equal(recordRecent(list, { address: "main", label: "x", time: 1 }), list);

  // The list survives a reload: it is stored per file.
  const storage = fakeStorage();
  saveRecent(storage, "kernel", again);
  assert.deepEqual(loadRecent(storage, "kernel"), again);
  assert.deepEqual(loadRecent(storage, "other"), []);
  // Stored data that is not a list of places is dropped, not trusted.
  storage.setItem("damsel-recent:kernel", '{"not":"a list"}');
  assert.deepEqual(loadRecent(storage, "kernel"), []);
  storage.setItem(
    "damsel-recent:kernel",
    JSON.stringify([{ address: "0x10", label: "ok", time: 1 }, { address: "<img>", label: 2 }, null]),
  );
  assert.deepEqual(loadRecent(storage, "kernel"), [{ address: "0x10", label: "ok", time: 1 }]);
});

test("help_overlay_lists_keys", async () => {
  const { SHORTCUTS, shortcutAction, renderShortcutOverlay } = await loadApp();

  const html = renderShortcutOverlay();
  assert.ok(SHORTCUTS.length >= 9);
  for (const shortcut of SHORTCUTS) {
    assert.ok(html.includes(`<kbd>`), "keys are marked up");
    assert.ok(html.includes(shortcut.description), shortcut.description);
    for (const key of shortcut.keys) {
      assert.ok(html.includes(`<kbd>${key}</kbd>`), `${shortcut.action}: ${key}`);
    }
  }

  // The key handler reads the same table, so the overlay cannot drift.
  assert.deepEqual(shortcutAction("?"), { action: "help", prefix: null });
  assert.deepEqual(shortcutAction("ArrowLeft", { alt: true }), { action: "back", prefix: null });
  assert.deepEqual(shortcutAction("ArrowRight", { alt: true }), { action: "forward", prefix: null });
  assert.deepEqual(shortcutAction("ArrowLeft"), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("c"), { action: null, prefix: "c" });
  assert.deepEqual(shortcutAction("a", { prefix: "c" }), { action: "copy-address", prefix: null });
  assert.deepEqual(shortcutAction("i", { prefix: "c" }), { action: "copy-instruction", prefix: null });
  assert.deepEqual(shortcutAction("r", { prefix: "c" }), { action: "copy-row", prefix: null });
  assert.deepEqual(shortcutAction("b", { prefix: "c" }), { action: "copy-bytes", prefix: null });
  assert.deepEqual(shortcutAction("c", { prefix: "c" }), { action: "copy-c-array", prefix: null });
  assert.deepEqual(shortcutAction("p", { prefix: "c" }), { action: "copy-permalink", prefix: null });
  // An unknown second key ends the prefix and does nothing.
  assert.deepEqual(shortcutAction("z", { prefix: "c" }), { action: null, prefix: null });
  // Every action in the table is reachable through the handler.
  const reachable = new Set();
  for (const shortcut of SHORTCUTS) {
    const [first, second] = shortcut.match;
    const options = { alt: Boolean(first.alt) };
    let result = shortcutAction(first.key, options);
    if (second) {
      assert.equal(result.prefix, first.key);
      result = shortcutAction(second.key, { prefix: result.prefix });
    }
    reachable.add(result.action);
  }
  assert.deepEqual([...reachable].sort(), SHORTCUTS.map((shortcut) => shortcut.action).sort());

  // Typing in a field is never a shortcut, and neither is a browser chord.
  assert.deepEqual(shortcutAction("?", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("c", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("a", { typing: true, prefix: "c" }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("c", { ctrl: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("c", { meta: true }), { action: null, prefix: null });
});

test("restore_state_try_catch", async () => {
  const {
    DEFAULT_SETTINGS,
    loadSettings,
    saveSettings,
    loadSession,
    saveSession,
    loadRecent,
    saveRecent,
  } = await loadApp();

  // Settings round-trip.
  const storage = fakeStorage();
  const settings = { annotations: false, valueFlow: true, analysis: true, limit: "500" };
  saveSettings(storage, settings);
  assert.deepEqual(loadSettings(storage), settings);

  // Nothing stored, storage missing or storage that throws: the defaults.
  assert.deepEqual(loadSettings(fakeStorage()), DEFAULT_SETTINGS);
  assert.deepEqual(loadSettings(null), DEFAULT_SETTINGS);
  assert.deepEqual(loadSettings(undefined), DEFAULT_SETTINGS);
  assert.deepEqual(loadSettings(throwingStorage), DEFAULT_SETTINGS);
  assert.doesNotThrow(() => saveSettings(throwingStorage, settings));
  assert.doesNotThrow(() => saveSettings(null, settings));

  // Damaged or foreign values fall back field by field.
  assert.deepEqual(loadSettings(fakeStorage({ "damsel-settings": "{not json" })), DEFAULT_SETTINGS);
  assert.deepEqual(loadSettings(fakeStorage({ "damsel-settings": "[1,2]" })), DEFAULT_SETTINGS);
  assert.deepEqual(
    loadSettings(
      fakeStorage({
        "damsel-settings": JSON.stringify({ annotations: "yes", valueFlow: true, limit: "-5", extra: 1 }),
      }),
    ),
    { ...DEFAULT_SETTINGS, valueFlow: true },
  );

  // The loaded image and the last place come back only for the same server
  // launch: image ids of another launch name other files.
  const session = fakeStorage();
  const image = {
    imageId: "1",
    fileName: "kernel",
    architecture: "arm64e",
    entryPoint: "0xfffffff007004000",
    sections: [{ name: "__TEXT:__text", address: "0xfffffff007004000", size: 16 }],
    defaultSection: "__TEXT:__text",
  };
  saveSession(session, "token-a", { image, location: "0xfffffff007004004" });
  assert.deepEqual(loadSession(session, "token-a"), { image, location: "0xfffffff007004004" });
  assert.equal(loadSession(session, "token-b"), null);
  assert.equal(loadSession(session, null), null);
  assert.equal(loadSession(fakeStorage(), "token-a"), null);
  assert.equal(loadSession(throwingStorage, "token-a"), null);
  assert.equal(loadSession(null, "token-a"), null);
  assert.doesNotThrow(() => saveSession(throwingStorage, "token-a", { image, location: null }));
  // The token itself is not written a second time.
  assert.ok(![...session.store.values()].some((value) => value.includes("token-a")));
  // A stored session without a usable image is no session.
  saveSession(session, "token-a", { image: { fileName: "kernel" }, location: "0x10" });
  assert.equal(loadSession(session, "token-a"), null);
  // A stored location that is no address is dropped.
  saveSession(session, "token-a", { image, location: "<script>" });
  assert.deepEqual(loadSession(session, "token-a"), { image, location: null });

  // The recent list tolerates the same failures.
  assert.deepEqual(loadRecent(throwingStorage, "kernel"), []);
  assert.deepEqual(loadRecent(null, "kernel"), []);
  assert.doesNotThrow(() => saveRecent(throwingStorage, "kernel", []));
});
