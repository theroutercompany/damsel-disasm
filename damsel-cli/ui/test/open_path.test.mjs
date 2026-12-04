// Opening a file by its path (#443): the helpers behind the field next to
// the file picker, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

// A storage that keeps strings, or refuses every call.
function memoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  return {
    getItem: (key) => (data.has(key) ? data.get(key) : null),
    setItem: (key, value) => void data.set(key, String(value)),
    removeItem: (key) => void data.delete(key),
    data,
  };
}

const brokenStorage = {
  getItem() {
    throw new Error("no storage");
  },
  setItem() {
    throw new Error("no storage");
  },
  removeItem() {
    throw new Error("no storage");
  },
};

test("a_typed_path_is_trimmed_and_unquoted", async () => {
  const { cleanTypedPath } = await loadApp();

  assert.equal(cleanTypedPath("/usr/bin/tool"), "/usr/bin/tool");
  // What a paste brings along: spaces, a line end.
  assert.equal(cleanTypedPath("  /usr/bin/tool \n"), "/usr/bin/tool");
  // A shell or a file manager quotes a path with spaces.
  assert.equal(cleanTypedPath('"/Applications/My App/tool"'), "/Applications/My App/tool");
  assert.equal(cleanTypedPath("'/Applications/My App/tool'"), "/Applications/My App/tool");
  // Quotes that do not make a pair stay: they may be in the name.
  assert.equal(cleanTypedPath("\"/tmp/a'"), "\"/tmp/a'");
  assert.equal(cleanTypedPath("/tmp/it's"), "/tmp/it's");
  // Spaces inside are kept.
  assert.equal(cleanTypedPath("/tmp/two  spaces"), "/tmp/two  spaces");
  assert.equal(cleanTypedPath("   "), "");
  assert.equal(cleanTypedPath(null), "");
  assert.equal(cleanTypedPath(undefined), "");
});

test("a_typed_path_is_checked_before_the_server_is_asked", async () => {
  const { checkTypedPath } = await loadApp();

  assert.deepEqual(checkTypedPath(" /usr/lib/libz.so.1 "), { path: "/usr/lib/libz.so.1" });
  assert.deepEqual(checkTypedPath("/"), { path: "/" });

  const empty = checkTypedPath("   ");
  assert.match(empty.error, /path of a file/i);
  assert.equal(empty.path, undefined);

  for (const relative of ["tool", "./tool", "../tool", "bin/tool"]) {
    const answer = checkTypedPath(relative);
    assert.match(answer.error, /absolute/, relative);
    assert.match(answer.error, /start/, relative);
  }
  // `~` is not expanded: the words say so.
  assert.match(checkTypedPath("~/tool").error, /~/);

  assert.match(checkTypedPath("/tmp/with\0nul").error, /NUL|character/i);
  // The same text is kept as it was: the check reads, it does not expand.
  assert.deepEqual(checkTypedPath('"/a b"'), { path: "/a b" });
});

test("the_file_name_of_a_path_is_its_last_part", async () => {
  const { pathFileName } = await loadApp();

  assert.equal(pathFileName("/usr/lib/libz.so.1"), "libz.so.1");
  assert.equal(pathFileName("/tool"), "tool");
  assert.equal(pathFileName("/dir/with/slash/"), "slash");
  assert.equal(pathFileName("/"), "/");
  assert.equal(pathFileName(""), "");
});

test("the_open_request_is_json_so_that_a_form_cannot_make_it", async () => {
  const { openRequest } = await loadApp();

  const request = openRequest('/tmp/a "quoted" b');
  assert.equal(request.url, "/api/images/open");
  assert.equal(request.options.method, "POST");
  assert.equal(request.options.headers["Content-Type"], "application/json");
  assert.deepEqual(JSON.parse(request.options.body), { path: '/tmp/a "quoted" b' });
});

test("a_failed_open_is_told_in_words", async () => {
  const { describeRequestFailure } = await loadApp();
  const path = "/work/bin/tool";
  const fail = (status, code, message, extra = {}) =>
    describeRequestFailure({
      action: "open",
      status,
      payload: { code, message },
      path,
      fileName: "tool",
      ...extra,
    });

  const missing = fail(404, "file_not_found", "no file at this path");
  assert.equal(missing.message, "No file at /work/bin/tool.");
  assert.match(missing.fix, /machine/);
  assert.equal(missing.recovery, null);

  const directory = fail(400, "file_not_regular", "this path is not a regular file");
  assert.equal(directory.message, "/work/bin/tool is not a regular file.");
  assert.match(directory.fix, /directory|device|pipe/);

  const unreadable = fail(400, "file_unreadable", "the file cannot be read: Permission denied");
  assert.equal(unreadable.message, "Could not read /work/bin/tool.");
  assert.match(unreadable.fix, /Permission denied/);

  const empty = fail(400, "empty_file", "the file is empty");
  assert.equal(empty.message, "/work/bin/tool is empty.");

  const large = fail(
    413,
    "file_too_large",
    "the file is larger than the 1 GiB the server opens; use the command line for a file this large",
  );
  assert.match(large.message, /too large|larger/);
  assert.match(large.fix, /1 GiB/);

  const invalid = fail(400, "invalid_args", "the path must be absolute");
  assert.match(invalid.message, /absolute/);

  // What the loader refuses is told as for an upload, with no button to
  // choose a file: the field is right there.
  const format = fail(400, "unsupported_input", "unsupported input kind: unrecognized Mach-O magic");
  assert.match(format.message, /Could not load tool: unsupported input kind/);
  assert.match(format.fix, /Mach-O/);
  assert.equal(format.recovery, null);
  const damaged = fail(400, "malformed_input", "slice out of bounds");
  assert.match(damaged.message, /Could not load tool/);

  // An upload keeps its own words and its button.
  const upload = describeRequestFailure({
    action: "upload",
    status: 400,
    payload: { code: "unsupported_input", message: "unsupported input kind: x" },
    fileName: "tool",
  });
  assert.equal(upload.recovery, "choose-file");
});

test("a_file_that_changed_is_opened_again_by_its_path", async () => {
  const { describeRequestFailure } = await loadApp();
  const path = "/work/bin/tool";

  for (const action of ["disasm", "open"]) {
    const changed = describeRequestFailure({
      action,
      status: 409,
      payload: { code: "file_changed", message: "the file changed on disk" },
      fileName: "tool",
      path,
    });
    assert.equal(changed.message, "tool changed on disk since it was opened.");
    assert.match(changed.fix, /Open it again/);
    assert.equal(changed.recovery, "reopen-path");
  }

  // The server dropped the image: a file that came by path is opened by its
  // path again, an upload is loaded from the File the page kept.
  const dropped = describeRequestFailure({
    action: "disasm",
    status: 404,
    payload: { code: "image_not_found", message: "image not found: 9" },
    fileName: "tool",
    path,
  });
  assert.equal(dropped.message, "The server no longer holds tool.");
  assert.match(dropped.fix, /path/);
  assert.equal(dropped.recovery, "reopen-path");
  const uploaded = describeRequestFailure({
    action: "disasm",
    status: 404,
    payload: { code: "image_not_found", message: "image not found: 9" },
    fileName: "tool",
  });
  assert.equal(uploaded.recovery, "reload-file");

  // Without a path, a changed file cannot be offered again.
  const unknown = describeRequestFailure({
    action: "disasm",
    status: 409,
    payload: { code: "file_changed", message: "the file changed on disk" },
    fileName: "tool",
  });
  assert.equal(unknown.recovery, "choose-file");
});

test("recent_files_remember_the_path_newest_first", async () => {
  const { recordRecentFile, RECENT_FILES_LIMIT } = await loadApp();

  let list = [];
  list = recordRecentFile(list, { path: "/a/one", time: 1 });
  list = recordRecentFile(list, { path: "/a/two", time: 2 });
  assert.deepEqual(
    list.map((entry) => [entry.path, entry.name, entry.time]),
    [
      ["/a/two", "two", 2],
      ["/a/one", "one", 1],
    ],
  );

  // A file opened again moves to the front and is listed once.
  list = recordRecentFile(list, { path: "/a/one", time: 3 });
  assert.deepEqual(
    list.map((entry) => entry.path),
    ["/a/one", "/a/two"],
  );
  assert.equal(list[0].time, 3);

  // The list is capped; the oldest goes.
  for (let index = 0; index < RECENT_FILES_LIMIT + 5; index += 1) {
    list = recordRecentFile(list, { path: `/many/${index}`, time: 10 + index });
  }
  assert.equal(list.length, RECENT_FILES_LIMIT);
  assert.equal(list[0].path, `/many/${RECENT_FILES_LIMIT + 4}`);

  // What is no path is not listed, and the list is not changed.
  const before = list;
  for (const entry of [null, {}, { path: "" }, { path: "relative", time: 1 }, { path: 7 }]) {
    assert.equal(recordRecentFile(before, entry), before);
  }
});

test("a_recent_file_can_be_forgotten", async () => {
  const { recordRecentFile, forgetRecentFile } = await loadApp();

  let list = recordRecentFile([], { path: "/a/one", time: 1 });
  list = recordRecentFile(list, { path: "/a/two", time: 2 });
  assert.deepEqual(
    forgetRecentFile(list, "/a/one").map((entry) => entry.path),
    ["/a/two"],
  );
  assert.deepEqual(forgetRecentFile(list, "/nothing"), list);
});

test("recent_files_survive_a_reload_and_a_broken_storage", async () => {
  const { recordRecentFile, saveRecentFiles, loadRecentFiles } = await loadApp();

  const storage = memoryStorage();
  assert.deepEqual(loadRecentFiles(storage), []);
  const list = recordRecentFile(recordRecentFile([], { path: "/a/one", time: 1 }), {
    path: "/a/two",
    time: 2,
  });
  saveRecentFiles(storage, list);
  assert.deepEqual(loadRecentFiles(storage), list);

  // Entries of another shape are dropped, the good ones stay.
  const messy = memoryStorage({
    "damsel-recent-files": JSON.stringify([
      { path: "/ok/one", name: "one", time: 5 },
      { path: "relative/path", name: "path", time: 5 },
      { path: "/no/time", name: "time" },
      "text",
      null,
      { path: 3, name: "x", time: 1 },
    ]),
  });
  assert.deepEqual(
    loadRecentFiles(messy).map((entry) => entry.path),
    ["/ok/one"],
  );
  const garbled = memoryStorage({ "damsel-recent-files": "{not json" });
  assert.deepEqual(loadRecentFiles(garbled), []);
  const notAList = memoryStorage({ "damsel-recent-files": '{"path": "/a"}' });
  assert.deepEqual(loadRecentFiles(notAList), []);

  // No storage: nothing is kept and nothing throws.
  assert.deepEqual(loadRecentFiles(brokenStorage), []);
  saveRecentFiles(brokenStorage, list);
});

test("the_session_remembers_the_path_of_a_file_opened_by_path", async () => {
  const { sessionImage, saveSession, loadSession, launchTag } = await loadApp();
  const base = {
    imageId: "4",
    fileName: "tool",
    architecture: "arm64",
    entryPoint: "0x100000460",
    sections: [{ name: "__TEXT:__text", executable: true }],
    defaultSection: "__TEXT:__text",
  };

  // An upload has no path to keep.
  assert.deepEqual(sessionImage({ ...base, openedPath: null }), base);
  const opened = sessionImage({ ...base, openedPath: "/work/bin/tool" });
  assert.deepEqual(opened, { ...base, path: "/work/bin/tool" });

  const token = "ab12cd34ef56ab12cd34ef56ab12cd34";
  assert.notEqual(launchTag(token), null);
  const storage = memoryStorage();
  saveSession(storage, token, { image: opened, location: null });
  assert.equal(loadSession(storage, token).image.path, "/work/bin/tool");
});

// --- Review of #450: answers the page cannot use, refusals with no words.

const goodImage = {
  imageId: "3",
  fileName: "tool",
  architecture: "arm64",
  entryPoint: "0x100000460",
  sections: [{ name: "__TEXT:__text", executable: true }],
  defaultSection: "__TEXT:__text",
  path: "/work/bin/tool",
};

test("an_answer_the_page_cannot_use_is_told_in_words", async () => {
  const { unusableAnswer } = await loadApp();

  assert.equal(unusableAnswer(goodImage), null);
  // An upload's answer has no path.
  const { path, ...upload } = goodImage;
  assert.equal(unusableAnswer(upload), null);

  for (const answer of [
    {},
    [],
    null,
    undefined,
    "image",
    7,
    { ...goodImage, imageId: "" },
    { ...goodImage, imageId: 3 },
    { ...goodImage, sections: "none" },
    { ...goodImage, sections: [null] },
    { ...goodImage, sections: [{ executable: true }] },
    { ...goodImage, architecture: null },
    { ...goodImage, fileName: undefined },
    { ...goodImage, path: 5 },
  ]) {
    const failure = unusableAnswer(answer);
    assert.ok(failure !== null, JSON.stringify(answer));
    assert.match(failure.message, /answer/);
    assert.match(failure.message, /could not be used/);
    assert.ok(typeof failure.fix === "string" && failure.fix.length > 0);
  }
});

test("a_refusal_without_a_message_still_has_words", async () => {
  const { describeRequestFailure, openFailureText } = await loadApp();
  const path = "/work/bin/tool";
  const words = (failure) => openFailureText(failure);

  for (const message of [undefined, null, 5, "", {}, ["x"]]) {
    for (const code of [
      "invalid_args",
      "file_unreadable",
      "file_too_large",
      "unsupported_input",
      "malformed_input",
      "unsupported_architecture",
      "load_error",
      "something_new",
    ]) {
      const failure = describeRequestFailure({
        action: "open",
        status: 400,
        payload: message === undefined ? { code } : { code, message },
        path,
        fileName: "tool",
      });
      const text = words(failure);
      assert.ok(text.trim().length > 0, `${code} ${String(message)}`);
      assert.doesNotMatch(text, /undefined|null|\[object|: \.|:\s*$/, `${code} ${String(message)}`);
    }
  }

  // The upload's words the same.
  const upload = describeRequestFailure({
    action: "upload",
    status: 400,
    payload: { code: "unsupported_input" },
    fileName: "tool",
  });
  assert.doesNotMatch(upload.message, /undefined/);
  const generic = describeRequestFailure({
    action: "disasm",
    status: 500,
    payload: { code: "store_error" },
    fileName: "tool",
  });
  assert.doesNotMatch(generic.message, /undefined/);
});

test("after_forgetting_a_recent_file_the_focus_goes_to_a_neighbour_or_the_field", async () => {
  const { focusAfterForget } = await loadApp();

  // The entry that takes the place of the one forgotten, else the one before.
  assert.equal(focusAfterForget(3, 0), 0);
  assert.equal(focusAfterForget(3, 1), 1);
  assert.equal(focusAfterForget(3, 2), 1);
  // The last one went: the field.
  assert.equal(focusAfterForget(1, 0), null);
  assert.equal(focusAfterForget(0, 0), null);
});
