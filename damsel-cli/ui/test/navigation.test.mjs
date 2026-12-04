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

test("history_hop_keeps_the_row_left", async () => {
  const { createNavigator } = await loadApp();

  // A decode at 0x1000; the cursor then moved to 0x1010 with no decode,
  // and a panel sends the listing to 0x1040, a row the listing has.
  const win = fakeWindow("");
  const seen = [];
  const navigator = createNavigator(win, (address) => seen.push(address));
  navigator.visit("0x1000");
  navigator.hop("0x1010", "0x1040");
  assert.equal(navigator.current(), "0x1040");
  assert.equal(win.history.length, 3);

  // Back returns to the row that was left, not to the decode before it.
  navigator.back();
  assert.deepEqual(seen, ["0x1010"]);
  navigator.forward();
  assert.deepEqual(seen, ["0x1010", "0x1040"]);

  // A hop from the place the history is at adds one entry; a hop to the
  // row it left adds none.
  navigator.hop("0x1040", "0x1080");
  assert.equal(win.history.length, 4);
  navigator.hop("0x1080", "0x1080");
  assert.equal(win.history.length, 4);

  // With no row to leave, or none to reach, the other is still a place.
  navigator.hop(null, "0x10c0");
  assert.equal(navigator.current(), "0x10c0");
  navigator.hop("0x10d0", null);
  assert.equal(navigator.current(), "0x10d0");
  assert.equal(win.history.length, 6);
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

  // The state of an entry wins over its fragment.
  win.history.replaceState({ address: "0x7000" }, "", "/#/a/0x5000");
  assert.equal(navigator.current(), "0x7000");
  win.history.replaceState(null, "", "/#/a/0x5000");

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

  // Going back to a place by its address keeps the name it had.
  const named = recordRecent([], { address: "0x4b8", label: "_main", time: 1 });
  assert.deepEqual(recordRecent(named, { address: "0x4b8", label: "0x4b8", time: 2 }), [
    { address: "0x4b8", label: "_main", time: 2 },
  ]);
  assert.deepEqual(recordRecent(named, { address: "0x4b8", label: "", time: 3 }), [
    { address: "0x4b8", label: "_main", time: 3 },
  ]);
  assert.deepEqual(recordRecent(named, { address: "0x4b8", label: "_start", time: 4 }), [
    { address: "0x4b8", label: "_start", time: 4 },
  ]);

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
  // An address that is not in its normal form is dropped too.
  storage.setItem(
    "damsel-recent:kernel",
    JSON.stringify([
      { address: "0x0010", label: "padded", time: 1 },
      { address: "16", label: "decimal", time: 1 },
      { address: "0x20", label: "ok", time: 2 },
    ]),
  );
  assert.deepEqual(loadRecent(storage, "kernel"), [{ address: "0x20", label: "ok", time: 2 }]);
  // A stored list that is too long is cut on load.
  const long = Array.from({ length: 80 }, (_, n) => ({
    address: `0x${(n + 1).toString(16)}`,
    label: "",
    time: n,
  }));
  storage.setItem("damsel-recent:kernel", JSON.stringify(long));
  assert.equal(loadRecent(storage, "kernel").length, 50);
});

test("pending_place_waits_for_its_own_file", async () => {
  const { pendingPlaceFor } = await loadApp();

  // A place from a link has no file: it applies to the file loaded next.
  assert.equal(pendingPlaceFor({ address: "0x10", fileName: null }, "kernel"), "0x10");
  // A place of a restored session applies only to the file it was in.
  assert.equal(pendingPlaceFor({ address: "0x10", fileName: "kernel" }, "kernel"), "0x10");
  assert.equal(pendingPlaceFor({ address: "0x10", fileName: "kernel" }, "other"), null);
  assert.equal(pendingPlaceFor(null, "kernel"), null);
});

test("a_new_server_launch_is_told_apart", async () => {
  const { launchTag } = await loadApp();

  assert.equal(launchTag("token-a"), launchTag("token-a"));
  assert.notEqual(launchTag("token-a"), launchTag("token-b"));
  assert.equal(launchTag(""), null);
  assert.equal(launchTag(null), null);
  assert.ok(!launchTag("token-a").includes("token"));
});

test("token_paste_and_history_share_one_window", async () => {
  const { createNavigator, readSessionToken } = await loadApp();

  const win = fakeWindow("#/a/0x1000");
  win.sessionStorage = fakeStorage();
  const navigator = createNavigator(win, () => {});
  // The printed URL pasted into the tab: a new entry with the token.
  win.history.pushState(null, "", "/#token=abc123");
  assert.equal(readSessionToken(win), "abc123");
  assert.equal(win.location.hash, "");
  assert.equal(navigator.current(), null);
  // The next place takes over that entry and the old place stays behind it.
  navigator.visit("0x2000");
  assert.equal(win.history.length, 2);
  assert.equal(navigator.current(), "0x2000");
  win.history.back();
  assert.equal(navigator.current(), "0x1000");
});

test("help_overlay_lists_keys", async () => {
  const { SHORTCUTS, shortcutAction, shortcutKeys, renderShortcutOverlay } = await loadApp();

  const html = renderShortcutOverlay();
  assert.ok(SHORTCUTS.length >= 9);
  // The keys shown come from `match`, the field the key handler reads, so
  // the list cannot name a key that does something else.
  for (const shortcut of SHORTCUTS) {
    assert.equal(shortcut.keys, undefined);
    const keys = shortcutKeys(shortcut);
    const row = `<dt>${keys.map((key) => `<kbd>${key}</kbd>`).join(" ")}</dt>
        <dd>${shortcut.description}</dd>`;
    assert.ok(html.includes(row), `${shortcut.action}: ${keys.join(" ")}`);
  }
  const keysOf = (action) => shortcutKeys(SHORTCUTS.find((shortcut) => shortcut.action === action));
  assert.deepEqual(keysOf("help"), ["?"]);
  assert.deepEqual(keysOf("back"), ["Alt", "←"]);
  assert.deepEqual(keysOf("forward"), ["Alt", "→"]);
  assert.deepEqual(keysOf("cancel"), ["Esc"]);
  assert.deepEqual(keysOf("copy-c-array"), ["c", "c"]);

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

  // Escape cancels in every state: while typing, after a first key, and
  // with a modifier held.
  const cancel = { action: "cancel", prefix: null };
  assert.deepEqual(shortcutAction("Escape"), cancel);
  assert.deepEqual(shortcutAction("Escape", { typing: true }), cancel);
  assert.deepEqual(shortcutAction("Escape", { prefix: "c" }), cancel);
  assert.deepEqual(shortcutAction("Escape", { ctrl: true }), cancel);
  assert.deepEqual(shortcutAction("Escape", { meta: true }), cancel);
  assert.deepEqual(shortcutAction("Escape", { alt: true }), cancel);
  // Alt belongs to back and forward only.
  assert.deepEqual(shortcutAction("c", { alt: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("a", { alt: true, prefix: "c" }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("?", { alt: true }), { action: null, prefix: null });
  // Caps Lock or Shift does not change a letter key.
  assert.deepEqual(shortcutAction("C"), { action: null, prefix: "c" });
  assert.deepEqual(shortcutAction("A", { prefix: "c" }), { action: "copy-address", prefix: null });
  // A held key is one press.
  assert.deepEqual(shortcutAction("c", { repeat: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("c", { repeat: true, prefix: "c" }), { action: null, prefix: "c" });
  assert.deepEqual(shortcutAction("?", { repeat: true }), { action: null, prefix: null });
  // While the list is open, only its own keys act.
  assert.deepEqual(shortcutAction("?", { modal: true }), { action: "help", prefix: null });
  assert.deepEqual(shortcutAction("Escape", { modal: true }), cancel);
  assert.deepEqual(shortcutAction("c", { modal: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("a", { modal: true, prefix: "c" }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("ArrowLeft", { alt: true, modal: true }), {
    action: null,
    prefix: null,
  });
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
  const settings = {
    annotations: false,
    valueFlow: true,
    analysis: true,
    limit: "500",
    addressMode: "relative",
    theme: "light",
    fontSize: 13,
    density: "compact",
    hex: true,
    pseudocode: true,
    minimap: false,
  };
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
  assert.deepEqual(
    loadSettings(
      fakeStorage({
        "damsel-settings": JSON.stringify({
          addressMode: "upside-down",
          theme: "pink",
          fontSize: 40,
          density: "airy",
        }),
      }),
    ),
    DEFAULT_SETTINGS,
  );
  for (const fontSize of [11, 19, 13.5, "14", null]) {
    assert.equal(
      loadSettings(fakeStorage({ "damsel-settings": JSON.stringify({ fontSize }) })).fontSize,
      DEFAULT_SETTINGS.fontSize,
      String(fontSize),
    );
  }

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
  // Sections that are not objects with a name are no usable image either.
  saveSession(session, "token-a", { image: { ...image, sections: [null] }, location: "0x10" });
  assert.equal(loadSession(session, "token-a"), null);
  saveSession(session, "token-a", { image: { ...image, sections: [{ name: 5 }] }, location: "0x10" });
  assert.equal(loadSession(session, "token-a"), null);
  // A stored location that is no address is dropped.
  saveSession(session, "token-a", { image, location: "<script>" });
  assert.deepEqual(loadSession(session, "token-a"), { image, location: null });

  // The recent list tolerates the same failures.
  assert.deepEqual(loadRecent(throwingStorage, "kernel"), []);
  assert.deepEqual(loadRecent(null, "kernel"), []);
  assert.doesNotThrow(() => saveRecent(throwingStorage, "kernel", []));
});

test("slash_goes_to_the_filter", async () => {
  const { shortcutAction } = await loadApp();

  assert.deepEqual(shortcutAction("/"), { action: "filter", prefix: null });
  // In a text field it is a character.
  assert.deepEqual(shortcutAction("/", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("/", { modal: true }), { action: null, prefix: null });
});

test("address_forms", async () => {
  const { ADDRESS_MODES, displayAddress } = await loadApp();

  assert.deepEqual(ADDRESS_MODES, ["compact", "fixed", "relative"]);
  const sections = [
    { name: "__TEXT:__text", shortName: "__text", address: 0x100000460, size: 0x100 },
    { name: "__TEXT:__stubs", shortName: "__stubs", address: "0x100000560", size: "0x20" },
    { name: "__DATA:__bss", shortName: "__bss", address: "0xfffffff007004000", size: 16 },
  ];

  assert.equal(displayAddress(0x100000460, "compact", sections), "0x100000460");
  assert.equal(displayAddress("0x100000460", "fixed", sections), "0x0000000100000460");
  assert.equal(displayAddress("0xfffffff007004004", "fixed", sections), "0xfffffff007004004");
  assert.equal(displayAddress(0, "fixed", sections), "0x0000000000000000");

  // Relative to the section that holds the address; ends are exclusive.
  assert.equal(displayAddress(0x100000460, "relative", sections), "__text+0x0");
  assert.equal(displayAddress("0x1000004a4", "relative", sections), "__text+0x44");
  assert.equal(displayAddress(0x10000055f, "relative", sections), "__text+0xff");
  assert.equal(displayAddress(0x100000560, "relative", sections), "__stubs+0x0");
  assert.equal(displayAddress("0xfffffff00700400f", "relative", sections), "__bss+0xf");
  // Outside every section the full address is shown.
  assert.equal(displayAddress("0xfffffff007004010", "relative", sections), "0xfffffff007004010");
  assert.equal(displayAddress(0x10, "relative", sections), "0x10");
  assert.equal(displayAddress(0x10, "relative", []), "0x10");
  assert.equal(displayAddress(0x10, "relative", undefined), "0x10");
  // A section without a short name uses its full name; a damaged one is skipped.
  assert.equal(
    displayAddress(0x20, "relative", [null, { address: "x" }, { name: "seg:sect", address: 0x20, size: 4 }]),
    "seg:sect+0x0",
  );

  // No address in any mode; an unknown mode is the compact form.
  for (const mode of ADDRESS_MODES) {
    assert.equal(displayAddress("main", mode, sections), "n/a");
    assert.equal(displayAddress(null, mode, sections), "n/a");
    assert.equal(displayAddress(-1, mode, sections), "n/a");
  }
  assert.equal(displayAddress(0x10, "other", sections), "0x10");
});

test("goto_parses_forms", async () => {
  const { parseGoto, gotoSymbolAddress, shortcutAction } = await loadApp();

  const sections = [
    { name: "__TEXT:__text", shortName: "__text", address: 0x100000460, size: 0x100 },
    { name: "__DATA:__data", shortName: "__data", address: "0xfffffff007004000", size: 16 },
  ];
  const address = (value) => ({ kind: "address", address: value });
  const symbol = (name, offset = "0x0") => ({ kind: "symbol", name, offset });

  // Hex and decimal addresses.
  assert.deepEqual(parseGoto("0x1000004A0", sections), address("0x1000004a0"));
  assert.deepEqual(parseGoto("  4096 ", sections), address("0x1000"));
  assert.deepEqual(parseGoto("0x1_0000", sections), address("0x10000"));
  assert.deepEqual(parseGoto("0xffffffffffffffff", sections), address("0xffffffffffffffff"));
  // Symbols, with and without an offset.
  assert.deepEqual(parseGoto("_main", sections), symbol("_main"));
  assert.deepEqual(parseGoto("_main+0x24", sections), symbol("_main", "0x24"));
  assert.deepEqual(parseGoto("_main + 36", sections), symbol("_main", "0x24"));
  assert.deepEqual(parseGoto("-[Greeter greet:]", sections), symbol("-[Greeter greet:]"));
  assert.deepEqual(parseGoto("+[Greeter new]", sections), symbol("+[Greeter new]"));
  assert.deepEqual(parseGoto("-[Greeter greet:]+8", sections), symbol("-[Greeter greet:]", "0x8"));
  assert.deepEqual(parseGoto("operator+", sections), symbol("operator+"));
  // Section and offset, by the short or the full name of the section.
  assert.deepEqual(parseGoto("__text:0x40", sections), address("0x1000004a0"));
  assert.deepEqual(parseGoto("__TEXT:__text:64", sections), address("0x1000004a0"));
  assert.deepEqual(parseGoto("__data : 0xf", sections), address("0xfffffff00700400f"));
  // A name with a colon that is no section is a symbol.
  assert.deepEqual(parseGoto("nosuch:0x10", sections), symbol("nosuch:0x10"));
  assert.deepEqual(parseGoto("__text:0x40", []), symbol("__text:0x40"));
  assert.deepEqual(parseGoto("__text:0x40", undefined), symbol("__text:0x40"));

  // What cannot be a place says why.
  for (const text of ["", "   ", null, undefined, 42]) {
    assert.equal(parseGoto(text, sections).kind, "error", String(text));
  }
  assert.match(parseGoto("", sections).message, /address/i);
  assert.match(parseGoto("0xzz", sections).message, /0xzz/);
  assert.match(parseGoto("12ab", sections).message, /12ab/);
  assert.match(parseGoto("0x1ffffffffffffffff", sections).message, /64/);
  assert.match(parseGoto("__text:0x100", sections).message, /__text/);
  assert.match(parseGoto("__text:0x100", sections).message, /0x100/);

  assert.match(parseGoto("0x_", sections).message, /not a number/);
  // An offset that is too large is said to be so; it is not a symbol name.
  assert.match(parseGoto("_main+0x100000000000000000", sections).message, /offset/i);
  // A short name that two segments share has to be written in full.
  const twice = [
    { name: "__TEXT:__const", shortName: "__const", address: 0x1000, size: 16 },
    { name: "__DATA:__const", shortName: "__const", address: 0x2000, size: 16 },
  ];
  const ambiguous = parseGoto("__const:0x4", twice);
  assert.equal(ambiguous.kind, "error");
  assert.match(ambiguous.message, /__TEXT:__const/);
  assert.match(ambiguous.message, /__DATA:__const/);
  assert.deepEqual(parseGoto("__DATA:__const:0x4", twice), address("0x2004"));

  // The place of symbol+offset once the symbol is known; none past 64 bits.
  assert.equal(gotoSymbolAddress("0x1000004a0", "0x24"), "0x1000004c4");
  assert.equal(gotoSymbolAddress(0x1000, "0x0"), "0x1000");
  assert.equal(gotoSymbolAddress("0xffffffffffffffff", "0x1"), null);
  assert.equal(gotoSymbolAddress("main", "0x1"), null);

  assert.deepEqual(shortcutAction("g"), { action: "goto", prefix: null });
  assert.deepEqual(shortcutAction("g", { typing: true }), { action: null, prefix: null });
});

test("new_file_opens_its_default_section", async () => {
  const { targetKindAfterLoad } = await import("../app.js");

  // Another file replaced the one the page had: an address or a symbol
  // typed for the old file says nothing about the new one.
  assert.equal(targetKindAfterLoad("address", "a.out", "libfoo.dylib"), "section");
  assert.equal(targetKindAfterLoad("symbol", "a.out", "libfoo.dylib"), "section");
  assert.equal(targetKindAfterLoad("section", "a.out", "libfoo.dylib"), "section");
  // The same file again keeps the target. That holds when the server gave
  // it a new image id too: the names are compared, not the ids.
  assert.equal(targetKindAfterLoad("address", "a.out", "a.out"), "address");
  assert.equal(targetKindAfterLoad("symbol", "a.out", "a.out"), "symbol");
  // The first file of the page: a target typed before the file is kept.
  assert.equal(targetKindAfterLoad("address", null, "a.out"), "address");
  assert.equal(targetKindAfterLoad("symbol", undefined, "a.out"), "symbol");
  assert.equal(targetKindAfterLoad("address", "", "a.out"), "address");
  assert.equal(targetKindAfterLoad("section", null, "a.out"), "section");

  // The same rule clears a typed range, also when the target is a section.
  const { fileReplaced } = await import("../app.js");
  assert.equal(fileReplaced("a.out", "libfoo.dylib"), true);
  assert.equal(fileReplaced("a.out", "a.out"), false);
  assert.equal(fileReplaced(null, "a.out"), false);
});
