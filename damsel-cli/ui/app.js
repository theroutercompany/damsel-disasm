// index.html loads this file as a module script. `node --test` imports the
// same file to test the helpers exported at the end; there is no page then,
// so the functions are only defined and nothing is looked up or wired.
const inPage = typeof document !== "undefined";

// `damsel ui` prints and opens its URL with a per-launch session token in
// the fragment. Keep the token for this tab and take it out of the address
// bar; every API request sends it back.
let sessionToken = inPage ? readSessionToken(window) : null;
if (inPage) {
  installTokenRefresh(window, (token) => {
    const sameLaunch = launchTag(token) === launchTag(sessionToken);
    sessionToken = token;
    if (!sameLaunch) {
      // The image ids of the old launch name other files in the new one,
      // and the new server may be bound to another project or to none.
      state.project = null;
      state.notes = new Map();
      state.functions = [];
      forgetStrings();
      forgetFunctions();
      forgetCalls();
      forgetFindBytes();
      forgetFindInstructions();
      forgetImage();
      restorePlace().catch(() => forgetImage());
    }
  });
}

function readSessionToken(win) {
  const token = takeFragmentToken(win);
  if (token !== null) {
    return token;
  }
  try {
    return win.sessionStorage.getItem("damsel-token");
  } catch (error) {
    return null;
  }
}

// Takes the token out of the URL fragment, if it holds one: stores it for
// the tab and clears the fragment from the address bar.
function takeFragmentToken(win) {
  const match = /(?:^#|&)token=([0-9a-f]+)(?:&|$)/.exec(win.location.hash);
  if (!match) {
    return null;
  }
  try {
    win.sessionStorage.setItem("damsel-token", match[1]);
  } catch (error) {
    // Storage can be unavailable; the token still works until reload.
  }
  win.history.replaceState(null, "", win.location.pathname + win.location.search);
  return match[1];
}

// Pasting the printed URL into a tab that already shows the page changes
// only the fragment, so the page does not reload. Take the new token then.
function installTokenRefresh(win, onToken) {
  win.addEventListener("hashchange", () => {
    const token = takeFragmentToken(win);
    if (token !== null) {
      onToken(token);
    }
  });
}

function apiFetch(url, options = {}) {
  const headers = new Headers(options.headers);
  if (sessionToken) {
    headers.set("X-Damsel-Token", sessionToken);
  }
  return fetch(url, { ...options, headers });
}

const state = {
  // The project the server was started with (`damsel ui --project`), or null.
  project: null,
  // The project's renames, comments and tags by function address; see
  // `noteIndex`.
  notes: new Map(),
  // The places the user marked in this file, in address order; see
  // `toggleBookmark`.
  bookmarks: [],
  // The project's functions around the listing, in address order; see
  // `functionList`.
  functions: [],
  imageId: null,
  fileName: null,
  architecture: null,
  entryPoint: null,
  sections: [],
  defaultSection: null,
  // The name of the last file the page had. It outlives `forgetImage`, so
  // that the file loaded next can be told from the same file loaded again.
  lastFileName: null,
  disasm: null,
  selectedInstructionIndex: 0,
  // The `detail` of the last click on the run button that was acted on.
  lastRunClickCount: null,
  // The File behind `imageId`, kept so that it can be loaded again.
  file: null,
  // The path the server opened `imageId` from, for an image opened by path
  // (`openByPath`); null for an upload. The image is opened again from it.
  openedPath: null,
  // The files opened by path, newest first; see `recordRecentFile`. They
  // belong to no file: `forgetImage` leaves them.
  recentFiles: [],
  // The last places of this file, newest first.
  recent: [],
  // A place to open once an image is loaded, as `{ address, fileName }`:
  // from the URL, or from a restored session whose image the server no
  // longer holds. See `pendingPlaceFor`.
  pendingLocation: null,
  // The first key of a two-key shortcut, while the second is awaited.
  keyPrefix: null,
  // How the page looks: address form, theme, font size, row density.
  view: null,
  // The text of the listing filter, and the filters saved under a name.
  filter: "",
  savedFilters: [],
  // The operand whose uses are marked in the listing, as an `operandKey`.
  highlight: null,
};

const elements = !inPage ? {} : {
  body: document.body,
  dropzone: document.getElementById("dropzone"),
  fileInput: document.getElementById("file-input"),
  openPathForm: document.getElementById("open-path-form"),
  openPathInput: document.getElementById("open-path-input"),
  openPathButton: document.getElementById("open-path-button"),
  openPathError: document.getElementById("open-path-error"),
  recentFiles: document.getElementById("recent-files"),
  recentFilesList: document.getElementById("recent-files-list"),
  fileSummary: document.getElementById("file-summary"),
  banner: document.getElementById("banner"),
  sectionSelect: document.getElementById("section-select"),
  symbolInput: document.getElementById("symbol-input"),
  symbolSuggest: document.getElementById("symbol-suggest"),
  symbolSuggestions: document.getElementById("symbol-suggestions"),
  symbolCount: document.getElementById("symbol-count"),
  addressInput: document.getElementById("address-input"),
  fromInput: document.getElementById("from-input"),
  toInput: document.getElementById("to-input"),
  bytesInput: document.getElementById("bytes-input"),
  limitInput: document.getElementById("limit-input"),
  annotationsToggle: document.getElementById("annotations-toggle"),
  valueFlowToggle: document.getElementById("value-flow-toggle"),
  analysisToggle: document.getElementById("analysis-toggle"),
  runButton: document.getElementById("run-button"),
  resultTitle: document.getElementById("result-title"),
  resultMeta: document.getElementById("result-meta"),
  instructionRows: document.getElementById("instruction-rows"),
  inspectorTitle: document.getElementById("inspector-title"),
  inspectorWhere: document.getElementById("inspector-where"),
  inspectorContent: document.getElementById("inspector-content"),
  dataInspector: document.getElementById("data-inspector"),
  dataEndian: document.getElementById("data-endian"),
  dataStatus: document.getElementById("data-status"),
  dataRows: document.getElementById("data-rows"),
  sectionGroup: document.getElementById("section-group"),
  symbolGroup: document.getElementById("symbol-group"),
  addressGroup: document.getElementById("address-group"),
  listingPane: document.querySelector(".canvas-pane"),
  inspectorPane: document.querySelector(".inspector-pane"),
  controlsPane: document.querySelector(".controls-pane"),
  recentSection: document.getElementById("recent-section"),
  recentList: document.getElementById("recent-list"),
  xrefSection: document.getElementById("xref-section"),
  xrefTarget: document.getElementById("xref-target"),
  xrefWider: document.getElementById("xref-wider"),
  xrefMessage: document.getElementById("xref-message"),
  xrefList: document.getElementById("xref-list"),
  xrefClose: document.getElementById("xref-close"),
  bookmarkSection: document.getElementById("bookmark-section"),
  bookmarkList: document.getElementById("bookmark-list"),
  shortcutOverlay: document.getElementById("shortcut-overlay"),
  paletteOverlay: document.getElementById("palette-overlay"),
  palettePanel: document.getElementById("palette-panel"),
  paletteInput: document.getElementById("palette-input"),
  paletteList: document.getElementById("palette-list"),
  paletteStatus: document.getElementById("palette-status"),
  paletteButton: document.getElementById("palette-button"),
  copyMenu: document.getElementById("copy-menu"),
  exportMenu: document.getElementById("export-menu"),
  filterInput: document.getElementById("filter-input"),
  filterCount: document.getElementById("filter-count"),
  filterName: document.getElementById("filter-name"),
  filterSaved: document.getElementById("filter-saved"),
  filterSave: document.getElementById("filter-save"),
  filterRemove: document.getElementById("filter-remove"),
  settingsButton: document.getElementById("settings-button"),
  settingsPopover: document.getElementById("settings-popover"),
  themeSelect: document.getElementById("theme-select"),
  fontSizeSelect: document.getElementById("font-size-select"),
  densitySelect: document.getElementById("density-select"),
  addressModeSelect: document.getElementById("address-mode-select"),
  previewPopover: document.getElementById("preview-popover"),
  gotoOverlay: document.getElementById("goto-overlay"),
  gotoForm: document.getElementById("goto-form"),
  gotoInput: document.getElementById("goto-input"),
  gotoSuggest: document.getElementById("goto-suggest"),
  gotoSuggestions: document.getElementById("goto-suggestions"),
  gotoCount: document.getElementById("goto-count"),
  gotoMessage: document.getElementById("goto-message"),
  noteOverlay: document.getElementById("note-overlay"),
  noteForm: document.getElementById("note-form"),
  noteLabel: document.getElementById("note-label"),
  noteInput: document.getElementById("note-input"),
  noteMessage: document.getElementById("note-message"),
  hexButton: document.getElementById("hex-button"),
  hexPane: document.getElementById("hex-pane"),
  hexRows: document.getElementById("hex-rows"),
  hexMessage: document.getElementById("hex-message"),
  inspectorPane: document.querySelector('[data-component="inspector-pane"]'),
  pseudoButton: document.getElementById("pseudo-button"),
  pseudoPane: document.getElementById("pseudo-pane"),
  pseudoTitle: document.getElementById("pseudo-title"),
  pseudoMessage: document.getElementById("pseudo-message"),
  pseudoLines: document.getElementById("pseudo-lines"),
  stringsButton: document.getElementById("strings-button"),
  stringsPane: document.getElementById("strings-pane"),
  stringsClose: document.getElementById("strings-close"),
  stringsClass: document.getElementById("strings-class"),
  stringsFilter: document.getElementById("strings-filter"),
  stringsStatus: document.getElementById("strings-status"),
  stringsUsedBy: document.getElementById("strings-used-by"),
  stringsMessage: document.getElementById("strings-message"),
  stringsList: document.getElementById("strings-list"),
  stringsMore: document.getElementById("strings-more"),
  stringsFirst: document.getElementById("strings-first"),
  findBytesButton: document.getElementById("find-bytes-button"),
  findBytesPane: document.getElementById("find-bytes-pane"),
  findBytesClose: document.getElementById("find-bytes-close"),
  findBytesForm: document.getElementById("find-bytes-form"),
  findBytesPattern: document.getElementById("find-bytes-pattern"),
  findBytesSection: document.getElementById("find-bytes-section"),
  findBytesHint: document.getElementById("find-bytes-hint"),
  findBytesStatus: document.getElementById("find-bytes-status"),
  findBytesMessage: document.getElementById("find-bytes-message"),
  findBytesList: document.getElementById("find-bytes-list"),
  findBytesMore: document.getElementById("find-bytes-more"),
  findInsnsButton: document.getElementById("find-insns-button"),
  findInsnsPane: document.getElementById("find-insns-pane"),
  findInsnsClose: document.getElementById("find-insns-close"),
  findInsnsForm: document.getElementById("find-insns-form"),
  findInsnsQuery: document.getElementById("find-insns-query"),
  findInsnsSection: document.getElementById("find-insns-section"),
  findInsnsHint: document.getElementById("find-insns-hint"),
  findInsnsStatus: document.getElementById("find-insns-status"),
  findInsnsMessage: document.getElementById("find-insns-message"),
  findInsnsList: document.getElementById("find-insns-list"),
  findInsnsMore: document.getElementById("find-insns-more"),
  findInsnsStop: document.getElementById("find-insns-stop"),
  findInsnsProgress: document.getElementById("find-insns-progress"),
  functionsButton: document.getElementById("functions-button"),
  functionsPane: document.getElementById("functions-pane"),
  functionsClose: document.getElementById("functions-close"),
  functionsFilter: document.getElementById("functions-filter"),
  functionsSort: document.getElementById("functions-sort"),
  functionsStatus: document.getElementById("functions-status"),
  functionsMessage: document.getElementById("functions-message"),
  functionsRetry: document.getElementById("functions-retry"),
  functionsList: document.getElementById("functions-list"),
  functionsSpace: document.getElementById("functions-space"),
  importsButton: document.getElementById("imports-button"),
  importsPane: document.getElementById("imports-pane"),
  importsClose: document.getElementById("imports-close"),
  importsTitle: document.getElementById("imports-title"),
  importsModeButtons: [...document.querySelectorAll("[data-imports-mode]")],
  importsFilter: document.getElementById("imports-filter"),
  importsStatus: document.getElementById("imports-status"),
  importsMessage: document.getElementById("imports-message"),
  importsRetry: document.getElementById("imports-retry"),
  importsList: document.getElementById("imports-list"),
  importsSpace: document.getElementById("imports-space"),
  sectionsButton: document.getElementById("sections-button"),
  sectionsPane: document.getElementById("sections-pane"),
  sectionsClose: document.getElementById("sections-close"),
  sectionsStatus: document.getElementById("sections-status"),
  sectionsMessage: document.getElementById("sections-message"),
  sectionsRetry: document.getElementById("sections-retry"),
  sectionsList: document.getElementById("sections-list"),
  sectionsRows: document.getElementById("sections-rows"),
  annotationsButton: document.getElementById("annotations-button"),
  annotationsPane: document.getElementById("annotations-pane"),
  annotationsClose: document.getElementById("annotations-close"),
  annotationsTools: document.getElementById("annotations-tools"),
  annotationsFilter: document.getElementById("annotations-filter"),
  annotationsKind: document.getElementById("annotations-kind"),
  annotationsStatus: document.getElementById("annotations-status"),
  annotationsMessage: document.getElementById("annotations-message"),
  annotationsRetry: document.getElementById("annotations-retry"),
  annotationsList: document.getElementById("annotations-list"),
  annotationsFoot: document.getElementById("annotations-foot"),
  annotationsRange: document.getElementById("annotations-range"),
  annotationsPrevious: document.getElementById("annotations-previous"),
  annotationsNext: document.getElementById("annotations-next"),
  annotationsExportMd: document.getElementById("annotations-export-md"),
  annotationsExportJson: document.getElementById("annotations-export-json"),
  annotationsHint: document.getElementById("annotations-hint"),
  overviewButton: document.getElementById("overview-button"),
  overviewPane: document.getElementById("overview-pane"),
  overviewClose: document.getElementById("overview-close"),
  overviewStatus: document.getElementById("overview-status"),
  overviewMessage: document.getElementById("overview-message"),
  overviewRetry: document.getElementById("overview-retry"),
  overviewList: document.getElementById("overview-list"),
  callPathButton: document.getElementById("call-path-button"),
  callPathPane: document.getElementById("call-path-pane"),
  callPathClose: document.getElementById("call-path-close"),
  callPathForm: document.getElementById("call-path-form"),
  callPathFrom: document.getElementById("call-path-from"),
  callPathFromSuggest: document.getElementById("call-path-from-suggest"),
  callPathFromSuggestions: document.getElementById("call-path-from-suggestions"),
  callPathFromCount: document.getElementById("call-path-from-count"),
  callPathAny: document.getElementById("call-path-any"),
  callPathTo: document.getElementById("call-path-to"),
  callPathToSuggest: document.getElementById("call-path-to-suggest"),
  callPathToSuggestions: document.getElementById("call-path-to-suggestions"),
  callPathToCount: document.getElementById("call-path-to-count"),
  callPathReverse: document.getElementById("call-path-reverse"),
  callPathRun: document.getElementById("call-path-run"),
  callPathStop: document.getElementById("call-path-stop"),
  callPathProgress: document.getElementById("call-path-progress"),
  callPathStatus: document.getElementById("call-path-status"),
  callPathMessage: document.getElementById("call-path-message"),
  callPathResults: document.getElementById("call-path-results"),
  callsButton: document.getElementById("calls-button"),
  callsSection: document.getElementById("calls-section"),
  callsClose: document.getElementById("calls-close"),
  callsTarget: document.getElementById("calls-target"),
  callsCallers: document.getElementById("calls-callers"),
  callsCallees: document.getElementById("calls-callees"),
  callsMessage: document.getElementById("calls-message"),
  callsPanel: document.getElementById("calls-panel"),
  callsTree: document.getElementById("calls-tree"),
  shell: document.querySelector(".shell"),
  graphButton: document.getElementById("graph-button"),
  graphOverlay: document.getElementById("graph-overlay"),
  graphPanel: document.getElementById("graph-panel"),
  graphTitle: document.getElementById("graph-title"),
  graphStatus: document.getElementById("graph-status"),
  graphAnnounce: document.getElementById("graph-announce"),
  graphStage: document.getElementById("graph-stage"),
  graphList: document.getElementById("graph-list"),
  graphRetry: document.getElementById("graph-retry"),
  graphClose: document.getElementById("graph-close"),
  graphLegend: document.getElementById("graph-legend"),
  graphZoomIn: document.getElementById("graph-zoom-in"),
  graphZoomOut: document.getElementById("graph-zoom-out"),
  graphReset: document.getElementById("graph-reset"),
  graphFit: document.getElementById("graph-fit"),
};

function currentTargetKind() {
  return document.querySelector('input[name="target-kind"]:checked').value;
}

function setBanner(message, tone = "error") {
  if (!message) {
    elements.banner.hidden = true;
    elements.banner.textContent = "";
    elements.banner.dataset.tone = "";
    return;
  }

  elements.banner.hidden = false;
  elements.banner.textContent = message;
  elements.banner.dataset.tone = tone;
}

// Tells why a path was not opened, next to the field; "" clears it.
function showOpenError(text) {
  elements.openPathError.textContent = text;
  elements.openPathError.hidden = text === "";
  if (text === "") {
    elements.openPathInput.removeAttribute("aria-invalid");
  } else {
    elements.openPathInput.setAttribute("aria-invalid", "true");
    // The dock floats at the end of the page; the user may have scrolled.
    elements.openPathForm.scrollIntoView({ block: "nearest" });
  }
}

// The files opened by path, to open again with a click. The text is set as
// text: a path is the user's, and the page never builds markup from it.
function renderRecentFiles() {
  elements.recentFiles.hidden = state.recentFiles.length === 0;
  elements.recentFilesList.replaceChildren(
    ...state.recentFiles.map((file) => {
      const open = document.createElement("button");
      open.type = "button";
      open.className = "recent-file-open";
      open.title = file.path;
      const name = document.createElement("span");
      name.className = "recent-file-name mono";
      name.textContent = file.name;
      const folder = document.createElement("span");
      folder.className = "recent-file-folder";
      folder.textContent = file.path.slice(0, file.path.length - file.name.length);
      open.append(name, folder);
      open.addEventListener("click", () => {
        elements.openPathInput.value = file.path;
        openByPath(file.path);
      });
      const forget = document.createElement("button");
      forget.type = "button";
      forget.className = "recent-file-forget";
      forget.textContent = "\u00d7";
      forget.setAttribute("aria-label", `Forget ${file.name}`);
      forget.title = "Forget this file";
      forget.addEventListener("click", () => {
        const index = state.recentFiles.findIndex((other) => other.path === file.path);
        const next = focusAfterForget(state.recentFiles.length, index);
        state.recentFiles = forgetRecentFile(state.recentFiles, file.path);
        saveRecentFiles(pageStorage("localStorage"), state.recentFiles);
        renderRecentFiles();
        // The button that had the focus is gone: not the page's body.
        if (next === null) {
          elements.openPathInput.focus();
        } else {
          elements.recentFilesList.children[next]?.querySelector(".recent-file-open")?.focus();
        }
      });
      const item = document.createElement("li");
      item.append(open, forget);
      return item;
    }),
  );
}

function syncWorkbenchState() {
  const selectedInstruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
  elements.body.dataset.hasImage = state.imageId ? "true" : "false";
  elements.body.dataset.hasSelection = selectedInstruction ? "true" : "false";
  syncMinimap();
}

// What the run button shows and does in a workbench phase, and whether the
// listing is busy. An upload and a decode can both be cancelled.
function runControlState(phase) {
  const busy = phase === "uploading" || phase === "decoding";
  return {
    busy,
    action: busy ? "cancel" : "run",
    label: busy ? "Cancel (Esc)" : "Disassemble",
  };
}

// What a click on the run button does: "run", "cancel" or "ignore".
// `clickCount` is the click event's `detail`: 1, 2, 3 ... within one
// multi-click, 0 for keyboard activation. `lastActedClickCount` is the count
// of the last click that was acted on. The click that directly follows it in
// the same multi-click is the second half of a double click and is ignored:
// it would cancel the request that the first half started, or run it twice.
function runClickAction(phase, clickCount, lastActedClickCount) {
  if (lastActedClickCount >= 1 && clickCount === lastActedClickCount + 1) {
    return "ignore";
  }
  return runControlState(phase).action;
}

// A held Enter key repeats `keydown`, and each repeat clicks the focused
// button again. One press is one activation.
function isKeyRepeatActivation(key, repeat) {
  return repeat && key === "Enter";
}

function setWorkbenchPhase(phase) {
  const control = runControlState(phase);
  elements.body.dataset.phase = phase;
  elements.runButton.textContent = control.label;
  elements.runButton.dataset.action = control.action;
  elements.listingPane.setAttribute("aria-busy", String(control.busy));
}

// The one upload or decode that the page waits for. `onPhase` is told the
// phase of each request that starts, and "idle" when the current one ends.
function createRequestSlot(onPhase) {
  let current = null;
  let currentPhase = null;
  return {
    // Run `work(request)` as the current request; `request` is its
    // AbortController. A request still in flight is aborted first, so
    // cancel() always acts on the request the page waits for. The phase is
    // reset however the work ends: with a result, an exception or an abort.
    async run(phase, work) {
      current?.abort();
      const request = new AbortController();
      current = request;
      currentPhase = phase;
      try {
        onPhase(phase);
        return await work(request);
      } finally {
        if (current === request) {
          current = null;
          currentPhase = null;
          onPhase("idle");
        }
      }
    },
    // The browser drops the request. The server is not told and may finish it.
    cancel() {
      current?.abort();
    },
    // The request in flight is dropped without a word when it is of `phase`
    // (a decode that a place in the listing has superseded): it stops
    // counting as the request the page waits for, so that nothing says it
    // was cancelled, and the phase is "idle" at once. True if one was
    // dropped.
    drop(phase) {
      if (current === null || currentPhase !== phase) {
        return false;
      }
      const request = current;
      current = null;
      currentPhase = null;
      request.abort();
      onPhase("idle");
      return true;
    },
    // False once a newer request has replaced `request`, or it has ended.
    isCurrent(request) {
      return current === request;
    },
  };
}

const requests = createRequestSlot((phase) => {
  if (phase !== "idle") {
    setBanner("");
  }
  setWorkbenchPhase(phase);
});

function pulseSurface(node) {
  if (!node) {
    return;
  }

  node.classList.remove("is-refreshing");
  void node.offsetWidth;
  node.classList.add("is-refreshing");
  window.setTimeout(() => {
    node.classList.remove("is-refreshing");
  }, 220);
}

function updateFileSummary() {
  elements.stringsButton.hidden = state.project === null;
  elements.functionsButton.hidden = state.project === null;
  elements.callsButton.hidden = state.project === null;
  elements.importsButton.hidden = !state.imageId;
  elements.sectionsButton.hidden = !state.imageId;
  elements.annotationsButton.hidden = !state.imageId;
  elements.overviewButton.hidden = !state.imageId;
  elements.callPathButton.hidden = !state.imageId;
  syncMinimap();
  const label = elements.fileSummary.querySelector(".summary-label");
  const value = elements.fileSummary.querySelector(".summary-value");

  if (!state.imageId) {
    label.textContent = "Idle";
    value.textContent = "Awaiting local binary";
    elements.fileSummary.title = "";
    return;
  }

  label.textContent = state.fileName;
  value.textContent = `${state.architecture} · entry ${formatAddress(state.entryPoint)} · ${state.sections.length} sections`;
  // The bound project is named while its own image is the one shown.
  const project =
    state.project !== null && state.project.image.imageId === state.imageId ? state.project : null;
  if (project !== null) {
    value.textContent += ` · ${projectSummary(project)}`;
  }
  elements.fileSummary.title =
    project === null
      ? ""
      : project.sources.map((source) => `${source.label || "(unnamed)"} (${source.kind})`).join("\n");
}

function updateTargetControls() {
  const targetKind = currentTargetKind();
  elements.sectionGroup.hidden = targetKind !== "section";
  elements.symbolGroup.hidden = targetKind !== "symbol";
  elements.addressGroup.hidden = targetKind !== "address";
  elements.fromInput.disabled = targetKind === "address";
}

function formatAddress(value) {
  const bigint = addressBigInt(value);
  if (bigint === null) {
    return "n/a";
  }

  return `0x${bigint.toString(16)}`;
}

// An address in the form the user chose for display.
function shownAddress(value) {
  return displayAddress(value, state.view?.addressMode, state.sections);
}

function addressBigInt(value) {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value === "bigint") {
    return value >= 0n ? value : null;
  }

  if (typeof value === "number") {
    if (!Number.isInteger(value) || value < 0) {
      return null;
    }
    return BigInt(value);
  }

  if (typeof value !== "string") {
    return null;
  }

  const normalized = value.trim().replaceAll("_", "");
  if (!/^0x[0-9a-f]+$/i.test(normalized) && !/^[0-9]+$/.test(normalized)) {
    return null;
  }

  const bigint = BigInt(normalized);
  return bigint <= 0xffff_ffff_ffff_ffffn ? bigint : null;
}

function parseOptionalInteger(input, label) {
  const rawValue = input.value.trim();
  if (!rawValue) {
    return { value: null, bigint: null, error: null };
  }

  const normalized = rawValue.replaceAll("_", "");
  const isHex = /^0x[0-9a-f]+$/i.test(normalized);
  const isDecimal = /^[0-9]+$/.test(normalized);
  if (!isHex && !isDecimal) {
    return { value: null, bigint: null, error: `${label} must be a decimal or hex integer.` };
  }

  const bigint = BigInt(normalized);
  if (bigint > 0xffff_ffff_ffff_ffffn) {
    return { value: null, bigint: null, error: `${label} must fit in an unsigned 64-bit integer.` };
  }

  return { value: normalized, bigint, error: null };
}

function requestIntegerValue(input) {
  return parseOptionalInteger(input, "Value").value;
}

function parsedIntegerValue(input) {
  return parseOptionalInteger(input, "Value").bigint;
}

function currentStartAddressHint(targetKind) {
  if (targetKind === "address" && elements.addressInput.value.trim()) {
    return parsedIntegerValue(elements.addressInput);
  }

  if (targetKind === "section") {
    const section = state.sections.find((entry) => entry.name === elements.sectionSelect.value);
    return section ? addressBigInt(section.address) : null;
  }

  if (elements.fromInput.value.trim()) {
    return parsedIntegerValue(elements.fromInput);
  }

  return null;
}

function validateInputs() {
  const targetKind = currentTargetKind();
  if (!state.imageId) {
    return "Load a binary before requesting disassembly.";
  }

  if (targetKind === "section" && !elements.sectionSelect.value) {
    return "Choose a section target.";
  }

  if (targetKind === "symbol" && !elements.symbolInput.value.trim()) {
    return "Enter a symbol name.";
  }

  if (targetKind === "address" && !elements.addressInput.value.trim()) {
    return "Enter a decode address.";
  }

  const address =
    targetKind === "address"
      ? parseOptionalInteger(elements.addressInput, "Address")
      : { value: null, error: null };
  const bytes = parseOptionalInteger(elements.bytesInput, "Bytes");
  const limit = parseOptionalInteger(elements.limitInput, "Limit");
  const from = parseOptionalInteger(elements.fromInput, "From");
  const to = parseOptionalInteger(elements.toInput, "To");
  const startHint = currentStartAddressHint(targetKind);
  for (const parsed of [address, bytes, limit, from, to]) {
    if (parsed.error) {
      return parsed.error;
    }
  }

  if (targetKind === "address" && address.value === null) {
    return "Enter a valid decimal or hex decode address.";
  }

  if (bytes.bigint !== null && bytes.bigint <= 0n) {
    return "Bytes must be greater than 0.";
  }

  if (limit.bigint !== null && limit.bigint <= 0n) {
    return "Limit must be greater than 0.";
  }

  if (bytes.value !== null && limit.value !== null) {
    return "Bytes cannot be combined with limit.";
  }

  if (to.value !== null && (bytes.value !== null || limit.value !== null)) {
    return "To cannot be combined with bytes or limit.";
  }

  if (from.bigint !== null && to.bigint !== null && to.bigint <= from.bigint) {
    return "To must be greater than from.";
  }

  if (startHint !== null && to.bigint !== null && to.bigint <= startHint) {
    return "To must be greater than the decode start.";
  }

  return null;
}

function buildDisasmRequest() {
  const targetKind = currentTargetKind();
  const window = {
    from: targetKind === "address" ? undefined : requestIntegerValue(elements.fromInput),
    to: requestIntegerValue(elements.toInput),
    bytes: requestIntegerValue(elements.bytesInput),
    limit: requestIntegerValue(elements.limitInput),
  };
  const address = parseOptionalInteger(elements.addressInput, "Address");
  const value =
    targetKind === "section"
      ? elements.sectionSelect.value
      : targetKind === "symbol"
        ? elements.symbolInput.value.trim()
        : address.value;

  return {
    target: {
      kind: targetKind,
      value,
    },
    window,
    options: {
      includeAnnotations: elements.annotationsToggle.checked,
      includeValueFlow: elements.valueFlowToggle.checked,
      includeAnalysis: elements.analysisToggle.checked,
    },
  };
}

// The target kind for the decode that follows an upload. `before` is the
// name of the file the page had last, `after` the name of the one loaded
// now. When another file replaces it, an address or a symbol typed for the
// old file says nothing about the new one, so its default section is
// decoded. The same file again keeps its target, also when the server gave
// it a new image id (it dropped the image, or it is another launch).
function targetKindAfterLoad(kind, before, after) {
  return fileReplaced(before, after) ? "section" : kind;
}

// True if the file named `after` replaces another one, named `before`.
function fileReplaced(before, after) {
  return typeof before === "string" && before !== "" && before !== after;
}

async function loadImage(file) {
  // The decode that follows the upload is a request of its own.
  const payload = await requests.run("uploading", (request) => {
    pulseSurface(elements.controlsPane);

    const formData = new FormData();
    formData.append("file", file, file.name || "uploaded-binary");

    return exchange(
      request,
      "/api/images",
      { method: "POST", body: formData },
      { action: "upload", fileName: file.name, fileSize: file.size },
    );
  });
  if (payload === null) {
    return;
  }
  const unusable = unusableAnswer(payload);
  if (unusable !== null) {
    showFailure({ ...unusable, recovery: null });
    return;
  }
  await showLoadedImage(payload, file);
}

// Opens the file at `text` on the machine of the server, which reads it
// itself: nothing is uploaded. The answer is the one of an upload, so the
// image is taken the same way (`showLoadedImage`). A refusal is told next to
// the field. True once the file is shown.
async function openByPath(text) {
  const checked = checkTypedPath(text);
  if (checked.error !== undefined) {
    showOpenError(checked.error);
    elements.openPathInput.focus();
    return false;
  }
  const { path } = checked;
  showOpenError("");
  const request = openRequest(path);
  const payload = await requests.run("uploading", (slot) => {
    pulseSurface(elements.controlsPane);
    return exchange(slot, request.url, request.options, {
      action: "open",
      path,
      fileName: pathFileName(path),
      report: (failure) => showOpenError(openFailureText(failure)),
    });
  });
  if (payload === null) {
    return false;
  }
  // Nothing is recorded or shown for an answer that is no image.
  const unusable = unusableAnswer(payload);
  if (unusable !== null) {
    showOpenError(openFailureText(unusable));
    return false;
  }
  state.recentFiles = recordRecentFile(state.recentFiles, {
    path: typeof payload.path === "string" ? payload.path : path,
    time: Date.now(),
  });
  saveRecentFiles(pageStorage("localStorage"), state.recentFiles);
  renderRecentFiles();
  await showLoadedImage(payload, null);
  return true;
}

// Takes the answer of an upload or of an open by path as the image the page
// shows, and decodes the place that waits or the default section. `file` is
// the File of an upload, null for a file opened by path.
async function showLoadedImage(payload, file) {
  // Loading the same file again keeps the section that was selected.
  const sameFile =
    file !== null
      ? file === state.file
      : typeof payload.path === "string" && payload.path === state.openedPath;
  const keptSection = sameFile ? elements.sectionSelect.value : null;
  const nameBefore = state.lastFileName;
  state.file = file;
  adoptImage(payload);

  if (keptSection && state.sections.some((section) => section.name === keptSection)) {
    elements.sectionSelect.value = keptSection;
  } else if (payload.defaultSection) {
    elements.sectionSelect.value = payload.defaultSection;
  }

  pulseSurface(elements.controlsPane);
  persistSession();
  // A place that waited for this file opens now. If the file has no such
  // address, the default section is decoded instead.
  const waited = state.pendingLocation !== null;
  const pending = pendingPlaceFor(state.pendingLocation, state.fileName);
  state.pendingLocation = null;
  if (pending !== null && (await jumpToAddress(pending))) {
    return;
  }
  const kindNow = document.querySelector('input[name="target-kind"]:checked')?.value;
  const kind = waited ? "section" : targetKindAfterLoad(kindNow, nameBefore, state.fileName);
  if (kind !== kindNow) {
    // The address target was set for a place that did not open, or for
    // the file that this one replaced.
    document.querySelector(`input[name="target-kind"][value="${kind}"]`).checked = true;
    updateTargetControls();
  }
  if (!waited && fileReplaced(nameBefore, state.fileName)) {
    // The range was typed in addresses of the file that is gone.
    elements.fromInput.value = "";
    elements.toInput.value = "";
  }
  await runDisasm();
}

// Drops the loaded image, after the server behind the page changed.
function forgetImage() {
  abortExport();
  state.file = null;
  state.openedPath = null;
  showOpenError("");
  elements.openPathInput.value = "";
  state.imageId = null;
  state.fileName = null;
  state.architecture = null;
  state.entryPoint = null;
  state.sections = [];
  state.defaultSection = null;
  state.disasm = null;
  state.selectedInstructionIndex = 0;
  state.recent = [];
  state.bookmarks = [];
  state.highlight = null;
  // The names held are those of the file that goes.
  suggest.symbol?.clear();
  suggest.goto?.clear();
  resetPalette();
  closeXrefs();
  forgetFunctions();
  forgetImports();
  forgetSections();
  forgetAnnotations();
  forgetOverview();
  forgetCallPath();
  forgetCalls();
  forgetFindBytes();
  forgetFindInstructions();
  forgetGraph();
  forgetData();
  previews.clear();
  hidePreview();
  forgetSession(pageStorage("sessionStorage"));
  forgetMinimap();
  populateSections();
  updateFileSummary();
  renderDisasm();
  renderInspector();
  renderRecent();
  renderBookmarks();
  syncWorkbenchState();
}

// Takes an upload answer, or the same data restored after a reload, as the
// loaded image.
function adoptImage(image) {
  abortExport();
  // A file that came by path keeps its path; the field shows it, and an
  // error told for the file before is gone.
  state.openedPath = typeof image.path === "string" && image.path !== "" ? image.path : null;
  elements.openPathInput.value = state.openedPath ?? "";
  showOpenError("");
  state.imageId = image.imageId;
  state.fileName = image.fileName;
  state.lastFileName = image.fileName;
  state.architecture = image.architecture;
  state.entryPoint = image.entryPoint;
  state.sections = image.sections || [];
  state.defaultSection = image.defaultSection;
  state.recent = loadRecent(pageStorage("localStorage"), state.fileName);
  state.bookmarks = loadBookmarks(pageStorage("localStorage"), state.fileName);
  state.highlight = null;
  // The names held are those of the file that goes.
  suggest.symbol?.clear();
  suggest.goto?.clear();
  resetPalette();
  closeXrefs();
  forgetFunctions();
  forgetImports();
  forgetSections();
  forgetAnnotations();
  forgetOverview();
  forgetCallPath();
  forgetCalls();
  forgetFindBytes();
  forgetFindInstructions();
  forgetGraph();
  forgetData();
  previews.clear();
  forgetMinimap();
  populateSections();
  updateFileSummary();
  renderRecent();
  renderBookmarks();
  syncWorkbenchState();
}

function populateSections() {
  elements.sectionSelect.innerHTML = "";
  for (const section of state.sections) {
    const option = document.createElement("option");
    option.value = section.name;
    option.textContent = `${section.name}${section.executable ? " · exec" : ""}`;
    elements.sectionSelect.append(option);
  }
}

// --- The ranked symbol search.

// Rows of one answer, and the wait after a key before the server is asked.
const SYMBOL_SEARCH_LIMIT = 50;
const SYMBOL_SEARCH_DELAY = 180;

// `name` cut into the parts a search matched and the parts between them:
// `[{ text, marked }]`, in order, which join to `name`. `ranges` are the
// server's `[start, end)` pairs, counted in characters (Unicode scalar
// values), not in UTF-16 code units. A pair that is malformed, empty, past
// the end of the name or that starts before the end of the pair before it
// is ignored.
function matchParts(name, ranges) {
  if (typeof name !== "string" || name === "") {
    return [];
  }
  const characters = Array.from(name);
  const parts = [];
  const add = (from, to, marked) => {
    if (to <= from) {
      return;
    }
    const text = characters.slice(from, to).join("");
    const last = parts[parts.length - 1];
    if (last !== undefined && last.marked === marked) {
      last.text += text;
    } else {
      parts.push({ text, marked });
    }
  };
  let done = 0;
  for (const range of Array.isArray(ranges) ? ranges : []) {
    if (!Array.isArray(range) || range.length !== 2) {
      continue;
    }
    const [start, end] = range;
    if (
      !Number.isInteger(start) ||
      !Number.isInteger(end) ||
      start < done ||
      end <= start ||
      end > characters.length
    ) {
      continue;
    }
    add(done, start, false);
    add(start, end, true);
    done = end;
  }
  add(done, characters.length, false);
  return parts;
}

// The request for the symbols of image `imageId` that `query` is a
// subsequence of, best first.
function symbolSearchRequest(imageId, query, limit = SYMBOL_SEARCH_LIMIT) {
  const params = new URLSearchParams({
    q: String(query).trim(),
    mode: "fuzzy",
    limit: String(limit),
  });
  return `/api/images/${encodeURIComponent(imageId)}/symbols?${params}`;
}

// The answer to `symbolSearchRequest` as the page holds it: `{ rows: [{
// name, ranges }], total, truncated }`, the rows in the server's order.
// `total` is how many names match in all, `truncated` that the server did
// not match every name of the file. Null for anything else.
function symbolSearchAnswer(payload) {
  if (payload === null || typeof payload !== "object" || !Array.isArray(payload.symbols)) {
    return null;
  }
  const rows = [];
  for (const symbol of payload.symbols) {
    const name = symbol !== null && typeof symbol === "object" ? symbol.name : null;
    if (typeof name === "string" && name !== "") {
      rows.push({ name, ranges: Array.isArray(symbol.ranges) ? symbol.ranges : [] });
    }
  }
  const total =
    Number.isInteger(payload.total) && payload.total >= rows.length ? payload.total : rows.length;
  return { rows, total, truncated: payload.truncated === true };
}

// The line under the list: how many names match, and what is left out.
function symbolCountText(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.rows)) {
    return "";
  }
  const shown = answer.rows.length;
  const total = answer.total;
  let text;
  if (total === 0) {
    text = "No name matches.";
  } else if (shown < total) {
    text = `The best ${shown} of ${total} names that match.`;
  } else {
    text = total === 1 ? "1 name matches." : `${total} names match.`;
  }
  return answer.truncated ? `${text} Not every name of the file was searched.` : text;
}

// The row a key moves to in a list of `count` suggestions from row `at`,
// or null for a key that is the field's own (Home and End move the caret).
function suggestStep(count, at, key) {
  return ["ArrowDown", "ArrowUp", "PageDown", "PageUp"].includes(key)
    ? stringsStep(count, at, key)
    : null;
}

// The search behind one field. `type(text)` is called for each change of
// the field: the server is asked through `ask(query, signal)` once no key
// has come for `delay` ms, and `show(answer, query)` is told the answer
// only if nothing was typed meanwhile; a request still in flight is given
// up. An empty query, a failure and an `ask` with no answer show null.
// `cancel()` gives up the wait and the request and shows nothing.
function createSymbolSearch({
  ask,
  show,
  delay = SYMBOL_SEARCH_DELAY,
  timers = { set: (work, ms) => setTimeout(work, ms), clear: (id) => clearTimeout(id) },
}) {
  let sequence = 0;
  let timer = null;
  let request = null;
  const drop = () => {
    sequence += 1;
    if (timer !== null) {
      timers.clear(timer);
      timer = null;
    }
    request?.abort();
    request = null;
  };
  return {
    type(text) {
      drop();
      const query = typeof text === "string" ? text.trim() : "";
      if (query === "") {
        show(null, "");
        return;
      }
      const mine = sequence;
      timer = timers.set(async () => {
        timer = null;
        const controller = new AbortController();
        request = controller;
        let answer = null;
        try {
          answer = (await ask(query, controller.signal)) ?? null;
        } catch (error) {
          answer = null;
        }
        if (mine !== sequence) {
          return;
        }
        request = null;
        show(answer, query);
      }, delay);
    },
    cancel: drop,
  };
}

// The ranked symbols of the loaded file for `query`, or null when the file
// was replaced while the answer came or the server refused.
async function askSymbols(query, signal, limit = SYMBOL_SEARCH_LIMIT) {
  const imageId = state.imageId;
  if (!imageId) {
    return null;
  }
  const response = await apiFetch(symbolSearchRequest(imageId, query, limit), { signal });
  if (!response.ok) {
    return null;
  }
  const answer = symbolSearchAnswer(await response.json());
  return imageId === state.imageId ? answer : null;
}

// `name` into `node`, the matched characters in <mark>. The name is the
// file's own text: it goes in as text nodes, never as markup.
function appendMatchParts(node, name, ranges) {
  for (const part of matchParts(name, ranges)) {
    const text = document.createTextNode(part.text);
    if (part.marked) {
      const mark = document.createElement("mark");
      mark.className = "suggest-match";
      mark.append(text);
      node.append(mark);
    } else {
      node.append(text);
    }
  }
}

// The list of suggestions under the text field `input`: `box` holds the
// `list` of rows and the `count` line. The keys are those of a native
// suggestion list: the arrows and page keys choose a row, Enter puts the
// chosen name into the field, Escape closes the list. `wanted(text)` says
// whether the text is a name to search for; `onPick` is told of a choice.
function createSuggestBox({ input, box, list, count, wanted = () => true, onPick = () => {} }) {
  let rows = [];
  let active = null;
  const rowId = (index) => `${list.id}-${index}`;
  const setActive = (index) => {
    if (active !== null) {
      list.children[active]?.setAttribute("aria-selected", "false");
    }
    active = index;
    const row = index === null ? null : list.children[index];
    if (row) {
      row.setAttribute("aria-selected", "true");
      row.scrollIntoView({ block: "nearest" });
      input.setAttribute("aria-activedescendant", row.id);
    } else {
      input.removeAttribute("aria-activedescendant");
    }
  };
  const setOpen = (open) => {
    box.hidden = !open;
    input.setAttribute("aria-expanded", String(open && rows.length > 0));
    if (!open) {
      setActive(null);
    }
  };
  const show = (answer) => {
    setActive(null);
    rows = answer === null ? [] : answer.rows;
    list.replaceChildren(
      ...rows.map((row, index) => {
        const item = document.createElement("li");
        item.id = rowId(index);
        item.className = "suggest-row mono";
        item.setAttribute("role", "option");
        item.setAttribute("aria-selected", "false");
        appendMatchParts(item, row.name, row.ranges);
        return item;
      }),
    );
    list.hidden = rows.length === 0;
    list.scrollTop = 0;
    count.textContent = symbolCountText(answer);
    // An answer for a field the user has left is held but not opened.
    setOpen(answer !== null && document.activeElement === input);
  };
  const search = createSymbolSearch({ ask: askSymbols, show });
  const clear = () => {
    search.cancel();
    show(null);
  };
  const pick = (index) => {
    const row = rows[index];
    if (row === undefined) {
      return;
    }
    input.value = row.name;
    clear();
    onPick(row.name);
  };
  input.addEventListener("keydown", (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    if (event.key === "Escape") {
      if (!box.hidden) {
        // One press closes one layer: the list, not what is under it.
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
      }
      return;
    }
    if (event.key === "Enter") {
      if (!box.hidden && active !== null) {
        event.preventDefault();
        pick(active);
      }
      return;
    }
    if (box.hidden) {
      // The arrows bring back a list that Escape closed.
      if (rows.length > 0 && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
        event.preventDefault();
        setOpen(true);
      }
      return;
    }
    const next = suggestStep(rows.length, active, event.key);
    if (next !== null) {
      event.preventDefault();
      setActive(next);
    }
  });
  input.addEventListener("blur", () => setOpen(false));
  // A press in the list must not take the focus from the field.
  box.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    const item = event.target instanceof Element ? event.target.closest(".suggest-row") : null;
    const index = item === null ? -1 : Array.prototype.indexOf.call(list.children, item);
    if (index >= 0) {
      pick(index);
    }
  });
  return {
    // The field changed.
    type() {
      search.type(wanted(input.value) ? input.value : "");
    },
    clear,
  };
}

// The suggestion lists of the symbol field and of the go-to box.
const suggest = { symbol: null, goto: null, callFrom: null, callTo: null };

async function runDisasm() {
  const validation = validateInputs();
  if (validation) {
    setBanner(validation);
    return false;
  }

  let sent = null;
  const payload = await requests.run("decoding", (request) => {
    sent = request;
    return exchange(
      request,
      `/api/images/${state.imageId}/disasm`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
        },
        body: JSON.stringify(buildDisasmRequest()),
      },
      { action: "disasm", fileName: state.fileName, path: state.openedPath ?? undefined },
    );
  });
  // An answer that was dropped or replaced while it came (a row of the
  // listing was chosen since) must not replace the listing.
  if (payload === null || sent?.signal.aborted) {
    return false;
  }

  state.disasm = payload;
  if (projectShown()) {
    // The functions around the new listing; it is drawn again with them.
    // The ones of the listing before say nothing about this one.
    state.functions = [];
    refreshNotes();
  }
  state.selectedInstructionIndex = 0;
  // A new listing starts unfiltered, so that the place asked for shows.
  state.filter = "";
  elements.filterInput.value = "";
  renderDisasm();
  renderInspector();
  syncWorkbenchState();
  pulseSurface(elements.listingPane);
  pulseSurface(elements.inspectorPane);
  recordPlace();
  return true;
}

// Send the upload or decode `request`. Resolves to the parsed response, or
// to null after the failure or the cancellation has been shown.
async function exchange(request, url, options, context) {
  let status = 0;
  let payload = null;
  try {
    const response = await apiFetch(url, { ...options, signal: request.signal });
    const body = await response.text();
    status = response.status;
    try {
      payload = JSON.parse(body);
    } catch (error) {
      // Not JSON: the status alone describes the failure.
    }
    if (payload === null || typeof payload !== "object") {
      payload = null;
    } else if (response.ok) {
      return payload;
    }
  } catch (error) {
    if (request.signal.aborted) {
      // The user cancelled, or a newer request replaced this one. A
      // replaced request ends silently: the newer one owns the banner.
      if (requests.isCurrent(request)) {
        setBanner(
          context.action === "upload"
            ? "Upload cancelled."
            : context.action === "open"
              ? "Open cancelled."
              : "Decode cancelled. The listing is unchanged.",
          "info",
        );
      }
      return null;
    }
    // No response, or the connection closed before the response was
    // complete: `status` is still 0.
  }
  (context.report ?? showFailure)(describeRequestFailure({ ...context, status, payload }));
  return null;
}

// Mirrors MAX_UPLOAD_BYTES in damsel-cli/src/ui.rs. The server enforces the
// limit; this copy only explains an upload that already failed.
const MAX_UPLOAD_BYTES = 128 * 1024 * 1024;

// The limit is on the whole upload request: the file and the multipart
// framing around it (boundary lines and part headers, far less than this
// margin). A file this close to the limit can be refused for its size.
const UPLOAD_FRAMING_MARGIN = 4096;

// Upload failures that mean the server read the file and cannot load it.
const REJECTED_FILE_CODES = new Set([
  "invalid_args",
  "load_error",
  "malformed_input",
  "unsupported_architecture",
  "unsupported_input",
]);

// A size in MiB, rounded up to one decimal: a file just over a limit must
// not print as the limit.
function formatMiB(bytes) {
  return `${Math.ceil((bytes / (1024 * 1024)) * 10) / 10} MiB`;
}

// --- Opening a file by its path. The server reads the file itself, so the
// page sends the path and no bytes (`POST /api/images/open`).

// What a paste or a drag from a shell leaves around a path: spaces, a line
// end, a pair of quotes. Quotes that do not make a pair may be in the name.
function cleanTypedPath(text) {
  if (typeof text !== "string") {
    return "";
  }
  const path = text.trim();
  const quote = path[0];
  if (path.length >= 2 && (quote === '"' || quote === "'") && path.endsWith(quote)) {
    return path.slice(1, -1);
  }
  return path;
}

// Whether `path` begins at a root: `/`, or a drive or a share on Windows.
function isAbsolutePath(path) {
  return typeof path === "string" && /^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(path);
}

// The text a typed path stands for, as `{ path }`, or the reason it cannot
// be asked for, as `{ error }`, in words. The server checks the same and
// more; this answers without a request.
function checkTypedPath(text) {
  const path = cleanTypedPath(text);
  if (path === "") {
    return { error: "Type or paste the full path of a file." };
  }
  if (path.includes("\0")) {
    return { error: "The path has a NUL character, which no file name has." };
  }
  if (!isAbsolutePath(path)) {
    return {
      error:
        "The path must be absolute and start with /. A path that starts with ~ or is relative is not expanded.",
    };
  }
  return { path };
}

// The last part of a path: the name the file has in the page.
function pathFileName(path) {
  if (typeof path !== "string") {
    return "";
  }
  const parts = path.split(/[\\/]/).filter((part) => part !== "");
  return parts.length === 0 ? path.slice(0, 1) : parts[parts.length - 1];
}

// The request that opens `path`. It is JSON, which a page of another site
// cannot send without the browser asking the server first.
function openRequest(path) {
  return {
    url: "/api/images/open",
    options: {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    },
  };
}

// The files opened by path: the most the page remembers, and where.
const RECENT_FILES_LIMIT = 10;
const RECENT_FILES_KEY = "damsel-recent-files";

// A new list with `entry` (`{ path, time }`) first. A file already listed
// moves to the front. What is no absolute path is not listed.
function recordRecentFile(list, entry, cap = RECENT_FILES_LIMIT) {
  const path = entry?.path;
  if (!isAbsolutePath(path)) {
    return list;
  }
  const file = {
    path,
    name: pathFileName(path),
    time: Number.isFinite(entry.time) ? entry.time : Date.now(),
  };
  return [file, ...list.filter((other) => other.path !== path)].slice(0, cap);
}

function forgetRecentFile(list, path) {
  const kept = list.filter((file) => file.path !== path);
  return kept.length === list.length ? list : kept;
}

function loadRecentFiles(storage) {
  const stored = readStored(storage, RECENT_FILES_KEY);
  if (!Array.isArray(stored)) {
    return [];
  }
  return stored
    .filter(
      (file) =>
        file !== null &&
        typeof file === "object" &&
        isAbsolutePath(file.path) &&
        typeof file.name === "string" &&
        Number.isFinite(file.time),
    )
    .map(({ path, name, time }) => ({ path, name, time }))
    .slice(0, RECENT_FILES_LIMIT);
}

function saveRecentFiles(storage, list) {
  writeStored(storage, RECENT_FILES_KEY, list);
}

// The text of a refusal beside the field: what failed, then how to fix it.
function openFailureText(failure) {
  return failure.fix ? `${failure.message} ${failure.fix}` : failure.message;
}

// The reason an error answer gives, or "" when it gives none: a missing
// message, or one that is not text, says nothing.
function serverReason(payload) {
  const message = payload?.message;
  return typeof message === "string" ? message.trim() : "";
}

// Why the answer to a load (an upload or an open by path) cannot be taken
// as an image, as `{ message, fix }`, or null when it can. A server of
// another version, or something else on the port, may answer 200 with
// anything.
function unusableAnswer(answer) {
  if (usableImage(answer)) {
    return null;
  }
  return {
    message: "The server's answer could not be used: it does not describe a loaded binary.",
    fix: "Check that the page and `damsel ui` are of the same version, then try again.",
  };
}

// Where the focus goes when the entry at `index` of a list of `length`
// entries is forgotten: the entry that takes its place, else the one before
// it, else (null) the field.
function focusAfterForget(length, index) {
  const left = length - 1;
  return left <= 0 ? null : Math.min(index, left - 1);
}

// A server message as a sentence of the page.
function sentence(text) {
  return typeof text === "string" && text !== ""
    ? `${text[0].toUpperCase()}${text.slice(1)}${/[.!?]$/.test(text) ? "" : "."}`
    : "";
}

// What to tell the user about a failed upload ("upload"), open by path
// ("open") or decode ("disasm"): what failed, how to fix it, and which
// recovery to offer ("reload-file", "reopen-path", "choose-file" or null).
// `status` is the HTTP status, or 0 when no response arrived; `payload` is
// the server's error body or null; `path` is the path of a file that was
// opened by path.
function describeRequestFailure({ action, status, payload = null, fileName, fileSize, path }) {
  const code = payload?.code;
  const reason = serverReason(payload);
  const named = fileName || pathFileName(path);
  if (status === 401) {
    return {
      message: "This page has no valid session token for the server.",
      fix: "Open the URL that `damsel ui` printed (it ends in #token=...). After a restart the server prints a new one.",
      recovery: null,
    };
  }
  if (code === "image_not_found") {
    if (path) {
      return {
        message: `The server no longer holds ${named}.`,
        fix: "Open it again by its path.",
        recovery: "reopen-path",
      };
    }
    return {
      message: `The server no longer holds ${fileName || "the loaded binary"}.`,
      fix: "Load the file again; the request is then repeated.",
      recovery: "reload-file",
    };
  }
  // A file opened by path that is not the file the server read.
  if (code === "file_changed") {
    return {
      message: `${named || "The file"} changed on disk since it was opened.`,
      fix: "Open it again.",
      recovery: path ? "reopen-path" : "choose-file",
    };
  }
  if (action === "open" && status !== 0 && status !== 401) {
    const opened = describeOpenRefusal(code, reason, path, named);
    if (opened !== null) {
      return opened;
    }
  }
  // The server answers an upload over its limit with a bare `upload_error`.
  // A browser can also see the connection close before any answer. Another
  // answer names its own cause and is not explained with the size.
  const refusedUpload = action === "upload" && code === "upload_error";
  const unanswered = action === "upload" && status === 0;
  const useCommandLine =
    "Use the command line for a file this large, for example `damsel disasm <binary> --symbol _main`.";
  if ((refusedUpload || unanswered) && fileSize > MAX_UPLOAD_BYTES) {
    return {
      message: `${fileName || "The file"} is ${formatMiB(fileSize)}; the server accepts uploads up to ${formatMiB(MAX_UPLOAD_BYTES)}.`,
      fix: useCommandLine,
      recovery: "choose-file",
    };
  }
  if (refusedUpload && fileSize > MAX_UPLOAD_BYTES - UPLOAD_FRAMING_MARGIN) {
    return {
      message: `${fileName || "The file"} is ${formatMiB(fileSize)}, at the server's upload limit of ${formatMiB(MAX_UPLOAD_BYTES)}. The limit counts the whole upload request, not only the file.`,
      fix: useCommandLine,
      recovery: "choose-file",
    };
  }
  if (status === 0) {
    return {
      message: "The damsel server did not answer.",
      fix: "Check that `damsel ui` is still running. If it stopped, start it again and open the URL that it prints.",
      recovery: null,
    };
  }
  if (action === "upload" && REJECTED_FILE_CODES.has(code)) {
    // Only `unsupported_input` means that the file is not a kind the page
    // can load. The other codes carry their cause in the server's message
    // (another architecture, a damaged Mach-O or ELF, an empty file).
    return {
      message: reason
        ? `Could not load ${fileName || "the file"}: ${reason}.`
        : `Could not load ${fileName || "the file"}.`,
      fix:
        code === "unsupported_input"
          ? "The web UI loads Mach-O binaries for arm64 or arm64e and ELF64 binaries for arm64 or x86_64. Choose another file."
          : "Choose another file.",
      recovery: "choose-file",
    };
  }
  return {
    message: code
      ? reason
        ? `${code}: ${reason}`
        : `Request failed with status ${status} (${code}).`
      : `Request failed with status ${status}.`,
    fix: null,
    recovery: null,
  };
}

// The words for a refused open by path, or null for a code with none of its
// own. The refusal of the loader reads as for an upload; no button is
// offered, as the field to type another path is next to the text.
function describeOpenRefusal(code, reason, path, named) {
  switch (code) {
    case "file_not_found":
      return {
        message: `No file at ${path}.`,
        fix: "Check the path: the server reads it on the machine that runs `damsel ui`.",
        recovery: null,
      };
    case "file_not_regular":
      return {
        message: `${path} is not a regular file.`,
        fix: "Name the binary itself, not a directory, a device or a pipe.",
        recovery: null,
      };
    case "file_unreadable":
      return {
        message: `Could not read ${path}.`,
        fix: reason ? `The server said: ${sentence(reason)}` : "The server gave no reason.",
        recovery: null,
      };
    case "empty_file":
      return { message: `${path} is empty.`, fix: "Name a file with content.", recovery: null };
    case "file_too_large":
      return {
        message: `${named || "The file"} is too large to open by path.`,
        fix: sentence(reason) || "Use the command line for a file this large.",
        recovery: null,
      };
    case "invalid_args":
      return {
        message: sentence(reason) || "The server did not accept the path.",
        fix: null,
        recovery: null,
      };
    case "load_error":
    case "malformed_input":
    case "unsupported_architecture":
    case "unsupported_input":
      return {
        message: reason
          ? `Could not load ${named || "the file"}: ${reason}.`
          : `Could not load ${named || "the file"}.`,
        fix:
          code === "unsupported_input"
            ? "The web UI loads Mach-O binaries for arm64 or arm64e and ELF64 binaries for arm64 or x86_64. Name another file."
            : "Name another file.",
        recovery: null,
      };
    default:
      return null;
  }
}

// Show a failure in the banner: the message, the fix, and a button for the
// recovery. All text is set as text, never as HTML.
function showFailure(failure) {
  setBanner(failure.message);
  if (failure.fix) {
    const fix = document.createElement("span");
    fix.className = "banner-fix";
    fix.textContent = failure.fix;
    elements.banner.append(" ", fix);
  }
  if (failure.recovery) {
    const file = failure.recovery === "reload-file" ? state.file : null;
    const path = failure.recovery === "reopen-path" ? state.openedPath : null;
    const button = document.createElement("button");
    button.type = "button";
    button.className = "banner-action";
    button.textContent = path
      ? `Open ${pathFileName(path)} again`
      : file
        ? `Load ${file.name} again`
        : "Choose file";
    button.addEventListener("click", () => {
      if (path) {
        openByPath(path);
      } else if (file) {
        loadImage(file);
      } else {
        elements.fileInput.click();
      }
    });
    elements.banner.append(" ", button);
  }
  // The banner is at the top of the page; the user may have scrolled.
  elements.banner.scrollIntoView({ block: "nearest" });
}

function renderDisasm() {
  const data = state.disasm;
  if (!data || !Array.isArray(data.instructions) || data.instructions.length === 0) {
    elements.resultTitle.textContent = "No target";
    elements.resultMeta.textContent = "Load a local binary to decode a target.";
    elements.instructionRows.innerHTML = `
      <tr class="empty-row">
        <td colspan="3">This target did not produce any decoded instructions.</td>
      </tr>
    `;
    elements.filterCount.textContent = "";
    return;
  }

  elements.resultTitle.textContent = data.target;
  const analysisMeta = renderResultAnalysisMeta(data.analysis);
  elements.resultMeta.textContent = `${data.instruction_count} rows · ${stopReasonLabel(data.stop_reason)}${analysisMeta}`;
  elements.instructionRows.innerHTML = "";

  const kept = filterInstructions(data.instructions, state.filter, state.sections);
  const shown = new Set(kept);
  // The selection, the inspector and the copies stay on a row that shows.
  state.selectedInstructionIndex = selectionAfterFilter(kept, state.selectedInstructionIndex);
  const filtering = state.filter.trim() !== "";
  elements.filterCount.textContent = filtering
    ? `${shown.size} of ${data.instructions.length} rows`
    : "";
  if (shown.size === 0) {
    elements.instructionRows.innerHTML = `
      <tr class="empty-row">
        <td colspan="3">No row of this listing matches the filter.</td>
      </tr>
    `;
    return;
  }

  const bookmarked = new Set(state.bookmarks.map((mark) => mark.address));
  const inProject = projectShown();
  const functionStarts = new Set(state.functions.map((entry) => entry.address));
  data.instructions.forEach((instruction, index) => {
    if (!shown.has(index)) {
      return;
    }
    const rowAddress = formatAddress(instruction.address);
    const lines = labelLines(
      instruction.labels,
      inProject ? state.notes.get(rowAddress) : undefined,
      inProject && functionStarts.has(rowAddress),
      rowAddress,
    );
    if (lines !== null) {
      const labelRow = renderLabelRow(lines);
      labelRow.addEventListener("click", () => selectInstruction(index));
      elements.instructionRows.append(labelRow);
    }

    const row = document.createElement("tr");
    row.dataset.index = String(index);
    row.classList.toggle("is-selected", index === state.selectedInstructionIndex);
    row.classList.toggle("is-bookmarked", bookmarked.has(rowAddress));
    row.addEventListener("click", (event) => {
      const operand = event.target instanceof Element ? event.target.closest(".operand") : null;
      if (operand) {
        // A second click on the marked operand takes the marks away.
        const key = operand.dataset.operand;
        state.highlight = state.highlight === key ? null : key;
      }
      selectInstruction(index);
    });
    row.addEventListener("contextmenu", (event) => {
      // With text selected, the browser's own menu copies the selection.
      if (window.getSelection()?.toString()) {
        return;
      }
      event.preventDefault();
      selectInstruction(index);
      showCopyMenu(event.clientX, event.clientY);
    });

    const targetRef = (instruction.references || []).find(
      (reference) =>
        (reference.type === "call" || reference.type === "branch") &&
        reference.target !== undefined,
    );
    const jumpChip = targetRef ? renderInstructionJumpChip(targetRef.target) : "";

    row.innerHTML = `
      <td class="instruction-address mono" title="${escapeHtml(formatAddress(instruction.address))}${bookmarked.has(rowAddress) ? " · bookmarked" : ""}">${escapeHtml(shownAddress(instruction.address))}</td>
      <td class="instruction-opcode mono">${opcodeText(instruction, state.architecture)}</td>
      <td>
        <div class="instruction-main">
          <div class="instruction-rendered mono">${renderRenderedText(instruction.rendered, state.highlight)}</div>
          ${jumpChip}
        </div>
      </td>
    `;

    const jumpButton = row.querySelector("[data-target]");
    if (jumpButton) {
      jumpButton.addEventListener("click", async (event) => {
        event.stopPropagation();
        await jumpToAddress(jumpButton.dataset.target);
      });
    }

    elements.instructionRows.append(row);
  });
}

// The row above an instruction that starts a symbol or carries notes. All
// text is set as text, never as HTML.
function renderLabelRow(lines) {
  const row = document.createElement("tr");
  row.className = "label-row";
  const cell = document.createElement("td");
  cell.colSpan = 3;
  for (const name of lines.names) {
    const label = document.createElement("span");
    label.className = "label-name mono";
    label.textContent = `${name}:`;
    if (lines.replaced.length > 0) {
      label.classList.add("is-renamed");
      label.title = `Renamed from ${lines.replaced.join(", ")}`;
    }
    cell.append(label);
  }
  for (const tag of lines.tags) {
    const chip = document.createElement("span");
    chip.className = "label-tag";
    chip.textContent = tag;
    cell.append(chip);
  }
  for (const comment of lines.comments) {
    const text = document.createElement("div");
    text.className = "label-comment mono";
    text.textContent = comment
      .split("\n")
      .map((line) => `; ${line}`)
      .join("\n");
    cell.append(text);
  }
  row.append(cell);
  return row;
}

function renderResultAnalysisMeta(analysis) {
  if (!analysis) {
    return "";
  }

  const summary = analysis.summary || {};
  const unresolved = summary.unresolved_indirect_count ?? 0;
  const unresolvedText = unresolved ? ` · ${unresolved} unresolved indirect` : "";
  const backEdges = summary.back_edge_count ?? 0;
  const backEdgeLabel = backEdges === 1 ? "back edge" : "back edges";
  const backEdgeText = backEdges ? `, ${backEdges} ${backEdgeLabel}` : "";
  const loopHeaders = summary.loop_header_count ?? 0;
  const loopHeaderLabel = loopHeaders === 1 ? "loop header" : "loop headers";
  const loopHeaderText = loopHeaders ? ` · ${loopHeaders} ${loopHeaderLabel}` : "";
  const disconnected = summary.disconnected_block_count ?? 0;
  const disconnectedLabel = disconnected === 1 ? "disconnected block" : "disconnected blocks";
  const disconnectedText = disconnected ? ` · ${disconnected} ${disconnectedLabel}` : "";
  return ` · ${summary.basic_block_count ?? 0} blocks (${summary.entry_block_count ?? 0} entry/${summary.exit_block_count ?? 0} exit)${disconnectedText} · ${summary.edge_count ?? 0} edges${backEdgeText}${loopHeaderText} · ${summary.direct_call_count ?? 0} calls · ${summary.data_reference_count ?? 0} data refs · ${summary.import_count ?? 0} imports${unresolvedText}`;
}

function renderInspector() {
  const data = state.disasm;
  const instruction = data?.instructions?.[state.selectedInstructionIndex];
  if (!instruction) {
    elements.inspectorTitle.textContent = "No selection";
    elements.inspectorWhere.hidden = true;
    elements.inspectorContent.innerHTML =
      '<p class="inspector-empty">Select an instruction to inspect references and recovered values.</p>';
    forgetData();
    elements.inspectorContent.append(elements.dataInspector);
    renderHex();
    renderPseudocode();
    followCalls();
    return;
  }
  renderHex();
  renderPseudocode();
  followCalls();

  elements.inspectorTitle.textContent = `${instruction.mnemonic} · ${shownAddress(
    instruction.address,
  )}`;
  const where = selectedWhere();
  elements.inspectorWhere.textContent = whereText(where);
  elements.inspectorWhere.hidden = elements.inspectorWhere.textContent === "";
  elements.inspectorWhere.disabled = !where?.start;
  elements.inspectorWhere.title = where?.start ? `Go to ${where.name} at ${where.start}` : "";

  const blocks = [];
  blocks.push(
    renderDetailBlock("Instruction", [
      ["Address", formatAddress(instruction.address)],
      ["Opcode", opcodeText(instruction, state.architecture) || "n/a"],
      ["Rendered", instruction.rendered],
    ]),
  );
  blocks.push(renderObjectBlock("Operands", structuredOperandEntries(instruction), [], ["value"]));
  blocks.push(renderReferenceBlock(instruction.references || []));
  blocks.push(renderObjectBlock("Annotations", instruction.annotations || []));
  blocks.push(renderObjectBlock("Recovered Values", instruction.recovered_values || [], ["value"]));
  if (data.analysis) {
    blocks.push(renderAnalysisBlock(data.analysis));
  }
  elements.inspectorContent.innerHTML = blocks.join("");
  // The data section outlives the blocks above: it is put back after them.
  elements.inspectorContent.append(elements.dataInspector);
  renderData(instruction);

  elements.inspectorContent
    .querySelectorAll("[data-jump-target]")
    .forEach((button) => {
      button.addEventListener("click", async () => {
        await jumpToAddress(button.dataset.jumpTarget);
      });
    });
}

function structuredOperandEntries(instruction) {
  if (Array.isArray(instruction.structured_operands)) {
    return instruction.structured_operands;
  }

  return (instruction.operands || []).map((display, index) => ({
    index,
    display,
  }));
}

function renderInstructionJumpChip(value) {
  const label = formatAddress(value);
  if (label === "n/a") {
    return "";
  }

  return `<button class="instruction-target" type="button" data-target="${escapeHtml(label)}">jump ${escapeHtml(shownAddress(value))}</button>`;
}

function renderAnalysisBlock(analysis) {
  const metrics = analysis.metrics || {};
  const blocks = analysis.basic_blocks || [];
  const blockById = buildBlockMap(blocks);
  return `
    <section class="inspector-block analysis-block">
      <h3>Summary Graph</h3>
      <div class="detail-list">
        ${renderDetailRows([
          ["Blocks", analysis.summary.basic_block_count],
          ["Entry Blocks", analysis.summary.entry_block_count ?? 0],
          ["Exit Blocks", analysis.summary.exit_block_count ?? 0],
          ["Primary Reachable", analysis.summary.primary_entry_reachable_block_count ?? 0],
          ["Disconnected Blocks", analysis.summary.disconnected_block_count ?? 0],
          ["Edges", analysis.summary.edge_count],
          ["Back Edges", analysis.summary.back_edge_count ?? 0],
          ["Loop Headers", analysis.summary.loop_header_count ?? 0],
          ["Calls", analysis.summary.direct_call_count],
          ["Indirect Calls", analysis.summary.indirect_call_count],
          ["Branches", analysis.summary.branch_count],
          ["Returns", analysis.summary.return_count],
          ["Data Refs", analysis.summary.data_reference_count],
          ["Imports", analysis.summary.import_count],
          ["ObjC Selectors", analysis.summary.objc_selector_count ?? 0],
          ["ObjC Classes", analysis.summary.objc_class_count ?? 0],
          ["ObjC Method Lists", analysis.summary.objc_method_list_count ?? 0],
          ["ObjC Sends", analysis.summary.objc_message_send_count ?? 0],
          ["Cache Links", analysis.summary.cache_link_count],
          ["Recovered Values", analysis.summary.recovered_value_count],
          ["Jump Tables", analysis.summary.jump_table_count],
          ["Unresolved Indirect", analysis.summary.unresolved_indirect_count],
          ["Decoded Bytes", metrics.decoded_byte_count ?? 0],
          ["References", metrics.reference_count ?? 0],
          ["Annotations", metrics.annotation_count ?? 0],
          ["Max Block Insn", metrics.max_basic_block_instruction_count ?? 0],
          ["Intra-window Edges", metrics.intra_window_edge_count ?? 0],
          ["External Target Edges", metrics.external_target_edge_count ?? 0],
          ["Unresolved Target Edges", metrics.unresolved_target_edge_count ?? 0],
        ])}
      </div>
      ${renderAnalysisOverview(analysis.overview || {})}
      ${renderAnalysisBlocks(blocks, blockById)}
      ${renderAnalysisEdges(analysis.edges || [], blockById)}
      ${renderAnalysisTargetUses("Direct Calls", analysis.direct_calls || [])}
      ${renderAnalysisTargetUses("Branch Targets", analysis.branch_targets || [])}
      ${renderAnalysisTargetUses("Data References", analysis.data_references || [])}
      ${renderAnalysisIndirectControls(analysis.indirect_controls || [])}
      ${renderAnalysisJumpTables(analysis.jump_tables || [])}
      ${renderAnalysisRecoveredValues(analysis.recovered_values || [])}
      ${renderAnalysisImports(analysis.imports || [], analysis.cache_links || [])}
      ${renderAnalysisObjcReferences(analysis.objc_references || [])}
    </section>
  `;
}

function renderAnalysisOverview(overview) {
  const sections = [
    renderOverviewTargets("Calls", overview.call_targets || []),
    renderOverviewTargets("Branches", overview.branch_targets || []),
    renderOverviewIndirectControls(overview.indirect_controls || []),
    renderOverviewJumpTables(overview.jump_tables || []),
    renderOverviewTargets("Data", overview.data_targets || []),
    renderOverviewImports(overview.imports || []),
    renderOverviewCacheLinks(overview.cache_links || []),
    renderOverviewObjc(overview.objc_references || []),
    renderOverviewValues(overview.recovered_values || []),
  ].filter(Boolean);

  if (!sections.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Overview</div>
      ${sections.join("")}
    </div>
  `;
}

function renderOverviewTargets(label, rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">${escapeHtml(label)}</span>
          ${renderJumpButton(entry.first_instruction_address)}
          ${renderJumpButton(entry.target_address)}
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderOverviewImports(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">Import</span>
          ${renderJumpButton(entry.first_instruction_address)}
          <span class="mono">${escapeHtml(entry.dylib)}</span>
          <span class="mono">${escapeHtml(entry.name)}</span>
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderOverviewIndirectControls(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map((entry) => {
      const resolvedTarget =
        entry.resolved_target === null || entry.resolved_target === undefined
          ? `<span class="mono">n/a</span>`
          : renderJumpButton(entry.resolved_target);
      return `
        <div class="analysis-row">
          <span class="mono">Indirect ${escapeHtml(entry.kind)}</span>
          ${renderJumpButton(entry.first_instruction_address)}
          <span class="mono">${escapeHtml(entry.via)}</span>
          ${resolvedTarget}
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `;
    })
    .join("");
}

function renderOverviewJumpTables(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">Jump Table</span>
          ${renderJumpButton(entry.first_instruction_address)}
          ${renderJumpButton(entry.table_base)}
          <span class="mono">${escapeHtml(entry.index_register)}</span>
          <span class="mono">${escapeHtml(String(entry.element_size))}B</span>
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderOverviewCacheLinks(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">Cache Link</span>
          ${renderJumpButton(entry.first_instruction_address)}
          <span class="mono">${escapeHtml(entry.symbol_name)}</span>
          <span class="mono">${escapeHtml(entry.provider_kind)}</span>
          <span class="mono">${escapeHtml(entry.provider_install_name)}</span>
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderOverviewObjc(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">ObjC ${escapeHtml(entry.kind)}</span>
          ${renderJumpButton(entry.first_instruction_address)}
          ${renderJumpButton(entry.target_address)}
          <span class="mono">${escapeHtml(entry.name ?? "-")}</span>
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderOverviewValues(rows) {
  if (!rows.length) {
    return "";
  }

  return rows
    .map(
      (entry) => `
        <div class="analysis-row">
          <span class="mono">${escapeHtml(entry.register)}</span>
          ${renderJumpButton(entry.first_instruction_address)}
          <span class="mono">${escapeHtml(formatAddress(entry.value))}</span>
          <span class="mono">${escapeHtml(entry.kind)}</span>
          <span class="mono">${escapeHtml(entry.source)}</span>
          <span class="mono">${escapeHtml(String(entry.count))}x</span>
        </div>
      `,
    )
    .join("");
}

function renderDetailBlock(title, rows) {
  return `
    <section class="inspector-block">
      <h3>${title}</h3>
      <div class="detail-list">
        ${renderDetailRows(rows)}
      </div>
    </section>
  `;
}

function renderDetailRows(rows) {
  return rows
    .map(
      ([key, value]) => `
        <div class="detail-row">
          <span class="detail-key">${escapeHtml(key)}</span>
          <span class="mono">${escapeHtml(String(value))}</span>
        </div>
      `,
    )
    .join("");
}

function renderAnalysisBlocks(blocks, blockById = buildBlockMap(blocks)) {
  if (!blocks.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Basic Blocks</div>
      ${blocks
        .map(
          (block) => `
            <div class="analysis-row">
              <span class="mono">#${escapeHtml(block.id)}</span>
              ${renderJumpButton(block.start_address)}
              <span class="mono">${escapeHtml(formatAddress(block.end_address))}</span>
              <span class="mono">${escapeHtml(String(block.instruction_count))} insn</span>
              ${renderBlockRoleBadges(block)}
              <span class="detail-key">pred</span>
              ${renderBlockLinks(block.predecessors || [], blockById)}
              ${
                block.loop_header
                  ? `<span class="detail-key">back</span>${renderBlockLinks(
                      block.back_edge_predecessors || [],
                      blockById,
                    )}`
                  : ""
              }
              <span class="detail-key">succ</span>
              ${renderBlockLinks(block.successors || [], blockById)}
              ${renderExternalSuccessors(block.external_successors || [])}
              ${block.terminal ? '<span class="mono">return</span>' : ""}
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderBlockRoleBadges(block) {
  const roles = [];
  if (block.entry) {
    roles.push("entry");
  }
  if (block.exit) {
    roles.push("exit");
  }
  if (block.loop_header) {
    roles.push("loop");
  }
  if (block.primary_entry_reachable === false) {
    roles.push("disconnected");
  }
  if (!roles.length) {
    return "";
  }

  return `
    <span class="block-role-list">
      ${roles
        .map((role) => `<span class="block-role">${escapeHtml(role)}</span>`)
        .join("")}
    </span>
  `;
}

function buildBlockMap(blocks) {
  return new Map(blocks.map((block) => [String(block.id), block]));
}

function renderBlockLinks(blockIds, blockById) {
  if (!blockIds.length) {
    return '<span class="mono">-</span>';
  }

  return `
    <span class="block-link-list">
      ${blockIds
        .map((id) => renderBlockLink(id, blockById))
        .join("")}
    </span>
  `;
}

function renderBlockLink(id, blockById) {
  if (id === null || id === undefined) {
    return '<span class="mono">-</span>';
  }

  const label = `#${id}`;
  const block = blockById.get(String(id));
  if (!block) {
    return `<span class="mono">${escapeHtml(label)}</span>`;
  }

  const target = formatAddress(block.start_address);
  if (target === "n/a") {
    return `<span class="mono">${escapeHtml(label)}</span>`;
  }

  return `
    <button
      class="jump-button block-jump mono"
      type="button"
      data-jump-target="${escapeHtml(target)}"
      title="${escapeHtml(`${label} starts at ${target}`)}"
      aria-label="${escapeHtml(`Jump to block ${label} at ${target}`)}"
    >
      ${escapeHtml(label)}
    </button>
  `;
}

function renderExternalSuccessors(externalSuccessors) {
  if (!externalSuccessors.length) {
    return "";
  }

  return `
    <span class="detail-key">external</span>
    <span class="external-successor-list">
      ${externalSuccessors
        .map(
          (successor) => {
            const target =
              successor.target_address === null || successor.target_address === undefined
                ? '<span class="mono">unresolved</span>'
                : renderJumpButton(successor.target_address);
            return `
            <span class="external-successor">
              <span class="mono">${escapeHtml(successor.kind ?? "edge")}</span>
              ${target}
              ${
                successor.via
                  ? `<span class="mono">via ${escapeHtml(successor.via)}</span>`
                  : ""
              }
            </span>
          `;
          },
        )
        .join("")}
    </span>
  `;
}

function renderAnalysisEdges(edges, blockById = new Map()) {
  if (!edges.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Analysis Edges</div>
      ${edges
        .map(
          (edge) => `
            <div class="analysis-row">
              <span class="mono">${escapeHtml(edge.kind)}</span>
              ${renderBlockLink(edge.from_block, blockById)}
              ${renderJumpButton(edge.source_address)}
              <span class="detail-key">to</span>
              ${
                edge.kind === "return"
                  ? '<span class="mono">return</span>'
                  : edge.target_address === null
                    ? '<span class="mono">unresolved</span>'
                  : renderJumpButton(edge.target_address)
              }
              ${renderBlockLink(edge.to_block, blockById)}
              ${edge.back_edge ? '<span class="block-role">back</span>' : ""}
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderAnalysisTargetUses(label, rows) {
  if (!rows.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">${escapeHtml(label)} (${rows.length})</div>
      ${rows
        .map(
          (entry) => `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="detail-key">→</span>
              ${renderJumpButton(entry.target_address)}
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderAnalysisIndirectControls(rows) {
  if (!rows.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Indirect Controls</div>
      ${rows
        .map((entry) => {
          const resolvedTarget =
            entry.resolved_target === null || entry.resolved_target === undefined
              ? '<span class="mono">unresolved</span>'
              : renderJumpButton(entry.resolved_target);
          return `
            <div class="analysis-row">
              <span class="mono">${escapeHtml(entry.kind)}</span>
              ${renderJumpButton(entry.instruction_address)}
              <span class="detail-key">via</span>
              <span class="mono">${escapeHtml(entry.via)}</span>
              <span class="detail-key">target</span>
              ${resolvedTarget}
            </div>
          `;
        })
        .join("")}
    </div>
  `;
}

function renderAnalysisJumpTables(rows) {
  if (!rows.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Jump Tables</div>
      ${rows
        .map(
          (entry) => `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="detail-key">base</span>
              ${renderJumpButton(entry.table_base)}
              <span class="detail-key">index</span>
              <span class="mono">${escapeHtml(entry.index_register)}</span>
              <span class="detail-key">elem</span>
              <span class="mono">${escapeHtml(String(entry.element_size))}B</span>
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderAnalysisRecoveredValues(rows) {
  if (!rows.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Recovered Values</div>
      ${rows
        .map(
          (entry) => `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="mono">${escapeHtml(entry.register)}</span>
              <span class="mono">${escapeHtml(formatAddress(entry.value))}</span>
              <span class="mono">${escapeHtml(entry.kind)}</span>
              <span class="mono">${escapeHtml(entry.source)}</span>
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderAnalysisImports(imports, cacheLinks) {
  if (!imports.length && !cacheLinks.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">Imports</div>
      ${imports
        .map(
          (entry) => `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="mono">${escapeHtml(entry.dylib)}</span>
              <span class="mono">${escapeHtml(entry.name)}</span>
            </div>
          `,
        )
        .join("")}
      ${cacheLinks
        .map(
          (entry) => `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="mono">${escapeHtml(entry.provider_kind)}</span>
              <span class="mono">${escapeHtml(entry.provider_install_name)}</span>
            </div>
          `,
        )
        .join("")}
    </div>
  `;
}

function renderAnalysisObjcReferences(references) {
  if (!references.length) {
    return "";
  }

  return `
    <div class="analysis-list">
      <div class="item-eyebrow">ObjC References</div>
      ${references
        .map((entry) => {
          const resolved =
            entry.resolved_address === null
              ? '<span class="mono">-</span>'
              : renderJumpButton(entry.resolved_address);
          const importProvider =
            entry.import_dylib || entry.import_symbol
              ? `${entry.import_dylib ?? "-"}:${entry.import_symbol ?? "-"}`
              : "-";
          return `
            <div class="analysis-row">
              ${renderJumpButton(entry.instruction_address)}
              <span class="mono">${escapeHtml(entry.kind)}</span>
              ${renderJumpButton(entry.target_address)}
              ${resolved}
              <span class="mono">${escapeHtml(entry.name ?? "-")}</span>
              <span class="mono">${escapeHtml(importProvider)}</span>
            </div>
          `;
        })
        .join("")}
    </div>
  `;
}

function renderJumpButton(value) {
  const label = formatAddress(value);
  if (label === "n/a") {
    return '<span class="mono">n/a</span>';
  }

  return `
    <button class="jump-button mono" type="button" data-jump-target="${escapeHtml(label)}">
      ${escapeHtml(shownAddress(value))}
    </button>
  `;
}

function renderReferenceBlock(references) {
  if (!references.length) {
    return renderEmptyBlock("References", "No references recorded for this instruction.");
  }

  return `
    <section class="inspector-block">
      <h3>References</h3>
      <div class="data-list">
        ${references
          .map((reference) => {
            const details = Object.entries(reference)
              .filter(([key]) => key !== "type")
              .map(([key, value]) => {
                const addressLabel = formatAddress(value);
                if (
                  (key === "target" || key.endsWith("_address")) &&
                  addressLabel !== "n/a"
                ) {
                  return `
                    <div class="detail-row">
                      <span class="detail-key">${escapeHtml(key)}</span>
                      ${renderJumpButton(value)}
                    </div>
                  `;
                }

                return `
                  <div class="detail-row">
                    <span class="detail-key">${escapeHtml(key)}</span>
                    <span class="mono">${escapeHtml(formatValue(value, key))}</span>
                  </div>
                `;
              })
              .join("");

            return `
              <div class="data-item">
                <div class="item-eyebrow">${escapeHtml(reference.type || "reference")}</div>
                <div class="detail-list">${details}</div>
              </div>
            `;
          })
          .join("")}
      </div>
    </section>
  `;
}

// An exact unsigned value from the server ("0x..." string) in decimal. Any
// other value is returned as it is.
function exactDecimal(value) {
  return typeof value === "string" && /^0x[0-9a-f]+$/i.test(value)
    ? BigInt(value).toString(10)
    : value;
}

// `hexKeys` names the keys of this block whose numbers are addresses even
// though the key alone does not say so. `decimalKeys` names the keys whose
// values are quantities: the server sends a 64-bit one as an exact hex
// string, and it is shown in decimal.
function renderObjectBlock(title, entries, hexKeys = [], decimalKeys = []) {
  if (!entries.length) {
    return renderEmptyBlock(title, `No ${title.toLowerCase()} for the selected instruction.`);
  }

  return `
    <section class="inspector-block">
      <h3>${escapeHtml(title)}</h3>
      <div class="data-list">
        ${entries
          .map(
            (entry) => `
              <div class="data-item">
                ${Object.entries(entry)
                  .map(
                    ([key, value]) => `
                      <div class="detail-row">
                        <span class="detail-key">${escapeHtml(key)}</span>
                        <span class="mono">${escapeHtml(
                          formatValue(
                            decimalKeys.includes(key) ? exactDecimal(value) : value,
                            hexKeys.includes(key) ? "address" : key,
                          ),
                        )}</span>
                      </div>
                    `,
                  )
                  .join("")}
              </div>
            `,
          )
          .join("")}
      </div>
    </section>
  `;
}

function renderEmptyBlock(title, message) {
  return `
    <section class="inspector-block">
      <h3>${escapeHtml(title)}</h3>
      <p class="inspector-empty">${escapeHtml(message)}</p>
    </section>
  `;
}

async function jumpToAddress(target) {
  const label = formatAddress(target);
  const targetBigInt = addressBigInt(label);
  if (targetBigInt === null) {
    setBanner("Cannot jump to an invalid address.");
    return false;
  }

  document.querySelector('input[name="target-kind"][value="address"]').checked = true;
  updateTargetControls();
  elements.addressInput.value = label;
  elements.fromInput.value = "";
  const to = parsedIntegerValue(elements.toInput);
  if (to !== null && to <= targetBigInt) {
    elements.toInput.value = "";
  }
  return runDisasm();
}

// --- Keeping the place: the location in the URL, history, the recent list,
// copy, shortcuts and restored state. Every helper takes its window or
// storage as an argument; only the wiring further down touches the page.

const LOCATION_PREFIX = "#/a/";

// "#/a/0x100000460" for an address, "" for anything that is no address.
function formatLocationHash(address) {
  const label = formatAddress(address);
  return label === "n/a" ? "" : `${LOCATION_PREFIX}${label}`;
}

// The address of a location fragment in its normal form, or null. The
// session token fragment ("#token=...") is no location.
function parseLocationHash(hash) {
  if (typeof hash !== "string" || !hash.startsWith(LOCATION_PREFIX)) {
    return null;
  }
  const text = hash.slice(LOCATION_PREFIX.length).toLowerCase();
  if (!/^0x[0-9a-f]+$/.test(text)) {
    return null;
  }
  const label = formatAddress(text);
  return label === "n/a" ? null : label;
}

function normalAddress(value) {
  return parseLocationHash(formatLocationHash(value));
}

// Jump history on the browser's own history, so that the back and forward
// buttons of the browser and of the mouse work. `onLocation` is called when
// the user moves to an entry; `visit` records a place the page went to.
function createNavigator(win, onLocation) {
  const current = () => {
    const entry = win.history.state;
    const fromState = entry && typeof entry === "object" ? normalAddress(entry.address) : null;
    return fromState ?? parseLocationHash(win.location.hash);
  };
  win.addEventListener("popstate", () => {
    const address = current();
    if (address !== null) {
      onLocation(address);
    }
  });
  return {
    current,
    // With `replace`, the place takes the entry the page is on instead of
    // a new one: the steps of one drag make one entry.
    visit(address, replace = false) {
      const place = normalAddress(address);
      const now = current();
      if (place === null || place === now) {
        return;
      }
      const url = win.location.pathname + win.location.search + formatLocationHash(place);
      if (now === null || replace) {
        // The entry the page was opened with has no place yet.
        win.history.replaceState({ address: place }, "", url);
      } else {
        win.history.pushState({ address: place }, "", url);
      }
    },
    // A jump inside the listing, from the row `from` to the row `to`,
    // with no decode: both are places, so that back returns to the row
    // that was left and not to the decode before it.
    hop(from, to) {
      this.visit(from);
      this.visit(to);
    },
    back: () => win.history.back(),
    forward: () => win.history.forward(),
  };
}

const RECENT_LIMIT = 50;

// A new list with `entry` first. A place that was already listed moves to
// the front; the list never grows past `cap`.
function recordRecent(list, entry, cap = RECENT_LIMIT) {
  const address = normalAddress(entry?.address);
  if (address === null) {
    return list;
  }
  // A jump by address names its target with the address itself. The place
  // then keeps the name it was first opened under.
  let label = String(entry.label ?? "");
  if (label === "" || label === address) {
    label = list.find((other) => other.address === address)?.label ?? "";
  }
  const place = { address, label, time: entry.time };
  return [place, ...list.filter((other) => other.address !== address)].slice(0, cap);
}

// Storage can be missing, full, or refuse every call. A read then gives
// null and a write does nothing.
function readStored(storage, key) {
  try {
    const raw = storage.getItem(key);
    return raw === null ? null : JSON.parse(raw);
  } catch (error) {
    return null;
  }
}

function writeStored(storage, key, value) {
  try {
    storage.setItem(key, JSON.stringify(value));
  } catch (error) {
    // The page works without it; the place is just not kept.
  }
}

function recentKey(fileName) {
  return `damsel-recent:${fileName}`;
}

function loadRecent(storage, fileName) {
  const stored = readStored(storage, recentKey(fileName));
  if (!Array.isArray(stored)) {
    return [];
  }
  return stored
    .filter(
      (entry) =>
        entry !== null &&
        typeof entry === "object" &&
        typeof entry.address === "string" &&
        normalAddress(entry.address) === entry.address &&
        typeof entry.label === "string" &&
        Number.isFinite(entry.time),
    )
    .map(({ address, label, time }) => ({ address, label, time }))
    .slice(0, RECENT_LIMIT);
}

function saveRecent(storage, fileName, list) {
  writeStored(storage, recentKey(fileName), list);
}

// --- Bookmarks: places the user marked, kept per file like the recent list.

const BOOKMARK_LIMIT = 500;
const BOOKMARK_TEXT = 80;

function bookmarkKey(fileName) {
  return `damsel-bookmarks:${fileName}`;
}

// The stored bookmarks of a file as `{ address, label }` in address order.
// Entries the page cannot use, and a second entry for an address, are dropped.
function loadBookmarks(storage, fileName) {
  const stored = readStored(storage, bookmarkKey(fileName));
  if (!Array.isArray(stored)) {
    return [];
  }
  let list = [];
  for (const entry of stored) {
    if (
      entry !== null &&
      typeof entry === "object" &&
      typeof entry.address === "string" &&
      normalAddress(entry.address) === entry.address &&
      typeof entry.label === "string" &&
      !list.some((mark) => mark.address === entry.address) &&
      list.length < BOOKMARK_LIMIT
    ) {
      list = toggleBookmark(list, entry.address, entry.label);
    }
  }
  return list;
}

function saveBookmarks(storage, fileName, list) {
  writeStored(storage, bookmarkKey(fileName), list);
}

// The list with the bookmark at `address` added, or taken out if it was
// there. Address order. The same list when `address` is no address.
function toggleBookmark(list, address, label) {
  const place = normalAddress(address);
  if (place === null) {
    return list;
  }
  if (list.some((mark) => mark.address === place)) {
    return list.filter((mark) => mark.address !== place);
  }
  return [...list, { address: place, label: String(label).slice(0, BOOKMARK_TEXT) }].sort(
    (a, b) => (BigInt(a.address) < BigInt(b.address) ? -1 : 1),
  );
}

// What a bookmark of this row is called: the name the row starts (a rename
// first), else its instruction text, as one short line.
function bookmarkText(instruction, note) {
  const lines = labelLines(instruction?.labels, note ?? undefined);
  const text =
    lines !== null && lines.names.length > 0
      ? lines.names[0]
      : typeof instruction?.rendered === "string"
        ? instruction.rendered
        : "";
  return text.replace(/\s+/g, " ").trim().slice(0, BOOKMARK_TEXT);
}

const ADDRESS_MODES = ["compact", "fixed", "relative"];
const THEMES = ["dark", "light", "system"];
const DENSITIES = ["comfortable", "compact"];
const FONT_SIZES = [12, 13, 14, 15, 16, 17, 18];

const DEFAULT_SETTINGS = Object.freeze({
  annotations: true,
  valueFlow: false,
  analysis: false,
  limit: "200",
  addressMode: "compact",
  theme: "dark",
  fontSize: 15,
  density: "comfortable",
  hex: false,
  pseudocode: false,
  minimap: true,
});

// The stored fields that take one value of a list.
const SETTING_CHOICES = {
  addressMode: ADDRESS_MODES,
  theme: THEMES,
  fontSize: FONT_SIZES,
  density: DENSITIES,
};

// Each stored field is used only if it has the right form.
function loadSettings(storage) {
  const stored = readStored(storage, "damsel-settings");
  const settings = { ...DEFAULT_SETTINGS };
  if (stored === null || typeof stored !== "object" || Array.isArray(stored)) {
    return settings;
  }
  for (const key of ["annotations", "valueFlow", "analysis", "hex", "pseudocode", "minimap"]) {
    if (typeof stored[key] === "boolean") {
      settings[key] = stored[key];
    }
  }
  if (typeof stored.limit === "string" && /^[1-9][0-9]{0,8}$/.test(stored.limit)) {
    settings.limit = stored.limit;
  }
  for (const [key, choices] of Object.entries(SETTING_CHOICES)) {
    if (choices.includes(stored[key])) {
      settings[key] = stored[key];
    }
  }
  return settings;
}

function saveSettings(storage, settings) {
  const {
    annotations,
    valueFlow,
    analysis,
    limit,
    addressMode,
    theme,
    fontSize,
    density,
    hex,
    pseudocode,
    minimap,
  } = settings;
  writeStored(storage, "damsel-settings", {
    annotations,
    valueFlow,
    analysis,
    limit,
    addressMode,
    theme,
    fontSize,
    density,
    hex,
    pseudocode,
    minimap,
  });
}

// --- How the page looks.

// The theme, font size and row density to show. `prefersLight` is what the
// browser asks for; the theme "system" follows it. A value out of range
// gives the default.
function appearanceTokens(settings, prefersLight) {
  const pick = (key) =>
    SETTING_CHOICES[key].includes(settings?.[key]) ? settings[key] : DEFAULT_SETTINGS[key];
  const theme = pick("theme");
  return {
    theme: theme === "system" ? (prefersLight ? "light" : "dark") : theme,
    fontSize: `${pick("fontSize")}px`,
    density: pick("density"),
  };
}

// Puts the tokens on the page; styles.css reads them.
function applyAppearance(settings, { root, body, prefersLight }) {
  const tokens = appearanceTokens(settings, prefersLight);
  root.dataset.theme = tokens.theme;
  body.dataset.theme = tokens.theme;
  body.dataset.density = tokens.density;
  root.style.setProperty("--base-font-size", tokens.fontSize);
}

// An address as the listing shows it: "compact" (0x1000), "fixed" (16 hex
// digits) or "relative" (section+offset, for an address inside a section).
// Only the display changes: jumps, links and copies use the full address.
function displayAddress(value, mode, sections) {
  const address = addressBigInt(value);
  if (address === null) {
    return "n/a";
  }
  if (mode === "fixed") {
    return `0x${address.toString(16).padStart(16, "0")}`;
  }
  if (mode === "relative" && Array.isArray(sections)) {
    for (const section of sections) {
      const start = addressBigInt(section?.address);
      const size = addressBigInt(section?.size);
      const name = section?.shortName || section?.name;
      if (start === null || size === null || typeof name !== "string" || name === "") {
        continue;
      }
      if (address >= start && address - start < size) {
        return `${name}+0x${(address - start).toString(16)}`;
      }
    }
  }
  return `0x${address.toString(16)}`;
}

// --- The go-to box.

const INTEGER_TEXT = "(0x[0-9a-f][0-9a-f_]*|[0-9][0-9_]*)";
const GOTO_SECTION = new RegExp(`^(.*\\S)\\s*:\\s*${INTEGER_TEXT}$`, "i");
const GOTO_OFFSET = new RegExp(`^(.*\\S)\\s*\\+\\s*${INTEGER_TEXT}$`, "i");

// Where a text of the go-to box leads: an address (hex, decimal, or
// section:offset), a symbol with an offset, or an error with its reason.
// A symbol still has to be looked up; see `gotoSymbolAddress`.
function parseGoto(text, sections) {
  const error = (message) => ({ kind: "error", message });
  const typed = typeof text === "string" ? text.trim() : "";
  if (typed === "") {
    return error("Type an address, a symbol, symbol+offset or section:offset.");
  }
  if (/^[0-9]/.test(typed)) {
    const address = formatAddress(typed);
    if (address !== "n/a") {
      return { kind: "address", address };
    }
    return error(
      new RegExp(`^${INTEGER_TEXT}$`, "i").test(typed)
        ? `${typed} does not fit in 64 bits.`
        : `${typed} is not a number. A symbol cannot start with a digit.`,
    );
  }
  const inSection = GOTO_SECTION.exec(typed);
  if (inSection && Array.isArray(sections)) {
    // The full name is exact. A short name can belong to several segments.
    const named = sections.filter((candidate) => candidate?.name === inSection[1]);
    const short = sections.filter((candidate) => candidate?.shortName === inSection[1]);
    if (named.length === 0 && short.length > 1) {
      return error(
        `${inSection[1]} is in more than one segment: use ${short
          .map((candidate) => candidate.name)
          .join(" or ")}.`,
      );
    }
    const section = named[0] ?? short[0];
    const start = addressBigInt(section?.address);
    const size = addressBigInt(section?.size);
    const offset = addressBigInt(inSection[2]);
    if (section && start !== null && size !== null) {
      if (offset === null || offset >= size) {
        return error(
          `${inSection[2]} is past the end of ${inSection[1]} (0x${size.toString(16)} bytes).`,
        );
      }
      return { kind: "address", address: `0x${(start + offset).toString(16)}` };
    }
  }
  const withOffset = GOTO_OFFSET.exec(typed);
  if (withOffset) {
    const offset = addressBigInt(withOffset[2]);
    if (offset === null) {
      return error(`The offset ${withOffset[2]} does not fit in 64 bits.`);
    }
    return { kind: "symbol", name: withOffset[1], offset: `0x${offset.toString(16)}` };
  }
  return { kind: "symbol", name: typed, offset: "0x0" };
}

// The address of symbol+offset, given where the symbol starts. Null if the
// start is not known or the sum does not fit in 64 bits.
function gotoSymbolAddress(start, offset) {
  const base = addressBigInt(start);
  const added = addressBigInt(offset);
  if (base === null || added === null) {
    return null;
  }
  const sum = base + added;
  return sum <= 0xffff_ffff_ffff_ffffn ? `0x${sum.toString(16)}` : null;
}

// --- The hex pane.

const HEX_ROWS = 8;
const HEX_ROW_BYTES = 16n;

// The bytes to ask the hex route for, around `address`: rows that start on
// 16-byte borders, two of them before the address, inside the section that
// holds it. Null if no section does.
function hexRequest(address, sections, rows = HEX_ROWS) {
  const at = addressBigInt(address);
  if (at === null || !Array.isArray(sections)) {
    return null;
  }
  for (const section of sections) {
    const start = addressBigInt(section?.address);
    const size = addressBigInt(section?.size);
    if (start === null || size === null || at < start || at - start >= size) {
      continue;
    }
    let first = at - (at % HEX_ROW_BYTES) - 2n * HEX_ROW_BYTES;
    if (first < start) {
      first = start;
    }
    const left = start + size - first;
    const wanted = BigInt(rows) * HEX_ROW_BYTES;
    return { address: `0x${first.toString(16)}`, length: Number(left < wanted ? left : wanted) };
  }
  return null;
}

// True if the rows of `payload` hold every byte of the instruction at
// `address`. Then the pane can mark it without asking the server again.
function hexCovers(payload, address, size) {
  const from = addressBigInt(address);
  if (from === null || !Array.isArray(payload?.rows)) {
    return false;
  }
  const length = Number.isInteger(Number(size)) && Number(size) > 0 ? BigInt(Number(size)) : 1n;
  let next = null;
  let reached = false;
  for (const row of payload.rows) {
    const start = addressBigInt(row?.address);
    if (start === null || !Array.isArray(row.hex)) {
      continue;
    }
    if (next !== null && start !== next) {
      // A gap: only rows that follow one another count.
      reached = false;
    }
    const end = start + BigInt(row.hex.length);
    if (from >= start && from < end) {
      reached = true;
    }
    if (reached && from + length <= end) {
      return true;
    }
    next = end;
  }
  return false;
}

// The rows of the hex pane from an answer of the hex route. A byte is
// `selected` if it belongs to the instruction `selection` ({address, size}).
function hexView(payload, selection) {
  if (!Array.isArray(payload?.rows)) {
    return [];
  }
  const from = addressBigInt(selection?.address);
  const size = Number(selection?.size);
  const to = from !== null && Number.isInteger(size) && size > 0 ? from + BigInt(size) : null;
  const rows = [];
  for (const row of payload.rows) {
    const start = addressBigInt(row?.address);
    if (start === null || !Array.isArray(row.hex)) {
      continue;
    }
    const ascii = typeof row.ascii === "string" ? row.ascii : "";
    rows.push({
      address: `0x${start.toString(16)}`,
      bytes: row.hex.map((hex, index) => {
        const at = start + BigInt(index);
        return {
          hex: typeof hex === "string" && /^[0-9a-f]{2}$/i.test(hex) ? hex : "??",
          char: ascii[index] ?? ".",
          selected: to !== null && at >= from && at < to,
        };
      }),
    });
  }
  return rows;
}

// --- The graph view: the model, the layout and the keys, as pure functions.

// The most blocks the page draws. A function with more is shown as the list
// of its blocks. The server itself answers up to 2048 blocks; a layered
// drawing of more than a few hundred boxes is not one a reader can follow,
// and the layout below would be slow on it.
const GRAPH_MAX_BLOCKS = 300;
// The most edges drawn, and the most extra points the layout may add for
// edges that cross more than one layer (one per layer crossed). Past
// either the list is shown: the layout would be slow and its picture one
// of lines, not of blocks.
const GRAPH_MAX_EDGES = 900;
const GRAPH_MAX_DUMMIES = 2000;
// What the page reads of an answer at all. The server never sends more than
// 2048 blocks; an answer past either of these is not one of its own, and it
// is neither drawn nor listed: no row is made from it.
const GRAPH_HARD_BLOCKS = 4096;
const GRAPH_HARD_EDGES = 16384;
// The instructions a box shows; the rest of a long block is counted.
const GRAPH_BLOCK_LINES = 12;
// The characters of one instruction shown in a box.
const GRAPH_LINE_CHARS = 48;
const GRAPH_ZOOM = { min: 0.1, max: 4 };
const GRAPH_PAN_STEP = 80;
const GRAPH_SWEEPS = 12;
// What the layout measures in, in pixels of the drawing: the width of a
// character and the height of a line of the monospace text of a box (the
// page passes the measured width), the padding of a box, the room between
// boxes of a layer, between layers, and between the lines of edges that
// run in the gap between two layers.
const GRAPH_METRICS = {
  char: 7.2,
  line: 16,
  pad: 8,
  rule: 4,
  minWidth: 104,
  gapX: 28,
  gapDummy: 14,
  dummyWidth: 12,
  margin: 24,
  gapMin: 36,
  laneEdge: 14,
  laneStep: 8,
  lanePad: 6,
  laneRight: 22,
  laneSpread: 10,
};

// A layout that the page does not make because it is too big.
class GraphLimit extends Error {}

// The model of a function's graph from the answer of the cfg routes
// (`{ function, blocks, edges }`): `{ name, nodes, edges, outside, entry }`
// or null if the answer holds no block. `nodes` are in address order, each
// `{ id, address, statements, terminator }` with the address as "0x..." in
// lower case for `id`. `entry` is the first block of the answer. `edges` are
// `{ from, to, kind, at }` between nodes: the server's blocks do not start
// at every jump target, so a target inside a block belongs to that block
// (`at` keeps the address jumped to). A target before the first block, or
// past the last, is outside the function and goes to `outside` as
// `{ from, to, kind }` -- unless `instructions` (the rows of the listing)
// show that the last block runs to it. Entries the page cannot use, and an
// edge that repeats another, are left out.
function graphModel(payload, instructions = null) {
  if (!Array.isArray(payload?.blocks)) {
    return null;
  }
  const edgeCount = Array.isArray(payload.edges) ? payload.edges.length : 0;
  if (payload.blocks.length > GRAPH_HARD_BLOCKS || edgeCount > GRAPH_HARD_EDGES) {
    return {
      name: typeof payload.function === "string" ? payload.function : "",
      nodes: [],
      edges: [],
      outside: [],
      entry: null,
      tooLarge: { blocks: payload.blocks.length, edges: edgeCount },
    };
  }
  const found = new Map();
  let entry = null;
  for (const raw of payload.blocks) {
    const id = normalAddress(raw?.address);
    if (id === null || found.has(id)) {
      continue;
    }
    found.set(id, {
      id,
      address: id,
      statements: Number.isInteger(raw.statements) && raw.statements >= 0 ? raw.statements : 0,
      terminator: typeof raw.terminator === "string" ? raw.terminator : "",
    });
    entry ??= id;
  }
  if (found.size === 0) {
    return null;
  }
  const nodes = [...found.values()].sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
  const starts = nodes.map((node) => BigInt(node.id));
  const at = new Map(nodes.map((node, place) => [node.id, place]));
  const last = starts.length - 1;
  const extent = graphLastBlockEnd(instructions, nodes[last].id);
  // The block that holds `address`, as an index, or -1 if it is outside.
  const holder = (address) => {
    if (address < starts[0] || (address >= starts[last] && (extent === null || address >= extent))) {
      return -1;
    }
    let low = 0;
    let high = last;
    while (low < high) {
      const middle = (low + high + 1) >> 1;
      if (starts[middle] <= address) {
        low = middle;
      } else {
        high = middle - 1;
      }
    }
    return low;
  };
  const edges = [];
  const outside = [];
  const seen = new Set();
  for (const raw of Array.isArray(payload.edges) ? payload.edges : []) {
    const from = normalAddress(raw?.from);
    const target = normalAddress(raw?.to);
    if (from === null || target === null || !found.has(from)) {
      continue;
    }
    const kind = typeof raw.kind === "string" && raw.kind !== "" ? raw.kind : "branch";
    const index = at.has(target) ? at.get(target) : holder(BigInt(target));
    const key = `${from}>${index < 0 ? target : nodes[index].id}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    if (index < 0) {
      outside.push({ from, to: target, kind });
    } else {
      edges.push({ from, to: nodes[index].id, kind, at: target });
    }
  }
  return {
    name: typeof payload.function === "string" ? payload.function : "",
    nodes,
    edges,
    outside,
    entry,
  };
}

// True for the mnemonic of an instruction after which no other of the
// same block follows: a return, an unconditional jump, a trap.
function graphEndsBlock(mnemonic) {
  return typeof mnemonic === "string" && /^(?:ret[a-z]*|eret[a-z]*|jmp|b|br[a-z]*|hlt|ud2|int3)$/i.test(mnemonic);
}

// The address after the last instruction of the last block of a function,
// from the rows of the listing: the block starts at `start` and runs to its
// first return or jump, to the next symbol, or to the end of the listing.
// Null if the listing has no row at `start`.
function graphLastBlockEnd(instructions, start) {
  if (!Array.isArray(instructions)) {
    return null;
  }
  const first = instructions.findIndex((row) => normalAddress(row?.address) === start);
  if (first < 0) {
    return null;
  }
  let end = null;
  for (let at = first; at < instructions.length; at += 1) {
    const row = instructions[at];
    const labelled =
      Array.isArray(row?.labels) && row.labels.some((label) => typeof label === "string" && label !== "");
    const address = addressBigInt(row?.address);
    if ((at > first && labelled) || address === null) {
      break;
    }
    end = address + BigInt(Number.isInteger(row.size) && row.size > 0 ? row.size : 1);
    if (graphEndsBlock(row.mnemonic)) {
      break;
    }
  }
  return end;
}

// The text of an instruction in a box: cut to what the box shows.
function graphLineText(row) {
  const text = typeof row?.rendered === "string" ? row.rendered : String(row?.mnemonic ?? "");
  const chars = [...text];
  return chars.length > GRAPH_LINE_CHARS ? `${chars.slice(0, GRAPH_LINE_CHARS - 1).join("")}…` : text;
}

// What each block of `model` shows, from the rows of the listing: a map by
// block of `{ lines, more, rows }`. A block holds the rows from its address
// to the next block's (the last one, to the end `graphLastBlockEnd` finds).
// `lines` are the first `limit` of them as text, `more` counts the rest and
// `rows` is how many the block has; null, with no lines, for a block that
// the listing does not hold.
function graphContent(model, instructions, limit = GRAPH_BLOCK_LINES) {
  const held = new Map();
  const index = new Map();
  if (Array.isArray(instructions)) {
    instructions.forEach((row, at) => {
      const address = normalAddress(row?.address);
      if (address !== null && !index.has(address)) {
        index.set(address, at);
      }
    });
  }
  const nodes = model?.nodes ?? [];
  const lastEnd = nodes.length > 0 ? graphLastBlockEnd(instructions, nodes[nodes.length - 1].id) : null;
  nodes.forEach((node, n) => {
    const first = index.get(node.id);
    const end = n + 1 < nodes.length ? BigInt(nodes[n + 1].id) : lastEnd;
    if (first === undefined || end === null) {
      held.set(node.id, { lines: [], more: 0, rows: null });
      return;
    }
    const lines = [];
    let rows = 0;
    for (let at = first; at < instructions.length; at += 1) {
      const address = addressBigInt(instructions[at]?.address);
      if (address === null || address >= end) {
        break;
      }
      rows += 1;
      if (lines.length < limit) {
        lines.push(graphLineText(instructions[at]));
      }
    }
    held.set(node.id, { lines, more: rows - lines.length, rows });
  });
  return held;
}

// The block of `model` that holds `address`: the last that starts at or
// before it. Null before the first block, or without an address.
function graphBlockAt(model, address) {
  const at = normalAddress(address);
  if (at === null || !Array.isArray(model?.nodes)) {
    return null;
  }
  let found = null;
  for (const node of model.nodes) {
    if (BigInt(node.id) > BigInt(at)) {
      break;
    }
    found = node.id;
  }
  return found;
}

// The layers and the back edges of a model, all in one walk. A depth-first
// search from the entry (then from each block that it did not reach, in
// address order) finds the edges that return to a block still open: the
// back edges. An edge from a block that nothing reaches into one that is
// reached is drawn upward too, so it is one. Without them the graph has no
// cycle; each block goes one layer below the lowest of its predecessors
// (the longest path from the entry). The blocks that nothing reaches are
// layered among themselves, below all the others.
function graphAnalyse(model) {
  const known = new Set(model.nodes.map((node) => node.id));
  const out = new Map(model.nodes.map((node) => [node.id, []]));
  const edges = model.edges.filter((edge) => edge && known.has(edge.from) && known.has(edge.to));
  for (const edge of edges) {
    out.get(edge.from).push(edge);
  }
  const mark = new Map();
  const back = new Set();
  const reachable = new Set();
  const visit = (root, reached) => {
    mark.set(root, 1);
    if (reached) {
      reachable.add(root);
    }
    const stack = [[root, 0]];
    while (stack.length > 0) {
      const top = stack[stack.length - 1];
      const list = out.get(top[0]);
      if (top[1] >= list.length) {
        mark.set(top[0], 2);
        stack.pop();
        continue;
      }
      const edge = list[top[1]];
      top[1] += 1;
      const seen = mark.get(edge.to);
      if (seen === undefined) {
        mark.set(edge.to, 1);
        if (reached) {
          reachable.add(edge.to);
        }
        stack.push([edge.to, 0]);
      } else if (seen === 1 || (!reached && reachable.has(edge.to))) {
        back.add(edge);
      }
    }
  };
  if (known.has(model.entry)) {
    visit(model.entry, true);
  }
  for (const node of model.nodes) {
    if (!mark.has(node.id)) {
      visit(node.id, false);
    }
  }
  const layer = new Map();
  const place = (ids, base) => {
    const among = new Set(ids);
    const waiting = new Map(ids.map((id) => [id, 0]));
    // The forward edges between these blocks, by their source, found in
    // one pass.
    const forward = new Map(ids.map((id) => [id, []]));
    for (const edge of edges) {
      if (!back.has(edge) && among.has(edge.from) && among.has(edge.to)) {
        forward.get(edge.from).push(edge);
        waiting.set(edge.to, waiting.get(edge.to) + 1);
      }
    }
    const ready = ids.filter((id) => waiting.get(id) === 0);
    for (const id of ready) {
      layer.set(id, base);
    }
    for (let at = 0; at < ready.length; at += 1) {
      for (const edge of forward.get(ready[at])) {
        layer.set(edge.to, Math.max(layer.get(edge.to) ?? base, layer.get(ready[at]) + 1));
        waiting.set(edge.to, waiting.get(edge.to) - 1);
        if (waiting.get(edge.to) === 0) {
          ready.push(edge.to);
        }
      }
    }
    for (const id of ids) {
      if (!layer.has(id)) {
        layer.set(id, base);
      }
    }
  };
  const ids = model.nodes.map((node) => node.id);
  place(
    ids.filter((id) => reachable.has(id)),
    0,
  );
  const below = Math.max(-1, ...[...layer.values()]) + 1;
  place(
    ids.filter((id) => !reachable.has(id)),
    below,
  );
  return {
    layer: new Map(ids.map((id) => [id, layer.get(id)])),
    back,
    reachable,
  };
}

// The layer of each block (a map by block), and the blocks that the entry
// reaches (a set); see `graphAnalyse`.
function graphLayers(model) {
  const { layer, reachable } = graphAnalyse(model);
  return { layer, reachable };
}

// The back edges of a model, in the order of its edges: those that lead
// back into a block that is still open, and those that go from a block
// that nothing reaches into one that is reached.
function graphBackEdges(model) {
  const { back } = graphAnalyse(model);
  return model.edges.filter((edge) => back.has(edge));
}

function graphStatementsText(count) {
  return `${count} ${count === 1 ? "statement" : "statements"}`;
}

// The first line of a box.
function graphTitle(node, held) {
  return held && held.rows === null
    ? `${node.address}  ${graphStatementsText(node.statements)}`
    : node.address;
}

function graphMoreText(count) {
  return `… ${count} more`;
}

// The crossings of the edges between consecutive layers of `order` (a list
// of lists of item ids), by the number of inversions of the lower ends
// when the edges are sorted by their upper ends.
function graphCrossings(order, hops) {
  let total = 0;
  const position = new Map();
  for (const items of order) {
    items.forEach((id, at) => position.set(id, at));
  }
  const byLayer = new Map();
  for (const hop of hops) {
    const key = hop.layer;
    if (!byLayer.has(key)) {
      byLayer.set(key, []);
    }
    byLayer.get(key).push([position.get(hop.a), position.get(hop.b)]);
  }
  for (const [layer, pairs] of byLayer) {
    pairs.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    const size = order[layer + 1].length;
    const tree = new Array(size + 1).fill(0);
    let seen = 0;
    for (const [, lower] of pairs) {
      let below = 0;
      for (let at = lower + 1; at > 0; at -= at & -at) {
        below += tree[at];
      }
      total += seen - below;
      for (let at = lower + 1; at <= size; at += at & -at) {
        tree[at] += 1;
      }
      seen += 1;
    }
  }
  return total;
}

// The centres that keep `widths` apart (`apart(i)` is the room needed
// between item i and i + 1) closest to `desired`, in order: the least
// squares fit, by pooling neighbours that would cross.
function graphSpread(desired, widths, apart) {
  const offsets = [0];
  for (let at = 1; at < desired.length; at += 1) {
    offsets.push(offsets[at - 1] + (widths[at - 1] + widths[at]) / 2 + apart(at - 1));
  }
  const pools = [];
  desired.forEach((value, at) => {
    pools.push({ sum: value - offsets[at], count: 1, from: at });
    while (pools.length > 1) {
      const last = pools[pools.length - 1];
      const before = pools[pools.length - 2];
      if (before.sum / before.count <= last.sum / last.count) {
        break;
      }
      before.sum += last.sum;
      before.count += last.count;
      pools.pop();
    }
  });
  const centres = [];
  for (const pool of pools) {
    for (let at = pool.from; at < pool.from + pool.count; at += 1) {
      centres.push(pool.sum / pool.count + offsets[at]);
    }
  }
  return centres;
}

// The layout of `model`: boxes in layers, edges as polylines.
//
//   { metrics, width, height, layers, boxes, edges }
//   layers: the block ids of each layer, left to right
//   boxes:  { id, layer, x, y, width, height } for each block
//   edges:  { from, to, kind, at, back, points } for each edge of the model,
//           points as { x, y }, every segment horizontal or vertical
//
// The steps: layers (`graphAnalyse`); a placeholder for each layer that an
// edge crosses, so that a long edge has its own column; the order inside a
// layer by a few sweeps of the mean position of the neighbours (the order
// with the fewest crossings is kept; ties go by address); the positions
// across by the least squares fit that keeps boxes apart (`graphSpread`);
// the positions down once the edges between two layers are put in lanes of
// their own. An edge leaves the bottom of its block and arrives at the top
// of its target. A back edge goes down to the gap under its block, runs
// along a lane at the right of the drawing and comes into the gap above its
// target. Nothing in it depends on the order of a map or on a clock: the
// same model and the same content give the same layout.
//
// `content` is what `graphContent` gives (a map by block); sizes follow
// the lines, and `metrics` replaces any of GRAPH_METRICS (the page passes
// the measured width of a character). Throws `GraphLimit` for a drawing
// that would be too big, and any other error for a model it cannot use.
function graphLayout(model, { content = new Map(), metrics = {} } = {}) {
  const m = { ...GRAPH_METRICS, ...metrics };
  const { layer, back } = graphAnalyse(model);
  const nodes = model.nodes;
  const rank = new Map(nodes.map((node, at) => [node.id, at]));
  const edges = model.edges.map((edge, index) => ({
    edge,
    index,
    from: edge.from,
    to: edge.to,
    back: back.has(edge),
  }));

  // The size of each box.
  const size = new Map();
  for (const node of nodes) {
    const held = content.get(node.id);
    const lines = Array.isArray(held?.lines) ? held.lines : [];
    const more = Number.isInteger(held?.more) && held.more > 0 ? held.more : 0;
    const title = graphTitle(node, held);
    // `tag` is a word shown at the right of the title line (the page marks
    // the block of the selected row); the line has room for both.
    const tag = typeof held?.tag === "string" ? held.tag : "";
    const chars = Math.max(
      [...title].length + (tag === "" ? 0 : [...tag].length + 2),
      ...lines.map((line) => [...line].length),
      more > 0 ? [...graphMoreText(more)].length : 0,
    );
    const rows = 1 + lines.length + (more > 0 ? 1 : 0);
    size.set(node.id, {
      width: Math.max(m.minWidth, Math.ceil(chars * m.char + 2 * m.pad)),
      height: Math.ceil(rows * m.line + 2 * m.pad + (rows > 1 ? m.rule : 0)),
    });
  }

  // The items of each layer: the blocks, and a placeholder where an edge
  // crosses a layer.
  const top = Math.max(...layer.values());
  const items = new Map();
  for (const node of nodes) {
    items.set(node.id, {
      id: node.id,
      layer: layer.get(node.id),
      dummy: false,
      width: size.get(node.id).width,
      rank: rank.get(node.id),
    });
  }
  const forward = edges
    .filter((entry) => !entry.back)
    .sort((a, b) => rank.get(a.from) - rank.get(b.from) || rank.get(a.to) - rank.get(b.to));
  let dummies = 0;
  for (const entry of forward) {
    const span = layer.get(entry.to) - layer.get(entry.from);
    if (span < 1) {
      throw new Error(`the edge ${entry.from} to ${entry.to} does not go down`);
    }
    dummies += span - 1;
  }
  if (dummies > GRAPH_MAX_DUMMIES) {
    throw new GraphLimit(`${dummies} placeholders`);
  }
  const hops = [];
  const upper = new Map();
  const lower = new Map();
  let counter = nodes.length;
  for (const entry of forward) {
    const chain = [entry.from];
    for (let at = layer.get(entry.from) + 1; at < layer.get(entry.to); at += 1) {
      const id = `~${entry.index}.${at}`;
      items.set(id, { id, layer: at, dummy: true, width: m.dummyWidth, rank: counter });
      counter += 1;
      chain.push(id);
    }
    chain.push(entry.to);
    entry.chain = chain;
    for (let at = 0; at + 1 < chain.length; at += 1) {
      hops.push({ a: chain[at], b: chain[at + 1], layer: items.get(chain[at]).layer });
      if (!upper.has(chain[at + 1])) {
        upper.set(chain[at + 1], []);
      }
      if (!lower.has(chain[at])) {
        lower.set(chain[at], []);
      }
      upper.get(chain[at + 1]).push(chain[at]);
      lower.get(chain[at]).push(chain[at + 1]);
    }
  }

  // The order inside the layers.
  let order = Array.from({ length: top + 1 }, () => []);
  for (const item of [...items.values()].sort((a, b) => a.rank - b.rank)) {
    order[item.layer].push(item.id);
  }
  const position = new Map();
  const index = () => order.forEach((ids) => ids.forEach((id, at) => position.set(id, at)));
  index();
  let best = order.map((ids) => [...ids]);
  let fewest = graphCrossings(order, hops);
  for (let sweep = 0; sweep < GRAPH_SWEEPS && fewest > 0; sweep += 1) {
    const down = sweep % 2 === 0;
    const layers = down
      ? Array.from({ length: top }, (_, at) => at + 1)
      : Array.from({ length: top }, (_, at) => top - 1 - at);
    for (const at of layers) {
      const neighbours = down ? upper : lower;
      const mean = new Map(
        order[at].map((id) => {
          const near = neighbours.get(id) ?? [];
          return [
            id,
            near.length === 0
              ? position.get(id)
              : near.reduce((sum, other) => sum + position.get(other), 0) / near.length,
          ];
        }),
      );
      order[at] = [...order[at]].sort((a, b) => {
        const difference = mean.get(a) - mean.get(b);
        return Math.abs(difference) > 1e-9 ? difference : items.get(a).rank - items.get(b).rank;
      });
      order[at].forEach((id, place) => position.set(id, place));
    }
    const crossings = graphCrossings(order, hops);
    if (crossings < fewest) {
      fewest = crossings;
      best = order.map((ids) => [...ids]);
    }
  }
  order = best;
  index();

  // The positions across: the centre of each item.
  const centre = new Map();
  const widthOf = (id) => items.get(id).width;
  const apart = (ids) => (at) =>
    items.get(ids[at]).dummy || items.get(ids[at + 1]).dummy ? m.gapDummy : m.gapX;
  for (const ids of order) {
    const centres = graphSpread(
      ids.map(() => 0),
      ids.map(widthOf),
      apart(ids),
    );
    const middle = (centres[0] + centres[centres.length - 1]) / 2;
    ids.forEach((id, at) => centre.set(id, centres[at] - middle));
  }
  const settle = (at, neighbours) => {
    const ids = order[at];
    const desired = ids.map((id) => {
      const near = neighbours(id);
      return near.length === 0
        ? centre.get(id)
        : near.reduce((sum, other) => sum + centre.get(other), 0) / near.length;
    });
    graphSpread(desired, ids.map(widthOf), apart(ids)).forEach((value, place) =>
      centre.set(ids[place], value),
    );
  };
  const above = (id) => upper.get(id) ?? [];
  const below = (id) => lower.get(id) ?? [];
  const both = (id) => [...above(id), ...below(id)];
  for (let round = 0; round < 6; round += 1) {
    for (let at = 1; at <= top; at += 1) {
      settle(at, above);
    }
    for (let at = top - 1; at >= 0; at -= 1) {
      settle(at, below);
    }
  }
  for (let round = 0; round < 2; round += 1) {
    for (let at = 0; at <= top; at += 1) {
      settle(at, both);
    }
  }
  let left = Infinity;
  for (const item of items.values()) {
    left = Math.min(left, centre.get(item.id) - item.width / 2);
  }
  for (const item of items.values()) {
    centre.set(item.id, centre.get(item.id) - left + m.margin);
  }
  let right = 0;
  for (const item of items.values()) {
    right = Math.max(right, centre.get(item.id) + item.width / 2);
  }

  // The lanes at the right for the back edges, and the points on the boxes
  // where the edges start and end: spread along the side, in the order of
  // where the other end is.
  const returning = edges
    .filter((entry) => entry.back)
    .sort((a, b) => rank.get(a.from) - rank.get(b.from) || rank.get(a.to) - rank.get(b.to));
  returning.forEach((entry, at) => {
    entry.lane = right + m.laneRight + at * m.laneSpread;
  });
  const leaving = new Map(nodes.map((node) => [node.id, []]));
  const arriving = new Map(nodes.map((node) => [node.id, []]));
  for (const entry of forward) {
    leaving.get(entry.from).push({ index: entry.index, key: centre.get(entry.chain[1]) });
    arriving
      .get(entry.to)
      .push({ index: entry.index, key: centre.get(entry.chain[entry.chain.length - 2]) });
  }
  for (const entry of returning) {
    leaving.get(entry.from).push({ index: entry.index, key: entry.lane });
    arriving.get(entry.to).push({ index: entry.index, key: entry.lane });
  }
  const startX = new Map();
  const endX = new Map();
  for (const node of nodes) {
    const box = { left: centre.get(node.id) - size.get(node.id).width / 2, width: size.get(node.id).width };
    for (const [list, target] of [
      [leaving.get(node.id), startX],
      [arriving.get(node.id), endX],
    ]) {
      list.sort((a, b) => a.key - b.key || a.index - b.index);
      list.forEach((entry, at) => {
        target.set(entry.index, box.left + (box.width * (at + 1)) / (list.length + 1));
      });
    }
  }

  // The runs of the edges in the gaps between layers, and the lanes they
  // take: the gap above layer g is gap g, and there is one under the last.
  const runs = [];
  const run = (gap, from, to) => {
    const entry = { gap, low: Math.min(from, to), high: Math.max(from, to), lane: -1 };
    if (Math.abs(from - to) > 1e-6) {
      runs.push(entry);
    }
    return entry;
  };
  for (const entry of forward) {
    entry.runs = [];
    for (let at = 0; at + 1 < entry.chain.length; at += 1) {
      const first = at === 0 ? startX.get(entry.index) : centre.get(entry.chain[at]);
      const last = at + 2 === entry.chain.length ? endX.get(entry.index) : centre.get(entry.chain[at + 1]);
      entry.runs.push({
        from: first,
        to: last,
        run: run(items.get(entry.chain[at + 1]).layer, first, last),
      });
    }
  }
  for (const entry of returning) {
    entry.leave = { from: startX.get(entry.index), to: entry.lane };
    entry.leave.run = run(layer.get(entry.from) + 1, entry.leave.from, entry.leave.to);
    entry.arrive = { from: entry.lane, to: endX.get(entry.index) };
    entry.arrive.run = run(layer.get(entry.to), entry.arrive.from, entry.arrive.to);
  }
  const lanes = new Array(top + 2).fill(0);
  for (let gap = 0; gap <= top + 1; gap += 1) {
    const ends = [];
    for (const entry of runs
      .filter((candidate) => candidate.gap === gap)
      .sort((a, b) => a.low - b.low || a.high - b.high)) {
      let lane = ends.findIndex((end) => end + m.lanePad < entry.low);
      if (lane < 0) {
        lane = ends.length;
        ends.push(entry.high);
      } else {
        ends[lane] = entry.high;
      }
      entry.lane = lane;
    }
    lanes[gap] = ends.length;
  }

  // The positions down.
  const gapTop = [];
  const bandTop = [];
  const bandBottom = [];
  let y = m.margin;
  for (let gap = 0; gap <= top + 1; gap += 1) {
    gapTop.push(y);
    const edgeGap = gap === 0 || gap === top + 1;
    y +=
      lanes[gap] === 0
        ? edgeGap
          ? 0
          : m.gapMin
        : Math.max(edgeGap ? 0 : m.gapMin, 2 * m.laneEdge + lanes[gap] * m.laneStep);
    if (gap <= top) {
      bandTop.push(y);
      y += Math.max(...order[gap].map((id) => (items.get(id).dummy ? 0 : size.get(id).height)));
      bandBottom.push(y);
    }
  }
  const height = y + m.margin;
  const laneY = (run) => gapTop[run.gap] + m.laneEdge + run.lane * m.laneStep;

  const boxes = new Map(
    nodes.map((node) => [
      node.id,
      {
        id: node.id,
        layer: layer.get(node.id),
        x: centre.get(node.id) - size.get(node.id).width / 2,
        y: bandTop[layer.get(node.id)],
        width: size.get(node.id).width,
        height: size.get(node.id).height,
      },
    ]),
  );

  // The polylines.
  const route = (points) => {
    const kept = [];
    for (const placed of points) {
      // The fit that sets the columns leaves differences of a millionth of
      // a pixel between points that are meant to be one line.
      const last = kept[kept.length - 1];
      const point = {
        x: last && Math.abs(placed.x - last.x) < 0.01 ? last.x : placed.x,
        y: last && Math.abs(placed.y - last.y) < 0.01 ? last.y : placed.y,
      };
      if (last && Math.abs(last.x - point.x) < 1e-6 && Math.abs(last.y - point.y) < 1e-6) {
        continue;
      }
      kept.push(point);
    }
    return kept.filter((point, at) => {
      const before = kept[at - 1];
      const after = kept[at + 1];
      if (!before || !after) {
        return true;
      }
      const straightX = Math.abs(before.x - point.x) < 1e-6 && Math.abs(after.x - point.x) < 1e-6;
      const straightY = Math.abs(before.y - point.y) < 1e-6 && Math.abs(after.y - point.y) < 1e-6;
      return !(straightX || straightY);
    });
  };
  for (const entry of forward) {
    const from = boxes.get(entry.from);
    const to = boxes.get(entry.to);
    const points = [];
    entry.chain.slice(0, -1).forEach((id, at) => {
      const hop = entry.runs[at];
      const yFrom = at === 0 ? from.y + from.height : bandBottom[items.get(id).layer];
      const yTo = at + 2 === entry.chain.length ? to.y : bandTop[items.get(entry.chain[at + 1]).layer];
      points.push({ x: hop.from, y: yFrom });
      if (hop.run.lane >= 0) {
        points.push({ x: hop.from, y: laneY(hop.run) }, { x: hop.to, y: laneY(hop.run) });
      }
      points.push({ x: hop.to, y: yTo });
    });
    entry.points = route(points);
  }
  for (const entry of returning) {
    const from = boxes.get(entry.from);
    const to = boxes.get(entry.to);
    entry.points = route([
      { x: entry.leave.from, y: from.y + from.height },
      { x: entry.leave.from, y: laneY(entry.leave.run) },
      { x: entry.lane, y: laneY(entry.leave.run) },
      { x: entry.lane, y: laneY(entry.arrive.run) },
      { x: entry.arrive.to, y: laneY(entry.arrive.run) },
      { x: entry.arrive.to, y: to.y },
    ]);
  }

  return {
    metrics: m,
    width: Math.max(right, ...returning.map((entry) => entry.lane)) + m.margin,
    height,
    layers: order.map((ids) => ids.filter((id) => !items.get(id).dummy)),
    boxes: nodes.map((node) => boxes.get(node.id)),
    edges: edges.map((entry) => ({
      from: entry.from,
      to: entry.to,
      kind: entry.edge.kind,
      at: entry.edge.at,
      back: entry.back,
      points: entry.points,
    })),
  };
}

// One row of the list for each block: `{ id, address, size, terminator,
// successors, outside }`. `successors` are `{ to, kind, back }` in the
// order of the edges; `outside` are the jumps out of the function.
function graphListRows(model) {
  if (model?.tooLarge) {
    return [];
  }
  const { back } = graphAnalyse(model);
  // The edges by their source, once: the work is in proportion to the size.
  const bySource = (edges) => {
    const found = new Map();
    for (const edge of edges ?? []) {
      if (edge) {
        const list = found.get(edge.from);
        if (list) {
          list.push(edge);
        } else {
          found.set(edge.from, [edge]);
        }
      }
    }
    return found;
  };
  const inside = bySource(model.edges);
  const leaving = bySource(model.outside);
  return model.nodes.map((node) => ({
    id: node.id,
    address: node.address,
    size: graphStatementsText(node.statements),
    terminator: node.terminator,
    successors: (inside.get(node.id) ?? []).map((edge) => ({
      to: edge.to,
      kind: edge.kind,
      back: back.has(edge),
    })),
    outside: (leaving.get(node.id) ?? []).map((edge) => ({ to: edge.to, kind: edge.kind })),
  }));
}

// What the view shows for a model: `{ mode: "graph", layout }`, or `{ mode:
// "list", reason, message, rows }` when the drawing is not made: an answer
// past the hard cap (`too_large`, with no rows), no block
// (`no_blocks`), more blocks (`too_many_blocks`) or edges (`too_many_edges`)
// than the bound, a layout that would be too big (`layout_too_large`) or
// one that failed (`layout_failed`). The list is what the reader gets then.
function graphPlan(model, options = {}) {
  if (model?.tooLarge) {
    const { blocks, edges } = model.tooLarge;
    return {
      mode: "list",
      reason: "too_large",
      message: `This function has ${blocks} blocks and ${edges} edges, more than the page reads (${GRAPH_HARD_BLOCKS} blocks and ${GRAPH_HARD_EDGES} edges). It is neither drawn nor listed.`,
      rows: [],
    };
  }
  if (!Array.isArray(model?.nodes) || model.nodes.length === 0) {
    return {
      mode: "list",
      reason: "no_blocks",
      message: "The server sent no blocks for this function.",
      rows: [],
    };
  }
  const list = (reason, message) => {
    let rows = [];
    try {
      rows = graphListRows(model);
    } catch (error) {
      rows = [];
    }
    return { mode: "list", reason, message, rows };
  };
  if (model.nodes.length > GRAPH_MAX_BLOCKS) {
    return list(
      "too_many_blocks",
      `This function has ${model.nodes.length} blocks and the graph is drawn up to ${GRAPH_MAX_BLOCKS}. Its blocks are listed instead.`,
    );
  }
  if (model.edges.length > GRAPH_MAX_EDGES) {
    return list(
      "too_many_edges",
      `This function has ${model.edges.length} edges and the graph is drawn up to ${GRAPH_MAX_EDGES}. Its blocks are listed instead.`,
    );
  }
  try {
    return { mode: "graph", layout: graphLayout(model, options) };
  } catch (error) {
    return error instanceof GraphLimit
      ? list(
          "layout_too_large",
          "The edges of this function run over too many layers to draw. Its blocks are listed instead.",
        )
      : list("layout_failed", "The graph could not be drawn. Its blocks are listed instead.");
  }
}

// The block to go to from `id` with an arrow key or Page Down / Page Up,
// or null.
//   Down: a successor: the one in the nearest layer below, then the nearest
//         across; else a block that the edge goes back to; else, for a
//         block that leads nowhere, the nearest block in the next layer.
//   Up:   the same with the predecessors.
//   Left, Right: the block beside it in its layer.
//   Page Down, Page Up: the next, the previous block in address order.
//   Home, End: the entry block, the last block in address order.
function graphNeighbor(model, layout, id, key) {
  const boxes = new Map((layout?.boxes ?? []).map((box) => [box.id, box]));
  const box = boxes.get(id);
  if (!box) {
    return null;
  }
  const centreOf = (other) => other.x + other.width / 2;
  const nearest = (ids) =>
    [...ids].sort((a, b) => {
      const gap =
        Math.abs(centreOf(boxes.get(a)) - centreOf(box)) -
        Math.abs(centreOf(boxes.get(b)) - centreOf(box));
      return gap || (BigInt(a) < BigInt(b) ? -1 : 1);
    })[0] ?? null;
  const row = layout.layers[box.layer] ?? [];
  if (key === "ArrowLeft" || key === "ArrowRight") {
    return row[row.indexOf(id) + (key === "ArrowLeft" ? -1 : 1)] ?? null;
  }
  if (key === "Home") {
    return model?.entry ?? null;
  }
  if (key === "End") {
    return model?.nodes?.[model.nodes.length - 1]?.id ?? null;
  }
  if (key === "PageDown" || key === "PageUp") {
    const at = (model?.nodes ?? []).findIndex((node) => node.id === id);
    return model?.nodes?.[at + (key === "PageDown" ? 1 : -1)]?.id ?? null;
  }
  if (key !== "ArrowDown" && key !== "ArrowUp") {
    return null;
  }
  const down = key === "ArrowDown";
  const near = layout.edges.filter((edge) =>
    down ? edge.from === id && edge.to !== id : edge.to === id && edge.from !== id,
  );
  const other = (edge) => (down ? edge.to : edge.from);
  const ahead = near.filter((edge) => !edge.back);
  if (ahead.length > 0) {
    const layers = ahead.map((edge) => boxes.get(other(edge)).layer);
    const closest = down ? Math.min(...layers) : Math.max(...layers);
    return nearest(ahead.filter((edge) => boxes.get(other(edge)).layer === closest).map(other));
  }
  const behind = near.filter((edge) => edge.back);
  if (behind.length > 0) {
    return nearest(behind.map(other));
  }
  return nearest(layout.layers[box.layer + (down ? 1 : -1)] ?? []);
}

// The view `{ x, y, k }` (a shift in pixels and a scale) after zooming by
// `factor` around `point` of the area: the point of the drawing under it
// stays under it. The scale stays between GRAPH_ZOOM.min and .max.
function graphZoomAt(view, factor, point) {
  if (!Number.isFinite(factor) || factor <= 0) {
    return view;
  }
  const k = Math.min(GRAPH_ZOOM.max, Math.max(GRAPH_ZOOM.min, view.k * factor));
  if (k === view.k) {
    return view;
  }
  const ratio = k / view.k;
  return { x: point.x - (point.x - view.x) * ratio, y: point.y - (point.y - view.y) * ratio, k };
}

function graphPan(view, dx, dy) {
  return { x: view.x + dx, y: view.y + dy, k: view.k };
}

// The view that puts the middle of `box` in the middle of `area`
// (`{ width, height }`) at scale `k`; null without a box.
function graphCenterOn(box, area, k) {
  if (!box) {
    return null;
  }
  return {
    x: area.width / 2 - (box.x + box.width / 2) * k,
    y: area.height / 2 - (box.y + box.height / 2) * k,
    k,
  };
}

// The view that shows all of the drawing in `area`, as large as the zoom
// allows up to scale 1.
function graphFit(layout, area) {
  const k = Math.min(
    1,
    Math.max(
      GRAPH_ZOOM.min,
      Math.min(area.width / Math.max(layout.width, 1), area.height / Math.max(layout.height, 1)),
    ),
  );
  return {
    x: (area.width - layout.width * k) / 2,
    y: (area.height - layout.height * k) / 2,
    k,
  };
}

// What a key does in the view, as `{ action, ... }`, or null when the page
// reads it as it does elsewhere (Escape closes the layer on top, and that
// is the view). A key with Ctrl, Alt or Cmd held is none of these.
function graphKeyAction(key, { shift = false, ctrl = false, alt = false, meta = false } = {}) {
  if (ctrl || alt || meta) {
    return null;
  }
  switch (key) {
    case "+":
    case "=":
      return { action: "zoom", factor: 1.25 };
    case "-":
    case "_":
      return { action: "zoom", factor: 0.8 };
    case "0":
      return { action: "reset" };
    case "Enter":
      return { action: "go" };
    case "PageDown":
    case "PageUp":
    case "Home":
    case "End":
      return { action: "move", key };
    // Space would scroll the page behind the view: the view takes it and
    // does nothing.
    case " ":
      return { action: "none" };
    case "ArrowLeft":
      return shift ? { action: "pan", dx: GRAPH_PAN_STEP, dy: 0 } : { action: "move", key };
    case "ArrowRight":
      return shift ? { action: "pan", dx: -GRAPH_PAN_STEP, dy: 0 } : { action: "move", key };
    case "ArrowUp":
      return shift ? { action: "pan", dx: 0, dy: GRAPH_PAN_STEP } : { action: "move", key };
    case "ArrowDown":
      return shift ? { action: "pan", dx: 0, dy: -GRAPH_PAN_STEP } : { action: "move", key };
    default:
      return null;
  }
}

// The line each kind of edge is drawn with, apart from its colour: the
// drawing and the legend are both made from this table. A back edge keeps the
// line of its kind and has a mark at its start.
const GRAPH_EDGE_STYLES = {
  taken: { label: "taken", dash: "none" },
  fallthrough: { label: "falls through", dash: "1 4" },
  branch: { label: "unconditional", dash: "9 4" },
};

// `{ kind, dash, start }` for an edge: the kind (an unknown one is drawn as
// unconditional), the `stroke-dasharray` of its line, and whether the mark of
// a back edge is at its start.
function graphEdgeStyle(kind, back) {
  const known = Object.hasOwn(GRAPH_EDGE_STYLES, kind) ? kind : "branch";
  return { kind: known, dash: GRAPH_EDGE_STYLES[known].dash, start: back === true };
}

// The items of the legend: each kind of edge, and back edges.
function graphLegend() {
  return [
    ...["taken", "fallthrough", "branch"].map((kind) => ({
      ...graphEdgeStyle(kind, false),
      back: false,
      label: GRAPH_EDGE_STYLES[kind].label,
    })),
    {
      ...graphEdgeStyle("branch", true),
      back: true,
      label: "back edge: the line of its kind, a diamond at its start, runs at the right",
    },
  ];
}

// Which commands of the table keep the graph view open when the palette runs
// them: those of the view itself, the help list and Escape. Any other acts on
// the listing, which is behind the view, so the view closes first.
function commandKeepsGraph(action) {
  return action === "graph" || action === "help" || action === "cancel";
}

// The same for a row of the palette: names and addresses go to the listing.
function paletteRowKeepsGraph(row) {
  return row?.kind === "command" && commandKeepsGraph(row.action);
}

// Escape closes the layer that is on top of the others: the help list, the
// go-to box and the note box are above the view, and the view is under all.
// `open` has `help`, `goto` and `note`; the answer is one of those, or "graph".
function graphEscapeLayer(open = {}) {
  if (open.help) {
    return "help";
  }
  if (open.goto) {
    return "goto";
  }
  if (open.note) {
    return "note";
  }
  return "graph";
}

// The request for the graph of a function: `{ url, init }` for `fetch`, or
// null. A project answers by the address of the function; without one the
// image route is asked for the symbol, and the address it starts at tells
// the server which one is meant (as for the pseudocode).
function graphRequest({ project, imageId, name, address }) {
  if (typeof project === "string" && project !== "" && typeof address === "string") {
    return { url: `/api/projects/${encodeURIComponent(project)}/cfg/${address}`, init: {} };
  }
  if (!imageId || typeof name !== "string" || name === "") {
    return null;
  }
  return {
    url: `/api/images/${imageId}/cfg`,
    init: {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        target: { kind: "symbol", value: name },
        window: typeof address === "string" ? { from: address } : {},
        options: {},
      }),
    },
  };
}

// What a failed answer of the cfg routes means for the view: `{ state,
// message, retry }`. The server's own reason is part of the message of a
// function that is too large; asking again is offered only where it may help.
function graphFailure(status, body) {
  const reason = typeof body?.message === "string" && body.message !== "" ? body.message : "";
  if (body?.code === "function_too_large") {
    return {
      state: "too-large",
      retry: false,
      message: `This function is too large to draw. The server says: ${reason || "it is over the limits"}.`,
    };
  }
  if (body?.code === "function_not_found" || body?.code === "symbol_not_found") {
    return {
      state: "not-function",
      retry: false,
      message: `The server knows no function here${reason ? `: ${reason}` : ""}.`,
    };
  }
  return {
    state: "failed",
    retry: true,
    message: `The graph could not be read${reason ? `: ${reason}` : status ? ` (status ${status})` : ""}.`,
  };
}

// The label of a block for a screen reader, from the layout's edges.
function graphBlockLabel(node, held, layout, cursor) {
  const to = layout.edges.filter((edge) => edge.from === node.id).length;
  const from = layout.edges.filter((edge) => edge.to === node.id).length;
  const rows = held?.rows ?? null;
  const size =
    rows === null ? graphStatementsText(node.statements) : `${rows} ${rows === 1 ? "instruction" : "instructions"}`;
  return [
    `Block ${node.address}`,
    size,
    `${to} ${to === 1 ? "successor" : "successors"}`,
    `${from} ${from === 1 ? "predecessor" : "predecessors"}`,
    cursor ? "holds the row selected in the listing" : null,
  ]
    .filter(Boolean)
    .join(", ");
}

// --- end of the graph view's pure functions.

// --- The pseudocode pane.

// The function a row of the listing belongs to, as far as the listing
// tells: the nearest row at or above `index` that starts a symbol (rows
// carry the symbol `labels` at their address). None if no such row.
function pseudocodeTarget(instructions, index) {
  if (
    !Array.isArray(instructions) ||
    !Number.isInteger(index) ||
    index < 0 ||
    index >= instructions.length
  ) {
    return null;
  }
  for (let at = index; at >= 0; at -= 1) {
    const labels = instructions[at]?.labels;
    const name = Array.isArray(labels)
      ? labels.find((label) => typeof label === "string" && label !== "")
      : undefined;
    if (name !== undefined) {
      const address = formatAddress(instructions[at].address);
      return address === "n/a" ? null : { name, address };
    }
  }
  return null;
}

// The decompile request for a function that `pseudocodeTarget` found: its
// symbol, and in `window.from` the address the symbol starts at. An ELF
// can have one name at several addresses; the address tells the server
// which one is meant. For a Mach-O the server reads the symbol only.
function pseudocodeRequest(target) {
  return {
    target: { kind: "symbol", value: target.name },
    window: { from: target.address },
    options: {},
  };
}

// The lines of the pane from an answer of the decompile route, marked for
// the row at `address`. A line has the addresses of the instructions it
// stands for and `block`, the start of its basic block. A line that names
// `address` itself gets the mark "exact"; the other lines of the block that
// holds `address` get "block". An older answer has no `block`: a line's
// first address is then the start of its block, and a call line also has
// the address of the call.
function pseudocodeView(payload, address) {
  if (!Array.isArray(payload?.lines)) {
    return [];
  }
  const lines = [];
  for (const line of payload.lines) {
    if (typeof line?.text !== "string") {
      continue;
    }
    const addresses = (Array.isArray(line.addresses) ? line.addresses : [])
      .map((value) => addressBigInt(value))
      .filter((value) => value !== null);
    const start = "block" in line ? addressBigInt(line.block) : (addresses[0] ?? null);
    lines.push({ text: line.text, addresses, start, current: "block" in line });
  }
  const at = addressBigInt(address);
  let block = null;
  if (at !== null) {
    // The block of a line that names `address`, else the last block that
    // starts at or before it.
    block =
      lines.find((line) => line.current && line.start !== null && line.addresses.includes(at))
        ?.start ?? null;
    if (block === null) {
      for (const line of lines) {
        const start = line.start;
        if (start !== null && start <= at && (block === null || start > block)) {
          block = start;
        }
      }
    }
  }
  return lines.map((line) => {
    let mark = "";
    if (block !== null && (line.current ? line.addresses : line.addresses.slice(1)).includes(at)) {
      mark = "exact";
    } else if (block !== null && line.start === block) {
      mark = "block";
    }
    return {
      text: line.text,
      mark,
      addresses: line.addresses.map((value) => `0x${value.toString(16)}`),
    };
  });
}

// The index of the row of `instructions` that a line of the pane leads to:
// the instruction it stands for (its last address; in an older answer, its
// call, else the start of its block). -1 if the listing has no such
// row, or if the filter hides it (`kept` are the indexes that show).
function pseudocodeRow(line, instructions, kept = null) {
  const target = addressBigInt(line?.addresses?.at(-1));
  if (target === null || !Array.isArray(instructions)) {
    return -1;
  }
  const index = instructions.findIndex(
    (instruction) => addressBigInt(instruction?.address) === target,
  );
  return kept !== null && !kept.includes(index) ? -1 : index;
}

// --- The listing filter.

// The row to select when only the rows `kept` (indexes, in order) show:
// the selected one if it shows, else the first that does, else none (-1).
function selectionAfterFilter(kept, selected) {
  if (kept.includes(selected)) {
    return selected;
  }
  return kept.length ? kept[0] : -1;
}

// Every text of a row that the filter looks at, in lower case. The address
// is there in each form the listing can show it in.
function instructionSearchText(instruction, sections) {
  const parts = [];
  if (formatAddress(instruction.address) !== "n/a") {
    for (const mode of ADDRESS_MODES) {
      parts.push(displayAddress(instruction.address, mode, sections));
    }
  }
  const collect = (value, key, depth) => {
    if (typeof value === "string") {
      parts.push(value);
    } else if (typeof value === "number" && isAddressKey(key)) {
      parts.push(formatValue(value, key));
    } else if (Array.isArray(value) && depth < 4) {
      value.forEach((item) => collect(item, key, depth + 1));
    } else if (value !== null && typeof value === "object" && depth < 4) {
      Object.entries(value).forEach(([name, item]) => collect(item, name, depth + 1));
    }
  };
  for (const key of ["mnemonic", "rendered", "operands", "references", "annotations"]) {
    collect(instruction[key], key, 0);
  }
  return parts.join("\n").toLowerCase();
}

// The indexes of the rows that hold every word of `query`, in any field and
// in any order, without regard to case. An empty query keeps every row.
function filterInstructions(instructions, query, sections) {
  if (!Array.isArray(instructions)) {
    return [];
  }
  const words = typeof query === "string" ? query.toLowerCase().split(/\s+/).filter(Boolean) : [];
  const kept = [];
  instructions.forEach((instruction, index) => {
    if (words.length === 0) {
      kept.push(index);
      return;
    }
    if (instruction === null || typeof instruction !== "object") {
      return;
    }
    const text = instructionSearchText(instruction, sections);
    if (words.every((word) => text.includes(word))) {
      kept.push(index);
    }
  });
  return kept;
}

const FILTER_LIMIT = 20;

function usableFilter(entry) {
  return (
    entry !== null &&
    typeof entry === "object" &&
    typeof entry.name === "string" &&
    entry.name !== "" &&
    typeof entry.query === "string" &&
    entry.query !== ""
  );
}

// The list with `query` saved under `name`. A name that is in the list keeps
// its position; a new one goes to the end, and the oldest makes room. With
// no name or no text the list is returned as it is.
function saveFilter(list, name, query, cap = FILTER_LIMIT) {
  const entry = {
    name: typeof name === "string" ? name.trim() : "",
    query: typeof query === "string" ? query.trim() : "",
  };
  if (!usableFilter(entry)) {
    return list;
  }
  if (list.some((saved) => saved.name === entry.name)) {
    return list.map((saved) => (saved.name === entry.name ? entry : saved));
  }
  return [...list, entry].slice(-cap);
}

function removeFilter(list, name) {
  return list.filter((saved) => saved.name !== name);
}

function loadFilters(storage) {
  const stored = readStored(storage, "damsel-filters");
  if (!Array.isArray(stored)) {
    return [];
  }
  return stored
    .filter(usableFilter)
    .map(({ name, query }) => ({ name, query }))
    .slice(-FILTER_LIMIT);
}

function storeFilters(storage, list) {
  writeStored(storage, "damsel-filters", list);
}

// --- Operand highlight.

const REGISTER_NAMES = { fp: "x29", lr: "x30", wsp: "sp", sp: "sp", wzr: "xzr", xzr: "xzr" };

// The name under which the uses of an operand are matched. The 32-bit and
// 64-bit forms of an arm64 register are one register; any other name is
// itself.
function operandKey(token) {
  const lower = token.toLowerCase();
  const register = /^[wx]([0-9]|[12][0-9]|30)$/.exec(lower);
  if (register) {
    return `x${register[1]}`;
  }
  return Object.hasOwn(REGISTER_NAMES, lower) ? REGISTER_NAMES[lower] : token;
}

// The rendered text of an instruction in pieces. A piece with a `key` is a
// register or a symbol name; the mnemonic, numbers and punctuation have none.
// The pieces joined give the text again.
function tokenizeRendered(text) {
  if (typeof text !== "string" || text === "") {
    return [];
  }
  const mnemonic = /^\s*\S+/.exec(text)?.[0] ?? "";
  const tokens = mnemonic ? [{ text: mnemonic, key: null }] : [];
  let plain = "";
  const flush = () => {
    if (plain) {
      tokens.push({ text: plain, key: null });
      plain = "";
    }
  };
  // A number first, so that the letters of 0x1f are not taken for a name.
  const piece = /[0-9][0-9A-Za-z_.]*|[A-Za-z_$][A-Za-z0-9_$.@]*/g;
  const rest = text.slice(mnemonic.length);
  let end = 0;
  for (const match of rest.matchAll(piece)) {
    plain += rest.slice(end, match.index);
    end = match.index + match[0].length;
    if (/^[0-9]/.test(match[0])) {
      plain += match[0];
    } else {
      flush();
      tokens.push({ text: match[0], key: operandKey(match[0]) });
    }
  }
  plain += rest.slice(end);
  flush();
  return tokens;
}

// The rendered text as HTML, each operand in a span that can be clicked.
// The uses of `highlighted` (an `operandKey`, or null) are marked.
function renderRenderedText(text, highlighted) {
  return tokenizeRendered(text)
    .map((token) => {
      if (token.key === null) {
        return escapeHtml(token.text);
      }
      const marked = highlighted !== null && token.key === highlighted ? " is-highlighted" : "";
      return `<span class="operand${marked}" data-operand="${escapeHtml(token.key)}">${escapeHtml(token.text)}</span>`;
    })
    .join("");
}

// --- Hover preview of a jump target.

const PREVIEW_ROWS = 8;
const PREVIEW_DELAY_MS = 300;

// The decode request for the first rows at `address`.
function previewRequest(address) {
  return {
    target: { kind: "address", value: address },
    window: { limit: String(PREVIEW_ROWS) },
    options: { includeAnnotations: false, includeValueFlow: false, includeAnalysis: false },
  };
}

// Keeps the last answers of `fetchPreview`, one request per address: a
// second `get` while the first is under way waits for the same answer. A
// failure gives null and is not kept. The answer unused the longest is
// dropped when more than `capacity` are held.
function createPreviewCache(fetchPreview, capacity = 32) {
  const held = new Map();
  return {
    get(value) {
      const address = normalAddress(value);
      if (address === null) {
        return Promise.resolve(null);
      }
      let answer = held.get(address);
      if (answer) {
        held.delete(address);
      } else {
        answer = Promise.resolve()
          .then(() => fetchPreview(address))
          .catch(() => {
            if (held.get(address) === answer) {
              held.delete(address);
            }
            return null;
          });
      }
      held.set(address, answer);
      while (held.size > capacity) {
        held.delete(held.keys().next().value);
      }
      return answer;
    },
    clear() {
      held.clear();
    },
  };
}

// The rows of a preview: address and text of the first decoded rows.
function previewLines(payload) {
  const instructions = Array.isArray(payload?.instructions) ? payload.instructions : [];
  const lines = [];
  for (const instruction of instructions) {
    const address = formatAddress(instruction?.address);
    if (address === "n/a") {
      continue;
    }
    lines.push({
      address,
      text: typeof instruction.rendered === "string" ? instruction.rendered : "",
    });
    if (lines.length === PREVIEW_ROWS) {
      break;
    }
  }
  return lines;
}

// Names one server launch without storing its token again. Image ids are
// only valid for the launch that gave them out.
function launchTag(token) {
  if (typeof token !== "string" || token === "") {
    return null;
  }
  let hash = 0x811c9dc5;
  for (let index = 0; index < token.length; index += 1) {
    hash = Math.imul(hash ^ token.charCodeAt(index), 0x01000193) >>> 0;
  }
  return hash.toString(16);
}

function usableImage(image) {
  return (
    image !== null &&
    typeof image === "object" &&
    typeof image.imageId === "string" &&
    image.imageId !== "" &&
    typeof image.fileName === "string" &&
    typeof image.architecture === "string" &&
    (image.path === undefined || typeof image.path === "string") &&
    Array.isArray(image.sections) &&
    image.sections.every(
      (section) =>
        section !== null && typeof section === "object" && typeof section.name === "string",
    )
  );
}

// What a tab keeps of its image for a reload: the answer of the server, and
// the path of a file that was opened by path.
function sessionImage(source) {
  const image = {
    imageId: source.imageId,
    fileName: source.fileName,
    architecture: source.architecture,
    entryPoint: source.entryPoint,
    sections: source.sections,
    defaultSection: source.defaultSection,
  };
  if (typeof source.openedPath === "string" && source.openedPath !== "") {
    image.path = source.openedPath;
  }
  return image;
}

// The image this tab had loaded and the place it was at, for a reload.
function saveSession(storage, token, { image, location }) {
  const launch = launchTag(token);
  if (launch !== null) {
    writeStored(storage, "damsel-session", { launch, image, location });
  }
}

function loadSession(storage, token) {
  const launch = launchTag(token);
  const stored = readStored(storage, "damsel-session");
  if (
    launch === null ||
    stored === null ||
    typeof stored !== "object" ||
    stored.launch !== launch ||
    !usableImage(stored.image)
  ) {
    return null;
  }
  return { image: stored.image, location: normalAddress(stored.location) };
}

function forgetSession(storage) {
  try {
    storage.removeItem("damsel-session");
  } catch (error) {
    // Nothing was stored, or storage is not available.
  }
}

// A place waits for an image: `{ address, fileName }`. A place from a link
// has no file name and opens in the file that is loaded next. A place of a
// restored session opens only in the file it was in.
function pendingPlaceFor(pending, fileName) {
  if (pending === null || (pending.fileName !== null && pending.fileName !== fileName)) {
    return null;
  }
  return pending.address;
}

// What the page has when a command is asked for, as the availability checks
// below read it (`commandContext()` builds it): `image` is a loaded file,
// `rows` a selected row of the listing, `project` is "ready" when the
// project's own file is loaded, "other" when another file is, "none" without
// a project; `references` is the open list of references and `target` a
// function of the project at the selected row. A check answers null when the
// command can run, else the reason it cannot, in words for the reader.
const needsImage = (ctx) => (ctx.image ? null : "Load a binary first.");
const needsRow = (ctx) =>
  needsImage(ctx) ?? (ctx.rows ? null : "Select a row of the listing first.");
const needsProject = (ctx) => {
  if (ctx.project === "ready") {
    return null;
  }
  return ctx.project === "none"
    ? "Needs a project: start the server with --project."
    : "The loaded file is not the file of the project.";
};
const needsFunction = (ctx) =>
  needsProject(ctx) ??
  needsRow(ctx) ??
  (ctx.target ? null : "The project knows no function at the selected row.");
const needsReferences = (ctx) =>
  ctx.references ? null : "Press x on a row to list its references first.";
const anyTime = () => null;

// One table for the key handler, for the list that `?` shows and for the
// command palette. `match` is the key, or the two keys in a row, that start
// the action; the list shows the same field. `always` marks a key that acts
// in every state: while the user types, with a modifier held, after a first
// key. `title` is the short name the palette lists and finds the command by;
// `description` is the line of the help list. `available(ctx)` is null when
// the command can run, else the reason it cannot; the key itself still runs
// and tells the reader, the palette shows the reason and does nothing.
// `run()` does the action, for the key and for the palette alike.
const SHORTCUTS = [
  {
    action: "help",
    match: [{ key: "?" }],
    title: "Keyboard shortcuts",
    description: "Show or hide this list",
    available: anyTime,
    run: () => toggleShortcutOverlay(),
  },
  {
    action: "back",
    match: [{ key: "ArrowLeft", alt: true }],
    title: "Go back",
    description: "Go back to the previous location",
    available: anyTime,
    run: () => places.back(),
  },
  {
    action: "forward",
    match: [{ key: "ArrowRight", alt: true }],
    title: "Go forward",
    description: "Go forward again",
    available: anyTime,
    run: () => places.forward(),
  },
  {
    action: "cancel",
    match: [{ key: "Escape" }],
    always: true,
    title: "Cancel and close panels",
    description:
      "Cancel the running request, close this list, the references or a menu, clear the marked operand",
    available: anyTime,
    run: () => cancelLayers(),
  },
  {
    action: "goto",
    match: [{ key: "g" }],
    title: "Go to an address or a name",
    description: "Go to an address, a symbol or section:offset",
    available: needsImage,
    run: () => openGoto(),
  },
  {
    action: "hex",
    match: [{ key: "h" }],
    title: "Show or hide the hex bytes",
    description: "Show or hide the bytes around the selected row",
    available: needsRow,
    run: () => toggleHex(),
  },
  {
    action: "pseudocode",
    match: [{ key: "d" }],
    title: "Show or hide the pseudocode",
    description: "Show or hide the pseudocode of the function of the selected row",
    available: needsRow,
    run: () => togglePseudocode(),
  },
  {
    action: "minimap",
    match: [{ key: "m" }],
    title: "Show or hide the minimap",
    description:
      "Show or hide the strip beside the listing that maps the section of the selected row (project only)",
    available: needsProject,
    run: () => toggleMinimap(),
  },
  {
    action: "next-function",
    match: [{ key: "]" }],
    title: "Next function start",
    description: "Select the next function start in the listing",
    available: needsRow,
    run: () => stepFunction(1),
  },
  {
    action: "previous-function",
    match: [{ key: "[" }],
    title: "Previous function start",
    description: "Select the previous function start in the listing",
    available: needsRow,
    run: () => stepFunction(-1),
  },
  {
    action: "bookmark",
    match: [{ key: " " }],
    title: "Bookmark the selected row",
    description: "Add or remove a bookmark on the selected row",
    available: needsRow,
    run: () => toggleSelectedBookmark(),
  },
  {
    action: "references",
    match: [{ key: "x" }],
    title: "List the references to the row",
    description: "List the references to the selected row (project only)",
    available: (ctx) => needsProject(ctx) ?? needsRow(ctx),
    run: () => openXrefs(),
  },
  {
    action: "find-bytes",
    match: [{ key: "b" }],
    title: "Find bytes in the image",
    description:
      "Show or hide the byte search: a hex pattern with ?? for any byte; in the list, Enter goes to a match",
    available: needsImage,
    run: () => toggleFindBytes(),
  },
  {
    action: "find-instructions",
    match: [{ key: "a" }],
    title: "Find instructions in the image",
    description:
      "Show or hide the instruction search: a mnemonic and operands as the listing shows them, with * for any text (ret, bl 0x1000004*, mrs * tpidr_el0); in the list, Enter goes to a match and n and p step through them",
    available: needsImage,
    run: () => toggleFindInstructions(),
  },
  {
    action: "strings",
    match: [{ key: "s" }],
    title: "Show or hide the strings",
    description:
      "Show or hide the strings of the project (project only); in the list, Enter goes to a string and x lists its uses",
    available: needsProject,
    run: () => toggleStrings(),
  },
  {
    action: "calls",
    match: [{ key: "k" }],
    title: "Show or hide callers and callees",
    description:
      "Show or hide the callers and callees of the function of the selected row (project only); in the list, → opens a row, Enter goes to a function and Shift+Enter to its first call",
    available: needsProject,
    run: () => toggleCalls(),
  },
  {
    action: "next-reference",
    match: [{ key: "." }],
    title: "Next reference",
    description: "Go to the next reference of the list",
    available: needsReferences,
    run: () => stepXref(1),
  },
  {
    action: "previous-reference",
    match: [{ key: "," }],
    title: "Previous reference",
    description: "Go to the previous reference of the list",
    available: needsReferences,
    run: () => stepXref(-1),
  },
  {
    action: "rename",
    match: [{ key: "n" }],
    title: "Rename the function",
    description: "Rename the function of the selected row (project only)",
    available: needsFunction,
    run: () => openNote("rename"),
  },
  {
    action: "comment",
    match: [{ key: ";" }],
    title: "Comment on the function",
    description: "Comment on the function of the selected row (project only)",
    available: needsFunction,
    run: () => openNote("comment"),
  },
  {
    action: "undo-note",
    match: [{ key: "u" }],
    title: "Undo the last rename or comment",
    description: "Undo the newest rename, comment or tag (also Ctrl+Z or Cmd+Z)",
    available: needsProject,
    run: () => undoNote(),
  },
  {
    action: "filter",
    match: [{ key: "/" }],
    title: "Filter the listing",
    description: "Go to the filter of the listing",
    available: anyTime,
    run: () => {
      elements.filterInput.focus();
      elements.filterInput.select();
    },
  },
  {
    action: "copy-address",
    match: [{ key: "c" }, { key: "a" }],
    title: "Copy the address",
    description: "Copy the address of the selected row",
    available: needsRow,
    run: () => copySelected("address"),
  },
  {
    action: "copy-instruction",
    match: [{ key: "c" }, { key: "i" }],
    title: "Copy the instruction",
    description: "Copy the instruction text",
    available: needsRow,
    run: () => copySelected("instruction"),
  },
  {
    action: "copy-row",
    match: [{ key: "c" }, { key: "r" }],
    title: "Copy the row",
    description: "Copy the whole row",
    available: needsRow,
    run: () => copySelected("row"),
  },
  {
    action: "copy-bytes",
    match: [{ key: "c" }, { key: "b" }],
    title: "Copy the bytes",
    description: "Copy the bytes of the instruction",
    available: needsRow,
    run: () => copySelected("bytes"),
  },
  {
    action: "copy-c-array",
    match: [{ key: "c" }, { key: "c" }],
    title: "Copy the bytes as a C array",
    description: "Copy the bytes as a C array",
    available: needsRow,
    run: () => copySelected("c-array"),
  },
  {
    action: "copy-permalink",
    match: [{ key: "c" }, { key: "p" }],
    title: "Copy a link to the row",
    description: "Copy a link to the selected row",
    available: needsRow,
    run: () => copySelected("permalink"),
  },
  {
    action: "copy-function-listing",
    match: [{ key: "c" }, { key: "f" }],
    title: "Copy the function as text",
    description: "Copy the listing of the function of the selected row as text",
    available: needsRow,
    run: () => exportListing("copy-text"),
  },
  {
    action: "export-function-listing",
    match: [{ key: "c" }, { key: "e" }],
    title: "Export function listing...",
    description: "Export the listing of the function: copy as text, copy as Markdown or download",
    available: needsRow,
    run: () => showExportMenu(),
  },
  {
    action: "graph",
    match: [{ key: "f" }],
    title: "Show the graph of the function",
    description:
      "Show the control-flow graph of the function of the selected row; in the graph, the arrows follow the edges, Enter goes to the block in the listing, + - 0 zoom and Esc closes it",
    available: needsRow,
    run: () => openGraph(),
  },
  {
    action: "functions",
    match: [{ key: "l" }],
    title: "Show or hide the function list",
    description:
      "Show or hide the functions of the project (project only); in the list, the arrows, Page keys, Home and End move over all of them, Enter goes to a function and / filters by name",
    available: needsProject,
    run: () => toggleFunctions(),
  },
  {
    action: "imports",
    match: [{ key: "i" }],
    title: "Show or hide the imports",
    description:
      "Show or hide the imports of the image; in the list, the arrows, Page keys, Home and End move over all of them, / filters by name, Enter lists the references to an import (project) or goes to its address, and Shift+Enter goes to its address",
    available: needsImage,
    run: () => toggleImports(),
  },
  {
    action: "sections",
    match: [{ key: "e" }],
    title: "Show or hide the sections",
    description:
      "Show or hide the sections of the image with their flags, sizes and entropy (above 7.2 bits per byte: likely compressed or encrypted); Enter or a click on a row goes to the start of the section, and the arrows move between rows",
    available: needsImage,
    run: () => toggleSections(),
  },
  {
    action: "call-path",
    match: [{ key: "p" }],
    title: "Show or hide the call path",
    description:
      "Show or hide the shortest call paths from a function, or from any entry point, to the function of the selected row, or to one you name; the reverse option finds who reaches it from anywhere (direct calls only); Enter or a click on a function or a call goes there",
    available: needsImage,
    run: () => toggleCallPath(),
  },
  {
    action: "annotations",
    match: [{ key: "t" }],
    title: "Show or hide the annotations",
    description:
      "Show or hide the renames and comments of the project (project only); the box filters by text or name; in the list, the arrows move over the rows, Enter or a click goes to the address, Delete removes a note (Ctrl+Z or Cmd+Z writes it again, one for each press; once they are back a press is held, not an undo), and the buttons export the list as Markdown or JSON",
    available: needsImage,
    run: () => toggleAnnotations(),
  },
  {
    action: "overview",
    match: [{ key: "o" }],
    title: "Show or hide the image overview",
    description:
      "Show or hide the facts about the image: format, architecture, file type, entry point, build id, libraries, run paths, interpreter, whether it is stripped, counts, signature and minimum OS; Enter or a click on the entry point goes there",
    available: needsImage,
    run: () => toggleOverview(),
  },
];

const KEY_NAMES = { ArrowLeft: "←", ArrowRight: "→", Escape: "Esc", " ": "Space" };

// The keys of a shortcut as the list shows them.
function shortcutKeys(shortcut) {
  return shortcut.match.flatMap((step) => [
    ...(step.alt ? ["Alt"] : []),
    KEY_NAMES[step.key] ?? step.key,
  ]);
}

// What a key press starts. `prefix` is the first key of a two-key shortcut
// that was pressed just before, or null; the result carries the prefix to
// keep for the next press. `modal` is true while the shortcut list is open:
// then only the keys that close it act.
function shortcutAction(
  pressed,
  {
    alt = false,
    ctrl = false,
    meta = false,
    typing = false,
    repeat = false,
    modal = false,
    prefix = null,
  } = {},
) {
  const none = { action: null, prefix: null };
  // Caps Lock or Shift does not change which letter key was pressed.
  const key = /^[A-Z]$/.test(pressed) ? pressed.toLowerCase() : pressed;
  const always = SHORTCUTS.find((shortcut) => shortcut.always && shortcut.match[0].key === key);
  if (always) {
    return { action: always.action, prefix: null };
  }
  if (repeat) {
    // A held key is one press; the awaited second key is still awaited.
    return { action: null, prefix };
  }
  if (ctrl || meta || typing) {
    return none;
  }
  for (const shortcut of SHORTCUTS) {
    if (modal && shortcut.action !== "help") {
      continue;
    }
    const [first, second] = shortcut.match;
    if (second) {
      if (prefix === first.key && !alt && key === second.key) {
        return { action: shortcut.action, prefix: null };
      }
    } else if (prefix === null && key === first.key && Boolean(first.alt) === alt) {
      return { action: shortcut.action, prefix: null };
    }
  }
  const startsPair = SHORTCUTS.some(
    (shortcut) => shortcut.match.length === 2 && shortcut.match[0].key === key,
  );
  if (!modal && prefix === null && !alt && startsPair) {
    return { action: null, prefix: key };
  }
  return none;
}

// The help list: the rows of the table of commands, which the palette reads
// too, then the chord of the palette itself, which is not in that table.
function renderShortcutOverlay() {
  const row = (keys, description) => `
      <div class="shortcut-row">
        <dt>${keys.map((key) => `<kbd>${escapeHtml(key)}</kbd>`).join(" ")}</dt>
        <dd>${escapeHtml(description)}</dd>
      </div>`;
  const rows =
    SHORTCUTS.map((shortcut) => row(shortcutKeys(shortcut), shortcut.description)).join("") +
    row(PALETTE_KEY_NAMES, PALETTE_KEY_TEXT);
  return `
    <div class="shortcut-panel">
      <h2>Keyboard shortcuts</h2>
      <dl>${rows}</dl>
      <p class="shortcut-hint">Shortcuts do not act while a text field has the focus.</p>
    </div>`;
}

const COPY_KINDS = ["address", "instruction", "row", "bytes", "c-array", "permalink"];
const COPY_LABELS = {
  address: "address",
  instruction: "instruction",
  row: "row",
  bytes: "bytes",
  "c-array": "C array",
  permalink: "link",
};

// The opcode word of a row as the page shows it. Only arm64 code has one:
// an x86_64 instruction is 1 to 15 bytes and the server sends 0 for it,
// so there the text is empty. The hex pane has the bytes of either.
function opcodeText(instruction, architecture) {
  return architecture === "x86_64" ? "" : formatAddress(instruction?.opcode);
}

// The text to copy for a row, or null when the row has nothing of that
// kind. `bytes` are the instruction's bytes as two-digit hex strings;
// `architecture` is the image's.
function copyText(kind, instruction, { bytes = null, permalink = "", architecture = null } = {}) {
  if (instruction === null || typeof instruction !== "object") {
    return null;
  }
  const address = formatAddress(instruction.address);
  if (address === "n/a") {
    return null;
  }
  const rendered = typeof instruction.rendered === "string" ? instruction.rendered : "";
  const haveBytes =
    Array.isArray(bytes) &&
    bytes.length > 0 &&
    bytes.every((byte) => typeof byte === "string" && /^[0-9a-f]{2}$/.test(byte));
  switch (kind) {
    case "address":
      return address;
    case "instruction":
      return rendered === "" ? null : rendered;
    case "row":
      return [address, opcodeText(instruction, architecture), rendered]
        .filter((part) => part !== "")
        .join("  ");
    case "bytes":
      return haveBytes ? bytes.join(" ") : null;
    case "c-array":
      return haveBytes ? `{ ${bytes.map((byte) => `0x${byte}`).join(", ")} }` : null;
    case "permalink":
      return typeof permalink === "string" && permalink !== "" ? permalink : null;
    default:
      return null;
  }
}

// --- Export of a function's listing (#510).

// The most instructions an export holds. A function above it is refused: the
// text would be a very large string in the page.
const LISTING_LIMIT = 20000;
// How many instructions one request of the export asks for (the server's
// own bound for one answer).
const LISTING_PAGE = 4096;

// Text as a line of the export shows it: the page's escapes for control and
// invisible characters, so that a name or comment of the binary or of the
// user never writes a raw control byte.
function listingText(value) {
  return stringDisplay(String(value ?? "")) ?? "";
}

// The name of the downloaded file: `<file>-<function>.s`, anything outside
// letters, digits, dot, dash and underscore written as an underscore.
function listingFileName(file, name) {
  const safe = (value) =>
    String(value ?? "")
      .replace(/[^A-Za-z0-9._-]/g, "_")
      .replace(/^\.+/, "")
      .slice(0, 50);
  const parts = [safe(file), safe(name)].filter((part) => part !== "");
  return `${parts.length === 0 ? "listing" : parts.join("-")}.s`;
}

// The lines the listing shows above a row: its names with a colon, the
// names a rename replaced, the comments (one line each) and the tags.
function listingLabelLines(row, notes, functionStarts) {
  const address = formatAddress(row?.address);
  const lines = labelLines(
    row?.labels,
    notes instanceof Map ? notes.get(address) : undefined,
    functionStarts instanceof Set && functionStarts.has(address),
    address,
  );
  if (lines === null) {
    return [];
  }
  const out = lines.names.map((name) => `${listingText(name)}:`);
  for (const name of lines.replaced) {
    out.push(`; was: ${listingText(name)}`);
  }
  for (const comment of lines.comments) {
    for (const line of String(comment).split(/\r\n|\n|\r/)) {
      out.push(`; ${listingText(line)}`.trimEnd());
    }
  }
  for (const tag of lines.tags) {
    out.push(`; tag: ${listingText(tag)}`);
  }
  return out;
}

function listingTooLarge(name) {
  return `${name} has more than ${LISTING_LIMIT.toLocaleString("en-US")} instructions: too many to export as text. Nothing was built.`;
}

// The text of a function's listing: a header, then for each row the names
// and comments above it and one line of address, bytes and instruction text,
// the columns aligned. `rows` are the rows of the disassembly route;
// `notes` (a Map by address) and `functionStarts` (a Set of addresses) are
// the project's, or null. `format` "markdown" wraps the text in a fenced
// block that no backtick inside can close. Answers `{ ok: true, text, count }`
// or `{ ok: false, message }`, the latter when there is nothing to export or
// more than LISTING_LIMIT instructions.
function formatListing({
  file = "",
  architecture = "",
  name = "",
  rows = null,
  notes = null,
  functionStarts = null,
  format = "text",
} = {}) {
  const shownName = listingText(name) || "the selected range";
  if (!Array.isArray(rows) || rows.length === 0) {
    return { ok: false, message: `There are no instructions to export for ${shownName}.` };
  }
  if (rows.length > LISTING_LIMIT) {
    return { ok: false, message: listingTooLarge(shownName) };
  }
  const bytesOf = (row) =>
    typeof row?.bytes === "string" && /^[0-9a-fA-F]+$/.test(row.bytes) ? row.bytes.toLowerCase() : "";
  const addresses = rows.map((row) => formatAddress(row?.address));
  const addressWidth = Math.max(...addresses.map((address) => address.length));
  const anyBytes = rows.some((row) => bytesOf(row) !== "");
  const bytesWidth = Math.max(2, ...rows.map((row) => bytesOf(row).length));
  const lines = [
    `; file: ${listingText(file)}`,
    `; architecture: ${listingText(architecture)}`,
    `; function: ${listingText(name || shownName)} (${rows.length} instruction${rows.length === 1 ? "" : "s"})`,
    "",
  ];
  rows.forEach((row, at) => {
    lines.push(...listingLabelLines(row, notes, functionStarts));
    const columns = [addresses[at].padEnd(addressWidth)];
    if (anyBytes) {
      columns.push((bytesOf(row) || "--").padEnd(bytesWidth));
    }
    columns.push(listingText(row?.rendered));
    lines.push(columns.join("  ").trimEnd());
  });
  if (format === "markdown") {
    const longest = Math.max(0, ...(lines.join("\n").match(/`+/g) ?? []).map((run) => run.length));
    const fence = "`".repeat(Math.max(3, longest + 1));
    return { ok: true, count: rows.length, text: [`${fence}asm`, ...lines, fence].join("\n") };
  }
  return { ok: true, count: rows.length, text: `${lines.join("\n")}\n` };
}

// Where the function that holds row `index` starts and, as far as the page
// knows, ends: `{ name, start, end }` with `end` null when nothing the page
// has marks it. In a project the next function ends it; else the next row
// that has a label; the end of the section ends it in any case. Null when the row is in no function.
function listingExtent(instructions, index, sections, functions, notes) {
  const where = whereAmI(instructions, index, sections, functions, notes);
  if (where === null || where.start === null) {
    return null;
  }
  const start = BigInt(where.start);
  let end = null;
  // Set when `end` is only the end of the section, a bound, not a place the
  // page knows the function to end: a label further on still ends it.
  let capOnly = false;
  if (Array.isArray(functions)) {
    const next = functions.find((entry) => BigInt(entry.address) > start);
    end = next === undefined ? null : next.address;
  } else {
    const next = instructions.find((row, at) => {
      const address = addressBigInt(formatAddress(row?.address));
      return at > index && address !== null && address > start && rowHasLabel(row);
    });
    end = next === undefined ? null : formatAddress(next.address);
  }
  // The section ends it, if nothing earlier does: after it come stubs or data.
  const holder = (Array.isArray(sections) ? sections : []).find((section) => {
    const from = addressBigInt(formatAddress(section?.address));
    const size = addressBigInt(formatAddress(section?.size));
    return from !== null && size !== null && start >= from && start < from + size;
  });
  if (holder) {
    const sectionEnd =
      addressBigInt(formatAddress(holder.address)) + addressBigInt(formatAddress(holder.size));
    if (end === null || sectionEnd < BigInt(end)) {
      end = `0x${sectionEnd.toString(16)}`;
      capOnly = !Array.isArray(functions);
    }
  }
  return { name: where.name, start: where.start, end, capOnly };
}

function rowHasLabel(row) {
  return Array.isArray(row?.labels) && row.labels.some((label) => typeof label === "string" && label !== "");
}

// The rows of `rows` from the one at `start` up to, not including, `end`;
// with no end, or an end that is only a cap (`capOnly`), up to the next row
// that has a label after the first.
function trimListing(rows, start, end, capOnly = false) {
  if (!Array.isArray(rows)) {
    return [];
  }
  const from = addressBigInt(start);
  const to = end === null || end === undefined ? null : addressBigInt(end);
  const out = [];
  for (const row of rows) {
    const address = addressBigInt(formatAddress(row?.address));
    if (address === null || (from !== null && address < from)) {
      continue;
    }
    if (to !== null && address >= to) {
      break;
    }
    if ((to === null || capOnly) && out.length > 0 && rowHasLabel(row)) {
      break;
    }
    out.push(row);
  }
  return out;
}

// A hex route answer with its `rows` of 16 bytes: {address, hex, ascii}.
// The server sends the bytes once, in base64 (`data`), from `address`; the
// rows are built here. An answer that has rows already passes through. A
// damaged answer gets no rows.
function expandHex(payload) {
  if (!payload || typeof payload !== "object" || typeof payload.data !== "string") {
    return payload;
  }
  const rows = [];
  const start = addressBigInt(payload.address);
  let binary = null;
  try {
    binary = start === null ? null : atob(payload.data);
  } catch (error) {
    binary = null;
  }
  if (binary !== null) {
    for (let offset = 0; offset < binary.length; offset += 16) {
      const hex = [];
      let ascii = "";
      for (const char of binary.slice(offset, offset + 16)) {
        const byte = char.charCodeAt(0);
        hex.push(byte.toString(16).padStart(2, "0"));
        ascii += byte >= 0x20 && byte <= 0x7e ? char : ".";
      }
      rows.push({ address: `0x${(start + BigInt(offset)).toString(16)}`, hex, ascii });
    }
  }
  return { ...payload, rows };
}

// The first `size` bytes of a hex route answer, or null if it has fewer.
function bytesFromHexRows(payload, size) {
  if (!Number.isInteger(size) || size <= 0 || !Array.isArray(payload?.rows)) {
    return null;
  }
  const bytes = payload.rows.flatMap((row) => (Array.isArray(row?.hex) ? row.hex : []));
  return bytes.length >= size ? bytes.slice(0, size) : null;
}


// Keys whose numeric value is an address. Other integers are counts, sizes
// or signed values and stay decimal. Exact strings from the server ("0x..."
// for a 64-bit value) pass through as they are.
function isAddressKey(key) {
  return (
    typeof key === "string" &&
    (key === "address" ||
      key === "target" ||
      key === "table_base" ||
      key === "base" ||
      key === "target_stub" ||
      key === "pointer" ||
      key.endsWith("_address") ||
      key.endsWith("_pointer"))
  );
}

function formatValue(value, key) {
  if (value === null || value === undefined) {
    return "null";
  }

  if (typeof value === "number") {
    return Number.isInteger(value) && value >= 0 && isAddressKey(key)
      ? formatAddress(value)
      : String(value);
  }

  if (typeof value === "boolean") {
    return value ? "true" : "false";
  }

  if (Array.isArray(value)) {
    return `[${value.map((item) => formatValue(item, key)).join(", ")}]`;
  }

  if (typeof value === "object") {
    return JSON.stringify(value);
  }

  return String(value);
}

function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function installUploadHandlers() {
  elements.fileInput.addEventListener("change", async (event) => {
    const [file] = event.target.files || [];
    // Forget the choice, so that choosing the same file again fires `change`.
    event.target.value = "";
    if (file) {
      await loadImage(file);
    }
  });

  ["dragenter", "dragover"].forEach((eventName) => {
    elements.dropzone.addEventListener(eventName, (event) => {
      event.preventDefault();
      elements.dropzone.classList.add("drag-over");
    });
  });

  ["dragleave", "drop"].forEach((eventName) => {
    elements.dropzone.addEventListener(eventName, (event) => {
      event.preventDefault();
      elements.dropzone.classList.remove("drag-over");
    });
  });

  elements.dropzone.addEventListener("drop", async (event) => {
    const [file] = event.dataTransfer?.files || [];
    if (file) {
      await loadImage(file);
    }
  });
}

function installOpenPathHandlers() {
  elements.openPathForm.addEventListener("submit", (event) => {
    event.preventDefault();
    openByPath(elements.openPathInput.value);
  });
  // An error stays until the text it is about changes.
  elements.openPathInput.addEventListener("input", () => showOpenError(""));
}

function installEventHandlers() {
  installUploadHandlers();
  installOpenPathHandlers();
  document.querySelectorAll('input[name="target-kind"]').forEach((input) => {
    input.addEventListener("change", updateTargetControls);
  });
  elements.runButton.addEventListener("click", (event) => {
    const action = runClickAction(
      elements.body.dataset.phase,
      event.detail,
      state.lastRunClickCount,
    );
    if (action === "ignore") {
      return;
    }
    state.lastRunClickCount = event.detail;
    if (action === "cancel") {
      requests.cancel();
    } else {
      runDisasm();
    }
  });
  elements.runButton.addEventListener("keydown", (event) => {
    if (isKeyRepeatActivation(event.key, event.repeat)) {
      event.preventDefault();
    }
  });
  document.addEventListener("keydown", (event) => {
    // The palette takes every key while it is open; its handler in the
    // capture phase has dealt with the chord and with Escape.
    if (paletteOpen()) {
      return;
    }
    const modal =
      !elements.shortcutOverlay.hidden ||
      !elements.gotoOverlay.hidden ||
      !elements.noteOverlay.hidden ||
      graphOpen();
    // The graph view takes its own keys; the others go on below as in any
    // dialog: only `?` and Escape act. A key that a field of the page has
    // taken already (Enter in the palette, which then opens this view) is
    // not the view's.
    if (graphOpen() && graphOnTop() && !event.defaultPrevented && handleGraphKey(event)) {
      return;
    }
    const { action, prefix } = shortcutAction(event.key, {
      alt: event.altKey,
      ctrl: event.ctrlKey,
      meta: event.metaKey,
      typing: isTextEntry(event.target),
      repeat: event.repeat,
      modal,
      prefix: state.keyPrefix,
    });
    // The undo of the platform, when no text field would take it.
    if (
      event.ctrlKey !== event.metaKey &&
      !event.altKey &&
      !event.shiftKey &&
      !event.repeat &&
      event.key.toLowerCase() === "z" &&
      !isTextEntry(event.target) &&
      !modal &&
      projectShown()
    ) {
      event.preventDefault();
      // The notes the annotations panel deleted come back first, one for
      // each press; a restore is not undone by the next press.
      restoreAnnotation().then((restored) => {
        if (!restored) {
          undoNote();
        }
      });
      return;
    }
    state.keyPrefix = prefix;
    // Space on a button, a link or a checkbox presses it, and without a
    // listing it scrolls the page as usual.
    const spaceIsOurs =
      event.key === " " &&
      Boolean(state.imageId) &&
      !(
        event.target instanceof Element &&
        event.target.closest(SPACE_KEEPERS)
      );
    if (
      spaceHeld(event.key, {
        repeat: event.repeat,
        typing: isTextEntry(event.target),
        modal,
        modified: event.ctrlKey || event.metaKey || event.altKey,
      }) &&
      spaceIsOurs
    ) {
      // A held Space is one toggle; it must not scroll the marked row away.
      event.preventDefault();
      return;
    }
    if (action === null || (action === "bookmark" && !spaceIsOurs)) {
      return;
    }
    if (action !== "cancel") {
      event.preventDefault();
    }
    runShortcut(action);
  });
  for (const input of [
    elements.annotationsToggle,
    elements.valueFlowToggle,
    elements.analysisToggle,
    elements.limitInput,
  ]) {
    input.addEventListener("change", () => {
      saveSettings(pageStorage("localStorage"), currentSettings());
    });
  }
  elements.shortcutOverlay.addEventListener("click", (event) => {
    if (event.target === elements.shortcutOverlay) {
      elements.shortcutOverlay.hidden = true;
    }
  });
  for (const kind of COPY_KINDS) {
    const item = document.createElement("button");
    item.type = "button";
    item.className = "copy-menu-item";
    item.setAttribute("role", "menuitem");
    item.textContent = `Copy ${COPY_LABELS[kind]}`;
    item.addEventListener("click", () => {
      elements.copyMenu.hidden = true;
      copySelected(kind);
    });
    elements.copyMenu.append(item);
  }
  document.addEventListener("click", (event) => {
    if (!elements.copyMenu.hidden && !elements.copyMenu.contains(event.target)) {
      elements.copyMenu.hidden = true;
    }
  });
  for (const [mode, label] of EXPORT_MODES) {
    const item = document.createElement("button");
    item.type = "button";
    item.className = "copy-menu-item";
    item.setAttribute("role", "menuitem");
    item.textContent = label;
    item.addEventListener("click", () => {
      elements.exportMenu.hidden = true;
      exportListing(mode);
    });
    elements.exportMenu.append(item);
  }
  document.addEventListener("click", (event) => {
    if (!elements.exportMenu.hidden && !elements.exportMenu.contains(event.target)) {
      elements.exportMenu.hidden = true;
    }
  });
  suggest.symbol = createSuggestBox({
    input: elements.symbolInput,
    box: elements.symbolSuggest,
    list: elements.symbolSuggestions,
    count: elements.symbolCount,
  });
  elements.symbolInput.addEventListener("input", () => suggest.symbol.type());
  installSettingsHandlers();
  installFilterHandlers();
  installPreviewHandlers();
  installGotoHandlers();
  installNoteHandlers();
  installXrefHandlers();
  installStringsHandlers();
  installFindBytesHandlers();
  installFindInstructionsHandlers();
  installFunctionsHandlers();
  installImportsHandlers();
  installSectionsHandlers();
  installAnnotationsHandlers();
  installOverviewHandlers();
  installCallPathHandlers();
  installCallsHandlers();
  installPaletteHandlers();
  elements.hexButton.addEventListener("click", toggleHex);
  installPseudocodeHandlers();
  installMinimapHandlers();
  installGraphHandlers();
}

// The elements that take Space themselves: on them it presses, selects or
// types, and never toggles the bookmark of the listing's row.
const SPACE_KEEPERS =
  "button, a, input, select, summary, [role='button'], [role='listbox'], [role='tree'], [role='slider']";

// `window.localStorage` and `window.sessionStorage` can throw on access.
function pageStorage(name) {
  try {
    return window[name];
  } catch (error) {
    return null;
  }
}

// A field in which a key press is text, not a shortcut.
function isTextEntry(target) {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable || target.tagName === "TEXTAREA" || target.tagName === "SELECT") {
    return true;
  }
  return (
    target.tagName === "INPUT" && !["checkbox", "radio", "button", "file"].includes(target.type)
  );
}

function selectInstruction(index) {
  // A row of the listing drawn now is the place asked for last: a decode
  // still on its way (an earlier jump) must not replace the listing and
  // the cursor afterwards. It ends without a banner; nothing was cancelled
  // by the reader.
  requests.drop("decoding");
  state.selectedInstructionIndex = index;
  renderDisasm();
  renderInspector();
  syncWorkbenchState();
}

function currentSettings() {
  return {
    annotations: elements.annotationsToggle.checked,
    valueFlow: elements.valueFlowToggle.checked,
    analysis: elements.analysisToggle.checked,
    limit: elements.limitInput.value.trim(),
    ...state.view,
  };
}

function applySettings(settings) {
  elements.annotationsToggle.checked = settings.annotations;
  elements.valueFlowToggle.checked = settings.valueFlow;
  elements.analysisToggle.checked = settings.analysis;
  elements.limitInput.value = settings.limit;
  state.view = {
    addressMode: settings.addressMode,
    theme: settings.theme,
    fontSize: settings.fontSize,
    density: settings.density,
    hex: settings.hex,
    pseudocode: settings.pseudocode,
    minimap: settings.minimap,
  };
  elements.themeSelect.value = settings.theme;
  elements.fontSizeSelect.value = String(settings.fontSize);
  elements.densitySelect.value = settings.density;
  elements.addressModeSelect.value = settings.addressMode;
  showAppearance();
}

function prefersLight() {
  return window.matchMedia?.("(prefers-color-scheme: light)").matches ?? false;
}

function showAppearance() {
  applyAppearance(state.view, {
    root: document.documentElement,
    body: document.body,
    prefersLight: prefersLight(),
  });
}

function closeSettings() {
  elements.settingsPopover.hidden = true;
  elements.settingsButton.setAttribute("aria-expanded", "false");
}

function toggleSettings() {
  const open = elements.settingsPopover.hidden;
  elements.settingsPopover.hidden = !open;
  elements.settingsButton.setAttribute("aria-expanded", String(open));
  if (open) {
    elements.themeSelect.focus();
  }
}

function installSettingsHandlers() {
  for (const size of FONT_SIZES) {
    const option = document.createElement("option");
    option.value = String(size);
    option.textContent = `${size} px`;
    elements.fontSizeSelect.append(option);
  }
  elements.settingsButton.addEventListener("click", toggleSettings);
  const choices = [
    [elements.themeSelect, "theme", String],
    [elements.fontSizeSelect, "fontSize", Number],
    [elements.densitySelect, "density", String],
    [elements.addressModeSelect, "addressMode", String],
  ];
  for (const [select, key, read] of choices) {
    select.addEventListener("change", () => {
      state.view = { ...state.view, [key]: read(select.value) };
      showAppearance();
      saveSettings(pageStorage("localStorage"), currentSettings());
      renderDisasm();
      renderInspector();
    });
  }
  window.matchMedia?.("(prefers-color-scheme: light)").addEventListener?.("change", showAppearance);
  document.addEventListener("click", (event) => {
    if (
      !elements.settingsPopover.hidden &&
      !elements.settingsPopover.contains(event.target) &&
      !elements.settingsButton.contains(event.target)
    ) {
      closeSettings();
    }
  });
}

// --- The filter of the listing and its saved filters.

function renderSavedFilters(selected = "") {
  const first = document.createElement("option");
  first.value = "";
  first.textContent = state.savedFilters.length ? "Saved filters" : "None saved";
  elements.filterSaved.replaceChildren(
    first,
    ...state.savedFilters.map((saved) => {
      const option = document.createElement("option");
      option.value = saved.name;
      option.textContent = saved.name;
      return option;
    }),
  );
  elements.filterSaved.value = state.savedFilters.some((saved) => saved.name === selected)
    ? selected
    : "";
  elements.filterSaved.disabled = state.savedFilters.length === 0;
  elements.filterRemove.hidden = elements.filterSaved.value === "";
}

function setFilter(query) {
  state.filter = query;
  if (elements.filterInput.value !== query) {
    elements.filterInput.value = query;
  }
  renderDisasm();
  renderInspector();
  syncWorkbenchState();
}

function installFilterHandlers() {
  state.savedFilters = loadFilters(pageStorage("localStorage"));
  renderSavedFilters();
  elements.filterInput.addEventListener("input", () => {
    if (elements.filterSaved.value !== "") {
      // The text is no longer the recalled filter: a save must not replace it.
      elements.filterName.value = "";
      renderSavedFilters();
    }
    setFilter(elements.filterInput.value);
  });
  elements.filterSaved.addEventListener("change", () => {
    const saved = state.savedFilters.find((entry) => entry.name === elements.filterSaved.value);
    elements.filterRemove.hidden = !saved;
    if (saved) {
      elements.filterName.value = saved.name;
      setFilter(saved.query);
    }
  });
  const save = () => {
    // Without a name the filter is saved under its own text.
    const name = elements.filterName.value.trim() || state.filter.trim();
    const next = saveFilter(state.savedFilters, name, state.filter);
    if (next === state.savedFilters) {
      elements.filterInput.focus();
      return;
    }
    state.savedFilters = next;
    storeFilters(pageStorage("localStorage"), next);
    renderSavedFilters(name);
  };
  elements.filterSave.addEventListener("click", save);
  elements.filterName.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      save();
    }
  });
  elements.filterRemove.addEventListener("click", () => {
    state.savedFilters = removeFilter(state.savedFilters, elements.filterSaved.value);
    storeFilters(pageStorage("localStorage"), state.savedFilters);
    elements.filterName.value = "";
    renderSavedFilters();
  });
}

// --- The go-to box.

// `ticket` names the newest thing the user did in the box. An answer that
// comes back for an older ticket is dropped.
const gotoBox = { ticket: 0, opener: null };

function openGoto() {
  gotoBox.ticket += 1;
  if (elements.gotoOverlay.hidden) {
    gotoBox.opener = document.activeElement;
  }
  elements.gotoOverlay.hidden = false;
  elements.gotoMessage.textContent = "";
  elements.gotoInput.focus();
  elements.gotoInput.select();
}

function closeGoto() {
  gotoBox.ticket += 1;
  if (elements.gotoOverlay.hidden) {
    return;
  }
  elements.gotoOverlay.hidden = true;
  suggest.goto?.clear();
  // The focus goes back to where it was, not to a field that no longer shows.
  elements.gotoInput.blur();
  const opener = gotoBox.opener;
  gotoBox.opener = null;
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus();
  }
}

// Where `name` starts, from a decode of its first row. Null if the file has
// no such symbol or the server cannot be asked.
async function symbolStart(name) {
  try {
    const response = await apiFetch(`/api/images/${state.imageId}/disasm`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        target: { kind: "symbol", value: name },
        window: { limit: "1" },
        options: { includeAnnotations: false, includeValueFlow: false, includeAnalysis: false },
      }),
    });
    if (!response.ok) {
      return null;
    }
    const payload = await response.json();
    return normalAddress(payload?.start_address ?? payload?.instructions?.[0]?.address);
  } catch (error) {
    return null;
  }
}

async function submitGoto() {
  const say = (message) => {
    elements.gotoMessage.textContent = message;
  };
  if (!state.imageId) {
    say("Load a binary first.");
    return;
  }
  const place = parseGoto(elements.gotoInput.value, state.sections);
  if (place.kind === "error") {
    say(place.message);
    return;
  }
  if (place.kind === "address") {
    closeGoto();
    await jumpToAddress(place.address);
    return;
  }
  say("Looking up the symbol.");
  gotoBox.ticket += 1;
  const ticket = gotoBox.ticket;
  const imageId = state.imageId;
  const start = await symbolStart(place.name);
  if (ticket !== gotoBox.ticket || imageId !== state.imageId) {
    // The user typed, asked again, closed the box or loaded another file
    // while the answer came.
    return;
  }
  if (start === null) {
    say(`No symbol ${place.name} could be decoded in this file.`);
    return;
  }
  const address = gotoSymbolAddress(start, place.offset);
  if (address === null) {
    say(`${place.name}+${place.offset} does not fit in 64 bits.`);
    return;
  }
  closeGoto();
  if (place.offset !== "0x0") {
    await jumpToAddress(address);
    return;
  }
  await decodeSymbol(place.name);
}

// Decodes the symbol `name` itself, by name, so that the listing is titled so.
function decodeSymbol(name) {
  document.querySelector('input[name="target-kind"][value="symbol"]').checked = true;
  updateTargetControls();
  elements.symbolInput.value = name;
  elements.fromInput.value = "";
  elements.toInput.value = "";
  return runDisasm();
}

// --- Where the selected row is.

// The function of the row at `index`, the offset into it and the section:
// `{ name, start, offset, section }`, each null when not known. `functions`
// is the project's function list, or null without a project: then the
// function is the nearest label at or above the row. Null for no row.
function whereAmI(instructions, index, sections, functions, notes) {
  if (
    !Array.isArray(instructions) ||
    !Number.isInteger(index) ||
    index < 0 ||
    index >= instructions.length
  ) {
    return null;
  }
  const row = normalAddress(formatAddress(instructions[index]?.address));
  if (row === null) {
    return null;
  }
  const at = BigInt(row);
  const holder = (Array.isArray(sections) ? sections : []).find((section) => {
    const start = addressBigInt(formatAddress(section?.address));
    const size = addressBigInt(formatAddress(section?.size));
    return start !== null && size !== null && at >= start && at < start + size;
  });
  const section = holder && typeof holder.name === "string" ? holder.name : null;
  const target = Array.isArray(functions)
    ? noteTarget(instructions, index, notes, functions)
    : pseudocodeTarget(instructions, index);
  const start = target === null ? null : normalAddress(target.address);
  // A function that starts in another section does not hold the row: the
  // row is past its end, in stubs or data.
  const inSection = (address) => {
    const from = addressBigInt(formatAddress(holder.address));
    return address >= from && address < from + addressBigInt(formatAddress(holder.size));
  };
  if (start === null || BigInt(start) > at || (holder && !inSection(BigInt(start)))) {
    return { name: null, start: null, offset: null, section };
  }
  return { name: target.name, start, offset: `0x${(at - BigInt(start)).toString(16)}`, section };
}

// The line of the header: "_main+0x24 · __TEXT:__text".
function whereText(where) {
  if (!where) {
    return "";
  }
  const place =
    where.name === null ? "" : where.offset === "0x0" ? where.name : `${where.name}+${where.offset}`;
  return [place, where.section ?? ""].filter((part) => part !== "").join(" · ");
}

// The row to select for `]` (`direction` 1) or `[` (-1): the next row in
// that direction, among the rows that show, that starts a function. A row
// starts one if it has a label or its address is in `starts`. Null if none.
function functionStep(instructions, shown, index, direction, starts) {
  const order = direction > 0 ? shown : [...shown].reverse();
  for (const candidate of order) {
    if (direction > 0 ? candidate <= index : candidate >= index) {
      continue;
    }
    const instruction = instructions[candidate];
    const labelled =
      Array.isArray(instruction?.labels) &&
      instruction.labels.some((label) => typeof label === "string" && label !== "");
    if (labelled || starts.has(normalAddress(formatAddress(instruction?.address)))) {
      return candidate;
    }
  }
  return null;
}

function selectedWhere() {
  return whereAmI(
    state.disasm?.instructions,
    state.selectedInstructionIndex,
    state.sections,
    projectShown() ? state.functions : null,
    state.notes,
  );
}

// Selects the previous or next function start of the listing and brings it
// into view.
function stepFunction(direction) {
  const instructions = state.disasm?.instructions;
  if (!Array.isArray(instructions) || instructions.length === 0) {
    return;
  }
  const shown = filterInstructions(instructions, state.filter, state.sections);
  const starts = new Set(projectShown() ? state.functions.map((entry) => entry.address) : []);
  const next = functionStep(instructions, shown, state.selectedInstructionIndex, direction, starts);
  if (next === null) {
    setBanner(
      direction > 0
        ? "No function starts below this row in the listing."
        : "No function starts above this row in the listing.",
      "info",
    );
    return;
  }
  selectInstruction(next);
  elements.instructionRows.querySelector("tr.is-selected")?.scrollIntoView({ block: "center" });
}

// The header's place goes to the start of the function: the row if the
// listing has it, else a decode there.
function goToFunctionStart() {
  const where = selectedWhere();
  if (where?.start) {
    showAddress(where.start);
  }
}

// Goes to `address` ("0x..." in lower case): the row if the listing has
// it, else a decode there, which the history records.
function showAddress(address) {
  const row = (state.disasm?.instructions ?? []).findIndex(
    (instruction) => normalAddress(formatAddress(instruction?.address)) === address,
  );
  if (row >= 0) {
    const instructions = state.disasm.instructions;
    if (!filterInstructions(instructions, state.filter, state.sections).includes(row)) {
      // The filter hides the row: the place asked for wins.
      state.filter = "";
      elements.filterInput.value = "";
    }
    selectInstruction(row);
    elements.instructionRows.querySelector("tr.is-selected")?.scrollIntoView({ block: "center" });
  } else {
    jumpToAddress(address);
  }
}

// --- The references to the selected row, from the facts of the project.

// The places that refer to an address, from the answer of the project's
// xrefs route: `{ from, kind }` in address order with `from` as "0x..." in
// lower case. A place the route names more than once is one entry with
// each kind once. Entries the page cannot use are left out.
function xrefList(answer) {
  const kinds = new Map();
  for (const entry of Array.isArray(answer?.xrefs) ? answer.xrefs : []) {
    const from = normalAddress(entry?.from);
    if (from === null) {
      continue;
    }
    if (!kinds.has(from)) {
      kinds.set(from, []);
    }
    const kind = typeof entry.kind === "string" ? entry.kind.trim() : "";
    if (kind !== "" && !kinds.get(from).includes(kind)) {
      kinds.get(from).push(kind);
    }
  }
  return [...kinds]
    .map(([from, list]) => ({ from, kind: list.join(", ") }))
    .sort((a, b) => (BigInt(a.from) < BigInt(b.from) ? -1 : 1));
}

// The function the address `from` is in: the last entry of `functions` (a
// `functionList`) that starts at or before it, as `{ start, name, offset,
// text }` with `text` like "_main+0x24". The name is the project's rename,
// else its name for the function, else the address. Null when not known.
function xrefPlace(from, functions, notes) {
  const address = normalAddress(from);
  if (address === null || !Array.isArray(functions)) {
    return null;
  }
  // The list is in address order: a halving search, since a long list of
  // references asks this once per entry.
  const at = BigInt(address);
  let low = 0;
  let high = functions.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (BigInt(functions[middle].address) <= at) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  if (low === 0) {
    return null;
  }
  const found = functions[low - 1];
  const name = notes?.get(found.address)?.rename ?? found.name ?? `sub_${found.address.slice(2)}`;
  const offset = `0x${(BigInt(address) - BigInt(found.address)).toString(16)}`;
  return {
    start: found.address,
    name,
    offset,
    text: whereText({ name, offset, section: null }),
  };
}

// Whether Escape closes the references: only when the press has nothing
// else to do. `busy` lists what else is open or running, each true or false.
function escapeClosesReferences(busy) {
  return !Object.values(busy ?? {}).some(Boolean);
}

// The entry to go to from entry `at` of `count` (`direction` 1 for next,
// -1 for previous). The steps go round. With no entry chosen yet, next is
// the first and previous the last. Null for an empty list.
function xrefStep(count, at, direction) {
  if (!Number.isInteger(count) || count <= 0) {
    return null;
  }
  if (!Number.isInteger(at) || at < 0 || at >= count) {
    return direction > 0 ? 0 : count - 1;
  }
  return (at + (direction > 0 ? 1 : count - 1)) % count;
}

// The list as the page has it. `target` is `{ address, label }`: what the
// entries refer to; `wider` is the same for the function of the target when
// the target is inside one, else null. `at` is the entry gone to last.
// `read` counts the reads, so that only the newest answer is used.
const xrefBox = {
  read: 0,
  target: null,
  wider: null,
  entries: [],
  functions: [],
  at: -1,
  message: "",
  opener: null,
};

function xrefsOpen() {
  return !elements.xrefSection.hidden;
}

function xrefButtons() {
  return [...elements.xrefList.querySelectorAll(".xref-item")];
}

// Draws the list again; the focus stays on the entry it was on.
function renderXrefs() {
  if (!xrefsOpen() || xrefBox.target === null) {
    return;
  }
  const focused = xrefButtons().indexOf(document.activeElement);
  const { target, wider } = xrefBox;
  elements.xrefTarget.textContent =
    target.label === "" ? `To ${target.address}` : `To ${target.label} · ${target.address}`;
  elements.xrefWider.hidden = wider === null;
  elements.xrefWider.textContent = wider === null ? "" : `References to ${wider.label}`;
  elements.xrefMessage.textContent = xrefBox.message;
  const notes = projectShown() ? state.notes : null;
  elements.xrefList.replaceChildren(
    ...xrefBox.entries.map((entry, index) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "recent-item xref-item";
      const address = document.createElement("span");
      address.className = "mono";
      address.textContent = entry.from;
      const kind = document.createElement("span");
      kind.className = "xref-kind";
      kind.textContent = entry.kind;
      const place = document.createElement("span");
      place.className = "recent-label mono";
      place.textContent = xrefPlace(entry.from, xrefBox.functions, notes)?.text ?? "";
      button.append(address, kind, place);
      button.title = [entry.from, entry.kind, place.textContent]
        .filter((part) => part !== "")
        .join(" · ");
      if (index === xrefBox.at) {
        button.setAttribute("aria-current", "true");
      }
      button.addEventListener("click", () => {
        goToXref(index);
      });
      const item = document.createElement("li");
      item.append(button);
      return item;
    }),
  );
  if (focused >= 0) {
    xrefButtons()[focused]?.focus({ preventScroll: true });
  }
}

// Goes to entry `index` and marks it in the list. The list scrolls inside
// its own box only, so that the page stays on the listing.
function goToXref(index) {
  const entry = xrefBox.entries[index];
  if (!entry) {
    return;
  }
  const buttons = xrefButtons();
  const hadFocus = buttons.includes(document.activeElement);
  xrefBox.at = index;
  buttons.forEach((button, at) => {
    if (at === index) {
      button.setAttribute("aria-current", "true");
    } else {
      button.removeAttribute("aria-current");
    }
  });
  const current = buttons[index];
  if (current) {
    const box = elements.xrefList.getBoundingClientRect();
    const row = current.getBoundingClientRect();
    if (row.top < box.top) {
      elements.xrefList.scrollTop -= box.top - row.top;
    } else if (row.bottom > box.bottom) {
      elements.xrefList.scrollTop += row.bottom - box.bottom;
    }
    if (hadFocus) {
      current.focus({ preventScroll: true });
    }
  }
  showAddress(entry.from);
}

function stepXref(direction) {
  if (!xrefsOpen()) {
    setBanner("Press x on a row to list its references first.", "info");
    return;
  }
  const next = xrefStep(xrefBox.entries.length, xrefBox.at, direction);
  if (next !== null) {
    goToXref(next);
  }
}

// Reads the references to `target` and shows them. An answer that comes
// after a newer read, or after the list closed, is dropped. Returns the
// entries shown, or no list when there are none to show.
async function readXrefs(target, wider) {
  xrefBox.read += 1;
  const read = xrefBox.read;
  Object.assign(xrefBox, {
    target,
    wider,
    entries: [],
    functions: [],
    at: -1,
    message: "Reading the references…",
  });
  elements.xrefSection.hidden = false;
  renderXrefs();
  elements.xrefSection.scrollIntoView({ block: "nearest" });
  const base = `/api/projects/${encodeURIComponent(state.project.id)}`;
  let entries = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(`${base}/xrefs?${new URLSearchParams({ to: target.address })}`);
    if (response.ok) {
      entries = xrefList(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  if (read !== xrefBox.read) {
    return;
  }
  if (entries === null) {
    xrefBox.message = `The references could not be read. ${failure}`;
    renderXrefs();
    return null;
  }
  xrefBox.entries = entries;
  xrefBox.message =
    entries.length === 0
      ? `The project has no references to ${target.label === "" ? target.address : target.label}.`
      : "";
  renderXrefs();
  // The first entry takes the focus, unless the user is typing somewhere.
  if (!isTextEntry(document.activeElement)) {
    xrefButtons()[0]?.focus();
  }
  if (entries.length === 0) {
    return entries;
  }
  // The functions the entries are in. Without them the list still works.
  try {
    const window = new URLSearchParams({
      from: entries[0].from,
      to: entries[entries.length - 1].from,
      limit: "100000",
    });
    const response = await apiFetch(`${base}/functions?${window}`);
    const functions = response.ok ? functionList(await response.json()) : [];
    if (read === xrefBox.read) {
      xrefBox.functions = functions;
      renderXrefs();
    }
  } catch (error) {
    // The entries show without their functions.
  }
  return entries;
}

// `x`: the references to the selected row.
function openXrefs() {
  if (!projectShown()) {
    setBanner(
      state.project === null
        ? "References are read from a project. Start the server with --project to use them."
        : `References belong to the project ${state.project.name}; another file is loaded.`,
      "info",
    );
    return;
  }
  const instruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
  const address = normalAddress(formatAddress(instruction?.address));
  if (address === null) {
    setBanner("Select a row to list its references.", "info");
    return;
  }
  const where = selectedWhere();
  const named = Boolean(where) && where.name !== null && where.start !== null;
  if (!xrefsOpen()) {
    xrefBox.opener = document.activeElement;
  }
  readXrefs(
    { address, label: named ? whereText({ ...where, section: null }) : "" },
    named && where.start !== address ? { address: where.start, label: where.name } : null,
  );
}

function closeXrefs() {
  // An answer still on its way is for a list that is gone.
  xrefBox.read += 1;
  if (!xrefsOpen()) {
    return;
  }
  const inside = elements.xrefSection.contains(document.activeElement);
  elements.xrefSection.hidden = true;
  xrefBox.target = null;
  xrefBox.entries = [];
  xrefBox.functions = [];
  xrefBox.at = -1;
  elements.xrefList.replaceChildren();
  const opener = xrefBox.opener;
  xrefBox.opener = null;
  if (!inside) {
    return;
  }
  // The focus was in the list: back to where it came from, else to the
  // page, where the keys of the listing act.
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

function installXrefHandlers() {
  elements.xrefClose.addEventListener("click", closeXrefs);
  elements.xrefWider.addEventListener("click", () => {
    if (xrefBox.wider !== null && projectShown()) {
      readXrefs(xrefBox.wider, null);
    }
  });
}

// --- The strings of the bound project (WEB-F20).

// The strings asked of the server at a time; the route cuts a page at 1000.
const STRINGS_PAGE = 200;
// The most strings the panel holds. A page past it lets the oldest go.
const STRINGS_HELD = 2000;
// The classes the analysis gives strings, as the route's `class=` names them.
const STRING_CLASSES = [
  { value: "url", label: "URL" },
  { value: "path", label: "path" },
  { value: "format", label: "format" },
  { value: "selector_like", label: "selector-like" },
];

// The URL of one page of strings: after the address `after` (the `next` of
// the page before, or null for the first page), of the class `cls` (any
// class when ""). What is no address or no class name is not sent.
function stringsRequest(projectId, { after = null, cls = "", limit = STRINGS_PAGE } = {}) {
  const query = new URLSearchParams({ limit: String(limit) });
  const from = after === null ? null : normalAddress(after);
  if (from !== null) {
    query.set("after", from);
  }
  if (typeof cls === "string" && /^[a-z0-9_]+$/i.test(cls)) {
    query.set("class", cls);
  }
  return `/api/projects/${encodeURIComponent(projectId)}/strings?${query}`;
}

// A page of the strings route as the panel keeps it: `{ strings, next,
// total }`, each string `{ address, text, truncated, section, class,
// encoding, length }` with the address as "0x..." in lower case. `next` is
// null on the last page, `total` null when the server gave none. Entries
// the page cannot use are left out; an answer of another form is null.
function stringsPage(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.strings)) {
    return null;
  }
  const text = (value) => (typeof value === "string" && value !== "" ? value : null);
  const strings = [];
  for (const entry of answer.strings) {
    const address = normalAddress(entry?.address);
    if (address === null) {
      continue;
    }
    strings.push({
      address,
      text: typeof entry.text === "string" ? entry.text : null,
      truncated: entry.truncated === true,
      section: text(entry.section),
      class: text(entry.class),
      encoding: text(entry.encoding) ?? "",
      length: Number.isSafeInteger(entry.length) ? entry.length : null,
    });
  }
  return {
    strings,
    next: normalAddress(answer.next),
    total: Number.isSafeInteger(answer.total) && answer.total >= 0 ? answer.total : null,
  };
}

// The rows held after `page` arrives: the page's strings after the last row
// held, in address order. Past `cap` rows the oldest go; `dropped` counts
// the rows let go since the first page.
function stringsHeld(held, page, cap = STRINGS_HELD) {
  const rows = Array.isArray(held?.rows) ? [...held.rows] : [];
  let last = rows.length > 0 ? BigInt(rows.at(-1).address) : null;
  for (const entry of page?.strings ?? []) {
    const at = BigInt(entry.address);
    if (last !== null && at <= last) {
      continue;
    }
    rows.push(entry);
    last = at;
  }
  const over = Math.max(rows.length - cap, 0);
  return { rows: over > 0 ? rows.slice(over) : rows, dropped: (held?.dropped ?? 0) + over };
}

// Characters that would hide text, move it or make it look like other text:
// controls, format characters (zero-width, invisible and the ones that
// reorder text), line and paragraph separators, fillers that draw as
// blanks, and variation selectors. `ordinaryJoiner` keeps the few of them
// that ordinary emoji and Mongolian text use. The backslash is here so that
// an escape is never ambiguous.
const HIDDEN_CHARACTERS =
  /[\\\p{Cc}\p{Cf}\p{Zl}\p{Zp}\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u2060-\u206f\u2800\u3164\ufe00-\ufe0f\uffa0\u{e0000}-\u{e0fff}]/gu;
const CHARACTER_ESCAPES = { "\\": "\\\\", "\n": "\\n", "\t": "\\t", "\r": "\\r" };

// The code point that ends just before `offset` in `text`, and where it
// starts, or null at the start of the text.
function codePointBefore(text, offset) {
  if (offset <= 0) {
    return null;
  }
  const low = text.charCodeAt(offset - 1);
  const start =
    offset >= 2 && low >= 0xdc00 && low <= 0xdfff && text.charCodeAt(offset - 2) >= 0xd800 &&
    text.charCodeAt(offset - 2) <= 0xdbff
      ? offset - 2
      : offset - 1;
  return { point: text.codePointAt(start), start };
}

const EMOJI_BASE = /^\p{Emoji}$/u;
const PICTOGRAPH = /^\p{Extended_Pictographic}$/u;

// Whether a joiner or variation selector at `offset` is part of ordinary
// text, and so is not escaped: one U+FE0E or U+FE0F right after an emoji
// base (keycap digits included), a U+200D between two pictographs (an
// emoji selector or a skin tone may come before it), and one Mongolian free
// variation selector right after a Mongolian letter. A second selector in a
// row follows a selector, not a base, so a run stays visible.
function ordinaryJoiner(character, offset, text) {
  const point = character.codePointAt(0);
  const before = codePointBefore(text, offset);
  if (before === null) {
    return false;
  }
  if (point === 0xfe0e || point === 0xfe0f) {
    return EMOJI_BASE.test(String.fromCodePoint(before.point));
  }
  if (point === 0x180b || point === 0x180c || point === 0x180d || point === 0x180f) {
    return before.point >= 0x1820 && before.point <= 0x18aa;
  }
  if (point === 0x200d) {
    const after = text.codePointAt(offset + character.length);
    if (after === undefined || !PICTOGRAPH.test(String.fromCodePoint(after))) {
      return false;
    }
    let base = before;
    if (base.point === 0xfe0f || (base.point >= 0x1f3fb && base.point <= 0x1f3ff)) {
      base = codePointBefore(text, base.start);
    }
    return base !== null && PICTOGRAPH.test(String.fromCodePoint(base.point));
  }
  return false;
}

// The text of a string as the panel shows it: those characters as escapes,
// and "…" when the server cut the text. Null when there is no text. The
// result is still the binary's text: the page writes it as text only.
function stringDisplay(text, truncated = false) {
  if (typeof text !== "string") {
    return null;
  }
  const shown = text.replace(HIDDEN_CHARACTERS, (character, offset, whole) =>
    ordinaryJoiner(character, offset, whole)
      ? character
      : (CHARACTER_ESCAPES[character] ?? `\\u{${character.codePointAt(0).toString(16)}}`),
  );
  return truncated ? `${shown}…` : shown;
}

// The indexes of the held rows that hold every word of `query`, in any
// order and case: in the text as shown, the address, section or class.
// This filters the rows the panel holds; the server is not asked.
function filterStrings(rows, query) {
  const words = typeof query === "string" ? query.toLowerCase().split(/\s+/).filter(Boolean) : [];
  const shown = [];
  (Array.isArray(rows) ? rows : []).forEach((row, index) => {
    const text = [
      row?.address,
      stringDisplay(row?.text) ?? "",
      stringDisplay(row?.section) ?? "",
      stringDisplay(row?.class) ?? "",
    ]
      .join(" ")
      .toLowerCase();
    if (words.every((word) => text.includes(word))) {
      shown.push(index);
    }
  });
  return shown;
}

// What a row of the panel shows, every part as text: the section and an
// unknown class are the binary's text too, escaped like the string. `text`
// is null when the server could not read it; `class` is null for none.
function stringRowParts(string, uses) {
  return {
    address: string.address,
    section: stringDisplay(string.section) ?? "",
    class:
      typeof string.class === "string"
        ? (STRING_CLASSES.find((entry) => entry.value === string.class)?.label ??
          stringDisplay(string.class))
        : null,
    uses: usedByText(uses),
    text: stringDisplay(string.text, string.truncated === true),
  };
}

// The row to keep in place when a page arrives: `visible`, the row in view
// before, while it is still held, else the first row held (the window let
// the rows above go). Null for an empty list.
function stringsAnchor(visible, rows) {
  if (visible !== null && rows.some((row) => row.address === visible)) {
    return visible;
  }
  return rows[0]?.address ?? null;
}

// The chosen row after a page arrives: the same row while it is held and
// shown, else `anchor` (the row in view) if shown, else the first row shown.
// The window lets old rows go, so the chosen row can go with them.
function stringsSelectionAfterDrop(selected, rows, shown, anchor) {
  const shownAddresses = shown.map((index) => rows[index]?.address).filter(Boolean);
  if (selected !== null && shownAddresses.includes(selected)) {
    return selected;
  }
  if (anchor !== null && shownAddresses.includes(anchor)) {
    return anchor;
  }
  return shownAddresses[0] ?? null;
}

// The line over the list: which strings are held, of how many, and how many
// of the held rows the text filter keeps.
function stringsStatus({ held, dropped = 0, total = null, shown = held, filter = "", cls = "" }) {
  const label = STRING_CLASSES.find((entry) => entry.value === cls)?.label ?? null;
  if (held === 0 && (total === 0 || total === null)) {
    return label === null ? "The project has no strings." : `The project has no ${label} strings.`;
  }
  const what = label === null ? "Strings" : `${label[0].toUpperCase()}${label.slice(1)} strings`;
  let text = `${what} ${dropped + 1}–${dropped + held}`;
  if (total !== null) {
    text += ` of ${total}`;
  }
  if (typeof filter === "string" && filter.trim() !== "") {
    text += ` · ${shown} of the ${held} loaded match the filter`;
  }
  return text;
}

// The row a key moves to from row `at` of `count` (`page` rows for the page
// keys), or null for a key that does not move or an empty list. With no
// row chosen yet, a key starts at the first row.
function stringsStep(count, at, key, page = 10) {
  if (!Number.isInteger(count) || count <= 0) {
    return null;
  }
  const from = Number.isInteger(at) && at >= 0 && at < count ? at : -1;
  const clamp = (index) => Math.min(Math.max(index, 0), count - 1);
  switch (key) {
    case "ArrowDown":
      return from < 0 ? 0 : clamp(from + 1);
    case "ArrowUp":
      return from < 0 ? 0 : clamp(from - 1);
    case "PageDown":
      return from < 0 ? 0 : clamp(from + page);
    case "PageUp":
      return clamp(from - page);
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

// The used-by count of a row, or "" while it is not known.
function usedByText(count) {
  if (!Number.isInteger(count) || count < 0) {
    return "";
  }
  return count === 0 ? "no uses" : `${count} ${count === 1 ? "use" : "uses"}`;
}

// The panel as the page has it. `rows` and `dropped` are a `stringsHeld`;
// `next` the address the next page starts after, null on the last page;
// `selected` the address of the chosen row. `uses` keeps the used-by count
// of each string counted so far, for the project `usesOf`. `read` counts
// the reads, so that only the newest answer is used; `started` is true
// once a page of the newest list has arrived.
const stringsBox = {
  read: 0,
  loading: false,
  started: false,
  project: null,
  cls: "",
  rows: [],
  dropped: 0,
  next: null,
  total: null,
  selected: null,
  message: "",
  shown: [],
  uses: new Map(),
  usesOf: null,
  countTimer: null,
  opener: null,
};

function stringsOpen() {
  return !elements.stringsPane.hidden;
}

function stringRows() {
  return [...elements.stringsList.querySelectorAll(".strings-row")];
}

function selectedStringIndex() {
  return stringsBox.shown.findIndex((index) => stringsBox.rows[index].address === stringsBox.selected);
}

// The status line, the message, the buttons and the list again. Strings are
// the binary's text: every part is written as text, never as markup.
function renderStrings() {
  const filter = elements.stringsFilter.value;
  stringsBox.shown = filterStrings(stringsBox.rows, filter);
  elements.stringsStatus.textContent = stringsBox.loading
    ? "Reading the strings…"
    : !stringsBox.started
      ? ""
      : stringsStatus({
          held: stringsBox.rows.length,
          dropped: stringsBox.dropped,
          total: stringsBox.total,
          shown: stringsBox.shown.length,
          filter,
          cls: stringsBox.cls,
        });
  elements.stringsMessage.textContent = stringsBox.message;
  elements.stringsMessage.hidden = stringsBox.message === "";
  elements.stringsMore.hidden = stringsBox.next === null;
  elements.stringsMore.disabled = stringsBox.loading;
  elements.stringsFirst.hidden = stringsBox.dropped === 0;
  elements.stringsUsedBy.disabled = stringsBox.selected === null;
  const project = state.project?.id ?? null;
  const uses = stringsBox.usesOf === project ? stringsBox.uses : new Map();
  elements.stringsList.replaceChildren(
    ...stringsBox.shown.map((index) => {
      const string = stringsBox.rows[index];
      const parts = stringRowParts(string, uses.get(string.address));
      const row = document.createElement("li");
      row.className = "strings-row";
      row.id = `string-${string.address}`;
      row.dataset.address = string.address;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(string.address === stringsBox.selected));
      const meta = document.createElement("div");
      meta.className = "strings-meta";
      const address = document.createElement("span");
      address.className = "mono strings-address";
      address.textContent = parts.address;
      const section = document.createElement("span");
      section.className = "strings-section";
      section.textContent = parts.section;
      meta.append(address, section);
      if (parts.class !== null) {
        const kind = document.createElement("span");
        kind.className = "strings-class";
        kind.textContent = parts.class;
        meta.append(kind);
      }
      const used = document.createElement("span");
      used.className = "strings-uses";
      used.textContent = parts.uses;
      meta.append(used);
      const text = document.createElement("div");
      text.className = "mono strings-text";
      if (parts.text === null) {
        text.classList.add("is-unread");
        text.textContent = "(the text could not be read)";
      } else {
        text.textContent = parts.text;
        row.title = parts.text;
      }
      row.append(meta, text);
      return row;
    }),
  );
  const at = selectedStringIndex();
  if (at >= 0) {
    elements.stringsList.setAttribute("aria-activedescendant", `string-${stringsBox.selected}`);
  } else {
    elements.stringsList.removeAttribute("aria-activedescendant");
  }
}

// Reads a page of strings: the first one of the class chosen when `fresh`,
// else the one after the rows held. An answer that comes after a newer
// read, or after the panel closed, is dropped.
async function loadStrings({ fresh = false, reveal = false } = {}) {
  if (!projectShown() || (!fresh && (stringsBox.loading || stringsBox.next === null))) {
    return;
  }
  stringsBox.read += 1;
  const read = stringsBox.read;
  const project = state.project.id;
  if (fresh) {
    Object.assign(stringsBox, {
      project,
      started: false,
      rows: [],
      dropped: 0,
      next: null,
      total: null,
      selected: null,
    });
    elements.stringsList.scrollTop = 0;
  }
  const after = fresh ? null : stringsBox.next;
  stringsBox.loading = true;
  stringsBox.message = "";
  renderStrings();
  let page = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(stringsRequest(project, { after, cls: stringsBox.cls }));
    if (response.ok) {
      page = stringsPage(await response.json());
      failure = "The server did not answer with strings.";
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  if (read !== stringsBox.read) {
    return;
  }
  stringsBox.loading = false;
  if (page === null) {
    stringsBox.message = `The strings could not be read. ${failure}`;
    renderStrings();
    return;
  }
  // The list is drawn anew and the window may let the rows above go: the
  // row in view is kept where it was, so that no new row is scrolled past.
  const before = fresh ? null : rowInView();
  const held = stringsHeld(stringsBox, page);
  stringsBox.started = true;
  stringsBox.rows = held.rows;
  stringsBox.dropped = held.dropped;
  stringsBox.next = page.next;
  stringsBox.total = page.total;
  const selected = stringsBox.selected;
  renderStrings();
  const shownRows = stringsBox.shown.map((index) => stringsBox.rows[index]);
  const anchor = stringsAnchor(before?.address ?? null, shownRows);
  if (before !== null && anchor !== null) {
    const row = document.getElementById(`string-${anchor}`);
    if (row) {
      const offset = anchor === before.address ? before.offset : 0;
      elements.stringsList.scrollTop +=
        row.getBoundingClientRect().top - elements.stringsList.getBoundingClientRect().top - offset;
    }
  }
  const choice = stringsSelectionAfterDrop(selected, stringsBox.rows, stringsBox.shown, anchor);
  const index = stringsBox.rows.findIndex((row) => row.address === choice);
  if (choice !== selected) {
    stringsBox.selected = null;
    if (index >= 0) {
      selectString(index, { scroll: reveal });
    } else {
      elements.stringsUsedBy.disabled = true;
    }
  } else if (reveal && index >= 0) {
    selectString(index);
  }
}

// The first row of the list in view and how far its top is below the top
// of the list, or null when the list shows no row.
function rowInView() {
  const top = elements.stringsList.getBoundingClientRect().top;
  for (const row of stringRows()) {
    const box = row.getBoundingClientRect();
    if (box.bottom > top) {
      return { address: row.dataset.address, offset: box.top - top };
    }
  }
  return null;
}

// Brings row `row` into view inside the list only, so that the page stays
// where it is.
function revealInList(box, row) {
  const outer = box.getBoundingClientRect();
  const inner = row.getBoundingClientRect();
  if (inner.top < outer.top) {
    box.scrollTop -= outer.top - inner.top;
  } else if (inner.bottom > outer.bottom) {
    box.scrollTop += inner.bottom - outer.bottom;
  }
}

// Chooses held row `index`: marks it, brings it into view and, a moment
// later, counts its uses if they are not known yet.
function selectString(index, { scroll = true } = {}) {
  const string = stringsBox.rows[index];
  if (!string) {
    return;
  }
  stringsBox.selected = string.address;
  for (const row of stringRows()) {
    row.setAttribute("aria-selected", String(row.dataset.address === string.address));
  }
  elements.stringsList.setAttribute("aria-activedescendant", `string-${string.address}`);
  elements.stringsUsedBy.disabled = false;
  const row = document.getElementById(`string-${string.address}`);
  if (row && scroll) {
    revealInList(elements.stringsList, row);
  }
  clearTimeout(stringsBox.countTimer);
  stringsBox.countTimer = window.setTimeout(() => countStringUses(string.address), 250);
}

// The used-by count of one string, from the xrefs route; kept, so that a
// string is counted once. A count that fails stays unknown.
async function countStringUses(address) {
  const project = state.project?.id ?? null;
  if (!projectShown() || !stringsOpen()) {
    return;
  }
  if (stringsBox.usesOf !== project) {
    stringsBox.uses = new Map();
    stringsBox.usesOf = project;
  }
  if (stringsBox.uses.has(address)) {
    return;
  }
  try {
    const query = new URLSearchParams({ to: address });
    const response = await apiFetch(`/api/projects/${encodeURIComponent(project)}/xrefs?${query}`);
    if (response.ok) {
      noteStringUses(project, address, xrefList(await response.json()).length);
    }
  } catch (error) {
    // The count stays unknown.
  }
}

function noteStringUses(project, address, count) {
  if (stringsBox.usesOf !== project) {
    return;
  }
  stringsBox.uses.set(address, count);
  const used = document.getElementById(`string-${address}`)?.querySelector(".strings-uses");
  if (used) {
    used.textContent = usedByText(count);
  }
}

// Enter or a click: the listing goes to the string's address.
function openString(index) {
  const string = stringsBox.rows[index];
  if (!string || !projectShown()) {
    return;
  }
  selectString(index);
  showAddress(string.address);
}

// `x` in the panel, or its Used by button: the references to the chosen
// string, in the references list; their number is its used-by count.
async function showStringUses() {
  const string = stringsBox.rows.find((row) => row.address === stringsBox.selected);
  if (!string || !projectShown()) {
    return;
  }
  // Cut by characters before escaping, so that no escape or pair is split.
  const characters = Array.from(string.text ?? "");
  const text = stringDisplay(characters.slice(0, 40).join(""), characters.length > 40) ?? "";
  const label = text === "" ? "" : `"${text}"`;
  if (!xrefsOpen()) {
    xrefBox.opener = elements.stringsList;
  }
  const project = state.project.id;
  const entries = await readXrefs({ address: string.address, label }, null);
  if (Array.isArray(entries)) {
    if (stringsBox.usesOf !== project) {
      stringsBox.uses = new Map();
      stringsBox.usesOf = project;
    }
    noteStringUses(project, string.address, entries.length);
  }
}

// On a wide window the panel is laid over the inspector column, like the
// pseudocode, and over it when both are on; on a narrow one it is part of
// the page flow.
function placeStrings() {
  placeOverInspector(elements.stringsPane);
}

// `s` or the Strings button: shows the panel, or hides it.
function toggleStrings() {
  if (stringsOpen()) {
    closeStrings();
    return;
  }
  if (!projectShown()) {
    setBanner(
      state.project === null
        ? "Strings are read from a project. Start the server with --project to use them."
        : `Strings belong to the project ${state.project.name}; another file is loaded.`,
      "info",
    );
    return;
  }
  // One panel at a time over the inspector column.
  closeFunctions();
  closeFindBytes();
  closeFindInstructions();
  closeImports();
  closeSections();
  closeAnnotations();
  closeOverview();
  closeCallPath();
  stringsBox.opener = document.activeElement;
  elements.stringsPane.hidden = false;
  elements.stringsButton.setAttribute("aria-pressed", "true");
  elements.body.dataset.strings = "on";
  placeStrings();
  if (stringsBox.project !== state.project.id || stringsBox.rows.length === 0) {
    stringsBox.cls = elements.stringsClass.value;
    loadStrings({ fresh: true });
  } else {
    renderStrings();
  }
  elements.stringsList.focus({ preventScroll: true });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    // On a narrow window the panel is in the page flow, below the listing.
    elements.stringsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeStrings() {
  // An answer still on its way is for a panel that is gone.
  stringsBox.read += 1;
  stringsBox.loading = false;
  clearTimeout(stringsBox.countTimer);
  if (!stringsOpen()) {
    return;
  }
  const inside = elements.stringsPane.contains(document.activeElement);
  elements.stringsPane.hidden = true;
  elements.stringsButton.setAttribute("aria-pressed", "false");
  delete elements.body.dataset.strings;
  // A page that was cut short is read again when the panel opens.
  if (stringsBox.rows.length === 0) {
    stringsBox.project = null;
  }
  const opener = stringsBox.opener;
  stringsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: clears a filter with text
// in it, else closes the panel. Returns false when the focus is elsewhere.
function escapeInStrings() {
  if (!stringsOpen() || !elements.stringsPane.contains(document.activeElement)) {
    return false;
  }
  if (document.activeElement === elements.stringsFilter && elements.stringsFilter.value !== "") {
    elements.stringsFilter.value = "";
    renderStrings();
    return true;
  }
  closeStrings();
  return true;
}

// The project the page shows changed: what the panel holds is of another.
function forgetStrings() {
  closeStrings();
  Object.assign(stringsBox, {
    project: null,
    started: false,
    rows: [],
    dropped: 0,
    next: null,
    total: null,
    selected: null,
    message: "",
    uses: new Map(),
    usesOf: null,
  });
}

function installStringsHandlers() {
  for (const entry of STRING_CLASSES) {
    const option = document.createElement("option");
    option.value = entry.value;
    option.textContent = entry.label;
    elements.stringsClass.append(option);
  }
  elements.stringsButton.addEventListener("click", toggleStrings);
  elements.stringsClose.addEventListener("click", closeStrings);
  elements.stringsClass.addEventListener("change", () => {
    stringsBox.cls = elements.stringsClass.value;
    loadStrings({ fresh: true });
  });
  elements.stringsFilter.addEventListener("input", () => {
    renderStrings();
    if (selectedStringIndex() < 0 && stringsBox.shown.length > 0) {
      selectString(stringsBox.shown[0]);
    }
  });
  elements.stringsFilter.addEventListener("keydown", (event) => {
    if ((event.key === "ArrowDown" || event.key === "Enter") && stringsBox.shown.length > 0) {
      event.preventDefault();
      if (selectedStringIndex() < 0) {
        selectString(stringsBox.shown[0]);
      }
      elements.stringsList.focus();
    }
  });
  elements.stringsMore.addEventListener("click", () => loadStrings());
  elements.stringsFirst.addEventListener("click", () => loadStrings({ fresh: true }));
  elements.stringsUsedBy.addEventListener("click", showStringUses);
  elements.stringsList.addEventListener("click", (event) => {
    const row = event.target.closest(".strings-row");
    const index = row ? stringsBox.rows.findIndex((string) => string.address === row.dataset.address) : -1;
    if (index >= 0) {
      openString(index);
    }
  });
  // `x` anywhere in the panel but its filter: the references to the chosen
  // string, not to the listing's row.
  elements.stringsPane.addEventListener("keydown", (event) => {
    if (
      (event.key === "x" || event.key === "X") &&
      !(event.altKey || event.ctrlKey || event.metaKey || event.repeat) &&
      !isTextEntry(event.target)
    ) {
      event.preventDefault();
      event.stopPropagation();
      showStringUses();
    }
  });
  elements.stringsList.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const at = selectedStringIndex();
    if (event.key === "Enter") {
      event.preventDefault();
      if (at >= 0) {
        openString(stringsBox.shown[at]);
      }
      return;
    }
    if (event.key === " ") {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      event.stopPropagation();
      elements.stringsFilter.focus();
      elements.stringsFilter.select();
      return;
    }
    const step = stringsStep(stringsBox.shown.length, at, event.key, 10);
    if (step === null) {
      return;
    }
    event.preventDefault();
    selectString(stringsBox.shown[step]);
    // Near the end of what is held, the next page is read.
    const nearEnd = step >= stringsBox.shown.length - 3;
    if (nearEnd && ["ArrowDown", "PageDown", "End"].includes(event.key)) {
      loadStrings({ reveal: true });
    }
  });
  // Scrolling to the end of the list reads the next page. Only a scroll by
  // the user does: a short list never reads page after page on its own.
  elements.stringsList.addEventListener(
    "scroll",
    () => {
      const list = elements.stringsList;
      if (list.scrollTop > 0 && list.scrollTop + list.clientHeight >= list.scrollHeight - 120) {
        loadStrings();
      }
    },
    { passive: true },
  );
  window.addEventListener("resize", placeStrings);
  document.addEventListener("scroll", placeStrings, { capture: true, passive: true });
}

// --- Find bytes: a byte pattern with wildcards in the image (#494).

// The matches asked of the server at a time; the route cuts a page at 1000.
const FIND_BYTES_PAGE = 100;
// The most bytes a pattern may have: the route's limit.
const FIND_BYTES_MAX = 256;

// Checks a pattern the way the route does, so that a typo is told before a
// request: hex digit pairs and `??` (any byte), with whitespace between
// bytes. `{ bytes, error }`: the count of bytes, and what is wrong with the
// pattern or null. An empty pattern has no bytes and no error: there is
// nothing to ask yet.
function parseBytePattern(text) {
  const groups = typeof text === "string" ? text.split(/[ \t\n\r\f]+/).filter((group) => group !== "") : [];
  let bytes = 0;
  let fixed = 0;
  const bad = (error) => ({ bytes: 0, error });
  for (const group of groups) {
    if (group.length % 2 !== 0) {
      return bad(`"${group}" has an odd number of digits; write each byte as two hex digits or ??.`);
    }
    for (let at = 0; at < group.length; at += 2) {
      const pair = group.slice(at, at + 2);
      if (pair === "??") {
        bytes += 1;
      } else if (/^[0-9a-f]{2}$/i.test(pair)) {
        bytes += 1;
        fixed += 1;
      } else {
        return bad(`"${pair}" is no byte; write two hex digits or ??.`);
      }
    }
  }
  if (bytes > FIND_BYTES_MAX) {
    return bad(`The pattern has ${bytes} bytes; at most ${FIND_BYTES_MAX} are allowed.`);
  }
  if (bytes > 0 && fixed === 0) {
    return bad("The pattern has no fixed byte; every byte is ??.");
  }
  return { bytes, error: null };
}

// The URL of one page of matches of `pattern` in the image: after the
// address `after` (the `next` of the page before, or null for the first
// page), in the section `section` (all sections when ""). What is no
// address is not sent.
function findBytesRequest(
  imageId,
  { pattern, section = "", after = null, limit = FIND_BYTES_PAGE },
) {
  const query = new URLSearchParams({ pattern: String(pattern), limit: String(limit) });
  if (typeof section === "string" && section !== "") {
    query.set("section", section);
  }
  const from = after === null ? null : normalAddress(after);
  if (from !== null) {
    query.set("after", from);
  }
  return `/api/images/${encodeURIComponent(imageId)}/find-bytes?${query}`;
}

// A page of the find-bytes route as the panel keeps it: `{ matches,
// truncated, next, scanned, stopped }`, each match `{ address, section,
// function }` with the address as "0x..." in lower case and `function` null
// or `{ name, address }`. A page that says it goes on but names no place to
// continue from is taken as the last one. Entries the page cannot use are
// left out; an answer of another form is null.
function findBytesPage(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.matches)) {
    return null;
  }
  const matches = [];
  const seen = new Set();
  for (const entry of answer.matches) {
    const address = normalAddress(entry?.address);
    // A row has the id of its address: one row for each address.
    if (address === null || seen.has(address)) {
      continue;
    }
    seen.add(address);
    const start = normalAddress(entry.function?.address);
    const name = entry.function?.name;
    matches.push({
      address,
      section: typeof entry.section === "string" ? entry.section : "",
      function:
        start !== null && typeof name === "string" && name !== "" ? { name, address: start } : null,
    });
  }
  const next = answer.truncated === true ? normalAddress(answer.next) : null;
  return {
    matches,
    truncated: next !== null,
    next,
    scanned: Number.isSafeInteger(answer.scanned) ? answer.scanned : null,
    stopped: typeof answer.stopped === "string" ? answer.stopped : null,
  };
}

// Where a match is, as the function it is in and the offset in it
// (`_main+0x14`), or "" where the image knows no function there.
function findBytesWhere(match) {
  const found = match?.function;
  if (!found) {
    return "";
  }
  const offset = BigInt(match.address) - BigInt(found.address);
  return offset > 0n ? `${found.name}+0x${offset.toString(16)}` : found.name;
}

// The line over the list. A search the server cut short because it had
// looked at as much as one request may is not an answer that there is no
// more, and the line says so.
function findBytesStatus({ shown, truncated, stopped }) {
  const matches = `${shown} ${shown === 1 ? "match" : "matches"}`;
  if (!truncated) {
    return shown === 0 ? "No match." : `${matches}.`;
  }
  if (stopped === "user") {
    return shown === 0 ? "Search stopped. More goes on." : `Search stopped. ${matches} so far. More goes on.`;
  }
  if (stopped === "scan_limit") {
    return shown === 0
      ? "No match in the part searched. The server stops a search after a set amount of work; More goes on."
      : `${matches} in the part searched. More may follow.`;
  }
  return `${matches} so far. More may follow.`;
}

// The panel as the page has it. `rows` are the matches held; `query` the
// search they answer (a later edit of the text box is a new search only
// when Find runs), `next` the address the next page starts after, null on
// the last page. `controller` is the request in flight, aborted when a new
// search starts or the panel closes, because the server answers one request
// at a time.
const findBytesBox = {
  controller: null,
  loading: false,
  image: null,
  query: null,
  rows: [],
  next: null,
  truncated: false,
  stopped: null,
  selected: null,
  message: "",
  opener: null,
};

// What a page that arrived does to the panel: `{ box, selectFirst }`, the
// fields to set and whether the list went from empty to non-empty (the
// first row is then chosen, on whatever page brought it).
function findBytesAfterPage(box, page) {
  const held = new Set(box.rows.map((row) => row.address));
  const rows = [...box.rows, ...page.matches.filter((row) => !held.has(row.address))];
  return {
    box: { rows, next: page.next, truncated: page.truncated, stopped: page.stopped },
    selectFirst: box.rows.length === 0 && rows.length > 0,
  };
}

// What the reader's Esc does to a search on its way: it is not finished,
// and the line says the reader ended it. None when there is no search.
function findBytesAfterStop(box) {
  return box.query === null ? {} : { loading: false, truncated: true, stopped: "user" };
}

function findBytesOpen() {
  return !elements.findBytesPane.hidden;
}

function findBytesRows() {
  return [...elements.findBytesList.querySelectorAll(".find-row")];
}

function selectedFindIndex() {
  return findBytesBox.rows.findIndex((row) => row.address === findBytesBox.selected);
}

// The sections of the loaded image in the picker, the choice kept when the
// section is still there.
function populateFindBytesSections() {
  const chosen = elements.findBytesSection.value;
  const options = [new Option("All sections", "")];
  for (const section of state.sections) {
    options.push(new Option(section.name, section.name));
  }
  elements.findBytesSection.replaceChildren(...options);
  elements.findBytesSection.value = state.sections.some((section) => section.name === chosen)
    ? chosen
    : "";
}

// The status line, the message, the button and the list again. The rows
// are the binary's: written as text, never as markup.
function renderFindBytes() {
  elements.findBytesStatus.textContent = findBytesBox.loading
    ? "Searching…"
    : findBytesBox.query === null
      ? ""
      : findBytesStatus({
          shown: findBytesBox.rows.length,
          truncated: findBytesBox.truncated,
          stopped: findBytesBox.stopped,
        });
  elements.findBytesMessage.textContent = findBytesBox.message;
  elements.findBytesMessage.hidden = findBytesBox.message === "";
  elements.findBytesMore.hidden = !findBytesBox.truncated;
  elements.findBytesMore.disabled = findBytesBox.loading;
  elements.findBytesList.replaceChildren(
    ...findBytesBox.rows.map((match) => {
      const row = document.createElement("li");
      row.className = "find-row";
      row.id = `find-${match.address}`;
      row.dataset.address = match.address;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(match.address === findBytesBox.selected));
      const address = document.createElement("span");
      address.className = "mono find-address";
      address.textContent = shownAddress(match.address);
      const where = document.createElement("span");
      where.className = "mono find-where";
      where.textContent = findBytesWhere(match);
      const section = document.createElement("span");
      section.className = "find-section";
      section.textContent = match.section;
      row.append(address, where, section);
      return row;
    }),
  );
  if (selectedFindIndex() >= 0) {
    elements.findBytesList.setAttribute("aria-activedescendant", `find-${findBytesBox.selected}`);
  } else {
    elements.findBytesList.removeAttribute("aria-activedescendant");
  }
}

// Stops the request in flight, if any. The browser drops it; the server may
// finish it, but a stale search holds nothing else up.
function abortFindBytes() {
  if (findBytesBox.controller !== null) {
    Object.assign(findBytesBox, findBytesAfterStop(findBytesBox));
  }
  findBytesBox.controller?.abort();
  findBytesBox.controller = null;
  findBytesBox.loading = false;
}

// A search: `fresh` starts one from the text box and the section picker,
// else the next page of the one held. A search that starts aborts the one
// before; an answer that is not of the newest search is dropped.
async function runFindBytes({ fresh = false } = {}) {
  if (!state.imageId) {
    return;
  }
  if (!fresh && (findBytesBox.loading || !findBytesBox.truncated || findBytesBox.query === null)) {
    return;
  }
  let query = findBytesBox.query;
  if (fresh) {
    const pattern = elements.findBytesPattern.value.trim();
    const checked = parseBytePattern(pattern);
    abortFindBytes();
    if (checked.error !== null || checked.bytes === 0) {
      Object.assign(findBytesBox, {
        query: null,
        rows: [],
        next: null,
        truncated: false,
        stopped: null,
        selected: null,
        message: checked.error ?? "Type a pattern: hex bytes, with ?? for any byte.",
      });
      renderFindBytes();
      return;
    }
    query = { pattern, section: elements.findBytesSection.value };
    Object.assign(findBytesBox, {
      image: state.imageId,
      query,
      rows: [],
      next: null,
      truncated: false,
      stopped: null,
      selected: null,
    });
    elements.findBytesList.scrollTop = 0;
  }
  const image = state.imageId;
  const controller = new AbortController();
  findBytesBox.controller?.abort();
  findBytesBox.controller = controller;
  findBytesBox.loading = true;
  findBytesBox.message = "";
  renderFindBytes();
  let page = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(
      findBytesRequest(image, { ...query, after: fresh ? null : findBytesBox.next }),
      { signal: controller.signal },
    );
    if (response.ok) {
      page = findBytesPage(await response.json());
      failure = "The server did not answer with matches.";
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    if (controller.signal.aborted) {
      return;
    }
  }
  if (findBytesBox.controller !== controller || findBytesBox.image !== image) {
    return;
  }
  findBytesBox.controller = null;
  findBytesBox.loading = false;
  if (page === null) {
    findBytesBox.message = `The search failed. ${failure}`;
    renderFindBytes();
    return;
  }
  const step = findBytesAfterPage(findBytesBox, page);
  Object.assign(findBytesBox, step.box);
  renderFindBytes();
  if (step.selectFirst) {
    selectFind(0, { scroll: false });
  }
}

// Chooses held row `index`: marks it and brings it into view.
function selectFind(index, { scroll = true } = {}) {
  const match = findBytesBox.rows[index];
  if (!match) {
    return;
  }
  findBytesBox.selected = match.address;
  for (const row of findBytesRows()) {
    row.setAttribute("aria-selected", String(row.dataset.address === match.address));
  }
  elements.findBytesList.setAttribute("aria-activedescendant", `find-${match.address}`);
  const row = document.getElementById(`find-${match.address}`);
  if (row && scroll) {
    revealInList(elements.findBytesList, row);
  }
}

// Enter or a click: the listing goes to the match.
function openFind(index) {
  const match = findBytesBox.rows[index];
  if (!match || !state.imageId) {
    return;
  }
  selectFind(index);
  showAddress(match.address);
}

function placeFindBytes() {
  placeOverInspector(elements.findBytesPane);
}

// `b` or the Find bytes button: shows the panel, or hides it.
function toggleFindBytes() {
  if (findBytesOpen()) {
    closeFindBytes();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary to search its bytes.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeImports();
  closeSections();
  closeAnnotations();
  closeFindInstructions();
  closeOverview();
  closeCallPath();
  findBytesBox.opener = document.activeElement;
  elements.findBytesPane.hidden = false;
  elements.findBytesButton.setAttribute("aria-pressed", "true");
  elements.body.dataset.findBytes = "on";
  populateFindBytesSections();
  placeFindBytes();
  renderFindBytes();
  elements.findBytesPattern.focus({ preventScroll: true });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    // On a narrow window the panel is in the page flow, below the listing.
    elements.findBytesPane.scrollIntoView({ block: "nearest" });
  }
}

function closeFindBytes() {
  // A search still on its way is for a panel that is gone.
  abortFindBytes();
  if (!findBytesOpen()) {
    return;
  }
  const inside = elements.findBytesPane.contains(document.activeElement);
  elements.findBytesPane.hidden = true;
  elements.findBytesButton.setAttribute("aria-pressed", "false");
  delete elements.body.dataset.findBytes;
  const opener = findBytesBox.opener;
  findBytesBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. Returns false
// when the focus is elsewhere.
function escapeInFindBytes() {
  if (!findBytesOpen() || !elements.findBytesPane.contains(document.activeElement)) {
    return false;
  }
  closeFindBytes();
  return true;
}

// The image the page shows changed: what the panel holds is of another.
function forgetFindBytes() {
  closeFindBytes();
  Object.assign(findBytesBox, {
    image: null,
    query: null,
    rows: [],
    next: null,
    truncated: false,
    stopped: null,
    selected: null,
    message: "",
  });
  elements.findBytesPattern.value = "";
  populateFindBytesSections();
  renderFindBytes();
}

function installFindBytesHandlers() {
  elements.findBytesButton.addEventListener("click", toggleFindBytes);
  elements.findBytesClose.addEventListener("click", closeFindBytes);
  elements.findBytesForm.addEventListener("submit", (event) => {
    event.preventDefault();
    runFindBytes({ fresh: true });
  });
  elements.findBytesPattern.addEventListener("input", () => {
    // A typo is told while typing; a pattern that is fine says nothing.
    const checked = parseBytePattern(elements.findBytesPattern.value);
    elements.findBytesHint.textContent =
      checked.error ??
      (checked.bytes > 0
        ? `${checked.bytes} ${checked.bytes === 1 ? "byte" : "bytes"}.`
        : "Hex bytes, ?? matches any byte.");
  });
  elements.findBytesPattern.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" && findBytesBox.rows.length > 0) {
      event.preventDefault();
      if (selectedFindIndex() < 0) {
        selectFind(0);
      }
      elements.findBytesList.focus();
    }
  });
  elements.findBytesMore.addEventListener("click", () => runFindBytes());
  elements.findBytesList.addEventListener("click", (event) => {
    const row = event.target.closest(".find-row");
    const index = row
      ? findBytesBox.rows.findIndex((match) => match.address === row.dataset.address)
      : -1;
    if (index >= 0) {
      openFind(index);
    }
  });
  elements.findBytesList.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const at = selectedFindIndex();
    if (event.key === "Enter") {
      event.preventDefault();
      if (at >= 0) {
        openFind(at);
      }
      return;
    }
    if (event.key === " ") {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      event.stopPropagation();
      elements.findBytesPattern.focus();
      elements.findBytesPattern.select();
      return;
    }
    const step = stringsStep(findBytesBox.rows.length, at, event.key, 10);
    if (step === null) {
      return;
    }
    event.preventDefault();
    selectFind(step);
  });
  window.addEventListener("resize", placeFindBytes);
  document.addEventListener("scroll", placeFindBytes, { capture: true, passive: true });
}

// --- Find instructions: the instructions of the image's code by their text
// (WEB-F38). Laid out like Find bytes; the server decodes a bounded amount
// for each request, so a search goes on from the cursor it gives.

// The matches asked of the server at a time; the route cuts a page at 1000.
const FIND_INSTRUCTIONS_PAGE = 100;
// The route's limits on a query.
const FIND_INSTRUCTIONS_MAX_QUERY = 128;
const FIND_INSTRUCTIONS_MAX_WILDCARDS = 8;
// The most requests a search makes by itself after the first one: the
// server decodes a bounded amount for each, and a page that holds fewer
// matches than it wants because of that is asked for again. Past the cap
// More goes on.
const FIND_INSTRUCTIONS_MAX_CONTINUATIONS = 40;
// What the line under the query box says.
const FIND_INSTRUCTIONS_HINT =
  "A mnemonic and operands as the listing shows them; * matches any text. Immediates show as #0x… (mov x0, #0x1), and a space before [ or # is optional (nop[rax]).";

// Checks a query the way the route does, so that a typo is told before a
// request. `{ query, error }`: the query trimmed, and what is wrong with it
// or null. An empty query has no error: there is nothing to ask yet.
function checkInstructionQuery(text) {
  const query = typeof text === "string" ? text.trim() : "";
  if (query === "") {
    return { query, error: null };
  }
  const chars = [...query];
  if (chars.length > FIND_INSTRUCTIONS_MAX_QUERY) {
    return {
      query,
      error: `The query has more than ${FIND_INSTRUCTIONS_MAX_QUERY} characters.`,
    };
  }
  if (/[\u0000-\u001f\u007f-\u009f]/.test(query)) {
    return { query, error: "The query holds a control character." };
  }
  const wildcards = chars.filter((char) => char === "*").length;
  if (wildcards > FIND_INSTRUCTIONS_MAX_WILDCARDS) {
    return {
      query,
      error: `The query has ${wildcards} wildcards (*); at most ${FIND_INSTRUCTIONS_MAX_WILDCARDS} are allowed.`,
    };
  }
  return { query, error: null };
}

// The URL of one page of matches of `q` in the image: after the address
// `after` (the `next` of the page before, or null for the first page), in
// the section `section` (all code when ""). What is no address is not sent.
function findInstructionsRequest(imageId, { q, section = "", after = null, limit = FIND_INSTRUCTIONS_PAGE }) {
  const query = new URLSearchParams({ q: String(q), limit: String(limit) });
  if (typeof section === "string" && section !== "") {
    query.set("section", section);
  }
  const from = after === null ? null : normalAddress(after);
  if (from !== null) {
    query.set("after", from);
  }
  return `/api/images/${encodeURIComponent(imageId)}/find-instructions?${query}`;
}

// A page of the find-instructions route as the panel keeps it: `{ matches,
// complete, next, scanned, stopped }`, each match `{ address, section,
// function, text }` with the address as "0x..." in lower case and `function`
// null or `{ name, address }`. A page that says it goes on but names no
// place to continue from is taken as the last one. Entries the page cannot
// use are left out; an answer of another form is null.
function findInstructionsPage(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.matches)) {
    return null;
  }
  const matches = [];
  const seen = new Set();
  for (const entry of answer.matches) {
    const address = normalAddress(entry?.address);
    // A row has the id of its address: one row for each address.
    if (address === null || seen.has(address)) {
      continue;
    }
    seen.add(address);
    const start = normalAddress(entry.function?.address);
    const name = entry.function?.name;
    matches.push({
      address,
      section: typeof entry.section === "string" ? entry.section : "",
      function:
        start !== null && typeof name === "string" && name !== "" ? { name, address: start } : null,
      text: typeof entry.text === "string" ? entry.text : "",
    });
  }
  const next = answer.complete === false ? normalAddress(answer.next) : null;
  return {
    matches,
    complete: next === null,
    next,
    scanned: Number.isSafeInteger(answer.scanned) ? answer.scanned : null,
    stopped: typeof answer.stopped === "string" ? answer.stopped : null,
  };
}

// Where a match is: the function it is in and the offset in it
// (`_main+0x14`), or "" where the image knows no function there.
function findInstructionsWhere(match) {
  return findBytesWhere(match);
}

// The line over the list. A search the server cut short because it had
// decoded as much as one request may is not an answer that there is no
// more, and the line says so.
function findInstructionsStatus({ shown, complete, stopped, failed = false, progress = null }) {
  // A search that failed says so in the message: the line has no answer.
  if (failed) {
    return "";
  }
  const matches = `${shown} ${shown === 1 ? "instruction" : "instructions"}`;
  if (complete) {
    return shown === 0 ? "No instruction found." : `${matches}.`;
  }
  // Where the search rests: how much of the code it has been through.
  const figure =
    progress === null || progress === undefined
      ? ""
      : ` (${findInstructionsSize(progress.searched)} of ${findInstructionsSize(progress.total)} searched)`;
  if (stopped === "user") {
    const done =
      progress === null || progress === undefined
        ? "Search stopped."
        : `Search stopped. ${findInstructionsSize(progress.searched)} of ${findInstructionsSize(progress.total)} searched.`;
    return shown === 0 ? `${done} More goes on.` : `${done} ${matches} so far. More goes on.`;
  }
  if (stopped === "budget") {
    return shown === 0
      ? `No instruction found in the part searched${figure}. The server stops a search after a set amount of work; More goes on.`
      : `${matches} in the part searched${figure}. More may follow.`;
  }
  return `${matches} so far${figure}. More may follow.`;
}

// The row a key moves to from row `at` of `count`: n and p step round like
// the references (`xrefStep`), the other keys as in the other lists. Null
// for a key that does not move or an empty list.
function findInstructionsStep(count, at, key) {
  // Shift or Caps Lock does not change which letter key was pressed.
  const folded = key === "N" || key === "P" ? key.toLowerCase() : key;
  if (folded === "n" || folded === "p") {
    return xrefStep(count, at, folded === "n" ? 1 : -1);
  }
  return stringsStep(count, at, folded, 10);
}

// The key the list acts on for a key press, or null when it is not the
// list's: while the first key of a two-key shortcut is pending (`c`), the
// next key goes to the shortcut, whatever the list would do with it.
function findInstructionsListKey(key, { prefix = null } = {}) {
  if (prefix !== null) {
    return null;
  }
  return key === "N" || key === "P" ? key.toLowerCase() : key;
}

// Whether a search goes on by itself: the server stopped it on its budget,
// the rows held are fewer than the page wants, and the cap on requests made
// by itself is not reached.
function findInstructionsContinues({ complete, stopped, held, wanted, continuations }) {
  return (
    complete === false &&
    stopped === "budget" &&
    held < wanted &&
    continuations < FIND_INSTRUCTIONS_MAX_CONTINUATIONS
  );
}

// How much of the code a search that stopped after the address `next` has
// searched: `{ searched, total }` in bytes of the executable sections (the
// section named `only`, or all when it is ""), or null when it cannot be
// told. Overlaps of sections are not told apart here, so the figure is a
// guide.
function findInstructionsProgress(next, sections, only = "") {
  const at = addressBigInt(next);
  if (at === null || !Array.isArray(sections)) {
    return null;
  }
  let searched = 0n;
  let total = 0n;
  for (const section of sections) {
    if (section?.executable !== true || (only !== "" && section.name !== only)) {
      continue;
    }
    const start = addressBigInt(section.address);
    const size = addressBigInt(section.size);
    if (start === null || size === null) {
      continue;
    }
    total += size;
    if (at > start) {
      searched += at - start < size ? at - start : size;
    }
  }
  return total === 0n ? null : { searched: Number(searched), total: Number(total) };
}

function findInstructionsSize(bytes) {
  if (bytes >= 1048576) {
    return `${Math.round((bytes / 1048576) * 10) / 10} MiB`;
  }
  if (bytes >= 1024) {
    return `${Math.round((bytes / 1024) * 10) / 10} KiB`;
  }
  return `${bytes} bytes`;
}

// The status line of a search on its way. It is a live region and says the
// same at every request, so that it is announced when the search starts and
// not again with each request that goes on by itself; the progress is in
// `findInstructionsProgressText`, in an element that is not live.
function findInstructionsSearching() {
  return "Searching\u2026 Stop ends the search.";
}

// The status line of the panel as `box` has it: the search's line while it
// is on its way (the same at every request), else the result.
function findInstructionsLine(box, sections) {
  if (box.loading) {
    return findInstructionsSearching();
  }
  if (box.query === null) {
    return "";
  }
  return findInstructionsStatus({
    shown: box.rows.length,
    complete: box.complete,
    stopped: box.stopped,
    failed: box.message !== "",
    progress: box.next === null ? null : findInstructionsProgress(box.next, sections, box.query.section),
  });
}

// What a page that arrived does to the panel, decided before it is drawn:
// `{ box, continues }`, the fields to set and whether the search goes on by
// itself. While it goes on `loading` stays true, so that the live status
// line is not written for the page and again for the request after it.
function findInstructionsAfterPage(box, page, open) {
  const held = new Set(box.rows.map((row) => row.address));
  const rows = [...box.rows, ...page.matches.filter((row) => !held.has(row.address))];
  const continues =
    open &&
    findInstructionsContinues({
      complete: page.complete,
      stopped: page.stopped,
      held: rows.length,
      wanted: box.wanted,
      continuations: box.continuations,
    });
  return {
    box: { rows, next: page.next, complete: page.complete, stopped: page.stopped, loading: continues },
    continues,
    // The list went from empty to non-empty, on whatever page: the first
    // row is chosen, as when the first page brings it.
    selectFirst: box.rows.length === 0 && rows.length > 0,
  };
}

// What the reader's Stop or Esc does to a search on its way: the fields to
// set, none when there is no search to stop. The server did not cut it, so
// the line must not say it did.
function findInstructionsAfterStop(box) {
  return box.query === null || box.complete ? {} : { loading: false, stopped: "user" };
}

// The progress of a search on its way, or "" where it is not known.
function findInstructionsProgressText(progress) {
  return progress === null || progress === undefined
    ? ""
    : `${findInstructionsSize(progress.searched)} of ${findInstructionsSize(progress.total)} of code searched.`;
}

// Reads the answer of the route: `{ page, failure }`, the page or the
// reason there is none. An answer that is no JSON, or of another form, is
// not a server that could not be reached.
async function readFindInstructionsResponse(response) {
  if (!response.ok) {
    return { page: null, failure: await refusal(response) };
  }
  let page = null;
  try {
    page = findInstructionsPage(await response.json());
  } catch (error) {
    page = null;
  }
  return page === null
    ? { page: null, failure: "The server did not answer with matches." }
    : { page, failure: null };
}

// The panel as the page has it, like `findBytesBox`: `rows` are the
// matches held, `query` the search they answer, `next` the address the next
// page starts after, `complete` true on the last page.
const findInsnsBox = {
  controller: null,
  loading: false,
  image: null,
  query: null,
  rows: [],
  next: null,
  complete: true,
  stopped: null,
  selected: null,
  message: "",
  opener: null,
  // The rows the search wants before it rests, and the requests it has
  // made by itself since the reader's last one.
  wanted: FIND_INSTRUCTIONS_PAGE,
  continuations: 0,
};

function findInsnsOpen() {
  return !elements.findInsnsPane.hidden;
}

function selectedInsnIndex() {
  return findInsnsBox.rows.findIndex((row) => row.address === findInsnsBox.selected);
}

// The code sections of the loaded image in the picker, the choice kept when
// the section is still there.
function populateFindInsnsSections() {
  const chosen = elements.findInsnsSection.value;
  const code = state.sections.filter((section) => section.executable === true);
  const options = [new Option("All code", "")];
  for (const section of code) {
    options.push(new Option(section.name, section.name));
  }
  elements.findInsnsSection.replaceChildren(...options);
  elements.findInsnsSection.value = code.some((section) => section.name === chosen) ? chosen : "";
}

// The status line, the message, the button and the list again. The rows
// are the binary's: written as text, never as markup.
function renderFindInstructions() {
  const progress =
    findInsnsBox.query === null || findInsnsBox.next === null
      ? null
      : findInstructionsProgress(findInsnsBox.next, state.sections, findInsnsBox.query.section);
  const status = findInstructionsLine(findInsnsBox, state.sections);
  // A live region is told only of a change.
  if (elements.findInsnsStatus.textContent !== status) {
    elements.findInsnsStatus.textContent = status;
  }
  elements.findInsnsProgress.textContent = findInsnsBox.loading ? findInstructionsProgressText(progress) : "";
  elements.findInsnsMessage.textContent = findInsnsBox.message;
  elements.findInsnsMessage.hidden = findInsnsBox.message === "";
  elements.findInsnsMore.hidden = findInsnsBox.complete;
  elements.findInsnsMore.disabled = findInsnsBox.loading;
  elements.findInsnsStop.hidden = !findInsnsBox.loading;
  elements.findInsnsList.replaceChildren(
    ...findInsnsBox.rows.map((match) => {
      const row = document.createElement("li");
      row.className = "find-row";
      row.id = `find-insn-${match.address}`;
      row.dataset.address = match.address;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(match.address === findInsnsBox.selected));
      const address = document.createElement("span");
      address.className = "mono find-address";
      address.textContent = shownAddress(match.address);
      const text = document.createElement("span");
      text.className = "mono find-text";
      text.textContent = match.text;
      const where = document.createElement("span");
      where.className = "mono find-where";
      where.textContent = findInstructionsWhere(match);
      const section = document.createElement("span");
      section.className = "find-section";
      section.textContent = match.section;
      row.append(address, text, where, section);
      return row;
    }),
  );
  if (selectedInsnIndex() >= 0) {
    elements.findInsnsList.setAttribute("aria-activedescendant", `find-insn-${findInsnsBox.selected}`);
  } else {
    elements.findInsnsList.removeAttribute("aria-activedescendant");
  }
}

// Stops the request in flight, if any. The browser drops it; the server may
// finish it, but a stale search holds nothing else up.
function abortFindInstructions() {
  if (findInsnsBox.controller !== null) {
    Object.assign(findInsnsBox, findInstructionsAfterStop(findInsnsBox));
  }
  findInsnsBox.controller?.abort();
  findInsnsBox.controller = null;
  findInsnsBox.loading = false;
}

// A search: `fresh` starts one from the text box and the section picker,
// `auto` goes on by itself after a page that the server's budget cut short,
// else it is the next page of the one held (More). A search that starts
// aborts the one before; an answer that is not of the newest search is
// dropped, and so is one that comes after the panel was closed or the image
// changed (the controller is gone then).
async function runFindInstructions({ fresh = false, auto = false } = {}) {
  if (!state.imageId) {
    return;
  }
  if (!fresh && ((findInsnsBox.loading && !auto) || findInsnsBox.complete || findInsnsBox.query === null)) {
    return;
  }
  let query = findInsnsBox.query;
  if (fresh) {
    const checked = checkInstructionQuery(elements.findInsnsQuery.value);
    abortFindInstructions();
    if (checked.error !== null || checked.query === "") {
      Object.assign(findInsnsBox, {
        query: null,
        rows: [],
        next: null,
        complete: true,
        stopped: null,
        selected: null,
        message:
          checked.error ?? "Type a mnemonic and operands as the listing shows them, with * for any text.",
      });
      renderFindInstructions();
      return;
    }
    query = { q: checked.query, section: elements.findInsnsSection.value };
    // Not complete until a page says so: a search that is stopped, or fails,
    // before its first page has not found that there is nothing.
    Object.assign(findInsnsBox, {
      image: state.imageId,
      query,
      rows: [],
      next: null,
      complete: false,
      stopped: "budget",
      selected: null,
      wanted: FIND_INSTRUCTIONS_PAGE,
      continuations: 0,
    });
    elements.findInsnsList.scrollTop = 0;
  } else if (auto) {
    findInsnsBox.continuations += 1;
  } else {
    findInsnsBox.wanted = findInsnsBox.rows.length + FIND_INSTRUCTIONS_PAGE;
    findInsnsBox.continuations = 0;
  }
  const image = state.imageId;
  const controller = new AbortController();
  findInsnsBox.controller?.abort();
  findInsnsBox.controller = controller;
  findInsnsBox.loading = true;
  findInsnsBox.message = "";
  renderFindInstructions();
  let read = { page: null, failure: "The server could not be reached." };
  try {
    // A request asks for the rows the page still wants, so that it ends on
    // the limit when it can.
    const limit = Math.max(
      1,
      Math.min(FIND_INSTRUCTIONS_PAGE, findInsnsBox.wanted - findInsnsBox.rows.length),
    );
    const response = await apiFetch(
      findInstructionsRequest(image, { ...query, after: fresh ? null : findInsnsBox.next, limit }),
      { signal: controller.signal },
    );
    read = await readFindInstructionsResponse(response);
  } catch (error) {
    if (controller.signal.aborted) {
      return;
    }
  }
  if (findInsnsBox.controller !== controller || findInsnsBox.image !== image) {
    return;
  }
  findInsnsBox.controller = null;
  const page = read.page;
  if (page === null) {
    findInsnsBox.loading = false;
    findInsnsBox.message = `The search failed. ${read.failure}`;
    renderFindInstructions();
    return;
  }
  // Decided before the draw: a search that goes on keeps its status line.
  const step = findInstructionsAfterPage(findInsnsBox, page, findInsnsOpen());
  Object.assign(findInsnsBox, step.box);
  renderFindInstructions();
  if (step.selectFirst) {
    selectInsn(0, { scroll: false });
  }
  if (step.continues) {
    runFindInstructions({ auto: true });
  }
}

// Chooses held row `index`: marks it and brings it into view.
function selectInsn(index, { scroll = true } = {}) {
  const match = findInsnsBox.rows[index];
  if (!match) {
    return;
  }
  findInsnsBox.selected = match.address;
  for (const row of elements.findInsnsList.querySelectorAll(".find-row")) {
    row.setAttribute("aria-selected", String(row.dataset.address === match.address));
  }
  elements.findInsnsList.setAttribute("aria-activedescendant", `find-insn-${match.address}`);
  const row = document.getElementById(`find-insn-${match.address}`);
  if (row && scroll) {
    revealInList(elements.findInsnsList, row);
  }
}

// Enter, a click, n or p: the listing goes to the match. The focus stays in
// the list, so that n and p go on.
function openInsn(index) {
  const match = findInsnsBox.rows[index];
  if (!match || !state.imageId) {
    return;
  }
  selectInsn(index);
  showAddress(match.address);
  elements.findInsnsList.focus({ preventScroll: true });
}

function placeFindInstructions() {
  placeOverInspector(elements.findInsnsPane);
}

// `a` or the Find instructions button: shows the panel, or hides it.
function toggleFindInstructions() {
  if (findInsnsOpen()) {
    closeFindInstructions();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary to search its instructions.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeImports();
  closeSections();
  closeAnnotations();
  closeFindBytes();
  closeOverview();
  closeCallPath();
  findInsnsBox.opener = document.activeElement;
  elements.findInsnsPane.hidden = false;
  elements.findInsnsButton.setAttribute("aria-pressed", "true");
  elements.body.dataset.findInstructions = "on";
  populateFindInsnsSections();
  placeFindInstructions();
  renderFindInstructions();
  elements.findInsnsQuery.focus({ preventScroll: true });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    // On a narrow window the panel is in the page flow, below the listing.
    elements.findInsnsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeFindInstructions() {
  // A search still on its way is for a panel that is gone.
  abortFindInstructions();
  if (!findInsnsOpen()) {
    return;
  }
  const inside = elements.findInsnsPane.contains(document.activeElement);
  elements.findInsnsPane.hidden = true;
  elements.findInsnsButton.setAttribute("aria-pressed", "false");
  delete elements.body.dataset.findInstructions;
  const opener = findInsnsBox.opener;
  findInsnsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. Returns false
// when the focus is elsewhere.
function escapeInFindInstructions() {
  if (!findInsnsOpen() || !elements.findInsnsPane.contains(document.activeElement)) {
    return false;
  }
  closeFindInstructions();
  return true;
}

// The image the page shows changed: what the panel holds is of another.
function forgetFindInstructions() {
  closeFindInstructions();
  Object.assign(findInsnsBox, {
    image: null,
    query: null,
    rows: [],
    next: null,
    complete: true,
    stopped: null,
    selected: null,
    message: "",
  });
  elements.findInsnsQuery.value = "";
  populateFindInsnsSections();
  renderFindInstructions();
}

function installFindInstructionsHandlers() {
  elements.findInsnsButton.addEventListener("click", toggleFindInstructions);
  elements.findInsnsClose.addEventListener("click", closeFindInstructions);
  elements.findInsnsForm.addEventListener("submit", (event) => {
    event.preventDefault();
    runFindInstructions({ fresh: true });
  });
  elements.findInsnsQuery.addEventListener("input", () => {
    // A typo is told while typing; a query that is fine says nothing.
    elements.findInsnsHint.textContent =
      checkInstructionQuery(elements.findInsnsQuery.value).error ?? FIND_INSTRUCTIONS_HINT;
  });
  elements.findInsnsQuery.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" && findInsnsBox.rows.length > 0) {
      event.preventDefault();
      if (selectedInsnIndex() < 0) {
        selectInsn(0);
      }
      elements.findInsnsList.focus();
    }
  });
  elements.findInsnsMore.addEventListener("click", () => runFindInstructions());
  elements.findInsnsStop.addEventListener("click", () => {
    // The rows held stay; More goes on from where the search was.
    abortFindInstructions();
    renderFindInstructions();
    elements.findInsnsList.focus({ preventScroll: true });
  });
  elements.findInsnsList.addEventListener("click", (event) => {
    const row = event.target.closest(".find-row");
    const index = row
      ? findInsnsBox.rows.findIndex((match) => match.address === row.dataset.address)
      : -1;
    if (index >= 0) {
      openInsn(index);
    }
  });
  elements.findInsnsList.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    // The first key of a shortcut of two keys is pending: this key is its
    // second, and the page takes it.
    const key = findInstructionsListKey(event.key, { prefix: state.keyPrefix });
    if (key === null) {
      return;
    }
    const at = selectedInsnIndex();
    if (key === "Enter") {
      event.preventDefault();
      if (at >= 0) {
        openInsn(at);
      }
      return;
    }
    if (key === " ") {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (key === "/") {
      event.preventDefault();
      event.stopPropagation();
      elements.findInsnsQuery.focus();
      elements.findInsnsQuery.select();
      return;
    }
    const step = findInstructionsStep(findInsnsBox.rows.length, at, key);
    if (step === null) {
      return;
    }
    // In the list n and p are this list's, not the rename key.
    event.preventDefault();
    event.stopPropagation();
    if (key === "n" || key === "p") {
      openInsn(step);
    } else {
      selectInsn(step);
    }
  });
  window.addEventListener("resize", placeFindInstructions);
  document.addEventListener("scroll", placeFindInstructions, { capture: true, passive: true });
}

// --- The functions of the bound project (WEB-F06).
//
// A virtual list over every function of the project: the scroll height
// comes from the count the server gives, only the rows in view (and a few
// more each side) are in the document, and the pages they are in are read
// as the reader scrolls. The filter and the order are the server's. A page
// is read by the key the page before gave when that page is held, and by
// position when it is not (a jump with the End key or the scroll bar),
// because no key leads to it.

// Rows asked of the server at a time; the route refuses more than 1000.
const FUNCTIONS_PAGE = 100;
// The most rows a page can be asked to hold.
const FUNCTIONS_MAX_PAGE = 1000;
// The height of a row in CSS pixels. The style sheet gives the rows this
// height; the layout of the list is computed from it.
const FUNCTIONS_ROW_HEIGHT = 28;
// Rows drawn above and below the ones in view.
const FUNCTIONS_OVERSCAN = 6;
// The tallest scroll area the list asks a browser for. Chrome stops at
// about 33 million pixels, Firefox at 17 million; past this the area is
// squeezed and a pixel of scroll is more than a row.
const FUNCTIONS_MAX_HEIGHT = 16_000_000;
// Pages the list keeps. The ones farthest from the last page that arrived
// go first.
const FUNCTIONS_KEPT_PAGES = 40;
// The wait after a key in the filter before the server is asked.
const FUNCTIONS_FILTER_DELAY = 250;
// How long the view must rest on the same pages before a page that only a
// position leads to is asked for. A scroll bar dragged across the list
// passes thousands of pages in a second; none of them is asked for.
const FUNCTIONS_SETTLE_MS = 100;
// The most page requests on their way at once. The server reads one request
// at a time, and a request that is given up may still be read.
const FUNCTIONS_IN_FLIGHT = 2;
const FUNCTIONS_SORTS = ["address", "name"];

// The URL of one page of the functions route: of the order `sort` and the
// functions whose name contains `filter`, after the key `after` (the `next`
// of the page before) or else from row `offset`; the first page has
// neither. `total: false` asks for no count, for a list that has it. What the
// server would refuse is not sent.
function functionsRequest(
  projectId,
  {
    sort = "address",
    filter = "",
    after = null,
    offset = null,
    limit = FUNCTIONS_PAGE,
    total = true,
  } = {},
) {
  const rows = Number.isInteger(limit)
    ? Math.min(Math.max(limit, 1), FUNCTIONS_MAX_PAGE)
    : FUNCTIONS_PAGE;
  const query = new URLSearchParams({
    limit: String(rows),
    sort: FUNCTIONS_SORTS.includes(sort) ? sort : "address",
  });
  if (typeof filter === "string" && filter !== "") {
    query.set("name", filter);
  }
  if (typeof after === "string" && after !== "") {
    query.set("after", after);
  } else if (Number.isSafeInteger(offset) && offset > 0) {
    query.set("offset", String(offset));
  }
  // The count is asked for in words; a page whose reader has it already
  // asks for none.
  query.set("total", total === false ? "0" : "1");
  return `/api/projects/${encodeURIComponent(projectId)}/functions?${query}`;
}

// A page of the route as the list keeps it: `{ rows, next, total, sort }`,
// each row `{ address, name, seeds }` with the address as "0x..." in lower
// case and a null name for a function without one. `next` is null on the
// last page, `total` and `sort` null when the answer has none the page can
// use. A row is where its position says, so an answer with an entry that is
// no function, or of another form, is no page: null.
function functionsPage(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.functions)) {
    return null;
  }
  const rows = [];
  for (const entry of answer.functions) {
    const address = normalAddress(entry?.address);
    if (address === null) {
      return null;
    }
    rows.push({
      address,
      name: typeof entry.name === "string" && entry.name !== "" ? entry.name : null,
      seeds: Array.isArray(entry.seeds) ? entry.seeds.filter((seed) => typeof seed === "string") : [],
    });
  }
  return {
    rows,
    next: typeof answer.next === "string" && answer.next !== "" ? answer.next : null,
    total: Number.isSafeInteger(answer.total) && answer.total >= 0 ? answer.total : null,
    sort: FUNCTIONS_SORTS.includes(answer.sort) ? answer.sort : null,
  };
}

// Which rows of a list of `total` are in the document when the box, `viewport`
// pixels high, is scrolled to `scrollTop`: rows `first` up to (not including)
// `last`, the row `first` at `top` pixels from the top of the scroll area,
// which is `height` pixels high. The rows in view and `overscan` more each
// side; each row is `rowHeight` high. A list taller than `maxHeight` is
// squeezed: the scroll area is `maxHeight` high and the position in it is the
// same share of the list, so that the first row is at the top and the last
// row at the bottom. No count yet, or none to show: no rows.
function functionsWindow({
  scrollTop = 0,
  viewport = 0,
  total = null,
  rowHeight = FUNCTIONS_ROW_HEIGHT,
  overscan = FUNCTIONS_OVERSCAN,
  maxHeight = FUNCTIONS_MAX_HEIGHT,
} = {}) {
  if (!Number.isSafeInteger(total) || total <= 0) {
    return { first: 0, last: 0, top: 0, height: 0 };
  }
  const squeezed = total * rowHeight > maxHeight;
  const height = squeezed ? maxHeight : total * rowHeight;
  const reach = Math.max(height - viewport, 0);
  const at = Math.min(Math.max(Number.isFinite(scrollTop) ? scrollTop : 0, 0), reach);
  const inView = viewport / rowHeight;
  const topRow = squeezed
    ? reach === 0
      ? 0
      : (at / reach) * Math.max(total - inView, 0)
    : at / rowHeight;
  const first = Math.max(Math.floor(topRow) - overscan, 0);
  const last = Math.min(Math.ceil(topRow + inView) + overscan, total);
  return {
    first,
    last,
    top: squeezed ? at - (topRow - first) * rowHeight : first * rowHeight,
    height,
  };
}

// The scroll position that brings row `index` into view with the least
// movement, or null when it is in view already (or is no row of the list).
// A row below the view ends where the box ends, a row above starts at its
// top. In a squeezed list the position is right to the row.
function functionsScrollFor(
  index,
  {
    scrollTop = 0,
    viewport = 0,
    total = null,
    rowHeight = FUNCTIONS_ROW_HEIGHT,
    maxHeight = FUNCTIONS_MAX_HEIGHT,
  } = {},
) {
  if (!Number.isSafeInteger(total) || !Number.isInteger(index) || index < 0 || index >= total) {
    return null;
  }
  const squeezed = total * rowHeight > maxHeight;
  const height = squeezed ? maxHeight : total * rowHeight;
  const reach = Math.max(height - viewport, 0);
  const at = Math.min(Math.max(scrollTop, 0), reach);
  const inView = viewport / rowHeight;
  const slack = 1e-6;
  const topRow = squeezed
    ? reach === 0
      ? 0
      : (at / reach) * Math.max(total - inView, 0)
    : at / rowHeight;
  let target;
  if (index < topRow - slack) {
    target = index;
  } else if (index + 1 > topRow + inView + slack) {
    target = Math.max(index + 1 - inView, 0);
  } else {
    return null;
  }
  const scroll = squeezed
    ? (target / Math.max(total - inView, slack)) * reach
    : target * rowHeight;
  return Math.min(Math.max(scroll, 0), reach);
}

// The pages of one listing: the rows read so far and where each came from.
// The list is of one `sort` and `filter`; `reset` starts another listing
// and an answer to a question asked of the one before is dropped. `plan`
// says which pages the rows from `first` to `last` need and marks them as
// asked; `accept` or `fail` answers one of them.
function createFunctionList({ size = FUNCTIONS_PAGE, kept = FUNCTIONS_KEPT_PAGES } = {}) {
  let pages = new Map();
  const list = {
    generation: 0,
    size,
    sort: "address",
    filter: "",
    // The number of rows of the listing, null until a page says.
    total: null,
    // True after `refresh`: the count is read again with the next pages.
    recount: false,
    // Whether a request begun now asks for the count.
    get counting() {
      return list.total === null || list.recount;
    },
    // How many pages are held (read, not asked for).
    get held() {
      return [...pages.values()].filter((entry) => entry.state === "loaded").length;
    },
    get failed() {
      return [...pages.values()].some((entry) => entry.state === "failed");
    },
    // What went wrong with the first page that failed, or "".
    get failure() {
      for (const entry of pages.values()) {
        if (entry.state === "failed") {
          return entry.message;
        }
      }
      return "";
    },
    // The requests on their way: the tickets of the pages asked for.
    get loading() {
      return [...pages.values()].filter((entry) => entry.state === "loading").map((entry) => entry.ticket);
    },
    reset({ sort = "address", filter = "" } = {}) {
      list.generation += 1;
      list.sort = FUNCTIONS_SORTS.includes(sort) ? sort : "address";
      list.filter = typeof filter === "string" ? filter : "";
      list.total = null;
      list.recount = false;
      pages = new Map();
    },
    // The rows are read again, for names that have changed: the listing, its
    // length and so the place of the reader stay; the answers on their way
    // and the rows held go, and the count is read again with the next pages.
    refresh() {
      list.generation += 1;
      list.recount = true;
      pages = new Map();
    },
    // The state of page `page`: "loading", "loaded", "failed" or null.
    state(page) {
      return pages.get(page)?.state ?? null;
    },
    // What is known of row `index`: "loaded", "loading", "failed" or
    // "missing" (not asked for).
    rowState(index) {
      const entry = Number.isInteger(index) && index >= 0 ? pages.get(Math.floor(index / size)) : null;
      if (entry?.state === "loaded") {
        return list.row(index) === null ? "missing" : "loaded";
      }
      return entry?.state ?? "missing";
    },
    // The row at `index`, or null when its page is not held.
    row(index) {
      if (!Number.isInteger(index) || index < 0) {
        return null;
      }
      const entry = pages.get(Math.floor(index / size));
      return entry?.state === "loaded" ? (entry.rows[index % size] ?? null) : null;
    },
    // The requests the rows `first` up to `last` need: each `{ generation,
    // page, after, offset }`, with the key of the page before when that is
    // held and its position when not. Until the count is known only the
    // first page is asked for. A page asked for, held or failed is not
    // asked for again.
    plan(first, last) {
      const found = list.wanted(first, last);
      found.forEach(list.begin);
      return found;
    },
    // The requests `plan` would make, not yet marked as asked: the caller
    // says which of them it sends, with `begin`.
    wanted(first, last) {
      const found = [];
      const count = list.total === null ? 1 : Math.ceil(list.total / size);
      const from = list.total === null ? 0 : Math.max(Math.floor(first / size), 0);
      const to = Math.min(Math.floor((Math.max(last, first + 1) - 1) / size), count - 1);
      for (let page = from; page <= to; page += 1) {
        if (pages.has(page)) {
          continue;
        }
        const before = pages.get(page - 1);
        const after = page > 0 && before?.state === "loaded" ? before.next : null;
        found.push({
          generation: list.generation,
          page,
          after,
          offset: page === 0 || after !== null ? null : page * size,
        });
      }
      return found;
    },
    // Marks the page of `ticket` as asked for.
    begin(ticket) {
      pages.set(ticket.page, { state: "loading", ticket, counted: list.counting });
    },
    // Gives up a request on its way: its page is as if never asked for, and
    // an answer that comes anyway is not used. False when it is not on its
    // way (answered, failed, or of an older listing).
    cancel(ticket) {
      if (ticket.generation !== list.generation || pages.get(ticket.page)?.ticket !== ticket) {
        return false;
      }
      return pages.get(ticket.page).state === "loading" && pages.delete(ticket.page);
    },
    // Takes the answer to a request, a `functionsPage`. False for an
    // answer to a question of an older listing, one asked for no longer,
    // or one of another order than the list's.
    accept(ticket, page) {
      if (!list.asked(ticket)) {
        return false;
      }
      if (page.sort !== null && page.sort !== list.sort) {
        return false;
      }
      pages.set(ticket.page, { state: "loaded", rows: page.rows.slice(0, size), next: page.next });
      if (page.total !== null) {
        list.total = page.total;
        list.recount = false;
      }
      // The pages farthest from this one go first.
      while (list.held > kept) {
        let farthest = null;
        for (const [number, entry] of pages) {
          if (
            entry.state === "loaded" &&
            (farthest === null ||
              Math.abs(number - ticket.page) > Math.abs(farthest - ticket.page))
          ) {
            farthest = number;
          }
        }
        pages.delete(farthest);
      }
      return true;
    },
    // Marks the page of a request that failed; false for an old request.
    fail(ticket, message = "") {
      if (!list.asked(ticket)) {
        return false;
      }
      pages.set(ticket.page, { state: "failed", message });
      return true;
    },
    // Takes what came for `ticket`: `page` (a `functionsPage`), or null and
    // the `failure` that says why there is none. "stale" for a request of a
    // listing that is gone or one given up, "failed" when the answer is no
    // page of this listing (another order, no count where the count was
    // asked for, fewer rows than the count says: nothing in the list would
    // ever fill them), else "loaded". A failure is kept, with its words, and
    // can be asked again.
    take(ticket, page, failure = "") {
      if (!list.asked(ticket)) {
        return "stale";
      }
      let problem = failure;
      if (page === null) {
        problem ||= "The server did not answer with functions.";
      } else if (page.sort !== null && page.sort !== list.sort) {
        problem = "The server answered in another order.";
      } else if (pages.get(ticket.page).counted && page.total === null) {
        problem = "The server did not say how many functions there are.";
      } else {
        const total = page.total ?? list.total;
        const due = total === null ? 0 : Math.max(Math.min(size, total - ticket.page * size), 0);
        if (page.rows.length < due) {
          problem = "The server answered with fewer functions than it counts.";
        }
      }
      if (problem !== "") {
        list.fail(ticket, problem);
        return "failed";
      }
      list.accept(ticket, page);
      return "loaded";
    },
    // Whether `ticket` is a request on its way for this listing.
    asked(ticket) {
      const entry = pages.get(ticket.page);
      return ticket.generation === list.generation && entry?.state === "loading" && entry.ticket === ticket;
    },
    // Lets the pages that failed be asked for again.
    retry() {
      for (const [number, entry] of [...pages]) {
        if (entry.state === "failed") {
          pages.delete(number);
        }
      }
    },
  };
  return list;
}

// Which of the pages the view needs are asked of the server, and which
// requests are given up, as the view moves over time. `look` is called with
// the rows in view, `first` up to `last`, at the time `now` (milliseconds),
// whenever the view may have moved or an answer has come; it marks what it
// sends as asked of `list` and answers `{ send, abort, wait }`: the tickets
// to send, the tickets on their way to give up (the caller aborts their
// requests), and when to look again if a page is being waited for.
//
// A page that a key leads to (the one after a page held, and the first) is
// sent as soon as it is wanted: one comes after the other as the answers do,
// which is how a list is read from its top. A page that only a position
// leads to is a jump, and is sent once the view has rested on the same pages
// for `settle` ms, or at once when `immediate` says the reader asked for it
// (a key). At most `inflight` requests are on their way; the pages the rows
// in view are in come before the pages read ahead (`ahead` rows each side),
// and a request for a page the view has moved away from is given up.
function createFunctionFetcher(
  list,
  { settle = FUNCTIONS_SETTLE_MS, inflight = FUNCTIONS_IN_FLIGHT, ahead = FUNCTIONS_PAGE / 2 } = {},
) {
  let place = "";
  let since = 0;
  return {
    look({ first, last, now, immediate = false }) {
      const size = list.size;
      const from = Math.max(first, 0);
      const to = Math.max(last, from + 1);
      const needed = [Math.floor(from / size), Math.floor((to - 1) / size)];
      const near = [Math.floor(Math.max(from - ahead, 0) / size), Math.floor((to - 1 + ahead) / size)];
      // The view has moved when the pages the rows are in are others.
      const here = `${list.generation}:${needed[0]}:${needed[1]}`;
      if (here !== place) {
        place = here;
        since = now;
      }
      if (immediate) {
        since = Math.min(since, now - settle);
      }
      const abort = [];
      if (list.total !== null) {
        for (const ticket of list.loading) {
          if ((ticket.page < near[0] || ticket.page > near[1]) && list.cancel(ticket)) {
            abort.push(ticket);
          }
        }
      }
      const rank = (ticket) => (ticket.page >= needed[0] && ticket.page <= needed[1] ? 0 : 1);
      const wanted = list
        .wanted(Math.max(from - ahead, 0), to + ahead)
        .sort(
          (a, b) =>
            rank(a) - rank(b) ||
            (rank(a) === 0
              ? a.page - b.page
              : Math.abs(a.page - needed[0]) - Math.abs(b.page - needed[0])),
        );
      const rested = now - since >= settle;
      let room = Math.max(inflight - list.loading.length, 0);
      let wait = null;
      const send = [];
      for (const ticket of wanted) {
        if (ticket.after === null && ticket.page !== 0 && !rested) {
          wait = Math.max(settle - (now - since), 1);
        } else if (room > 0) {
          list.begin(ticket);
          send.push(ticket);
          room -= 1;
        }
      }
      return { send, abort, wait };
    },
  };
}

// The line over the list: how many functions match the filter of how many
// the project has (`all`, in address order with no filter, null while not
// known), or how many there are. In name order the functions without a name
// are not listed, which the line says. `loading` is true while the first page
// is on its way.
function functionsCountText({ total = null, all = null, filter = "", sort = "address", loading = false } = {}) {
  if (!Number.isSafeInteger(total) || total < 0) {
    return loading ? "Reading the functions…" : "";
  }
  const count = (value) => String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  const known = Number.isSafeInteger(all) && all >= 0;
  if (filter !== "") {
    if (total === 0) {
      return known ? `No function matches \u00b7 0 of ${count(all)}` : "No function matches";
    }
    return known ? `${count(total)} of ${count(all)}` : `${count(total)} match`;
  }
  if (total === 0 && sort === "name" && !known) {
    return "No function has a name.";
  }
  if (total === 0 && (sort === "address" || !known || all === 0)) {
    return "The project has no functions.";
  }
  if (sort === "name" && known && total < all) {
    return `${count(total)} named of ${count(all)}`;
  }
  // The count of all the functions is not known (yet): the named ones are
  // all there is to say.
  if (sort === "name" && !known) {
    return `${count(total)} named`;
  }
  return `${count(total)} ${total === 1 ? "function" : "functions"}`;
}

// The number of all the functions of the project, from what the list has
// read: only an answer of the whole listing (address order, no filter) says
// it. `current` is what was known; a page that does not say keeps it.
function functionsKnownTotal(current, { sort, filter, total }) {
  return sort === "address" && filter === "" && Number.isSafeInteger(total) && total >= 0
    ? total
    : current;
}

// Whether the count of all the functions has to be asked for: the list is in
// the name order or filtered, so that no page of it says, the first page has
// come, and it was not asked for yet.
function functionsNeedsAll({ all, sort, filter, total, asked }) {
  return all === null && !asked && total !== null && (sort !== "address" || filter !== "");
}

// Writes `text` into `node` when it is not what it shows. A live region
// announces what is written to it, the same text too, and a list that draws
// every frame of a scroll would say the same thing sixty times a second.
function setTextIfChanged(node, text) {
  if (node.textContent === text) {
    return false;
  }
  node.textContent = text;
  return true;
}

// What a row shows, as text: the address, and the name with the characters
// that would hide or reorder text escaped like a string's (a name is the
// binary's own text). A function without a name says so in words.
function functionRowParts(row) {
  const unnamed = row.name === null || row.name === undefined || row.name === "";
  return {
    address: row.address,
    name: unnamed ? "(unnamed)" : stringDisplay(row.name),
    unnamed,
  };
}

// The list as the page has it. `list` holds the rows; `all` is the number of
// functions of the project (known once a page of the whole list has come);
// `active` the index of the chosen row, null for none; `project` the project
// the rows are of.
const functionsBox = {
  list: createFunctionList(),
  project: null,
  all: null,
  // Whether the count of all the functions was asked for.
  allAsked: false,
  active: null,
  timer: null,
  frame: 0,
  opener: null,
  // The requests on their way, by ticket, each with the means to give it up.
  requests: new Map(),
  // The wait for the view to rest, when a page is waiting for it.
  settleTimer: null,
  watcher: null,
};
functionsBox.fetcher = createFunctionFetcher(functionsBox.list);

// Gives up every request on its way: the listing they were for is gone.
function abortFunctionRequests() {
  for (const controller of functionsBox.requests.values()) {
    controller?.abort();
  }
  functionsBox.requests.clear();
  clearTimeout(functionsBox.settleTimer);
  functionsBox.settleTimer = null;
}

function functionsOpen() {
  return !elements.functionsPane.hidden;
}

// How many rows fit in the box, for the Page keys.
function functionsRowsInView() {
  return Math.max(Math.floor(elements.functionsList.clientHeight / FUNCTIONS_ROW_HEIGHT) - 1, 1);
}

function functionsView() {
  return {
    scrollTop: elements.functionsList.scrollTop,
    viewport: elements.functionsList.clientHeight,
    total: functionsBox.list.total,
  };
}

// One row of the list: row `index`, `row` read or null while its page is on
// its way. The binary's text goes in as text nodes, never as markup.
function functionRowNode(index, row, top, state = row === null ? "loading" : "loaded") {
  const node = document.createElement("div");
  node.className = "functions-row";
  node.id = `function-${index}`;
  node.dataset.index = String(index);
  node.style.top = `${top}px`;
  node.setAttribute("role", "option");
  node.setAttribute("aria-posinset", String(index + 1));
  node.setAttribute("aria-setsize", String(functionsBox.list.total));
  node.setAttribute("aria-selected", String(index === functionsBox.active));
  const address = document.createElement("span");
  address.className = "mono functions-address";
  const name = document.createElement("span");
  name.className = "functions-name";
  if (row === null && state === "failed") {
    // Not busy: nothing is on its way. The line over the list says why.
    node.classList.add("is-failed");
    name.textContent = "Could not be read";
  } else if (row === null) {
    node.classList.add("is-pending");
    node.setAttribute("aria-busy", "true");
    name.textContent = "…";
  } else {
    const parts = functionRowParts(row);
    address.textContent = parts.address;
    name.textContent = parts.name;
    node.title = `${parts.address} ${parts.name}`;
    if (parts.unnamed) {
      name.classList.add("is-unnamed");
    }
  }
  node.append(address, name);
  return node;
}

// The status line, the buttons and the rows in the document for the scroll
// position the box is at; then the pages those rows need are asked for.
function renderFunctions({ immediate = false } = {}) {
  const list = functionsBox.list;
  if (functionsBox.active !== null && list.total !== null && functionsBox.active >= list.total) {
    // The listing came out shorter (a rename that took a name away).
    functionsBox.active = null;
  }
  const found = functionsWindow({ ...functionsView() });
  elements.functionsSpace.style.height = `${found.height}px`;
  const rows = [];
  for (let index = found.first; index < found.last; index += 1) {
    rows.push(
      functionRowNode(
        index,
        list.row(index),
        found.top + (index - found.first) * FUNCTIONS_ROW_HEIGHT,
        list.rowState(index),
      ),
    );
  }
  elements.functionsSpace.replaceChildren(...rows);
  const shown = functionsBox.active !== null && document.getElementById(`function-${functionsBox.active}`);
  if (shown) {
    elements.functionsList.setAttribute("aria-activedescendant", `function-${functionsBox.active}`);
  } else if (elements.functionsList.hasAttribute("aria-activedescendant")) {
    elements.functionsList.removeAttribute("aria-activedescendant");
  }
  // The live regions are written when what they say changes, not per frame.
  setTextIfChanged(
    elements.functionsStatus,
    functionsCountText({
      total: list.total,
      all: functionsBox.all,
      filter: list.filter,
      sort: list.sort,
      loading: functionsBox.project !== null && !list.failed,
    }),
  );
  const message = list.failed ? `The functions could not be read. ${list.failure}`.trim() : "";
  setTextIfChanged(elements.functionsMessage, message);
  if (elements.functionsMessage.hidden !== (message === "")) {
    elements.functionsMessage.hidden = message === "";
  }
  if (elements.functionsRetry.hidden === list.failed) {
    elements.functionsRetry.hidden = !list.failed;
  }
  // The count of all the functions, when this listing cannot tell it.
  if (
    functionsNeedsAll({
      all: functionsBox.all,
      sort: list.sort,
      filter: list.filter,
      total: list.total,
      asked: functionsBox.allAsked,
    })
  ) {
    readAllFunctions(functionsBox.project);
  }
  // The pages the rows need, and a few rows more each side, are read
  // where the view rests; a key press is where the reader wants to be.
  loadFunctions(found.first, found.last, immediate);
}

// Draws the list once for the scrolling that came since the last drawing.
function scheduleFunctions() {
  if (functionsBox.frame !== 0) {
    return;
  }
  functionsBox.frame = window.requestAnimationFrame(() => {
    functionsBox.frame = 0;
    if (functionsOpen()) {
      renderFunctions();
    }
  });
}

// Reads the pages the rows `first` up to `last` need, as the fetcher says:
// not while the view is on the move, a few at a time, and the requests for
// pages the view has left are given up. Each answer is used only if the list
// it was asked for is still the list: a newer filter or order has started
// another one.
function loadFunctions(first, last, immediate = false) {
  clearTimeout(functionsBox.settleTimer);
  functionsBox.settleTimer = null;
  if (!projectShown() || functionsBox.project === null) {
    return;
  }
  const list = functionsBox.list;
  const { sort, filter } = list;
  const project = functionsBox.project;
  // The count comes with the first page (and with the first pages after a
  // refresh); the pages after those do not ask.
  const counting = list.counting;
  const seen = functionsBox.fetcher.look({ first, last, now: performance.now(), immediate });
  for (const ticket of seen.abort) {
    functionsBox.requests.get(ticket)?.abort();
    functionsBox.requests.delete(ticket);
  }
  for (const ticket of seen.send) {
    readFunctionPage(ticket, project, sort, filter, counting);
  }
  if (seen.wait !== null) {
    functionsBox.settleTimer = window.setTimeout(() => {
      functionsBox.settleTimer = null;
      if (functionsOpen()) {
        renderFunctions();
      }
    }, seen.wait);
  }
}

async function readFunctionPage(ticket, project, sort, filter, total) {
  const list = functionsBox.list;
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  functionsBox.requests.set(ticket, controller);
  let page = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(
      functionsRequest(project, {
        sort,
        filter,
        after: ticket.after,
        offset: ticket.offset,
        total,
      }),
      controller ? { signal: controller.signal } : {},
    );
    if (response.ok) {
      failure = "The server did not answer with functions.";
      page = functionsPage(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  functionsBox.requests.delete(ticket);
  // Given up, or of a listing that is no more: nothing to show for it. A
  // page that is none, or that the list cannot use, is a failure with its
  // words and its retry, never a wait.
  const taken = list.take(ticket, page, page === null ? failure : "");
  if (taken === "stale") {
    return;
  }
  if (taken === "loaded") {
    functionsBox.all = functionsKnownTotal(functionsBox.all, { sort, filter, total: page.total });
  }
  if (functionsOpen()) {
    renderFunctions();
  }
}

// The number of all the functions of the project, for a listing that cannot
// say it (the name order, a filter): one request for one row, once for a
// project. A project that is another by the time it comes is not changed.
async function readAllFunctions(project) {
  functionsBox.allAsked = true;
  let found = null;
  try {
    const response = await apiFetch(functionsRequest(project, { limit: 1 }));
    found = response.ok ? functionsPage(await response.json()) : null;
  } catch (error) {
    // The line says what the list knows.
  }
  if (found !== null && found.total !== null && functionsBox.project === project) {
    functionsBox.all = functionsKnownTotal(functionsBox.all, { sort: "address", filter: "", total: found.total });
    if (functionsOpen()) {
      renderFunctions();
    }
  }
}

// Starts the listing again with the order and the filter of the controls:
// the first page is read, the list is at its top and no row is chosen. What
// is on its way for the listing before is given up.
function restartFunctions() {
  abortFunctionRequests();
  clearTimeout(functionsBox.timer);
  functionsBox.timer = null;
  functionsBox.list.reset({
    sort: elements.functionsSort.value,
    filter: elements.functionsFilter.value,
  });
  functionsBox.active = null;
  functionsBox.allAsked = functionsBox.all !== null;
  functionsBox.project = projectShown() ? state.project.id : null;
  elements.functionsList.scrollTop = 0;
  renderFunctions({ immediate: true });
}

// A rename or its undo changes names, and with them the rows and their
// order: the rows are read again where the list is. The reader keeps their
// place and the row they chose; the rows in view are read again, and the
// count with them.
function refreshFunctions() {
  if (functionsBox.project === null) {
    return;
  }
  abortFunctionRequests();
  functionsBox.list.refresh();
  if (functionsOpen()) {
    renderFunctions({ immediate: true });
  }
}

// Chooses row `index` and, unless `reveal` is false, scrolls so that it is
// in view; the rows are drawn at once, not at the next frame.
function selectFunction(index, { reveal = true } = {}) {
  const total = functionsBox.list.total;
  if (!Number.isSafeInteger(total) || index < 0 || index >= total) {
    return;
  }
  functionsBox.active = index;
  const scrollTop = reveal ? functionsScrollFor(index, functionsView()) : null;
  if (scrollTop !== null) {
    elements.functionsList.scrollTop = scrollTop;
  }
  renderFunctions({ immediate: true });
}

// Enter or a click: the listing goes to the function, through the page's
// history like any other place.
function openFunction(index) {
  const row = functionsBox.list.row(index);
  if (row === null || !projectShown()) {
    return;
  }
  selectFunction(index);
  showAddress(row.address);
}

// The first row of the list that is wholly or partly in view.
function firstFunctionInView() {
  const found = functionsWindow({ ...functionsView() });
  const view = functionsView();
  return Math.min(
    Math.max(Math.floor(found.first + (view.scrollTop - found.top) / FUNCTIONS_ROW_HEIGHT), 0),
    Math.max((functionsBox.list.total ?? 1) - 1, 0),
  );
}

// On a wide window the panel is laid over the inspector column, like the
// pseudocode and the strings; on a narrow one it is part of the page flow.
function placeOverInspector(pane) {
  if (pane.hidden) {
    return;
  }
  const column = elements.inspectorPane.getBoundingClientRect();
  if (window.matchMedia("(max-width: 80rem)").matches || column.width === 0) {
    pane.style.cssText = "";
    return;
  }
  const top = Math.max(column.top, 0);
  const bottom = Math.min(column.bottom, window.innerHeight);
  pane.style.left = `${column.left}px`;
  pane.style.width = `${column.width}px`;
  pane.style.top = `${top}px`;
  pane.style.height = `${Math.max(bottom - top, 0)}px`;
}

function placeFunctions() {
  placeOverInspector(elements.functionsPane);
}

// `l` or the Functions button: shows the panel, or hides it.
function toggleFunctions() {
  if (functionsOpen()) {
    closeFunctions();
    return;
  }
  if (!projectShown()) {
    setBanner(
      state.project === null
        ? "The functions are read from a project. Start the server with --project to use them."
        : `The functions belong to the project ${state.project.name}; another file is loaded.`,
      "info",
    );
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFindBytes();
  closeFindInstructions();
  closeImports();
  closeSections();
  closeAnnotations();
  closeOverview();
  closeCallPath();
  functionsBox.opener = document.activeElement;
  elements.functionsPane.hidden = false;
  elements.functionsButton.setAttribute("aria-pressed", "true");
  elements.body.dataset.functions = "on";
  placeFunctions();
  if (functionsBox.project !== state.project.id) {
    restartFunctions();
  } else {
    renderFunctions();
  }
  elements.functionsList.focus({ preventScroll: true });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    // On a narrow window the panel is in the page flow, below the listing.
    elements.functionsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeFunctions() {
  if (!functionsOpen()) {
    return;
  }
  const inside = elements.functionsPane.contains(document.activeElement);
  elements.functionsPane.hidden = true;
  elements.functionsButton.setAttribute("aria-pressed", "false");
  delete elements.body.dataset.functions;
  const opener = functionsBox.opener;
  functionsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: clears a filter with text in
// it, else closes the panel. Returns false when the focus is elsewhere.
function escapeInFunctions() {
  if (!functionsOpen() || !elements.functionsPane.contains(document.activeElement)) {
    return false;
  }
  if (document.activeElement === elements.functionsFilter && elements.functionsFilter.value !== "") {
    elements.functionsFilter.value = "";
    restartFunctions();
    return true;
  }
  closeFunctions();
  return true;
}

// The file or the project of the page changed: what the list holds is of
// another. The panel closes, what is on its way is given up, the rows go, and
// the filter and the order are the ones a new list starts with.
function forgetFunctions() {
  closeFunctions();
  abortFunctionRequests();
  clearTimeout(functionsBox.timer);
  functionsBox.timer = null;
  functionsBox.list.reset();
  Object.assign(functionsBox, { project: null, all: null, allAsked: false, active: null });
  elements.functionsFilter.value = "";
  elements.functionsSort.value = "address";
  elements.functionsSpace.replaceChildren();
  elements.functionsSpace.style.height = "0px";
  elements.functionsList.scrollTop = 0;
  elements.functionsStatus.textContent = "";
  elements.functionsMessage.hidden = true;
  elements.functionsRetry.hidden = true;
}

function installFunctionsHandlers() {
  elements.functionsButton.addEventListener("click", toggleFunctions);
  elements.functionsClose.addEventListener("click", closeFunctions);
  elements.functionsSort.addEventListener("change", restartFunctions);
  elements.functionsRetry.addEventListener("click", () => {
    functionsBox.list.retry();
    renderFunctions({ immediate: true });
  });
  // The server is asked once no key has come for a moment; a newer filter
  // drops what an older one is waiting for.
  elements.functionsFilter.addEventListener("input", () => {
    clearTimeout(functionsBox.timer);
    functionsBox.timer = window.setTimeout(restartFunctions, FUNCTIONS_FILTER_DELAY);
  });
  elements.functionsFilter.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      restartFunctions();
      elements.functionsList.focus();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      if (functionsBox.timer !== null) {
        restartFunctions();
      }
      elements.functionsList.focus();
    }
  });
  elements.functionsList.addEventListener("scroll", scheduleFunctions, { passive: true });
  elements.functionsList.addEventListener("click", (event) => {
    const node = event.target instanceof Element ? event.target.closest(".functions-row") : null;
    if (node) {
      openFunction(Number(node.dataset.index));
    }
  });
  elements.functionsList.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const total = functionsBox.list.total;
    if (event.key === "Enter") {
      event.preventDefault();
      if (functionsBox.active !== null) {
        openFunction(functionsBox.active);
      }
      return;
    }
    if (event.key === " ") {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      event.stopPropagation();
      elements.functionsFilter.focus();
      elements.functionsFilter.select();
      return;
    }
    if (!Number.isSafeInteger(total)) {
      return;
    }
    // With no row chosen yet an arrow or a Page key chooses the first row
    // in view; Home and End go to the ends.
    const relative = ["ArrowDown", "ArrowUp", "PageDown", "PageUp"].includes(event.key);
    if (relative && functionsBox.active === null) {
      event.preventDefault();
      selectFunction(firstFunctionInView());
      return;
    }
    const step = stringsStep(total, functionsBox.active, event.key, functionsRowsInView());
    if (step === null) {
      return;
    }
    event.preventDefault();
    selectFunction(step);
  });
  if (typeof ResizeObserver !== "undefined") {
    functionsBox.watcher = new ResizeObserver(() => {
      if (functionsOpen()) {
        renderFunctions();
      }
    });
    functionsBox.watcher.observe(elements.functionsList);
  }
  window.addEventListener("resize", placeFunctions);
  // The page scrolling moves the column the panel lies over; the list's own
  // scrolling does not.
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target !== elements.functionsList) {
        placeFunctions();
      }
    },
    { capture: true, passive: true },
  );
}

// --- The imports of the image (#493).

// The imports asked of the server at a time; the route cuts a page at 1000.
const IMPORTS_PAGE = 100;
const IMPORTS_MAX_PAGE = 1000;

// The URL of one page of the imports route: the imports of image `imageId`
// whose name contains `filter`, `limit` of them from row `offset`. A value
// the route would refuse is not sent.
function importsRequest(imageId, { filter = "", offset = 0, limit = IMPORTS_PAGE } = {}) {
  const rows = Number.isSafeInteger(limit) ? Math.min(Math.max(limit, 1), IMPORTS_MAX_PAGE) : IMPORTS_PAGE;
  const from = Number.isSafeInteger(offset) && offset > 0 ? offset : 0;
  const query = new URLSearchParams({ limit: String(rows), offset: String(from) });
  if (typeof filter === "string" && filter !== "") {
    query.set("q", filter);
  }
  return `/api/images/${encodeURIComponent(imageId)}/imports?${query}`;
}

// A page of the imports route as the list holds it, like a page of the
// functions: `{ rows, next, total, sort }`, each row `{ name, library,
// address, lazy, weak }` with what the image does not say as null. The pages
// are read by position, so `next` is null. Entries without a name are left
// out; an address that is no "0x.." text is none. Null for an answer of
// another form.
function importsPage(answer) {
  if (
    answer === null ||
    typeof answer !== "object" ||
    !Array.isArray(answer.imports) ||
    !Number.isSafeInteger(answer.total) ||
    answer.total < 0
  ) {
    return null;
  }
  const rows = [];
  for (const entry of answer.imports) {
    if (entry === null || typeof entry !== "object" || typeof entry.name !== "string" || entry.name === "") {
      continue;
    }
    rows.push({
      name: entry.name,
      library: typeof entry.library === "string" && entry.library !== "" ? entry.library : null,
      address:
        typeof entry.address === "string" && /^0x[0-9a-f]+$/i.test(entry.address)
          ? normalAddress(entry.address)
          : null,
      lazy: typeof entry.lazy === "boolean" ? entry.lazy : null,
      weak: typeof entry.weak === "boolean" ? entry.weak : null,
    });
  }
  return { rows, next: null, total: answer.total, sort: null };
}

// What a row shows, as text: the address (empty where the image has none),
// the name with the characters that would hide or reorder text escaped (it
// is the binary's own text), the file name of the library, and the flags.
function importRowParts(row) {
  const library = typeof row.library === "string" ? row.library : "";
  const flags = [];
  if (row.lazy === true) {
    flags.push("lazy");
  }
  if (row.weak === true) {
    flags.push("weak");
  }
  const name = stringDisplay(row.name) ?? "";
  return {
    address: row.address ?? "",
    name,
    library: stringDisplay(library.slice(library.lastIndexOf("/") + 1)) ?? "",
    flags,
    title: [row.address ?? "", name, stringDisplay(library) ?? "", ...flags].filter(Boolean).join(" "),
  };
}

// The line over the list.
function importsCountText({ total = null, filter = "", loading = false } = {}) {
  if (!Number.isSafeInteger(total) || total < 0) {
    return loading ? "Reading the imports…" : "";
  }
  const count = String(total).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  if (filter !== "") {
    return total === 0 ? "No import matches" : `${count} match`;
  }
  if (total === 0) {
    return "The image has no imports.";
  }
  return `${count} ${total === 1 ? "import" : "imports"}`;
}

// What Enter or a click on a row does: "references" lists the references to
// the import's address in the project, "goto" goes there in the listing (the
// only thing to do without a project, and what Shift does), "none" when the
// image gives the import no address.
function importOpenAction({ address = null, project = false, shift = false } = {}) {
  if (address === null || address === undefined || address === "") {
    return "none";
  }
  return project && !shift ? "references" : "goto";
}

// --- The exports of the image (#526), the other half of the imports panel.

// The two lists of the panel; the first is the one `i` opens.
const IMPORTS_MODES = Object.freeze(["imports", "exports"]);

function importsModeLabel(mode) {
  return mode === "exports" ? "Exports" : "Imports";
}

// The URL of one page of the exports route; the paging is the imports
// route's, and so are the values that are not sent.
function exportsRequest(imageId, options = {}) {
  return importsRequest(imageId, options).replace("/imports?", "/exports?");
}

// A page of the exports route as the list holds it: `{ rows, next, total,
// sort }`, each row `{ name, address, kind, section, version, versionDefault }`
// with what the image does not say as null (`versionDefault` is false then); a kind other than "code" and "data" is none. Null for
// an answer of another form.
function exportsPage(answer) {
  if (
    answer === null ||
    typeof answer !== "object" ||
    !Array.isArray(answer.exports) ||
    !Number.isSafeInteger(answer.total) ||
    answer.total < 0
  ) {
    return null;
  }
  const rows = [];
  for (const entry of answer.exports) {
    if (entry === null || typeof entry !== "object" || typeof entry.name !== "string" || entry.name === "") {
      continue;
    }
    rows.push({
      name: entry.name,
      address:
        typeof entry.address === "string" && /^0x[0-9a-f]+$/i.test(entry.address)
          ? normalAddress(entry.address)
          : null,
      kind: entry.kind === "code" || entry.kind === "data" ? entry.kind : null,
      section: typeof entry.section === "string" && entry.section !== "" ? entry.section : null,
      version: typeof entry.version === "string" && entry.version !== "" ? entry.version : null,
      versionDefault:
        entry.versionDefault === true && typeof entry.version === "string" && entry.version !== "",
    });
  }
  return { rows, next: null, total: answer.total, sort: null };
}

// What an export row shows, as text: the address, the name and the section
// with what would hide or reorder text escaped (both are the binary's own),
// and the detail "code · __text" with what the image says. A versioned
// symbol shows its version after the name, "foo@VERS_1", or "foo@@VERS_2"
// when it is the default version of a symbol the image defines.
function exportRowParts(row) {
  const version = typeof row.version === "string" ? (stringDisplay(row.version) ?? "") : "";
  const name = (stringDisplay(row.name) ?? "") + (version === "" ? "" : `${row.versionDefault === true ? "@@" : "@"}${version}`);
  const section = typeof row.section === "string" ? (stringDisplay(row.section) ?? "") : "";
  const detail = [row.kind ?? "", section].filter(Boolean).join(" · ");
  return {
    address: row.address ?? "",
    name,
    detail,
    title: [row.address ?? "", name, detail].filter(Boolean).join(" "),
  };
}

function exportsCountText({ total = null, filter = "", loading = false } = {}) {
  if (!Number.isSafeInteger(total) || total < 0) {
    return loading ? "Reading the exports…" : "";
  }
  const count = String(total).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  if (filter !== "") {
    return total === 0 ? "No export matches" : `${count} match`;
  }
  if (total === 0) {
    return "The image has no exports.";
  }
  return `${count} ${total === 1 ? "export" : "exports"}`;
}

// What Enter or a click on an export does: it is a place of the image, not a
// slot that others use, so it goes there ("none" without an address).
function exportOpenAction({ address = null } = {}) {
  return address === null || address === undefined || address === "" ? "none" : "goto";
}

// The list as the page has it, of the image `image`.
const importsBox = {
  list: createFunctionList(),
  image: null,
  mode: "imports",
  active: null,
  timer: null,
  frame: 0,
  opener: null,
  requests: new Map(),
  settleTimer: null,
  watcher: null,
};
importsBox.fetcher = createFunctionFetcher(importsBox.list);

function abortImportRequests() {
  for (const controller of importsBox.requests.values()) {
    controller?.abort();
  }
  importsBox.requests.clear();
  clearTimeout(importsBox.settleTimer);
  importsBox.settleTimer = null;
}

function importsOpen() {
  return !elements.importsPane.hidden;
}

function importsRowsInView() {
  return Math.max(Math.floor(elements.importsList.clientHeight / FUNCTIONS_ROW_HEIGHT) - 1, 1);
}

function importsView() {
  return {
    scrollTop: elements.importsList.scrollTop,
    viewport: elements.importsList.clientHeight,
    total: importsBox.list.total,
  };
}

// One row of the list; the binary's text goes in as text nodes.
function importRowNode(index, row, top, rowState = row === null ? "loading" : "loaded") {
  const node = document.createElement("div");
  node.className = "functions-row";
  node.id = `import-${index}`;
  node.dataset.index = String(index);
  node.style.top = `${top}px`;
  node.setAttribute("role", "option");
  node.setAttribute("aria-posinset", String(index + 1));
  node.setAttribute("aria-setsize", String(importsBox.list.total));
  node.setAttribute("aria-selected", String(index === importsBox.active));
  const address = document.createElement("span");
  address.className = "mono functions-address";
  const name = document.createElement("span");
  name.className = "functions-name";
  const library = document.createElement("span");
  library.className = "imports-library";
  if (row === null && rowState === "failed") {
    node.classList.add("is-failed");
    name.textContent = "Could not be read";
  } else if (row === null) {
    node.classList.add("is-pending");
    node.setAttribute("aria-busy", "true");
    name.textContent = "…";
  } else if (importsBox.mode === "exports") {
    const parts = exportRowParts(row);
    address.textContent = parts.address;
    name.textContent = parts.name;
    library.textContent = parts.detail;
    node.title = parts.title;
  } else {
    const parts = importRowParts(row);
    address.textContent = parts.address;
    name.textContent = parts.name;
    library.textContent = [parts.library, ...parts.flags].filter(Boolean).join(" · ");
    node.title = parts.title;
  }
  node.append(address, name, library);
  return node;
}

function renderImports({ immediate = false } = {}) {
  const list = importsBox.list;
  if (importsBox.active !== null && list.total !== null && importsBox.active >= list.total) {
    importsBox.active = null;
  }
  const found = functionsWindow({ ...importsView() });
  elements.importsSpace.style.height = `${found.height}px`;
  const rows = [];
  for (let index = found.first; index < found.last; index += 1) {
    rows.push(
      importRowNode(
        index,
        list.row(index),
        found.top + (index - found.first) * FUNCTIONS_ROW_HEIGHT,
        list.rowState(index),
      ),
    );
  }
  elements.importsSpace.replaceChildren(...rows);
  const shown = importsBox.active !== null && document.getElementById(`import-${importsBox.active}`);
  if (shown) {
    elements.importsList.setAttribute("aria-activedescendant", `import-${importsBox.active}`);
  } else if (elements.importsList.hasAttribute("aria-activedescendant")) {
    elements.importsList.removeAttribute("aria-activedescendant");
  }
  setTextIfChanged(
    elements.importsStatus,
    (importsBox.mode === "exports" ? exportsCountText : importsCountText)({
      total: list.total,
      filter: list.filter,
      loading: importsBox.image !== null && !list.failed,
    }),
  );
  const message = list.failed
    ? `The ${importsBox.mode} could not be read. ${list.failure}`.trim()
    : "";
  setTextIfChanged(elements.importsMessage, message);
  if (elements.importsMessage.hidden !== (message === "")) {
    elements.importsMessage.hidden = message === "";
  }
  if (elements.importsRetry.hidden === list.failed) {
    elements.importsRetry.hidden = !list.failed;
  }
  loadImports(found.first, found.last, immediate);
}

function scheduleImports() {
  if (importsBox.frame !== 0) {
    return;
  }
  importsBox.frame = window.requestAnimationFrame(() => {
    importsBox.frame = 0;
    if (importsOpen()) {
      renderImports();
    }
  });
}

// Reads the pages the rows `first` up to `last` need, as the fetcher says;
// the requests for pages the view has left are given up. The server is
// asked a few pages at a time: it answers one request at a time.
function loadImports(first, last, immediate = false) {
  clearTimeout(importsBox.settleTimer);
  importsBox.settleTimer = null;
  if (importsBox.image === null) {
    return;
  }
  const list = importsBox.list;
  const { filter } = list;
  const image = importsBox.image;
  const seen = importsBox.fetcher.look({ first, last, now: performance.now(), immediate });
  for (const ticket of seen.abort) {
    importsBox.requests.get(ticket)?.abort();
    importsBox.requests.delete(ticket);
  }
  for (const ticket of seen.send) {
    readImportPage(ticket, image, filter, importsBox.mode);
  }
  if (seen.wait !== null) {
    importsBox.settleTimer = window.setTimeout(() => {
      importsBox.settleTimer = null;
      if (importsOpen()) {
        renderImports();
      }
    }, seen.wait);
  }
}

async function readImportPage(ticket, image, filter, mode = "imports") {
  const list = importsBox.list;
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  importsBox.requests.set(ticket, controller);
  let page = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(
      (mode === "exports" ? exportsRequest : importsRequest)(image, {
        filter,
        offset: ticket.page * list.size,
        limit: list.size,
      }),
      controller ? { signal: controller.signal } : {},
    );
    if (response.ok) {
      failure = `The server did not answer with ${mode}.`;
      page = (mode === "exports" ? exportsPage : importsPage)(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  importsBox.requests.delete(ticket);
  // Given up, or of a listing that is no more: nothing to show for it.
  if (list.take(ticket, page, page === null ? failure : "") === "stale") {
    return;
  }
  if (importsOpen()) {
    renderImports();
  }
}

// Starts the listing again with the filter of the box: the first page is
// read, the list is at its top and no row is chosen. What is on its way for
// the listing before is given up.
function restartImports() {
  abortImportRequests();
  clearTimeout(importsBox.timer);
  importsBox.timer = null;
  importsBox.list.reset({ filter: elements.importsFilter.value.trim() });
  importsBox.active = null;
  importsBox.image = state.imageId;
  elements.importsList.scrollTop = 0;
  renderImports({ immediate: true });
}

function selectImport(index, { reveal = true } = {}) {
  const total = importsBox.list.total;
  if (!Number.isSafeInteger(total) || index < 0 || index >= total) {
    return;
  }
  importsBox.active = index;
  const scrollTop = reveal ? functionsScrollFor(index, importsView()) : null;
  if (scrollTop !== null) {
    elements.importsList.scrollTop = scrollTop;
  }
  renderImports({ immediate: true });
}

// Enter or a click: the references to the import's address in the project,
// or the listing at that address (Shift always goes there).
function openImport(index, { shift = false } = {}) {
  const row = importsBox.list.row(index);
  if (row === null) {
    return;
  }
  selectImport(index);
  const action =
    importsBox.mode === "exports"
      ? exportOpenAction({ address: row.address })
      : importOpenAction({ address: row.address, project: projectShown(), shift });
  if (action === "none") {
    setBanner(`The image gives ${stringDisplay(row.name)} no address to go to.`, "info");
  } else if (action === "goto") {
    showAddress(row.address);
  } else {
    if (!xrefsOpen()) {
      xrefBox.opener = elements.importsList;
    }
    readXrefs({ address: row.address, label: stringDisplay(row.name) ?? "" }, null);
  }
}

function firstImportInView() {
  const found = functionsWindow({ ...importsView() });
  const view = importsView();
  return Math.min(
    Math.max(Math.floor(found.first + (view.scrollTop - found.top) / FUNCTIONS_ROW_HEIGHT), 0),
    Math.max((importsBox.list.total ?? 1) - 1, 0),
  );
}

function placeImports() {
  placeOverInspector(elements.importsPane);
}

// Shows the list `mode` of the panel ("imports" or "exports"): what is on its
// way for the other is given up and the list starts again with the filter of
// the box. The filter box, the title and the control say which list it is.
function setImportsMode(mode, { focus = true } = {}) {
  if (!IMPORTS_MODES.includes(mode) || mode === importsBox.mode) {
    return;
  }
  importsBox.mode = mode;
  syncImportsMode();
  if (importsOpen() && state.imageId) {
    restartImports();
    if (focus) {
      elements.importsList.focus({ preventScroll: true });
    }
  }
}

function syncImportsMode() {
  const mode = importsBox.mode;
  const label = importsModeLabel(mode);
  elements.importsTitle.textContent = label;
  elements.importsButton.title = "The imports and exports of the image (i)";
  elements.importsClose.title = `Close the ${mode} (Esc)`;
  elements.importsClose.setAttribute("aria-label", `Close the ${mode}`);
  elements.importsFilter.placeholder = "Filter by name";
  elements.importsFilter.title = `The ${mode} whose name contains this text, in any case. The server filters all the ${mode} of the image.`;
  elements.importsFilter.setAttribute("aria-label", `Filter the ${mode} by name; the server is asked again`);
  for (const button of elements.importsModeButtons) {
    button.setAttribute("aria-pressed", String(button.dataset.importsMode === mode));
  }
}

// `i` or the Imports button: shows the panel, or hides it.
function toggleImports() {
  if (importsOpen()) {
    closeImports();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary first.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeFindBytes();
  closeFindInstructions();
  closeSections();
  closeAnnotations();
  closeOverview();
  closeCallPath();
  importsBox.opener = document.activeElement;
  elements.importsPane.hidden = false;
  elements.importsButton.setAttribute("aria-pressed", "true");
  placeImports();
  if (importsBox.image !== state.imageId) {
    restartImports();
  } else {
    renderImports();
  }
  elements.importsList.focus({ preventScroll: true });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    elements.importsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeImports() {
  if (!importsOpen()) {
    return;
  }
  const inside = elements.importsPane.contains(document.activeElement);
  elements.importsPane.hidden = true;
  elements.importsButton.setAttribute("aria-pressed", "false");
  const opener = importsBox.opener;
  importsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: clears a filter with text in
// it, else closes the panel. False when the focus is elsewhere.
function escapeInImports() {
  if (!importsOpen() || !elements.importsPane.contains(document.activeElement)) {
    return false;
  }
  if (document.activeElement === elements.importsFilter && elements.importsFilter.value !== "") {
    elements.importsFilter.value = "";
    restartImports();
    return true;
  }
  closeImports();
  return true;
}

// The file of the page changed: what the list holds is of another. The panel
// closes, what is on its way is given up, the rows go, and the filter is the
// one a new list starts with.
function forgetImports() {
  closeImports();
  abortImportRequests();
  clearTimeout(importsBox.timer);
  importsBox.timer = null;
  importsBox.list.reset();
  Object.assign(importsBox, { image: null, active: null, mode: "imports" });
  syncImportsMode();
  elements.importsFilter.value = "";
  elements.importsSpace.replaceChildren();
  elements.importsSpace.style.height = "0px";
  elements.importsList.scrollTop = 0;
  elements.importsList.removeAttribute("aria-activedescendant");
  elements.importsStatus.textContent = "";
  elements.importsMessage.textContent = "";
  elements.importsMessage.hidden = true;
  elements.importsRetry.hidden = true;
}

function installImportsHandlers() {
  elements.importsButton.addEventListener("click", toggleImports);
  elements.importsClose.addEventListener("click", closeImports);
  for (const button of elements.importsModeButtons) {
    button.addEventListener("click", () => setImportsMode(button.dataset.importsMode));
  }
  elements.importsRetry.addEventListener("click", () => {
    importsBox.list.retry();
    renderImports({ immediate: true });
  });
  // The server is asked once no key has come for a moment; a newer filter
  // drops what an older one is waiting for.
  elements.importsFilter.addEventListener("input", () => {
    clearTimeout(importsBox.timer);
    importsBox.timer = window.setTimeout(restartImports, FUNCTIONS_FILTER_DELAY);
  });
  elements.importsFilter.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      restartImports();
      elements.importsList.focus();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      if (importsBox.timer !== null) {
        restartImports();
      }
      elements.importsList.focus();
    }
  });
  elements.importsList.addEventListener("scroll", scheduleImports, { passive: true });
  elements.importsList.addEventListener("click", (event) => {
    const node = event.target instanceof Element ? event.target.closest(".functions-row") : null;
    if (node) {
      openImport(Number(node.dataset.index), { shift: event.shiftKey });
    }
  });
  elements.importsList.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const total = importsBox.list.total;
    if (event.key === "Enter") {
      event.preventDefault();
      if (importsBox.active !== null) {
        openImport(importsBox.active, { shift: event.shiftKey });
      }
      return;
    }
    if (event.key === " ") {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      event.stopPropagation();
      elements.importsFilter.focus();
      elements.importsFilter.select();
      return;
    }
    if (!Number.isSafeInteger(total)) {
      return;
    }
    const relative = ["ArrowDown", "ArrowUp", "PageDown", "PageUp"].includes(event.key);
    if (relative && importsBox.active === null) {
      event.preventDefault();
      selectImport(firstImportInView());
      return;
    }
    const step = stringsStep(total, importsBox.active, event.key, importsRowsInView());
    if (step === null) {
      return;
    }
    event.preventDefault();
    selectImport(step);
  });
  if (typeof ResizeObserver !== "undefined") {
    importsBox.watcher = new ResizeObserver(() => {
      if (importsOpen()) {
        renderImports();
      }
    });
    importsBox.watcher.observe(elements.importsList);
  }
  window.addEventListener("resize", placeImports);
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target !== elements.importsList) {
        placeImports();
      }
    },
    { capture: true, passive: true },
  );
}

// --- The sections of the image (#527).

// Shannon entropy, in bits per byte, over which a section is marked as
// likely compressed or encrypted.
const ENTROPY_PACKED = 7.2;

// The URL of the sections route of image `imageId`.
function sectionsRequest(imageId) {
  return `/api/images/${encodeURIComponent(imageId)}/sections`;
}

// A count of bytes as the route sends it, "0x.." text up to 64 bits (a size
// can be past 2^53, where a JSON number is not exact), as a BigInt; null for
// anything else.
function sectionsBytes(value) {
  if (typeof value !== "string" || !/^0x[0-9a-fA-F]{1,16}$/.test(value)) {
    return null;
  }
  return BigInt(value);
}

// Entropy: null, or a number from 0 up.
function sectionsEntropy(value) {
  return value === null || (typeof value === "number" && Number.isFinite(value) && value >= 0);
}

const SECTION_BACKINGS = ["file", "zero-fill", "unreadable"];

// The row of the answer as the panel holds it, or null when it is not a
// row (the rest of the answer is still shown).
function sectionsRow(entry) {
  if (!entry || typeof entry !== "object" || typeof entry.name !== "string" || entry.name === "") {
    return null;
  }
  const size = sectionsBytes(entry.size);
  const fileSize = sectionsBytes(entry.fileSize);
  if (typeof entry.address !== "string" || size === null || fileSize === null || !sectionsEntropy(entry.entropy ?? null)) {
    return null;
  }
  return {
    name: entry.name,
    segment: typeof entry.segment === "string" && entry.segment !== "" ? entry.segment : null,
    address: entry.address,
    size,
    fileSize,
    fileBacked: SECTION_BACKINGS.includes(entry.fileBacked) ? entry.fileBacked : "file",
    note: typeof entry.note === "string" && entry.note !== "" ? entry.note : null,
    read: typeof entry.read === "boolean" ? entry.read : null,
    write: typeof entry.write === "boolean" ? entry.write : null,
    execute: typeof entry.execute === "boolean" ? entry.execute : null,
    entropy: entry.entropy ?? null,
    sampled: entry.sampled === true,
  };
}

// The answer of the sections route as the panel holds it, or null when it is
// not one. A row that is not one is left out and counted in `skipped`; the
// whole-file figures may be absent.
function sectionsAnswer(answer) {
  if (!answer || typeof answer !== "object" || !Array.isArray(answer.sections)) {
    return null;
  }
  const sections = [];
  let skipped = 0;
  for (const entry of answer.sections) {
    const row = sectionsRow(entry);
    if (row === null) {
      skipped += 1;
    } else {
      sections.push(row);
    }
  }
  const whole = answer.file;
  let file = null;
  if (whole && typeof whole === "object" && sectionsBytes(whole.size) !== null && sectionsEntropy(whole.entropy ?? null)) {
    file = { size: sectionsBytes(whole.size), entropy: whole.entropy ?? null, sampled: whole.sampled === true };
  }
  return { sections, file, skipped };
}

// `r-x`: a dash for what the section does not allow, a question mark for
// what the image does not say.
function sectionFlags({ read = null, write = null, execute = null } = {}) {
  const flag = (value, letter) => (value === null ? "?" : value ? letter : "-");
  return flag(read, "r") + flag(write, "w") + flag(execute, "x");
}

// How the entropy reads: "none" without file bytes, "low" for nearly
// constant bytes, "packed" over ENTROPY_PACKED, else "normal".
function entropyLevel(entropy) {
  if (typeof entropy !== "number" || !Number.isFinite(entropy)) {
    return "none";
  }
  if (entropy > ENTROPY_PACKED) {
    return "packed";
  }
  return entropy < 1 ? "low" : "normal";
}

// The number, two places, "~" in front when only a sample was read, a dash
// for a section with no file bytes.
function entropyText(entropy, sampled = false) {
  if (typeof entropy !== "number" || !Number.isFinite(entropy)) {
    return "—";
  }
  return `${sampled ? "~" : ""}${entropy.toFixed(2)}`;
}

// How full the bar of an entropy is, 0 to 1 (8 bits per byte is full).
function entropyFraction(entropy) {
  if (typeof entropy !== "number" || !Number.isFinite(entropy)) {
    return 0;
  }
  return Math.min(Math.max(entropy / 8, 0), 1);
}

// "0x1000–0x1020": the first address and the one after the last; an empty
// section is its address alone.
function sectionRangeText(address, size) {
  try {
    const length = BigInt(size);
    if (length <= 0n) {
      return address;
    }
    return `${address}–0x${(BigInt(address) + length).toString(16)}`;
  } catch (error) {
    return address;
  }
}

// A size (a BigInt or a number of bytes) as the table shows it.
function sectionSizeText(size) {
  let bytes;
  try {
    bytes = BigInt(size);
  } catch (error) {
    return "0";
  }
  if (bytes <= 0n) {
    return "0";
  }
  if (bytes < 1024n) {
    return `${bytes} B`;
  }
  for (const [shift, name] of [
    [60n, "EiB"],
    [50n, "PiB"],
    [40n, "TiB"],
    [30n, "GiB"],
    [20n, "MiB"],
    [10n, "KiB"],
  ]) {
    if (bytes >= 1n << shift) {
      // One decimal, from the exact integer: tenths of the unit.
      const tenths = (bytes * 10n) >> shift;
      return `${tenths / 10n}.${tenths % 10n} ${name}`;
    }
  }
  return `${bytes} B`;
}

// What the file holds of a section, said so that "no bytes by design" and
// "bytes that cannot be read" differ.
function sectionBackingText(entry) {
  if (entry.fileBacked === "zero-fill") {
    return "zero-fill, no file bytes";
  }
  if (entry.fileBacked === "unreadable") {
    return "bytes not readable from the file";
  }
  return entry.fileSize === 0n ? "no file bytes" : `${sectionSizeText(entry.fileSize)} in file`;
}

// The line over the table.
function sectionsStatusText(answer) {
  if (!answer) {
    return "";
  }
  const count = answer.sections.length;
  const skipped = answer.skipped ?? 0;
  const left = skipped > 0 ? `${skipped} ${skipped === 1 ? "row" : "rows"} not shown` : "";
  if (count === 0) {
    return skipped > 0 ? `No section could be shown · ${left}` : "The image has no sections.";
  }
  const parts = [`${count} ${count === 1 ? "section" : "sections"}`];
  const packed = answer.sections.filter((entry) => entropyLevel(entry.entropy) === "packed").length;
  if (packed > 0) {
    parts.push(`${packed} likely compressed or encrypted`);
  }
  if (answer.file && answer.file.entropy !== null) {
    parts.push(`file ${entropyText(answer.file.entropy, answer.file.sampled)} bits per byte`);
  }
  if (left !== "") {
    parts.push(left);
  }
  return parts.join(" · ");
}

// The panel as the page has it: the answer of the image `image`.
const sectionsBox = {
  image: null,
  answer: null,
  failure: "",
  loading: false,
  controller: null,
  opener: null,
};

function sectionsOpen() {
  return !elements.sectionsPane.hidden;
}

function placeSections() {
  placeOverInspector(elements.sectionsPane);
}

// One cell of a row; the text is set as text, never as markup.
function sectionCell(...children) {
  const cell = document.createElement("td");
  cell.append(...children);
  return cell;
}

function sectionLine(className, text) {
  const line = document.createElement("span");
  line.className = className;
  line.textContent = text;
  return line;
}

// The row of a section. Names are the file's own text: set as text only.
function sectionRow(entry, index) {
  const row = document.createElement("tr");
  row.className = "sections-row";
  row.tabIndex = 0;
  row.dataset.index = String(index);
  const level = entropyLevel(entry.entropy);
  row.dataset.entropy = level;
  row.title = [
    entry.segment === null ? entry.name : `${entry.segment}:${entry.name}`,
    sectionRangeText(entry.address, entry.size),
    `${entry.size} bytes in memory, ${entry.fileSize} in the file`,
    entry.fileBacked === "file" ? "" : sectionBackingText(entry),
    entry.note ?? "",
    level === "packed" ? "Likely compressed or encrypted" : "",
  ]
    .filter(Boolean)
    .join(" · ");

  const name = sectionCell(
    sectionLine("sections-name", stringDisplay(entry.name) ?? ""),
    ...(entry.segment === null ? [] : [sectionLine("sections-segment", stringDisplay(entry.segment) ?? "")]),
  );
  const [start, end] = sectionRangeText(entry.address, entry.size).split("–");
  const range = sectionCell(
    sectionLine("sections-start", start),
    ...(end === undefined ? [] : [sectionLine("sections-end", `–${end}`)]),
  );
  const size = sectionCell(
    sectionLine("sections-size", sectionSizeText(entry.size)),
    sectionLine("sections-file-size", sectionBackingText(entry)),
  );
  row.dataset.backing = entry.fileBacked;
  const flags = sectionCell(
    sectionLine("sections-flags", sectionFlags(entry)),
    ...(entry.note === null ? [] : [sectionLine("sections-note", entry.note)]),
  );

  const entropy = sectionCell(sectionLine("sections-entropy", entropyText(entry.entropy, entry.sampled)));
  if (level !== "none") {
    const track = document.createElement("span");
    track.className = "sections-bar";
    track.setAttribute("aria-hidden", "true");
    const fill = document.createElement("span");
    fill.className = "sections-bar-fill";
    fill.style.width = `${Math.round(entropyFraction(entry.entropy) * 100)}%`;
    track.append(fill);
    entropy.append(track);
  }
  if (level === "packed") {
    entropy.append(sectionLine("sections-packed", "likely compressed or encrypted"));
  }
  row.append(name, range, size, flags, entropy);
  return row;
}

function renderSections() {
  const box = sectionsBox;
  const hasFailure = box.failure !== "";
  elements.sectionsMessage.hidden = !hasFailure;
  elements.sectionsMessage.textContent = box.failure;
  elements.sectionsRetry.hidden = !hasFailure;
  elements.sectionsStatus.textContent = box.loading
    ? "Reading the sections…"
    : sectionsStatusText(box.answer);
  elements.sectionsRows.replaceChildren(
    ...(box.answer ? box.answer.sections.map((entry, index) => sectionRow(entry, index)) : []),
  );
  elements.sectionsList.hidden = box.answer === null;
}

function abortSectionsRequest() {
  sectionsBox.controller?.abort();
  sectionsBox.controller = null;
}

// Asks the route for the image on the page; an answer for another image,
// or for a request given up, is dropped.
async function readSections() {
  abortSectionsRequest();
  const image = state.imageId;
  if (!image) {
    return;
  }
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  sectionsBox.controller = controller;
  Object.assign(sectionsBox, { image, answer: null, failure: "", loading: true });
  renderSections();
  let answer = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(sectionsRequest(image), controller ? { signal: controller.signal } : {});
    if (response.ok) {
      failure = "The server did not answer with sections.";
      answer = sectionsAnswer(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  if (sectionsBox.controller !== controller || sectionsBox.image !== image) {
    return;
  }
  sectionsBox.controller = null;
  Object.assign(sectionsBox, { answer, loading: false, failure: answer ? "" : failure });
  if (sectionsOpen()) {
    renderSections();
  }
}

// `e` or the Sections button: shows the panel, or hides it.
function toggleSections() {
  if (sectionsOpen()) {
    closeSections();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary first.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeFindBytes();
  closeFindInstructions();
  closeImports();
  closeAnnotations();
  closeOverview();
  closeCallPath();
  sectionsBox.opener = document.activeElement;
  elements.sectionsPane.hidden = false;
  elements.sectionsButton.setAttribute("aria-pressed", "true");
  placeSections();
  if (sectionsBox.image !== state.imageId || (sectionsBox.answer === null && !sectionsBox.loading)) {
    readSections();
  } else {
    renderSections();
  }
  (elements.sectionsRows.querySelector(".sections-row") ?? elements.sectionsClose).focus({
    preventScroll: true,
  });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    elements.sectionsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeSections() {
  if (!sectionsOpen()) {
    return;
  }
  const inside = elements.sectionsPane.contains(document.activeElement);
  elements.sectionsPane.hidden = true;
  elements.sectionsButton.setAttribute("aria-pressed", "false");
  const opener = sectionsBox.opener;
  sectionsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. False when the
// focus is elsewhere.
function escapeInSections() {
  if (!sectionsOpen() || !elements.sectionsPane.contains(document.activeElement)) {
    return false;
  }
  closeSections();
  return true;
}

// The file of the page changed: what the table holds is of another. The
// panel closes, what is on its way is given up and the rows go.
function forgetSections() {
  closeSections();
  abortSectionsRequest();
  Object.assign(sectionsBox, { image: null, answer: null, failure: "", loading: false });
  elements.sectionsRows.replaceChildren();
  elements.sectionsList.scrollTop = 0;
  elements.sectionsStatus.textContent = "";
  elements.sectionsMessage.textContent = "";
  elements.sectionsMessage.hidden = true;
  elements.sectionsRetry.hidden = true;
}

// A click or Enter on a row: the listing at the start of the section.
function openSection(index) {
  const entry = sectionsBox.answer?.sections[index];
  if (entry) {
    showAddress(entry.address);
  }
}

function installSectionsHandlers() {
  elements.sectionsButton.addEventListener("click", toggleSections);
  elements.sectionsClose.addEventListener("click", closeSections);
  elements.sectionsRetry.addEventListener("click", readSections);
  elements.sectionsRows.addEventListener("click", (event) => {
    const node = event.target instanceof Element ? event.target.closest(".sections-row") : null;
    if (node) {
      openSection(Number(node.dataset.index));
    }
  });
  elements.sectionsRows.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const node = event.target instanceof Element ? event.target.closest(".sections-row") : null;
    if (!node) {
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      openSection(Number(node.dataset.index));
    } else if (event.key === " ") {
      // Space is the table's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const next = event.key === "ArrowDown" ? node.nextElementSibling : node.previousElementSibling;
      next?.focus();
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      const rows = elements.sectionsRows.children;
      rows[event.key === "Home" ? 0 : rows.length - 1]?.focus();
    }
  });
  window.addEventListener("resize", placeSections);
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target !== elements.sectionsList) {
        placeSections();
      }
    },
    { capture: true, passive: true },
  );
}

// --- The image overview (WEB-F37).

// The URL of the overview route of image `imageId`.
function overviewRequest(imageId) {
  return `/api/images/${encodeURIComponent(imageId)}/overview`;
}

function overviewText(value) {
  return typeof value === "string" && value !== "" ? value : null;
}

function overviewCount(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : null;
}

function overviewAddress(value) {
  return typeof value === "string" && /^0x[0-9a-f]{1,16}$/i.test(value) ? normalAddress(value) : null;
}

// The answer of the route as the panel holds it, or null when it is not one.
// A field of the wrong kind is unknown (null): nothing is made up for it.
function overviewAnswer(answer) {
  if (answer === null || typeof answer !== "object" || Array.isArray(answer)) {
    return null;
  }
  const format = overviewText(answer.format);
  if (format === null) {
    return null;
  }
  const list = (value, keep) => (Array.isArray(value) ? value.map(keep).filter((entry) => entry !== null) : []);
  const counts = answer.counts !== null && typeof answer.counts === "object" ? answer.counts : {};
  const build = answer.buildId;
  const minimum = answer.minimumOs;
  return {
    format,
    architecture: overviewText(answer.architecture),
    fileType: overviewText(answer.fileType),
    entryPoint: overviewAddress(answer.entryPoint),
    imageBase: overviewAddress(answer.imageBase),
    buildId:
      build && typeof build === "object" && overviewText(build.value) !== null
        ? { kind: overviewText(build.kind) ?? "", value: build.value }
        : null,
    installName: overviewText(answer.installName),
    libraries: list(answer.libraries, (entry) =>
      overviewText(entry?.name) === null
        ? null
        : { name: entry.name, kind: overviewText(entry.kind) ?? "load", weak: entry.weak === true },
    ),
    librariesTruncated: answer.librariesTruncated === true,
    rpaths: list(answer.rpaths, (entry) =>
      overviewText(entry?.path) === null
        ? null
        : { path: entry.path, kind: overviewText(entry.kind) ?? "rpath" },
    ),
    rpathsTruncated: answer.rpathsTruncated === true,
    // "" is a PT_INTERP whose text the file does not hold.
    interpreter: typeof answer.interpreter === "string" ? answer.interpreter : null,
    stripped: typeof answer.stripped === "boolean" ? answer.stripped : null,
    symbols: overviewCount(answer.symbols),
    counts: Object.fromEntries(
      ["sections", "segments", "functions", "imports", "exports"].map((name) => [
        name,
        overviewCount(counts[name]),
      ]),
    ),
    codeSignature: typeof answer.codeSignature === "boolean" ? answer.codeSignature : null,
    minimumOs:
      minimum && typeof minimum === "object" && overviewText(minimum.version) !== null
        ? { platform: overviewText(minimum.platform) ?? "", version: minimum.version }
        : null,
    sdk: overviewText(answer.sdk),
  };
}

// A library kind is the server's text: it is looked up as an own key only
// (`constructor` and `__proto__` are no kinds).
const OVERVIEW_LIBRARY_MARKS = new Map([
  ["weak", " (weak)"],
  ["reexport", " (re-exported)"],
  ["upward", " (upward)"],
]);
// A name or path shown in the panel is cut at this many characters, and a
// list shows this many items and counts the rest: a crafted file can hold a
// thousand names of kilobytes each.
const OVERVIEW_ITEM_CHARACTERS = 256;
const OVERVIEW_ITEMS_SHOWN = 200;

// `text` as the panel shows it: cut first (so that the hidden characters of
// a long name are not all written out), then escaped by `stringDisplay`.
function overviewShown(text) {
  if (typeof text !== "string") {
    return null;
  }
  if (text.length <= OVERVIEW_ITEM_CHARACTERS) {
    return stringDisplay(text);
  }
  let end = OVERVIEW_ITEM_CHARACTERS;
  // Not between the two halves of a surrogate pair.
  if (/[\ud800-\udbff]/.test(text[end - 1])) {
    end -= 1;
  }
  return stringDisplay(text.slice(0, end), true);
}

// The facts of an answer, in the order the panel lists them: `{ id, label,
// text, unknown, address, items }`. `text` is "unknown" where the image did
// not say; `address` is where the row goes to (the entry point); `items` is
// the list of a list row. The rows that belong to the other format (the
// interpreter of an ELF, the signature of a Mach-O) are left out. Every text
// that came from the binary goes through `stringDisplay`.
function overviewFacts(answer) {
  const elf = answer.format === "ELF";
  const macho = answer.format === "Mach-O";
  const shown = (text) => (text === null ? null : overviewShown(text));
  const row = (id, label, text, extra = {}) => ({
    id,
    label,
    text: text ?? "unknown",
    unknown: text === null,
    address: null,
    items: null,
    more: 0,
    ...extra,
  });
  const count = (value) => (value === null ? null : String(value));
  const yesNo = (value, yes, no) => (value === null ? null : value ? yes : no);
  // `items` are the names as the answer holds them; the row shows the first
  // OVERVIEW_ITEMS_SHOWN of them (each cut) and counts the rest in `more`.
  const listRow = (id, label, names, cut) =>
    row(
      id,
      label,
      names.length === 0
        ? cut
          ? "unknown (list incomplete)"
          : "none"
        : `${names.length}${cut ? "+ (list cut)" : ""}`,
      {
        items: names.slice(0, OVERVIEW_ITEMS_SHOWN).map((name) => name()),
        more: Math.max(0, names.length - OVERVIEW_ITEMS_SHOWN),
      },
    );
  const facts = [
    row("format", "Format", shown(answer.format)),
    row("architecture", "Architecture", shown(answer.architecture)),
    row("fileType", "File type", shown(answer.fileType)),
    row("entryPoint", "Entry point", answer.entryPoint, { address: answer.entryPoint }),
    row("imageBase", "Image base", answer.imageBase),
    row(
      "buildId",
      macho || answer.buildId?.kind === "LC_UUID" ? "UUID" : "Build ID",
      answer.buildId === null ? null : shown(answer.buildId.value),
    ),
  ];
  if (answer.installName !== null) {
    facts.push(row("installName", elf ? "SONAME" : "Install name", shown(answer.installName)));
  }
  if (elf) {
    // No PT_INTERP is "none"; one whose text could not be read is unknown.
    facts.push(
      row(
        "interpreter",
        "Interpreter",
        answer.interpreter === null ? "none" : answer.interpreter === "" ? null : shown(answer.interpreter),
      ),
    );
  }
  facts.push(
    listRow(
      "libraries",
      "Libraries",
      answer.libraries.map(
        (library) => () =>
          `${overviewShown(library.name)}${library.weak ? OVERVIEW_LIBRARY_MARKS.get("weak") : (OVERVIEW_LIBRARY_MARKS.get(library.kind) ?? "")}`,
      ),
      answer.librariesTruncated,
    ),
    listRow(
      "rpaths",
      "Run paths",
      answer.rpaths.map(
        (entry) => () => `${overviewShown(entry.path)}${entry.kind === "runpath" ? " (runpath)" : ""}`,
      ),
      answer.rpathsTruncated,
    ),
    row("stripped", "Stripped", yesNo(answer.stripped, "yes", "no")),
    row("symbols", "Symbols kept", count(answer.symbols)),
    row("sections", "Sections", count(answer.counts.sections)),
    row("segments", "Segments", count(answer.counts.segments)),
    row("functions", "Functions known", count(answer.counts.functions)),
    row("imports", "Imports", count(answer.counts.imports)),
    row("exports", "Exports", count(answer.counts.exports)),
  );
  if (macho) {
    facts.push(
      row("codeSignature", "Code signature", yesNo(answer.codeSignature, "present", "absent")),
      row(
        "minimumOs",
        "Minimum OS",
        answer.minimumOs === null
          ? null
          : shown(`${answer.minimumOs.platform} ${answer.minimumOs.version}`.trim()),
      ),
      row("sdk", "SDK", shown(answer.sdk)),
    );
  }
  return facts;
}

// The panel as the page has it: the answer of the image `image`.
const overviewBox = {
  image: null,
  answer: null,
  failure: "",
  loading: false,
  controller: null,
  opener: null,
  // What the list was last built from: `{ answer, failure, loading }`.
  built: null,
};

// Whether the list has to be built again: not when it was built from the
// very answer (and the same state) the box holds now.
function overviewNeedsRender(built, box) {
  return (
    built === null ||
    built.answer !== box.answer ||
    built.failure !== box.failure ||
    built.loading !== box.loading
  );
}

function overviewOpen() {
  return !elements.overviewPane.hidden;
}

function placeOverview() {
  placeOverInspector(elements.overviewPane);
}

// One fact as a row: the label, then the text (a button for the entry point,
// which goes there), then the list of a list row. All of it is set as text:
// names and paths are the file's own.
function overviewRow(fact) {
  const row = document.createElement("div");
  row.className = "overview-row";
  row.dataset.fact = fact.id;
  const label = document.createElement("dt");
  label.className = "overview-label";
  label.textContent = fact.label;
  const value = document.createElement("dd");
  value.className = "overview-value";
  if (fact.unknown) {
    value.classList.add("is-unknown");
  }
  if (fact.address !== null) {
    const go = document.createElement("button");
    go.type = "button";
    go.className = "overview-go";
    go.dataset.address = fact.address;
    go.title = "Go to the entry point";
    go.textContent = fact.text;
    value.append(go);
  } else {
    value.textContent = fact.text;
  }
  if (fact.items !== null && fact.items.length > 0) {
    const list = document.createElement("ul");
    list.className = "overview-items";
    for (const item of fact.items) {
      const entry = document.createElement("li");
      entry.textContent = item;
      list.append(entry);
    }
    if (fact.more > 0) {
      const rest = document.createElement("li");
      rest.className = "overview-more";
      rest.textContent = `${fact.more} more not shown`;
      list.append(rest);
    }
    value.append(list);
  }
  row.append(label, value);
  return row;
}

function overviewStatusText(answer) {
  if (answer === null) {
    return "";
  }
  return [answer.format, answer.architecture]
    .filter((part) => part !== null)
    .map((part) => overviewShown(part))
    .join(" · ");
}

function renderOverview() {
  const box = overviewBox;
  if (!overviewNeedsRender(box.built, box)) {
    return;
  }
  box.built = { answer: box.answer, failure: box.failure, loading: box.loading };
  const hasFailure = box.failure !== "";
  elements.overviewMessage.hidden = !hasFailure;
  elements.overviewMessage.textContent = box.failure;
  elements.overviewRetry.hidden = !hasFailure;
  elements.overviewStatus.textContent = box.loading
    ? "Reading the image overview…"
    : overviewStatusText(box.answer);
  const list = document.createElement("dl");
  list.className = "overview-facts";
  if (box.answer) {
    list.append(...overviewFacts(box.answer).map((fact) => overviewRow(fact)));
  }
  elements.overviewList.replaceChildren(list);
  elements.overviewList.hidden = box.answer === null;
}

function abortOverviewRequest() {
  overviewBox.controller?.abort();
  overviewBox.controller = null;
}

// Asks the route for the image on the page; an answer for another image,
// or for a request given up, is dropped.
async function readOverview() {
  abortOverviewRequest();
  const image = state.imageId;
  if (!image) {
    return;
  }
  const controller = new AbortController();
  overviewBox.controller = controller;
  Object.assign(overviewBox, { image, answer: null, failure: "", loading: true });
  renderOverview();
  let answer = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(overviewRequest(image), { signal: controller.signal });
    if (response.ok) {
      failure = "The server did not answer with an overview.";
      answer = overviewAnswer(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  if (overviewBox.controller !== controller || overviewBox.image !== image) {
    return;
  }
  overviewBox.controller = null;
  Object.assign(overviewBox, { answer, loading: false, failure: answer ? "" : failure });
  if (overviewOpen()) {
    renderOverview();
  }
}

// `o` or the Overview button: shows the panel, or hides it.
function toggleOverview() {
  if (overviewOpen()) {
    closeOverview();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary first.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeFindBytes();
  closeImports();
  closeSections();
  closeAnnotations();
  closeFindInstructions();
  closeCallPath();
  overviewBox.opener = document.activeElement;
  elements.overviewPane.hidden = false;
  elements.overviewButton.setAttribute("aria-pressed", "true");
  placeOverview();
  if (overviewBox.image !== state.imageId || (overviewBox.answer === null && !overviewBox.loading)) {
    readOverview();
  } else {
    renderOverview();
  }
  (elements.overviewList.querySelector(".overview-go") ?? elements.overviewClose).focus({
    preventScroll: true,
  });
  if (window.matchMedia("(max-width: 80rem)").matches) {
    elements.overviewPane.scrollIntoView({ block: "nearest" });
  }
}

function closeOverview() {
  if (!overviewOpen()) {
    return;
  }
  const inside = elements.overviewPane.contains(document.activeElement);
  elements.overviewPane.hidden = true;
  elements.overviewButton.setAttribute("aria-pressed", "false");
  const opener = overviewBox.opener;
  overviewBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. False when the
// focus is elsewhere.
function escapeInOverview() {
  if (!overviewOpen() || !elements.overviewPane.contains(document.activeElement)) {
    return false;
  }
  closeOverview();
  return true;
}

// The file of the page changed: what the panel holds is of another. The
// panel closes, what is on its way is given up and the facts go.
function forgetOverview() {
  closeOverview();
  abortOverviewRequest();
  Object.assign(overviewBox, { image: null, answer: null, failure: "", loading: false, built: null });
  elements.overviewList.replaceChildren();
  elements.overviewList.hidden = true;
  elements.overviewList.scrollTop = 0;
  elements.overviewStatus.textContent = "";
  elements.overviewMessage.textContent = "";
  elements.overviewMessage.hidden = true;
  elements.overviewRetry.hidden = true;
}

// A click on the entry point: the listing at that address.
function openOverviewAddress(address) {
  if (address) {
    showAddress(address);
  }
}

function installOverviewHandlers() {
  elements.overviewButton.addEventListener("click", toggleOverview);
  elements.overviewClose.addEventListener("click", closeOverview);
  elements.overviewRetry.addEventListener("click", readOverview);
  elements.overviewList.addEventListener("click", (event) => {
    const node = event.target instanceof Element ? event.target.closest(".overview-go") : null;
    if (node instanceof HTMLElement) {
      openOverviewAddress(node.dataset.address);
    }
  });
  window.addEventListener("resize", placeOverview);
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target !== elements.overviewList) {
        placeOverview();
      }
    },
    { capture: true, passive: true },
  );
}

// --- The call path between two functions (WEB-F40).
//
// The shortest chains of direct calls from a source function (or any entry
// point) to a target function, from the call-path route. Each path is a list
// of functions; between two functions is the call site of the hop, and a
// click on it goes there. The route follows direct calls only.

const CALL_PATH_MAX = 5;
const CALL_PATH_ORIGINS = ["from", "entry", "main", "init", "export", "root"];
// While the server builds the call graph of the image, one step at a time,
// the page asks again by itself; it gives up after this many answers that
// moved no further (a server that does not progress).
const CALL_PATH_MAX_STALLS = 3;
// ...and after this many answers in all, however they move: a safety value
// far above what an honest build takes (it takes at most about a thousand
// answers that each move the build on, see `callPathRound`).
const CALL_PATH_MAX_ROUNDS = 5000;
// The most steps drawn for one path: the first and the last half of them,
// with a line for the calls between.
const CALL_PATH_MAX_STEPS = 200;

// The URL of the route for the image `imageId`: the paths from `from` (an
// address, or "entry" for any entry point) to `to`; with `reverse`, who reaches
// `to` from anywhere (the route reads no source then).
function callPathRequest(imageId, { from = "entry", to, maxPaths = CALL_PATH_MAX, reverse = false } = {}) {
  const params = new URLSearchParams();
  if (!reverse) {
    params.set("from", String(from));
  }
  params.set("to", String(to));
  params.set("max_paths", String(maxPaths));
  if (reverse) {
    params.set("reverse", "1");
  }
  return `/api/images/${encodeURIComponent(imageId)}/call-path?${params}`;
}

// One step of a path: `{ address, name, site }` with the address in its
// normal form, the name text or null, and the site (the call in this function
// that reaches the next step) an address on every step but the last and null on
// it. Null for anything else.
function callPathStep(raw, last) {
  if (raw === null || typeof raw !== "object") {
    return null;
  }
  const hex = (value) =>
    typeof value === "string" && /^0x[0-9a-f]+$/i.test(value) ? normalAddress(value) : null;
  const address = hex(raw.address);
  if (address === null || (raw.name !== null && typeof raw.name !== "string")) {
    return null;
  }
  const site = hex(raw.site);
  if (last ? raw.site !== null : site === null) {
    return null;
  }
  return { address, name: raw.name === "" ? null : raw.name, site: last ? null : site };
}

// The answer of the call-path route as the panel holds it, or null for an
// answer of another form: `{ reverse, found, paths, more, targetIs,
// complete, stopped, edgesVisited, index }`, each path `{ length, origin,
// steps }`. A path that is not well formed makes the whole answer one of
// another form: it is no "No path". At most `maxPaths` paths are kept, and
// `more` says there were more.
function callPathAnswer(payload, maxPaths = CALL_PATH_MAX) {
  if (
    payload === null ||
    typeof payload !== "object" ||
    !Array.isArray(payload.paths) ||
    typeof payload.found !== "boolean" ||
    typeof payload.complete !== "boolean"
  ) {
    return null;
  }
  const paths = [];
  for (const raw of payload.paths) {
    if (raw === null || typeof raw !== "object" || !Array.isArray(raw.steps) || raw.steps.length === 0) {
      return null;
    }
    const steps = raw.steps.map((step, at) => callPathStep(step, at === raw.steps.length - 1));
    if (steps.includes(null)) {
      return null;
    }
    const elided = Number.isSafeInteger(raw.elided) && raw.elided > 0 ? raw.elided : 0;
    paths.push({
      length: steps.length - 1 + elided,
      elided,
      origin: CALL_PATH_ORIGINS.includes(raw.origin) ? raw.origin : "from",
      steps,
    });
  }
  const index = payload.index !== null && typeof payload.index === "object" ? payload.index : {};
  const count = (value) => (Number.isSafeInteger(value) && value >= 0 ? value : null);
  const shown = paths.slice(0, Math.max(maxPaths, 0));
  return {
    reverse: payload.reverse === true,
    found: shown.length > 0,
    paths: shown,
    more: payload.more === true || paths.length > shown.length,
    targetIs: payload.target_is === "entry" || payload.target_is === "export" ? payload.target_is : null,
    complete: payload.complete,
    stopped: CALL_PATH_STOPS.includes(payload.stopped) ? payload.stopped : null,
    edgesVisited: count(payload.edges_visited),
    index: {
      functions: count(index.functions),
      edges: count(index.edges),
      decoded: count(index.decoded),
      done: count(index.done),
      total: count(index.total),
      stage: CALL_PATH_STAGES.includes(index.stage) ? index.stage : null,
      complete: index.complete !== false,
    },
  };
}

const CALL_PATH_STOPS = ["budget", "index_budget", "index_building"];

// The stages of a build as the server names them, in the order it goes
// through them; the answer of a finished graph says "done".
const CALL_PATH_STAGES = ["decode", "resolve", "link", "done"];

// Whether the page asks again by itself: the server is still building the
// call graph, and this request is still the current one (`ticket` against
// `current`), for the file still shown (`image` against `shown`), and the
// answers that moved no further (`stalls`) are few.
function callPathContinues(answer, { ticket, current, image, shown, stalls = 0, rounds = 0 } = {}) {
  return (
    answer !== null &&
    typeof answer === "object" &&
    answer.stopped === "index_building" &&
    answer.index?.complete === false &&
    ticket === current &&
    shown !== null &&
    shown !== undefined &&
    image === shown &&
    stalls < CALL_PATH_MAX_STALLS &&
    rounds < CALL_PATH_MAX_ROUNDS
  );
}

// Weighs one answer of a build in progress. `tally` is what the answers
// before it left (`undefined` for the first); the result is the new tally
// `{ best, total, stage, stalls, rounds, stop }`. An answer moves the build
// on when it is the final answer (it does not say `index_building`), or its
// `stage` is later than the latest stage seen (a stage that repeats or goes
// back, or one the page does not know, is not), or, in the same stage
// ("decode", which is also what an answer with no stage is), its `total` is
// the one of the first answer (a total that changes is no progress) and its
// `done` is a count that rises above the highest `done` so far by at least a
// thousandth of `total` (at least 1) and does not pass `total`: a `done`
// that falls back, repeats, creeps or runs past `total` is no progress, so a
// server that alternates, creeps or lies cannot keep the page asking, and
// the stages can only advance three times. `stop` is `"stalled"` after
// `CALL_PATH_MAX_STALLS` answers in a row that moved nothing, `"rounds"`
// after `CALL_PATH_MAX_ROUNDS` answers, else null.
function callPathRound(tally, answer) {
  const first = tally === undefined || tally === null;
  const before = first ? { best: -1, total: undefined, stage: -1, stalls: 0, rounds: 0 } : tally;
  const { done, total, stage } = answer?.index ?? {};
  const sum = total === null || total === undefined ? null : total;
  const real = Number.isSafeInteger(done) && done >= 0 && (sum === null || done <= sum);
  const same = first || sum === before.total;
  const least = sum === null ? 1 : Math.max(1, Math.floor(sum / 1000));
  const rank = CALL_PATH_STAGES.indexOf(stage ?? "decode");
  const final = answer?.stopped !== "index_building";
  const later = rank > (before.stage ?? -1);
  const climbed = real && same && rank === 0 && (before.stage ?? -1) <= 0 && (first ? done >= 0 : done - before.best >= least);
  const moved = final || later || climbed;
  const stalls = moved ? 0 : before.stalls + 1;
  const rounds = before.rounds + 1;
  return {
    best: climbed ? done : before.best,
    total: first ? sum : before.total,
    stage: later ? rank : (before.stage ?? -1),
    stalls,
    rounds,
    stop: stalls >= CALL_PATH_MAX_STALLS ? "stalled" : rounds >= CALL_PATH_MAX_ROUNDS ? "rounds" : null,
  };
}

// The steps of a path as they are drawn: `{ head, hidden, tail }`. A path of
// up to `CALL_PATH_MAX_STEPS` steps is all `head`; a longer one keeps half
// the cap at each end and says how many it leaves out. `elided` is the
// number of steps the server left out between the two ends it sent: they
// are hidden too, and the steps sent are split at the middle.
function callPathVisibleSteps(steps, elided = 0) {
  if (steps.length <= CALL_PATH_MAX_STEPS && elided === 0) {
    return { head: steps, hidden: 0, tail: [] };
  }
  const kept = Math.min(steps.length, CALL_PATH_MAX_STEPS);
  const half = Math.floor(kept / 2);
  return {
    head: steps.slice(0, half),
    hidden: steps.length - kept + elided,
    tail: steps.slice(steps.length - (kept - half)),
  };
}

function callPathElisionText(hidden) {
  return `\u2026 ${hidden} more ${hidden === 1 ? "call" : "calls"}`;
}

// The line under the status while the graph is built: how much of the code
// is decoded. It is not a live region: the status line says the same at
// every request.
function callPathProgressText(answer) {
  if (answer === null || typeof answer !== "object" || answer.stopped !== "index_building") {
    return "";
  }
  const { done, total } = answer.index ?? {};
  if (!Number.isSafeInteger(done) || !Number.isSafeInteger(total) || total <= 0) {
    return "Indexing the code\u2026";
  }
  const percent = Math.min(100, Math.floor((done / total) * 100));
  return `Indexing the code: ${percent}% (${findInstructionsSize(done)} of ${findInstructionsSize(total)}).`;
}

// The status line of a search on its way, the same at every request.
function callPathSearching() {
  return "Looking for the shortest call paths\u2026";
}

// What the To field holds: the reader's own target, or (empty, or the label
// the page offered) the function under the cursor, which follows it.
function callPathTargetTyped(text, offered) {
  const typed = String(text ?? "").trim();
  return typed !== "" && !(offered && typed === offered.label);
}

// Where a path starts, as the head of the path says it.
function callPathOriginText(origin) {
  return (
    {
      entry: "from the entry point",
      main: "from main",
      init: "from a constructor",
      export: "from an exported function",
      root: "from a function nothing calls",
    }[origin] ?? ""
  );
}

// The line under the form: what was found, and what was cut.
function callPathStatusText(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.paths)) {
    return "";
  }
  const count = answer.paths.length;
  const calls = (length) => `${length} ${length === 1 ? "call" : "calls"}`;
  const nearest = count === 0 ? null : Math.min(...answer.paths.map((path) => path.length));
  let cut = "";
  if (!answer.complete) {
    // "Shorter" only where a path with calls was found: a path of no calls
    // has none shorter, and with no path found nothing is shorter than it.
    const more = nearest === null ? "a path may exist" : nearest === 0 ? "other paths may exist" : "shorter paths may exist";
    cut =
      answer.stopped === "index_budget"
        ? ` The code was decoded only in part, so ${more}.`
        : " The search was cut at the work bound of one request, so other paths may exist.";
  }
  const itself =
    answer.targetIs === "export"
      ? "The target is itself an exported function (an entry point)."
      : answer.targetIs === "entry"
        ? "The target is itself an entry point."
        : "";
  if (count === 0) {
    if (itself !== "" && answer.complete) {
      return `${itself} No other entry point reaches it by direct calls. Indirect calls are not followed.`;
    }
    const none = answer.complete
      ? answer.reverse
        ? "Nothing reaches the target by direct calls."
        : "No path of direct calls."
      : "No path found.";
    return `${none}${cut} Indirect calls are not followed.`;
  }
  const shown = answer.more ? `${count} of ${count}+` : `${count}`;
  const found = answer.reverse
    ? `${shown} ${count === 1 && !answer.more ? "origin reaches" : "origins reach"} the target, the nearest by ${calls(nearest)}.`
    : `${shown} shortest ${count === 1 && !answer.more ? "path" : "paths"}, ${calls(nearest)} each.`;
  return `${found}${itself === "" ? "" : ` ${itself}`}${cut}`;
}

// What a step shows as its name: the binary's own text with what would hide
// or reorder text escaped, or `sub_<address>` for a function with no name.
function callPathStepLabel(step) {
  const shown = typeof step?.name === "string" ? stringDisplay(step.name) : null;
  if (shown !== null && shown !== "") {
    return shown;
  }
  return `sub_${String(step?.address ?? "").replace(/^0x/, "")}`;
}

const callPathBox = {
  image: null,
  answer: null,
  failure: "",
  loading: false,
  controller: null,
  opener: null,
  // Which request the answer on its way is for; a newer one gives up the older.
  ticket: 0,
  // The target the page offered (the function under the cursor), as `{ address,
  // label }`, and whether the reader has typed one since.
  offered: null,
  typedTarget: false,
  // The answer that says the graph is being built, for the progress line,
  // and whether the reader stopped the search.
  building: null,
  stopped: false,
};

function callPathOpen() {
  return !elements.callPathPane.hidden;
}

function placeCallPath() {
  placeOverInspector(elements.callPathPane);
}

// The function under the cursor: the function of the selected row, else the
// row itself (the route finds the function that holds an address).
function callPathCursorTarget() {
  const where = selectedWhere();
  if (where?.start) {
    return { address: where.start, label: where.name ?? where.start };
  }
  const row = state.disasm?.instructions?.[state.selectedInstructionIndex];
  const address = row ? normalAddress(formatAddress(row.address)) : null;
  return address === null ? null : { address, label: address };
}

// The To field follows the cursor until the reader types in it.
function offerCallPathTarget() {
  if (callPathBox.typedTarget) {
    return;
  }
  callPathBox.offered = callPathCursorTarget();
  elements.callPathTo.value = callPathBox.offered?.label ?? "";
}

function syncCallPathControls() {
  const reverse = elements.callPathReverse.checked;
  elements.callPathFrom.disabled = reverse;
  elements.callPathAny.disabled = reverse;
  elements.callPathFrom.placeholder =
    reverse || elements.callPathAny.checked ? "Any entry point" : "_main, 0x100000460";
}

function renderCallPath() {
  const box = callPathBox;
  const hasFailure = box.failure !== "";
  elements.callPathMessage.hidden = !hasFailure;
  elements.callPathMessage.textContent = box.failure;
  // A live region is told only of a change: the line is the same at every
  // request of a search that goes on by itself.
  const status = box.loading
    ? callPathSearching()
    : box.stopped
      ? "Stopped."
      : callPathStatusText(box.answer);
  if (elements.callPathStatus.textContent !== status) {
    elements.callPathStatus.textContent = status;
  }
  elements.callPathProgress.textContent = box.loading ? callPathProgressText(box.building) : "";
  // The focus stays in the panel, so that Esc still reaches it: a button
  // that goes away or is disabled hands it to the one that takes its place.
  const focus = document.activeElement;
  elements.callPathRun.disabled = box.loading;
  elements.callPathStop.hidden = !box.loading;
  if (box.loading && focus === elements.callPathRun) {
    elements.callPathStop.focus({ preventScroll: true });
  } else if (!box.loading && focus === elements.callPathStop) {
    elements.callPathRun.focus({ preventScroll: true });
  }
  elements.callPathResults.replaceChildren(
    ...(box.answer && !box.loading
      ? box.answer.paths.map((path, at) => callPathItem(path, at, box.answer))
      : []),
  );
}

// A button that goes to an address; the text is set as text.
function callPathGo(className, text, address, title) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `call-path-go ${className}`;
  button.dataset.address = address;
  button.title = title;
  button.textContent = text;
  return button;
}

// One path as a list: each function, and by it the call that reaches the next.
function callPathItem(path, at, answer) {
  const item = document.createElement("li");
  item.className = "call-path-path";
  const head = document.createElement("p");
  head.className = "call-path-head";
  head.textContent = [
    `Path ${at + 1}`,
    `${path.length} ${path.length === 1 ? "call" : "calls"}`,
    callPathOriginText(path.origin),
  ]
    .filter(Boolean)
    .join(" · ");
  const steps = document.createElement("ol");
  steps.className = "call-path-steps";
  const visible = callPathVisibleSteps(path.steps, path.elided);
  const drawn = [...visible.head];
  if (visible.hidden > 0) {
    drawn.push(null, ...visible.tail);
  }
  for (const step of drawn) {
    if (step === null) {
      const gap = document.createElement("li");
      gap.className = "call-path-step call-path-elision";
      gap.textContent = callPathElisionText(visible.hidden);
      steps.append(gap);
      continue;
    }
    const row = document.createElement("li");
    row.className = "call-path-step";
    const label = callPathStepLabel(step);
    row.append(callPathGo("call-path-function", label, step.address, `Go to ${label} at ${step.address}`));
    const where = document.createElement("span");
    where.className = "call-path-address";
    where.textContent = step.address;
    row.append(where);
    if (step.site !== null) {
      row.append(
        callPathGo("call-path-site", `calls at ${step.site}`, step.site, `Go to the call at ${step.site}`),
      );
    }
    steps.append(row);
  }
  item.append(head, steps);
  return item;
}

function abortCallPath() {
  callPathBox.ticket += 1;
  callPathBox.controller?.abort();
  callPathBox.controller = null;
  callPathBox.loading = false;
  callPathBox.building = null;
}

// The address a field names: an address, a symbol (with an offset) or the
// section:offset form of the go-to box. The target the page offered is
// known and needs no lookup. `{ address }` or `{ error }`.
async function callPathPlace(text, offered) {
  const typed = text.trim();
  if (offered && typed === offered.label) {
    return { address: offered.address };
  }
  const place = parseGoto(typed, state.sections);
  if (place.kind === "error") {
    return { error: place.message };
  }
  if (place.kind === "address") {
    return { address: normalAddress(place.address) ?? place.address };
  }
  const start = await symbolStart(place.name);
  if (start === null) {
    return { error: `No symbol ${place.name} could be decoded in this file.` };
  }
  const address = gotoSymbolAddress(start, place.offset);
  return address === null
    ? { error: `${place.name}+${place.offset} does not fit in 64 bits.` }
    : { address };
}

// The Find button: resolves the fields and asks the route. The server
// builds the call graph of the image in steps and says so while it does; the
// page then asks again by itself, while this request is still the current one
// (an answer for an older request, or for another image, is dropped; Stop, a
// new query, closing the panel and another file give it up).
async function runCallPath() {
  abortCallPath();
  const image = state.imageId;
  if (!image) {
    return;
  }
  const ticket = callPathBox.ticket;
  const reverse = elements.callPathReverse.checked;
  const anyEntry = reverse || elements.callPathAny.checked;
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  callPathBox.controller = controller;
  Object.assign(callPathBox, { image, answer: null, failure: "", loading: true, building: null, stopped: false });
  // An empty To field is the function under the cursor.
  if (elements.callPathTo.value.trim() === "" && callPathBox.offered) {
    elements.callPathTo.value = callPathBox.offered.label;
  }
  renderCallPath();
  const stale = () => ticket !== callPathBox.ticket || image !== state.imageId;
  let answer = null;
  let failure = "";
  try {
    const target = await callPathPlace(elements.callPathTo.value, callPathBox.offered);
    if (stale()) {
      return;
    }
    const source = anyEntry
      ? { address: "entry" }
      : await callPathPlace(elements.callPathFrom.value, null);
    if (stale()) {
      return;
    }
    if (target.error !== undefined || source.error !== undefined) {
      failure = target.error !== undefined ? `To: ${target.error}` : `From: ${source.error}`;
    } else {
      const url = callPathRequest(image, { from: source.address, to: target.address, reverse });
      let tally;
      for (;;) {
        failure = "The server could not be reached.";
        const response = await apiFetch(url, controller ? { signal: controller.signal } : {});
        if (stale()) {
          return;
        }
        if (!response.ok) {
          failure = await refusal(response);
          break;
        }
        failure = "The server did not answer with call paths.";
        answer = callPathAnswer(await response.json(), CALL_PATH_MAX);
        if (stale()) {
          return;
        }
        tally = callPathRound(tally, answer);
        const goesOn = callPathContinues(answer, {
          ticket,
          current: callPathBox.ticket,
          image,
          shown: state.imageId,
          stalls: tally.stalls,
          rounds: tally.rounds,
        });
        if (!goesOn) {
          if (answer?.stopped === "index_building") {
            // The server did not get on: say so, not "no path".
            answer = null;
            failure =
              tally.stop === "rounds"
                ? `The call graph of this file was still not built after ${CALL_PATH_MAX_ROUNDS} requests; the search was given up.`
                : "The server did not finish building the call graph of this file.";
          }
          break;
        }
        callPathBox.building = answer;
        if (callPathOpen()) {
          renderCallPath();
        }
      }
    }
  } catch (error) {
    answer = null;
  }
  if (stale()) {
    return;
  }
  callPathBox.controller = null;
  Object.assign(callPathBox, { answer, loading: false, building: null, failure: answer ? "" : failure });
  if (callPathOpen()) {
    renderCallPath();
  }
}

// The Stop button: the search ends; the graph the server built stays, and
// the next search goes on from there.
function stopCallPath() {
  if (!callPathBox.loading) {
    return;
  }
  abortCallPath();
  callPathBox.stopped = true;
  if (callPathOpen()) {
    renderCallPath();
  }
}

// `p` or the Call path button: shows the panel, or hides it.
function toggleCallPath() {
  if (callPathOpen()) {
    closeCallPath();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary first.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeFindBytes();
  closeFindInstructions();
  closeImports();
  closeSections();
  closeOverview();
  closeAnnotations();
  callPathBox.opener = document.activeElement;
  elements.callPathPane.hidden = false;
  elements.callPathButton.setAttribute("aria-pressed", "true");
  placeCallPath();
  syncCallPathControls();
  offerCallPathTarget();
  renderCallPath();
  elements.callPathTo.focus({ preventScroll: true });
  elements.callPathTo.select();
  if (window.matchMedia("(max-width: 80rem)").matches) {
    elements.callPathPane.scrollIntoView({ block: "nearest" });
  }
}

function closeCallPath() {
  if (!callPathOpen()) {
    return;
  }
  const inside = elements.callPathPane.contains(document.activeElement);
  elements.callPathPane.hidden = true;
  elements.callPathButton.setAttribute("aria-pressed", "false");
  // A search on its way is given up with the panel.
  abortCallPath();
  suggest.callFrom?.clear();
  suggest.callTo?.clear();
  const opener = callPathBox.opener;
  callPathBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. False when the
// focus is elsewhere.
function escapeInCallPath() {
  if (!callPathOpen() || !elements.callPathPane.contains(document.activeElement)) {
    return false;
  }
  closeCallPath();
  return true;
}

// The file of the page changed: the paths are of another. The panel closes,
// the request on its way is given up and the fields go.
function forgetCallPath() {
  closeCallPath();
  abortCallPath();
  Object.assign(callPathBox, {
    image: null,
    answer: null,
    failure: "",
    loading: false,
    offered: null,
    typedTarget: false,
    building: null,
    stopped: false,
  });
  suggest.callFrom?.clear();
  suggest.callTo?.clear();
  elements.callPathFrom.value = "";
  elements.callPathTo.value = "";
  elements.callPathAny.checked = true;
  elements.callPathReverse.checked = false;
  syncCallPathControls();
  elements.callPathResults.replaceChildren();
  elements.callPathResults.scrollTop = 0;
  elements.callPathStatus.textContent = "";
  elements.callPathProgress.textContent = "";
  elements.callPathStop.hidden = true;
  elements.callPathMessage.textContent = "";
  elements.callPathMessage.hidden = true;
  elements.callPathRun.disabled = false;
}

function installCallPathHandlers() {
  elements.callPathButton.addEventListener("click", toggleCallPath);
  elements.callPathClose.addEventListener("click", closeCallPath);
  elements.callPathStop.addEventListener("click", stopCallPath);
  elements.callPathForm.addEventListener("submit", (event) => {
    event.preventDefault();
    runCallPath();
  });
  // Names are suggested as in the go-to box; a number or an offset needs none.
  const wanted = (text) => !/^[0-9]/.test(text.trim());
  suggest.callFrom = createSuggestBox({
    input: elements.callPathFrom,
    box: elements.callPathFromSuggest,
    list: elements.callPathFromSuggestions,
    count: elements.callPathFromCount,
    wanted,
    onPick: () => {
      elements.callPathAny.checked = false;
    },
  });
  suggest.callTo = createSuggestBox({
    input: elements.callPathTo,
    box: elements.callPathToSuggest,
    list: elements.callPathToSuggestions,
    count: elements.callPathToCount,
    wanted,
    onPick: () => {
      callPathBox.typedTarget = true;
    },
  });
  elements.callPathFrom.addEventListener("input", () => {
    // A source typed is a source asked for: not any entry point.
    elements.callPathAny.checked = elements.callPathFrom.value.trim() === "";
    syncCallPathControls();
    suggest.callFrom.type();
  });
  elements.callPathAny.addEventListener("change", () => {
    if (elements.callPathAny.checked) {
      elements.callPathFrom.value = "";
      suggest.callFrom.clear();
    }
    syncCallPathControls();
  });
  elements.callPathReverse.addEventListener("change", syncCallPathControls);
  elements.callPathTo.addEventListener("input", () => {
    // Cleared, or back to the offered name: the function under the cursor again.
    callPathBox.typedTarget = callPathTargetTyped(elements.callPathTo.value, callPathBox.offered);
    suggest.callTo.type();
  });
  // A click on a function or on a call site goes there.
  elements.callPathResults.addEventListener("click", (event) => {
    const node = event.target instanceof Element ? event.target.closest(".call-path-go") : null;
    if (node instanceof HTMLElement && node.dataset.address) {
      showAddress(node.dataset.address);
    }
  });
  // The arrows move over the buttons of the paths.
  elements.callPathResults.addEventListener("keydown", (event) => {
    if (
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      !["ArrowDown", "ArrowUp"].includes(event.key)
    ) {
      return;
    }
    const buttons = [...elements.callPathResults.querySelectorAll(".call-path-go")];
    const at = buttons.indexOf(document.activeElement);
    if (at < 0) {
      return;
    }
    event.preventDefault();
    const next = Math.min(Math.max(at + (event.key === "ArrowDown" ? 1 : -1), 0), buttons.length - 1);
    buttons[next].focus();
  });
  window.addEventListener("resize", placeCallPath);
  document.addEventListener("scroll", placeCallPath, { capture: true, passive: true });
}

// --- The callers and callees of the function at the cursor (WEB-F26).

// The edges asked of the server at a time; the route cuts a page at 1000.
const CALLS_PAGE = 100;
// The most characters of a name a row shows; the rest is cut with "…".
const CALL_NAME_CHARS = 200;
// How long the cursor rests in a function before its calls are read, so
// that a cursor moving across functions asks the server nothing.
const CALLS_SETTLE_MS = 250;
const CALL_DIRS = ["callers", "callees"];

// The URL of one page of the callgraph route: the callers or the callees
// (`dir`) of the function that starts at `fn` ("0x..."), after the edge
// `after` (the `next` of the page before, or null for the first page).
// Null for a function that is no address or an unknown direction.
function callgraphRequest(projectId, fn, dir, after = null, limit = CALLS_PAGE) {
  const address = typeof fn === "string" && /^0x[0-9a-f]+$/i.test(fn) ? normalAddress(fn) : null;
  if (address === null || !CALL_DIRS.includes(dir)) {
    return null;
  }
  const query = new URLSearchParams({ fn: address, dir, limit: String(limit) });
  const from = after === null ? null : normalAddress(after);
  if (from !== null) {
    query.set("after", from);
  }
  return `/api/projects/${encodeURIComponent(projectId)}/callgraph?${query}`;
}

// A page of the callgraph route as the panel keeps it: `{ function, dir,
// edges, next, total, unresolved }`, each edge `{ address, name, calls,
// sites }` with addresses as "0x..." in lower case and `name` null when the
// server has none (a stub). Entries the page cannot use are left out; an
// answer of another form is null.
function callgraphPage(answer) {
  if (answer === null || typeof answer !== "object" || !Array.isArray(answer.edges)) {
    return null;
  }
  const count = (value) => (Number.isSafeInteger(value) && value >= 0 ? value : null);
  const name = (value) => (typeof value === "string" && value !== "" ? value : null);
  const edges = [];
  for (const entry of answer.edges) {
    const address = normalAddress(entry?.address);
    if (address === null) {
      continue;
    }
    const sites = (Array.isArray(entry.sites) ? entry.sites : [])
      .map((site) => normalAddress(site))
      .filter((site) => site !== null);
    edges.push({ address, name: name(entry.name), calls: count(entry.calls) ?? sites.length, sites });
  }
  return {
    function: { address: normalAddress(answer.function?.address), name: name(answer.function?.name) },
    dir: CALL_DIRS.includes(answer.dir) ? answer.dir : null,
    edges,
    next: normalAddress(answer.next),
    total: count(answer.total),
    unresolved: count(answer.unresolved) ?? 0,
  };
}

// The calls of the functions the panel has read, and the tree it shows.
// `fetchPage(url, signal)` reads one page and resolves to `{ page }` (a
// `callgraphPage`) or `{ failure }` (a message). Every answer is kept per
// project, function and direction, so a function is read once. The tree
// is the callers or callees of `root`; a row opens one level at a time,
// and the rows that are open are kept per root and direction. Moving to
// another root or direction, or closing, aborts the reads on their way and
// drops their answers. `onChange` is called when the rows may differ.
function createCallGraph(fetchPage, { onChange = () => {}, memory = 32, held = 512 } = {}) {
  const cache = new Map();
  const trees = new Map();
  let project = null;
  let root = null;
  let dir = "callers";
  let generation = 0;
  let controller = null;
  // The keys of the answers the tree showed when its rows were last made.
  let shown = new Set();

  const keyOf = (address) => `${project}\n${address}\n${dir}`;
  const treeKey = () => `${project}\n${root?.address}`;
  const openRows = () => trees.get(treeKey())?.[dir] ?? new Set();

  function bump() {
    generation += 1;
    controller?.abort();
    controller = typeof AbortController === "function" ? new AbortController() : null;
    // What was on its way is read again when it is asked for again.
    for (const [key, entry] of cache) {
      if (entry.loading) {
        entry.loading = false;
        if (!entry.loaded) {
          cache.delete(key);
        }
      }
    }
  }

  function remember() {
    const key = treeKey();
    const tree = trees.get(key) ?? { callers: new Set(), callees: new Set() };
    trees.delete(key);
    trees.set(key, tree);
    while (trees.size > memory) {
      trees.delete(trees.keys().next().value);
    }
  }

  // Reads the first page of `address`, or with `more` the page after the
  // edges held. A failed read is read again only with `retry`.
  async function ensure(address, { more = false, retry = false } = {}) {
    if (project === null || root === null) {
      return false;
    }
    const key = keyOf(address);
    let entry = cache.get(key);
    if (entry?.loading) {
      return false;
    }
    if (more ? !(entry?.loaded && entry.next !== null) : entry && (entry.loaded || !retry)) {
      return false;
    }
    const url = callgraphRequest(project, address, dir, more ? entry.next : null);
    if (url === null) {
      return false;
    }
    if (!entry) {
      entry = { loaded: false, loading: false, edges: [], next: null, total: null, unresolved: 0, failure: null };
      cache.set(key, entry);
    }
    entry.loading = true;
    entry.failure = null;
    const ticket = generation;
    onChange();
    let result = null;
    try {
      result = await fetchPage(url, controller?.signal);
    } catch (error) {
      // An abort or no server: the failure below, unless it is dropped.
    }
    if (ticket !== generation) {
      // The cursor, the direction or the panel moved on.
      return false;
    }
    entry.loading = false;
    const page = result?.page ?? null;
    if (page === null) {
      entry.failure =
        typeof result?.failure === "string" && result.failure !== ""
          ? result.failure
          : "The server could not be reached.";
    } else {
      let last = entry.edges.length > 0 ? BigInt(entry.edges.at(-1).address) : null;
      for (const edge of page.edges) {
        if (last === null || BigInt(edge.address) > last) {
          entry.edges.push(edge);
          last = BigInt(edge.address);
        }
      }
      entry.next = page.next;
      entry.total = page.total ?? entry.total;
      entry.unresolved = page.unresolved;
      entry.loaded = true;
    }
    if (cache.size > held) {
      // What the tree shows is never dropped: its rows would stay on
      // "Reading" with nobody to ask again.
      rows();
      for (const [old, kept] of cache) {
        if (cache.size <= held) {
          break;
        }
        if (!kept.loading && old !== key && !shown.has(old)) {
          cache.delete(old);
        }
      }
    }
    onChange();
    return true;
  }

  // The rows of the tree, top to bottom: `edge` rows (a function, `path`
  // the addresses from the root's edge down to it, `cycle` when it is
  // already above it), and under a function `loading`, `error`, `none`,
  // `more` and `unresolved` rows. `parent` names the path of the function
  // a row is under ("" for the root).
  function rows() {
    if (project === null || root === null) {
      return [];
    }
    const open = openRows();
    const out = [];
    shown = new Set();
    const walk = (address, path, depth, above) => {
      const parent = path.join("/");
      const key = keyOf(address);
      shown.add(key);
      const entry = cache.get(key);
      if (entry) {
        // Kept longest: what is in view.
        cache.delete(key);
        cache.set(key, entry);
      }
      if (!entry || (!entry.loaded && entry.loading)) {
        out.push({ kind: "loading", id: `l:${parent}`, parent, depth, address, pending: !entry });
        return;
      }
      if (!entry.loaded) {
        out.push({ kind: "error", id: `x:${parent}`, parent, depth, address, failure: entry.failure ?? "" });
        return;
      }
      if (entry.edges.length === 0) {
        out.push({ kind: "none", id: `n:${parent}`, parent, depth });
      }
      for (const edge of entry.edges) {
        const edgePath = [...path, edge.address];
        const pathKey = edgePath.join("/");
        const cycle = above.has(edge.address);
        const expanded = !cycle && open.has(pathKey);
        out.push({
          kind: "edge",
          id: `e:${pathKey}`,
          path: edgePath,
          parent,
          depth,
          address: edge.address,
          name: edge.name,
          calls: edge.calls,
          sites: edge.sites,
          cycle,
          expanded,
        });
        if (expanded) {
          walk(edge.address, edgePath, depth + 1, new Set([...above, edge.address]));
        }
      }
      if (entry.failure !== null) {
        out.push({ kind: "error", id: `x:${parent}`, parent, depth, address, failure: entry.failure });
      } else if (entry.next !== null) {
        out.push({ kind: "more", id: `m:${parent}`, parent, depth, address, loading: entry.loading });
      }
      if (entry.unresolved > 0) {
        out.push({ kind: "unresolved", id: `u:${parent}`, parent, depth, count: entry.unresolved });
      }
    };
    walk(root.address, [], 1, new Set([root.address]));
    return out;
  }

  // Reads what the tree shows and nobody has asked for yet.
  function fill() {
    for (const row of rows()) {
      if (row.kind === "loading" && row.pending) {
        ensure(row.address);
      }
    }
  }

  return {
    // The tree of `next` (`{ address, name }`, or null for no function) in
    // `projectId`. Without `fetch` nothing is read until `fill`.
    show(projectId, next, { fetch = true } = {}) {
      const address = next === null || next === undefined ? null : normalAddress(next.address);
      const same = projectId === project && address === (root?.address ?? null);
      if (!same) {
        bump();
        project = projectId;
        root = address === null ? null : { address, name: next.name ?? null };
        if (root !== null) {
          remember();
        }
      } else if (root !== null) {
        root.name = next.name ?? root.name;
      }
      if (fetch) {
        fill();
      }
      if (!same) {
        onChange();
      }
    },
    setDir(next) {
      if (!CALL_DIRS.includes(next) || next === dir) {
        return;
      }
      bump();
      dir = next;
      fill();
      onChange();
    },
    // Opens the row at `path`, or closes it. A cycle row does not open.
    toggle(path) {
      if (root === null || !Array.isArray(path) || path.length === 0) {
        return;
      }
      const address = path.at(-1);
      if (new Set([root.address, ...path.slice(0, -1)]).has(address)) {
        return;
      }
      const open = trees.get(treeKey())?.[dir];
      if (!open) {
        return;
      }
      const key = path.join("/");
      if (open.has(key)) {
        open.delete(key);
        onChange();
        return;
      }
      open.add(key);
      onChange();
      ensure(address, { retry: true });
    },
    more(address) {
      return ensure(address, { more: true });
    },
    retry(address) {
      const entry = cache.get(keyOf(address));
      return ensure(address, { more: Boolean(entry?.loaded), retry: true });
    },
    fill,
    rows,
    entry(address) {
      return cache.get(keyOf(address)) ?? null;
    },
    view() {
      return { project, root, dir };
    },
    close() {
      bump();
      root = null;
    },
    forget() {
      bump();
      cache.clear();
      trees.clear();
      project = null;
      root = null;
    },
  };
}

// What a key does in the tree from row `at` of `rows`: `{ move }` to
// another row, or `{ act, index }` (expand, collapse, open, site, more,
// retry). Only function, Load more and error rows are stopped at. Null for
// a key that does nothing.
function callTreeKey(rows, at, key, { shift = false } = {}) {
  const usable = (index) => ["edge", "more", "error"].includes(rows[index]?.kind);
  const stops = rows.map((_, index) => index).filter(usable);
  if (stops.length === 0) {
    return null;
  }
  const from = usable(at) ? at : -1;
  const row = rows[from];
  switch (key) {
    case "ArrowDown":
      // From a row that is no stop (one being read): the nearest stop on
      // that side.
      return {
        move: at < 0 ? stops[0] : (stops.find((index) => index > at) ?? (from < 0 ? stops.at(-1) : from)),
      };
    case "ArrowUp":
      return {
        move: at < 0 ? stops[0] : (stops.findLast((index) => index < at) ?? (from < 0 ? stops[0] : from)),
      };
    case "Home":
      return { move: stops[0] };
    case "End":
      return { move: stops.at(-1) };
    case "ArrowRight": {
      if (row?.kind !== "edge" || row.cycle) {
        return null;
      }
      if (!row.expanded) {
        return { act: "expand", index: from };
      }
      const pathKey = row.path.join("/");
      const child = stops.find((index) => index > from && rows[index].parent === pathKey);
      return child === undefined ? null : { move: child };
    }
    case "ArrowLeft": {
      if (!row) {
        return null;
      }
      if (row.kind === "edge" && row.expanded) {
        return { act: "collapse", index: from };
      }
      const parent = rows.findIndex((entry) => entry.kind === "edge" && entry.id === `e:${row.parent}`);
      return parent < 0 ? null : { move: parent };
    }
    case "Enter":
      if (row?.kind === "edge") {
        return { act: shift ? "site" : "open", index: from };
      }
      if (row?.kind === "more") {
        return { act: "more", index: from };
      }
      if (row?.kind === "error") {
        return { act: "retry", index: from };
      }
      return null;
    default:
      return null;
  }
}

// What a key does on a direction tab: "switch" to the other tab for a
// bare arrow, null for anything else. With Alt, Ctrl or Meta the press is
// not the tab's, so Alt+← and Alt+→ stay Back and Forward.
function callTabKey(key, { alt = false, ctrl = false, meta = false } = {}) {
  if (alt || ctrl || meta) {
    return null;
  }
  return key === "ArrowLeft" || key === "ArrowRight" ? "switch" : null;
}

// The id of the row the keys act on once the tree is drawn again: `active`
// while `rows` still has it as a row to stop at. Else the row at the place
// `active` had in `before`, or the nearest one to stop at above it, so that
// after Load more or a read that worked the keys go on from the first new
// row. With no such row, the first one to stop at; null for none. A
// Reading row at the place is the one row that is kept without being a
// stop.
function callActiveRow(before, rows, active) {
  const usable = (row) => ["edge", "more", "error"].includes(row?.kind);
  if (rows.some((row) => usable(row) && row.id === active)) {
    return active;
  }
  const place = active === null ? -1 : before.findIndex((row) => row.id === active);
  if (place >= 0 && rows[place]?.kind === "loading") {
    // The row is being read again: the Reading row holds the place until
    // the rows that are read, or the error row, take it over.
    return rows[place].id;
  }
  for (let index = Math.min(place, rows.length - 1); index >= 0; index -= 1) {
    if (usable(rows[index])) {
      return rows[index].id;
    }
  }
  return rows.find(usable)?.id ?? null;
}

// The name of the section that holds `address`, or null.
function sectionNameAt(address, sections) {
  const at = addressBigInt(address);
  if (at === null) {
    return null;
  }
  const holder = (Array.isArray(sections) ? sections : []).find((section) => {
    const start = addressBigInt(formatAddress(section?.address));
    const size = addressBigInt(formatAddress(section?.size));
    return start !== null && size !== null && at >= start && at < start + size;
  });
  return typeof holder?.name === "string" ? holder.name : null;
}

// What a row calls a function: `{ text, kind }`. The project's rename wins
// (kind "rename"), else the server's name ("name"); both are the binary's
// or the user's text, cut and shown with hidden characters escaped. With
// no name, a function in a stub or PLT section is "stub 0x..." ("stub"),
// any other "sub_..." ("sub").
function callName(edge, notes, sections) {
  const address = normalAddress(edge?.address);
  const rename = address === null ? null : (notes?.get(address)?.rename ?? null);
  const renamed = typeof rename === "string" && rename !== "";
  const raw = renamed ? rename : edge?.name;
  if (typeof raw === "string" && raw !== "") {
    const characters = Array.from(raw);
    return {
      text: stringDisplay(
        characters.slice(0, CALL_NAME_CHARS).join(""),
        characters.length > CALL_NAME_CHARS,
      ),
      kind: renamed ? "rename" : "name",
    };
  }
  if (address === null) {
    return { text: "", kind: "sub" };
  }
  const section = sectionNameAt(address, sections);
  if (section !== null && /plt|stub/i.test(section)) {
    return { text: `stub ${address}`, kind: "stub" };
  }
  return { text: `sub_${address.slice(2)}`, kind: "sub" };
}

function callsText(count) {
  return `${count} ${count === 1 ? "call" : "calls"}`;
}

// The line for the call sites with no function at the other end.
function unresolvedText(count, dir) {
  return dir === "callers"
    ? `${callsText(count)} from code in no known function`
    : `${callsText(count)} through a register or to no known function`;
}

// The status line of the panel for the root's answer `entry`.
function callsSummary(entry, dir) {
  if (entry === null || (!entry.loaded && entry.loading)) {
    return "Reading the calls…";
  }
  if (!entry.loaded) {
    return "";
  }
  const total = entry.total ?? entry.edges.length;
  const noun = dir === "callers" ? "caller" : "callee";
  let text = `${total} ${noun}${total === 1 ? "" : "s"}`;
  if (entry.edges.length < total) {
    text += ` · ${entry.edges.length} loaded`;
  }
  return text;
}

// The panel as the page has it: `rows` the rows drawn, `active` the id of
// the row the keys act on, `seen` the function of the cursor the panel was
// last set to (undefined while closed).
// `pin` is a function the panel sent the listing to: `{ address, name,
// until, landed }`, kept while the cursor is on it.
const callBox = { rows: [], active: null, seen: undefined, timer: null, opener: null, pin: null };

async function fetchCallPage(url, signal) {
  const response = await apiFetch(url, { signal });
  if (!response.ok) {
    return { failure: await refusal(response) };
  }
  const page = callgraphPage(await response.json());
  return page === null ? { failure: "The server did not answer with calls." } : { page };
}

const callGraph = inPage ? createCallGraph(fetchCallPage, { onChange: () => renderCalls() }) : null;

function callsOpen() {
  return !elements.callsSection.hidden;
}

// One row of the tree, every part written as text.
function drawCallRow(row, index, dir, notes) {
  const item = document.createElement("li");
  item.id = `calls-row-${index}`;
  item.className = `calls-row is-${row.kind}`;
  item.dataset.index = String(index);
  item.style.setProperty("--depth", String(Math.min(row.depth - 1, 12)));
  item.setAttribute("role", "treeitem");
  item.setAttribute("aria-level", String(row.depth));
  const part = (className, text, name = null) => {
    const span = document.createElement("span");
    span.className = className;
    span.textContent = text;
    if (name !== null) {
      span.dataset.part = name;
    }
    return span;
  };
  if (row.kind === "edge") {
    const label = callName(row, notes, state.sections);
    item.classList.toggle("is-cycle", row.cycle);
    if (!row.cycle) {
      item.setAttribute("aria-expanded", String(row.expanded));
    }
    const toggle = part("calls-toggle", row.cycle ? "↻" : row.expanded ? "▾" : "▸", "toggle");
    toggle.title = row.cycle
      ? "Already above in this tree: not opened again"
      : row.expanded
        ? "Close (←)"
        : `Show its ${dir} (→)`;
    const name = part(`calls-name mono is-${label.kind}`, label.text, "open");
    const count = part("calls-count", `×${row.calls}`);
    count.title = callsText(row.calls);
    item.append(toggle, name, count);
    const site = row.sites[0] ?? null;
    if (site !== null) {
      const button = part("calls-site mono", "site", "site");
      button.title = `Go to the first call, at ${site} (Shift+Enter)`;
      item.append(button);
    }
    item.title = [
      label.text,
      row.address,
      callsText(row.calls),
      site === null ? "" : `first call at ${site}`,
      row.cycle ? "already above in this tree" : "",
    ]
      .filter((text) => text !== "")
      .join(" · ");
    return item;
  }
  if (row.kind === "loading") {
    item.append(part("calls-note", "Reading…"));
  } else if (row.kind === "none") {
    item.append(
      part("calls-note", row.depth === 1 ? `The project knows no ${dir} of this function.` : `No ${dir}.`),
    );
  } else if (row.kind === "error") {
    item.append(part("calls-note", `The calls could not be read. ${row.failure} Enter tries again.`, "retry"));
  } else if (row.kind === "more") {
    item.append(part("calls-more", row.loading ? "Reading more…" : "Load more", "more"));
  } else if (row.kind === "unresolved") {
    item.append(part("calls-note", unresolvedText(row.count, dir)));
  }
  if (!["more", "error"].includes(row.kind)) {
    item.setAttribute("aria-disabled", "true");
  }
  return item;
}

// Draws the panel again from the graph; the row the keys act on stays.
function renderCalls() {
  if (!callsOpen()) {
    return;
  }
  const { root, dir } = callGraph.view();
  for (const [tab, value] of [
    [elements.callsCallers, "callers"],
    [elements.callsCallees, "callees"],
  ]) {
    tab.setAttribute("aria-selected", String(value === dir));
    if (value === dir) {
      elements.callsPanel.setAttribute("aria-labelledby", tab.id);
    }
    tab.tabIndex = value === dir ? 0 : -1;
  }
  const notes = projectShown() ? state.notes : null;
  if (root === null) {
    elements.callsTarget.textContent = "";
    elements.callsMessage.textContent = "The selected row is in no function the project knows.";
  } else {
    const name = callName(root, notes, state.sections).text;
    elements.callsTarget.textContent = `${dir === "callers" ? "Callers" : "Callees"} of ${name} · ${root.address}`;
    elements.callsMessage.textContent = callsSummary(callGraph.entry(root.address), dir);
  }
  const rows = callGraph.rows();
  callBox.active = callActiveRow(callBox.rows, rows, callBox.active);
  callBox.rows = rows;
  elements.callsTree.replaceChildren(...rows.map((row, index) => drawCallRow(row, index, dir, notes)));
  markActiveCall({ scroll: false });
}

function markActiveCall({ scroll = true } = {}) {
  let current = null;
  callBox.rows.forEach((row, index) => {
    const item = document.getElementById(`calls-row-${index}`);
    const active = row.id === callBox.active;
    item?.classList.toggle("is-active", active);
    item?.setAttribute("aria-selected", String(active));
    if (active) {
      current = item;
    }
  });
  if (current) {
    elements.callsTree.setAttribute("aria-activedescendant", current.id);
    if (scroll) {
      revealInList(elements.callsTree, current);
    }
  } else {
    elements.callsTree.removeAttribute("aria-activedescendant");
  }
}

// Does `act` on row `index`: open or close it, go to the function or to
// its first call, read more, or read again.
function callAct(act, index) {
  const row = callBox.rows[index];
  if (!row) {
    return;
  }
  callBox.active = row.id;
  if (act === "expand" || act === "collapse") {
    if (row.kind === "edge" && !row.cycle && row.expanded === (act === "collapse")) {
      callGraph.toggle(row.path);
    }
  } else if (act === "open") {
    goToCall(row.address, { address: row.address, name: row.name });
  } else if (act === "site") {
    if (row.sites?.[0]) {
      goToCall(row.sites[0]);
    } else {
      setBanner("No call site is known for this row.", "info");
    }
  } else if (act === "more") {
    callGraph.more(row.address);
  } else if (act === "retry") {
    callGraph.retry(row.address);
  }
  markActiveCall();
}

// The listing goes to `address`; the panel then follows the cursor. With
// `pin`, `address` is a function the tree named: the panel shows it even
// where the project's function list puts the row in another (a stub).
function goToCall(address, pin = null) {
  if (!projectShown()) {
    return;
  }
  callBox.pin = pin === null ? null : { ...pin, until: Date.now() + 5000, landed: false };
  goWithHistory(address);
}

// The address of the selected row of the listing, or null.
function selectedRowAddress() {
  return normalAddress(
    formatAddress(state.disasm?.instructions?.[state.selectedInstructionIndex]?.address),
  );
}

// The listing goes to `address`, and the history keeps where the reader
// was, so that Back returns there.
function goWithHistory(address) {
  const from = selectedRowAddress();
  showAddress(address);
  if (selectedRowAddress() === address) {
    // The listing had the row: no decode records the place, so the row
    // left and the row reached go into the history here.
    places.hop(from, address);
  } else {
    // A decode is on its way and records where it lands.
    places.visit(from);
  }
}

// The function of the cursor for the panel, `{ address, name }`, or null.
function cursorFunction() {
  const where = selectedWhere();
  const start = where?.start ?? null;
  const pin = callBox.pin;
  if (pin !== null) {
    const instruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
    const row = normalAddress(formatAddress(instruction?.address));
    if (row === pin.address || start === pin.address) {
      pin.landed = true;
      return { address: pin.address, name: pin.name };
    }
    // A jump on its way has not reached the row yet.
    if (pin.landed || Date.now() > pin.until) {
      callBox.pin = null;
    }
  }
  return start === null ? null : { address: start, name: where.name };
}

// The panel shows the calls of the function the cursor is in. Drawing is
// at once and from what is held; the read waits until the cursor rests.
function followCalls() {
  if (!inPage || !callsOpen() || !projectShown()) {
    return;
  }
  const next = cursorFunction();
  const start = next?.address ?? null;
  if (start === callBox.seen) {
    return;
  }
  callBox.seen = start;
  callBox.active = null;
  callGraph.show(state.project.id, next, { fetch: false });
  renderCalls();
  clearTimeout(callBox.timer);
  callBox.timer = window.setTimeout(() => callGraph.fill(), CALLS_SETTLE_MS);
}

// `k` or the Calls button: shows the panel, or hides it.
function toggleCalls() {
  if (callsOpen()) {
    closeCalls();
    return;
  }
  if (!projectShown()) {
    setBanner(
      state.project === null
        ? "Calls are read from a project. Start the server with --project to use them."
        : `Calls belong to the project ${state.project.name}; another file is loaded.`,
      "info",
    );
    return;
  }
  callBox.opener = document.activeElement;
  elements.callsSection.hidden = false;
  elements.callsButton.setAttribute("aria-pressed", "true");
  callBox.seen = undefined;
  followCalls();
  // Opened on purpose: read at once.
  clearTimeout(callBox.timer);
  callGraph.fill();
  elements.callsSection.scrollIntoView({ block: "nearest" });
  elements.callsTree.focus({ preventScroll: true });
}

function closeCalls() {
  clearTimeout(callBox.timer);
  callBox.seen = undefined;
  if (!callsOpen()) {
    callGraph?.close();
    return;
  }
  const inside = elements.callsSection.contains(document.activeElement);
  elements.callsSection.hidden = true;
  elements.callsButton.setAttribute("aria-pressed", "false");
  // An answer still on its way is for a panel that is gone.
  callGraph.close();
  callBox.rows = [];
  callBox.active = null;
  elements.callsTree.replaceChildren();
  const opener = callBox.opener;
  callBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: closes it. Returns false
// when the focus is elsewhere.
function escapeInCalls() {
  if (!callsOpen() || !elements.callsSection.contains(document.activeElement)) {
    return false;
  }
  closeCalls();
  return true;
}

// The image or the project the page shows changed: what the panel holds
// is of another.
function forgetCalls() {
  closeCalls();
  callGraph?.forget();
}

function installCallsHandlers() {
  elements.callsButton.addEventListener("click", toggleCalls);
  elements.callsClose.addEventListener("click", closeCalls);
  const tabs = [elements.callsCallers, elements.callsCallees];
  const choose = (tab) => {
    callBox.active = null;
    callGraph.setDir(tab === elements.callsCallers ? "callers" : "callees");
    renderCalls();
  };
  for (const tab of tabs) {
    tab.addEventListener("click", () => choose(tab));
    tab.addEventListener("keydown", (event) => {
      const step = callTabKey(event.key, {
        alt: event.altKey,
        ctrl: event.ctrlKey,
        meta: event.metaKey,
      });
      if (step === "switch") {
        event.preventDefault();
        event.stopPropagation();
        const other = tabs[1 - tabs.indexOf(tab)];
        other.focus();
        choose(other);
      }
    });
  }
  elements.callsTree.addEventListener("click", (event) => {
    const item = event.target.closest(".calls-row");
    const index = item ? Number(item.dataset.index) : -1;
    const row = callBox.rows[index];
    if (!row) {
      return;
    }
    elements.callsTree.focus({ preventScroll: true });
    const part = event.target.closest("[data-part]")?.dataset.part ?? null;
    if (row.kind === "edge") {
      if (part === "toggle") {
        callAct(row.expanded ? "collapse" : "expand", index);
      } else if (part === "site") {
        callAct("site", index);
      } else {
        callAct("open", index);
      }
    } else if (row.kind === "more" || row.kind === "error") {
      callAct(row.kind === "more" ? "more" : "retry", index);
    }
  });
  elements.callsTree.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    if (event.key === " ") {
      // Space is the tree's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const at = callBox.rows.findIndex((row) => row.id === callBox.active);
    const step = callTreeKey(callBox.rows, at, event.key, { shift: event.shiftKey });
    if (step === null) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if ("move" in step) {
      callBox.active = callBox.rows[step.move].id;
      markActiveCall();
    } else {
      callAct(step.act, step.index);
    }
  });
}

// --- The annotations panel (WEB-F39): the renames and comments of the project.

// Rows of a page of the list, and the most the route answers.
const ANNOTATIONS_PAGE = 100;
const ANNOTATIONS_MAX_PAGE = 1000;
const ANNOTATION_KINDS = Object.freeze(["rename", "comment", "tag"]);

// The URL of one page of the annotations route for image `imageId`: the
// notes whose text, function name or address contain `filter`, of one `kind`
// ("all" or anything else asks for every kind), of one `object` exactly,
// `limit` of them from row
// `offset`, or every match with `all`. A value the route would refuse is not sent.
function annotationsRequest(
  imageId,
  { filter = "", kind = "all", object = "", offset = 0, limit = ANNOTATIONS_PAGE, all = false } = {},
) {
  const rows = Number.isSafeInteger(limit)
    ? Math.min(Math.max(limit, 1), ANNOTATIONS_MAX_PAGE)
    : ANNOTATIONS_PAGE;
  const from = Number.isSafeInteger(offset) && offset > 0 ? offset : 0;
  // `all` asks for every match in one answer, for an export.
  const query = new URLSearchParams({ limit: all ? "all" : String(rows), offset: String(from) });
  if (typeof filter === "string" && filter.trim() !== "") {
    query.set("q", filter.trim());
  }
  if (ANNOTATION_KINDS.includes(kind)) {
    query.set("kind", kind);
  }
  // One object exactly (`function:0x..`), not a text match.
  if (typeof object === "string" && object !== "") {
    query.set("object", object);
  }
  return `/api/images/${encodeURIComponent(imageId)}/annotations?${query}`;
}

// A page of the annotations route as the panel holds it: `{ rows, next,
// total, offset, truncated }`, each row `{ object, address, kind, value,
// actor, deletable, blocked (why it cannot be deleted here), functionAddress, functionName, symbolName }` with what the
// route does not say as null. A row without a known kind or without text is
// left out; an address that is no "0x.." text is none. Null for an answer of
// another form.
function annotationsPage(answer) {
  if (
    answer === null ||
    typeof answer !== "object" ||
    !Array.isArray(answer.annotations) ||
    !Number.isSafeInteger(answer.total) ||
    answer.total < 0
  ) {
    return null;
  }
  const address = (value) =>
    typeof value === "string" && /^0x[0-9a-f]+$/i.test(value) ? normalAddress(value) : null;
  const text = (value) => (typeof value === "string" && value !== "" ? value : null);
  const rows = [];
  for (const entry of answer.annotations) {
    if (
      entry === null ||
      typeof entry !== "object" ||
      !ANNOTATION_KINDS.includes(entry.kind) ||
      typeof entry.value !== "string" ||
      entry.value === ""
    ) {
      continue;
    }
    rows.push({
      object: typeof entry.object === "string" ? entry.object : "",
      address: address(entry.address),
      kind: entry.kind,
      value: entry.value,
      actor: typeof entry.actor === "string" ? entry.actor : "",
      deletable: entry.deletable === true,
      blocked: text(entry.blocked),
      functionAddress: address(entry.functionAddress),
      functionName: text(entry.functionName),
      symbolName: text(entry.symbolName),
    });
  }
  return {
    rows,
    next: null,
    total: answer.total,
    offset: Number.isSafeInteger(answer.offset) && answer.offset > 0 ? answer.offset : 0,
    truncated: answer.truncated === true,
  };
}

// What a row shows, as text. The function is named as the listing names it:
// its current name, else its symbol, else `sub_` and its address. The
// function's name and the text are the user's and the binary's own: they
// are shown with what hides or reorders text escaped, and still only as text.
function annotationRowParts(row) {
  const name = stringDisplay(row.functionName ?? row.symbolName);
  const start = normalAddress(row.functionAddress);
  const fn = name ?? (start === null ? "" : `sub_${start.slice(2)}`);
  const was =
    row.functionName !== null && row.symbolName !== null && row.symbolName !== row.functionName
      ? (stringDisplay(row.symbolName) ?? "")
      : "";
  const text = stringDisplay(row.value) ?? "";
  const address = typeof row.address === "string" ? row.address : "";
  const blocked = row.deletable ? "" : (stringDisplay(row.blocked) ?? "");
  return {
    kind: row.kind,
    address,
    function: fn,
    text,
    blocked,
    // The whole text is in the title: the list cuts a long one to a few lines.
    title: [
      row.kind,
      address,
      fn === "" ? "" : `in ${fn}${was === "" ? "" : ` (symbol ${was})`}`,
      text,
      row.actor === "" ? "" : `by ${stringDisplay(row.actor)}`,
      blocked === "" ? "" : `(cannot be deleted here: ${blocked})`,
    ]
      .filter(Boolean)
      .join(" "),
  };
}

// The line over the list.
function annotationsCountText({
  total = null,
  filter = "",
  kind = "all",
  loading = false,
  truncated = false,
} = {}) {
  if (!Number.isSafeInteger(total) || total < 0) {
    return loading ? "Reading the annotations…" : "";
  }
  const count = String(total).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  if (filter.trim() !== "" || ANNOTATION_KINDS.includes(kind)) {
    const matches = total === 0 ? "No annotation matches" : `${count} match`;
    return truncated
      ? `${matches}, among the first annotations of the project: it holds more than the list keeps`
      : matches;
  }
  if (truncated) {
    return `${count} annotations: the first ${count}; the project holds more than the list keeps`;
  }
  if (total === 0) {
    return "The project has no renames or comments yet. Press n to rename a function or ; to comment on one.";
  }
  return `${count} ${total === 1 ? "annotation" : "annotations"}`;
}

// The line under the count of a page: which rows it holds.
function annotationsRangeText({ offset = 0, count = 0, total = null } = {}) {
  if (!Number.isSafeInteger(total) || total <= 0 || count <= 0) {
    return "";
  }
  return `${offset + 1}–${offset + count} of ${total}`;
}

// Why the panel has nothing to list, or null when it has a project to read.
// `project` is the bound project of the page, `shown` whether the loaded file
// is that project's.
function annotationsNeedText({ project = null, shown = false } = {}) {
  if (project === null || project === undefined) {
    return (
      "Annotations need a project. Renames and comments are kept in a project, so a file that " +
      "was uploaded or opened by its path has none. Run damsel analyze <file> to make one, then " +
      "start the server with damsel ui --project <file>.damsel."
    );
  }
  if (!shown) {
    const name = stringDisplay(project.name) ?? "";
    return `The annotations belong to the project ${name}; another file is loaded. Open the project's own file to see them.`;
  }
  return null;
}

// The body of a request to the existing annotation routes for a row (the
// delete route takes what the add route takes), or null for a row that has
// no function address to name.
function annotationBody(row) {
  const target = normalAddress(row?.address);
  if (target === null) {
    return null;
  }
  return { function: target, kind: row.kind, value: row.value };
}

// A cell of a Markdown table: text that is already shown as `stringDisplay`
// shows it, as a code span. In a code span nothing is markup and nothing
// links (a bare URL, `www.` and `@name` stay text), so a note cannot write
// markup or notify anyone. The fence is longer than any run of backticks in
// the text; a pipe is escaped, as a table wants it even in a code span.
function markdownCell(text) {
  return markdownCode(text, true);
}

// A code span for `text`; `table` escapes the pipe, which only a table
// cell needs (a heading shows a pipe as it is).
function markdownCode(text, table) {
  if (text === "") {
    return "";
  }
  const longest = Math.max(0, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(longest + 1);
  const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
  return `${fence}${pad}${table ? text.replace(/\|/g, "\\|") : text}${pad}${fence}`;
}

// The export as Markdown: a heading, the count and a table.
function annotationsMarkdown(rows, { project = "", truncated = false } = {}) {
  const parts = rows.map((row) => annotationRowParts(row));
  const count = rows.length;
  const lines = [
    project === "" ? "# Annotations" : `# Annotations of ${markdownCode(stringDisplay(project) ?? "", false)}`,
    "",
    `${count} ${count === 1 ? "annotation" : "annotations"}`,
    "",
    ...(truncated
      ? [
          `Only the first ${count} ${count === 1 ? "annotation" : "annotations"} of the project are listed: it holds more.`,
          "",
        ]
      : []),
    "| Kind | Address | Function | Text |",
    "| --- | --- | --- | --- |",
  ];
  for (const part of parts) {
    lines.push(
      `| ${part.kind} | ${part.address} | ${markdownCell(part.function)} | ${markdownCell(part.text)} |`,
    );
  }
  return `${lines.join("\n")}\n`;
}

// The export as JSON, with the text as it is stored.
function annotationsJson(rows, { project = "", truncated = false } = {}) {
  return `${JSON.stringify(
    {
      project,
      count: rows.length,
      truncated,
      annotations: rows.map((row) => ({
        kind: row.kind,
        address: row.address,
        function: row.functionName ?? row.symbolName,
        functionAddress: row.functionAddress,
        text: row.value,
        actor: row.actor,
      })),
    },
    null,
    2,
  )}\n`;
}

// The name of the downloaded file, safe on any file system.
function annotationsExportName(project, extension) {
  const base = String(project ?? "")
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^[-.]+|-+$/g, "");
  return `${base === "" ? "" : `${base}-`}annotations.${extension}`;
}

// What a key does in the list: `{ move }` to a row (a step, or "first",
// "last", "page-up", "page-down"), `{ act }` on the chosen row, or null.
function annotationsKeyAction(key, { ctrl = false, alt = false, meta = false } = {}) {
  if (ctrl || alt || meta) {
    return null;
  }
  switch (key) {
    case "ArrowDown":
      return { move: 1 };
    case "ArrowUp":
      return { move: -1 };
    case "PageDown":
      return { move: "page-down" };
    case "PageUp":
      return { move: "page-up" };
    case "Home":
      return { move: "first" };
    case "End":
      return { move: "last" };
    case "Enter":
      return { act: "open" };
    case "Delete":
      return { act: "delete" };
    default:
      return null;
  }
}

// What the panel deleted, for Ctrl+Z or Cmd+Z. `stack` holds the rows the
// panel deleted, newest last: one undo writes the newest again and takes it
// off, but only after the server answers 2xx, so a refused or lost write
// can be tried again. `restored` is true while the newest thing done to the
// notes is a restore of the panel: the undo of the server would undo that
// restore, so while it is true and the stack is empty an undo is held, not
// passed on. `generation` moves when the history is cleared, so that an
// answer that comes after is let go.
function annotationsHistory() {
  return { stack: [], restored: false, generation: 0 };
}

// A row the panel deleted, as the newest.
function annotationsHistoryPush(history, row) {
  history.stack.push(row);
}

// Ends what the panel can write again: another note was written, the server
// undid one, or the file or the project changed.
function annotationsHistoryReset(history) {
  history.stack.length = 0;
  history.restored = false;
  history.generation += 1;
}

// One undo. `currentRename(row)` is the rename the function of the row has
// now (text) or none (null); `write(row)` writes the row through the add
// route and answers `{ ok, message }`. The outcome is "server" (nothing of
// the panel's: the server's undo is the caller's), "hold" (the newest thing
// is a restore of the panel, which is not undone), "restored", "conflict" (a
// rename was written over meanwhile; the row is dropped, nothing is
// written), "failed" (the row is kept for another try) or "stale" (the
// history was cleared while the request was out; nothing is changed).
async function annotationsHistoryUndo(history, { currentRename, write }) {
  if (history.stack.length === 0) {
    return { outcome: history.restored ? "hold" : "server" };
  }
  const generation = history.generation;
  const row = history.stack[history.stack.length - 1];
  const drop = () => {
    const index = history.stack.lastIndexOf(row);
    if (index >= 0) {
      history.stack.splice(index, 1);
    }
  };
  try {
    if (row.kind === "rename") {
      const current = await currentRename(row);
      if (history.generation !== generation) {
        return { outcome: "stale" };
      }
      if (typeof current === "string") {
        drop();
        return {
          outcome: "conflict",
          row,
          message: `The function was renamed to ${stringDisplay(current)} meanwhile, so the rename ${stringDisplay(row.value)} was not written again.`,
        };
      }
    }
    const result = await write(row);
    if (history.generation !== generation) {
      return { outcome: "stale" };
    }
    if (!result?.ok) {
      return { outcome: "failed", row, message: result?.message ?? "The note could not be written again." };
    }
    drop();
    history.restored = true;
    return { outcome: "restored", row };
  } catch (error) {
    return history.generation !== generation
      ? { outcome: "stale" }
      : { outcome: "failed", row, message: "The server could not be reached." };
  }
}

const annotationsBox = {
  image: null,
  filter: "",
  kind: "all",
  offset: 0,
  page: null,
  failure: "",
  loading: false,
  controller: null,
  read: 0,
  timer: null,
  opener: null,
  // The rows the panel deleted: Ctrl+Z or Cmd+Z writes them again.
  history: annotationsHistory(),
  exporter: null,
};

function annotationsOpen() {
  return !elements.annotationsPane.hidden;
}

function placeAnnotations() {
  placeOverInspector(elements.annotationsPane);
}

function annotationRowNode(row, index) {
  const parts = annotationRowParts(row);
  const node = document.createElement("div");
  node.className = "annotations-row";
  node.tabIndex = 0;
  node.setAttribute("role", "listitem");
  node.dataset.index = String(index);
  node.dataset.kind = row.kind;
  node.title = parts.title;
  const line = (className, text) => {
    const span = document.createElement("span");
    span.className = className;
    span.textContent = text;
    return span;
  };
  const head = document.createElement("span");
  head.className = "annotations-head";
  head.append(
    line("annotations-kind", parts.kind),
    line("mono annotations-address", parts.address),
    line("annotations-function", parts.function),
  );
  node.append(head, line("annotations-text", parts.text));
  if (!row.deletable && parts.blocked !== "") {
    // Why there is no delete button: a hover and a screen reader say it.
    const lock = line("annotations-lock", "read-only");
    lock.title = `Cannot be deleted here: ${parts.blocked}`;
    node.append(lock);
  }
  if (row.deletable) {
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "bookmark-remove annotations-remove";
    remove.textContent = "×";
    remove.title = "Delete this annotation (Delete)";
    remove.setAttribute("aria-label", `Delete the ${row.kind}`);
    node.append(remove);
  }
  return node;
}

function renderAnnotations() {
  const box = annotationsBox;
  const need = annotationsNeedText({ project: state.project, shown: projectShown() });
  const hasFailure = box.failure !== "";
  const message = need ?? box.failure;
  elements.annotationsMessage.hidden = message === "";
  elements.annotationsMessage.textContent = message;
  elements.annotationsRetry.hidden = !hasFailure || need !== null;
  elements.annotationsTools.hidden = need !== null;
  elements.annotationsFoot.hidden = need !== null;
  elements.annotationsHint.hidden = need !== null;
  const page = need === null ? box.page : null;
  elements.annotationsStatus.textContent =
    need !== null
      ? ""
      : annotationsCountText({
          total: page?.total ?? null,
          filter: box.filter,
          kind: box.kind,
          loading: box.loading,
          truncated: page?.truncated === true,
        }) + (box.exporter !== null ? " Preparing the export…" : "");
  elements.annotationsList.replaceChildren(
    ...(page ? page.rows.map((row, index) => annotationRowNode(row, index)) : []),
  );
  elements.annotationsList.hidden = page === null;
  const count = page?.rows.length ?? 0;
  const total = page?.total ?? 0;
  elements.annotationsRange.textContent = annotationsRangeText({
    offset: box.offset,
    count,
    total,
  });
  elements.annotationsPrevious.disabled = box.offset <= 0;
  elements.annotationsNext.disabled = page === null || box.offset + count >= total;
  const empty = page === null || page.total === 0;
  // One export at a time: the buttons wait for the one that runs.
  elements.annotationsExportMd.disabled = empty || box.exporter !== null;
  elements.annotationsExportJson.disabled = empty || box.exporter !== null;
}

function abortAnnotationsRequest() {
  annotationsBox.controller?.abort();
  annotationsBox.controller = null;
}

// Reads the page of the filter and the kind the box holds, from `offset`. An
// answer for another image, a newer request or a request given up is dropped.
async function readAnnotations({ offset = annotationsBox.offset, keepRows = false } = {}) {
  abortAnnotationsRequest();
  const image = state.imageId;
  if (!image || annotationsNeedText({ project: state.project, shown: projectShown() }) !== null) {
    renderAnnotations();
    return;
  }
  const box = annotationsBox;
  box.read += 1;
  const read = box.read;
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  box.controller = controller;
  Object.assign(box, {
    image,
    offset,
    failure: "",
    loading: true,
    page: keepRows ? box.page : null,
  });
  renderAnnotations();
  let page = null;
  let failure = "The server could not be reached.";
  try {
    const response = await apiFetch(
      annotationsRequest(image, {
        filter: box.filter,
        kind: box.kind,
        offset,
        limit: ANNOTATIONS_PAGE,
      }),
      controller ? { signal: controller.signal } : {},
    );
    if (response.ok) {
      failure = "The server did not answer with annotations.";
      page = annotationsPage(await response.json());
    } else {
      failure = await refusal(response);
    }
  } catch (error) {
    // The message says so.
  }
  if (box.read !== read || box.image !== image) {
    return;
  }
  box.controller = null;
  // A page past the end, after a delete: the last page that has rows.
  if (page !== null && page.rows.length === 0 && page.total > 0 && offset > 0) {
    await readAnnotations({
      offset: Math.max(Math.floor((page.total - 1) / ANNOTATIONS_PAGE) * ANNOTATIONS_PAGE, 0),
    });
    return;
  }
  Object.assign(box, { page, loading: false, failure: page ? "" : failure });
  if (annotationsOpen()) {
    renderAnnotations();
  }
}

// Starts the list again from its first row with the filter and the kind of
// the controls.
function restartAnnotations() {
  clearTimeout(annotationsBox.timer);
  annotationsBox.timer = null;
  annotationsBox.filter = elements.annotationsFilter.value.trim();
  annotationsBox.kind = elements.annotationsKind.value;
  readAnnotations({ offset: 0 });
}

// `t` or the Annotations button: shows the panel, or hides it.
function toggleAnnotations() {
  if (annotationsOpen()) {
    closeAnnotations();
    return;
  }
  if (!state.imageId) {
    setBanner("Load a binary first.", "info");
    return;
  }
  // One panel at a time over the inspector column.
  closeStrings();
  closeFunctions();
  closeFindBytes();
  closeFindInstructions();
  closeImports();
  closeSections();
  closeOverview();
  closeCallPath();
  annotationsBox.opener = document.activeElement;
  elements.annotationsPane.hidden = false;
  elements.annotationsButton.setAttribute("aria-pressed", "true");
  placeAnnotations();
  const need = annotationsNeedText({ project: state.project, shown: projectShown() });
  if (need !== null) {
    renderAnnotations();
    elements.annotationsClose.focus({ preventScroll: true });
  } else {
    // The notes may have changed while the panel was shut.
    readAnnotations({ offset: annotationsBox.image === state.imageId ? annotationsBox.offset : 0 });
    elements.annotationsFilter.focus({ preventScroll: true });
  }
  if (window.matchMedia("(max-width: 80rem)").matches) {
    elements.annotationsPane.scrollIntoView({ block: "nearest" });
  }
}

function closeAnnotations() {
  if (!annotationsOpen()) {
    return;
  }
  const inside = elements.annotationsPane.contains(document.activeElement);
  elements.annotationsPane.hidden = true;
  elements.annotationsButton.setAttribute("aria-pressed", "false");
  // A running export is given up with the panel.
  annotationsBox.exporter?.abort();
  annotationsBox.exporter = null;
  const opener = annotationsBox.opener;
  annotationsBox.opener = null;
  if (!inside) {
    return;
  }
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement.blur();
  }
}

// What Escape does with the focus in the panel: clears a filter with text in
// it, else closes the panel. False when the focus is elsewhere.
function escapeInAnnotations() {
  if (!annotationsOpen() || !elements.annotationsPane.contains(document.activeElement)) {
    return false;
  }
  if (document.activeElement === elements.annotationsFilter && elements.annotationsFilter.value !== "") {
    elements.annotationsFilter.value = "";
    restartAnnotations();
    return true;
  }
  closeAnnotations();
  return true;
}

// The file or the project of the page changed: what the list holds is of
// another. The panel closes, what is on its way is given up and the rows go.
function forgetAnnotations() {
  closeAnnotations();
  abortAnnotationsRequest();
  annotationsBox.exporter?.abort();
  clearTimeout(annotationsBox.timer);
  Object.assign(annotationsBox, {
    image: null,
    filter: "",
    kind: "all",
    offset: 0,
    page: null,
    failure: "",
    loading: false,
    timer: null,
    exporter: null,
  });
  annotationsHistoryReset(annotationsBox.history);
  annotationsBox.read += 1;
  elements.annotationsFilter.value = "";
  elements.annotationsKind.value = "all";
  elements.annotationsList.replaceChildren();
  elements.annotationsList.hidden = true;
  elements.annotationsStatus.textContent = "";
  elements.annotationsMessage.textContent = "";
  elements.annotationsMessage.hidden = true;
  elements.annotationsRetry.hidden = true;
  elements.annotationsRange.textContent = "";
}

// A click or Enter on a row: the listing at the address of the note.
function openAnnotation(index) {
  const row = annotationsBox.page?.rows[index];
  if (!row) {
    return;
  }
  if (row.address === null) {
    setBanner("This annotation names no address to go to.", "info");
    return;
  }
  showAddress(row.address);
}

// Delete on a row: removes the note through the route that removes notes.
// Only what the page can write again is offered: the server marks a row
// deletable only when it is this server's own and the route that adds notes
// takes it back exactly; the others say why. The server's own undo cannot
// bring a removed note back, so the panel keeps the row in its history and
// Ctrl+Z or Cmd+Z writes it again (see `restoreAnnotation`).
async function deleteAnnotation(index) {
  const row = annotationsBox.page?.rows[index];
  if (!row || noteBox.busy || !needProject()) {
    return;
  }
  const body = annotationBody(row);
  if (body === null) {
    setBanner("This annotation names no function to remove it from.", "info");
    return;
  }
  if (!row.deletable) {
    const why = stringDisplay(row.blocked) ?? "the page cannot write it again";
    setBanner(`This ${row.kind} cannot be deleted here: ${why}.`, "info");
    return;
  }
  const history = annotationsBox.history;
  const generation = history.generation;
  noteBox.busy = true;
  try {
    const response = await apiFetch(projectAnnotationsUrl(), {
      method: "DELETE",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!response.ok) {
      const { message, code } = await refusalDetails(response);
      setBanner(message);
      if (annotationRefusalFollowUp(response.status, code) === "reread" && annotationsOpen()) {
        // Gone already (another process removed it): drop the stale row.
        await readAnnotations({ keepRows: true });
      }
      return;
    }
  } catch (error) {
    setBanner("The server could not be reached.");
    return;
  } finally {
    noteBox.busy = false;
  }
  if (history.generation === generation) {
    annotationsHistoryPush(history, row);
  }
  setBanner(`Deleted the ${row.kind}. Press Ctrl+Z or Cmd+Z to write it again.`, "info");
  // The refresh is awaited: the focus goes to the row that took the place.
  await refreshNotes();
  refreshFunctions();
  const rows = elements.annotationsList.querySelectorAll(".annotations-row");
  rows[Math.min(index, rows.length - 1)]?.focus({ preventScroll: true });
}

// What a refused delete says about the list: a 404 `annotation_not_found`
// means another process removed the note, so the row on screen is stale and
// the list is read again ("reread"); any other refusal changes nothing.
function annotationRefusalFollowUp(status, code) {
  return status === 404 && code === "annotation_not_found" ? "reread" : "none";
}

// What the panel does after an undo: `{ reread, focus }`. A conflict means
// another writer's rename is on the server, so the list is read again to
// show it. A restore reads the list itself (`refreshNotes`); `focus` is the
// index in `rows` (the page after that read) of the row that came back, or
// null when it is not on the page.
function annotationsRestoreFollowUp(result, rows) {
  if (result?.outcome === "conflict") {
    return { reread: true, focus: null };
  }
  if (result?.outcome === "restored" && result.row) {
    const same = (other) =>
      other.object === result.row.object &&
      other.kind === result.row.kind &&
      other.value === result.row.value;
    const index = rows.findIndex(same);
    return { reread: false, focus: index >= 0 ? index : null };
  }
  return { reread: false, focus: null };
}

// The rename the function of `row` has now, as the annotations route lists
// it: its text, or null when it has none. Throws when the answer is not one.
async function currentRenameOf(row) {
  const image = state.imageId;
  const response = await apiFetch(
    annotationsRequest(image, { object: row.object, kind: "rename", limit: 1 }),
  );
  const page = response.ok ? annotationsPage(await response.json()) : null;
  if (page === null) {
    throw new Error("the renames could not be read");
  }
  return page.rows.find((other) => other.object === row.object)?.value ?? null;
}

// Writes a deleted row again through the route that adds notes.
async function writeAnnotationAgain(row) {
  const body = annotationBody(row);
  if (body === null) {
    return { ok: false, message: "This annotation names no function to write it to." };
  }
  const response = await apiFetch(projectAnnotationsUrl(), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  return response.ok ? { ok: true } : { ok: false, message: await refusal(response) };
}

// Ctrl+Z or Cmd+Z: writes the newest note the panel deleted again, one note
// for each press. A restore is not an undoable step of this chain: once the
// panel's notes are all back, the next press is held (and says so) rather
// than undoing the restore, until another note is written. True when the
// press was the panel's, so that the undo of the server is not also run.
async function restoreAnnotation() {
  const history = annotationsBox.history;
  if (!projectShown()) {
    return false;
  }
  if (noteBox.busy) {
    return history.stack.length > 0 || history.restored;
  }
  noteBox.busy = true;
  let result;
  try {
    result = await annotationsHistoryUndo(history, {
      currentRename: currentRenameOf,
      write: writeAnnotationAgain,
    });
  } finally {
    noteBox.busy = false;
  }
  switch (result.outcome) {
    case "server":
      return false;
    case "stale":
      return true;
    case "hold":
      setBanner(
        "The deleted notes are back. Ctrl+Z does not undo a restore; delete a note again with Delete.",
        "info",
      );
      return true;
    case "conflict":
      setBanner(result.message, "info");
      // The other writer's rename shows in the list.
      if (annotationsOpen()) {
        await readAnnotations({ keepRows: true });
      }
      return true;
    case "failed":
      setBanner(`${result.message} Press Ctrl+Z or Cmd+Z to try again.`);
      return true;
    default:
      break;
  }
  setBanner(`Wrote the ${result.row.kind} again.`, "info");
  await refreshNotes();
  refreshFunctions();
  // The focus goes back to the row that was written again, as a delete
  // puts it on the row that took the place.
  const { focus } = annotationsRestoreFollowUp(result, annotationsBox.page?.rows ?? []);
  if (focus !== null) {
    const nodes = elements.annotationsList.querySelectorAll(".annotations-row");
    nodes[focus]?.focus({ preventScroll: true });
  }
  return true;
}

// The export buttons: the whole list the filter and the kind show, not only
// the page, as a file. The server answers every match in one request; the
// buttons wait for it and closing the panel gives it up.
async function exportAnnotations(format) {
  const image = state.imageId;
  if (!image || annotationsBox.exporter !== null || !projectShown()) {
    return;
  }
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  const token = { abort: () => controller?.abort() };
  annotationsBox.exporter = token;
  renderAnnotations();
  let page = null;
  try {
    const response = await apiFetch(
      annotationsRequest(image, {
        filter: annotationsBox.filter,
        kind: annotationsBox.kind,
        all: true,
      }),
      controller ? { signal: controller.signal } : {},
    );
    page = response.ok ? annotationsPage(await response.json()) : null;
  } catch (error) {
    page = null;
  }
  // The panel was closed or the file or project changed meanwhile: nothing
  // to save.
  if (annotationsBox.exporter !== token || state.imageId !== image) {
    return;
  }
  annotationsBox.exporter = null;
  renderAnnotations();
  if (page === null) {
    setBanner("The annotations could not be read for the export.");
    return;
  }
  const { rows, truncated } = page;
  const project = state.project?.name ?? "";
  const markdown = format === "md";
  downloadText(
    annotationsExportName(project, markdown ? "md" : "json"),
    markdown
      ? annotationsMarkdown(rows, { project, truncated })
      : annotationsJson(rows, { project, truncated }),
  );
  setBanner(
    `Exported ${rows.length} ${rows.length === 1 ? "annotation" : "annotations"} as ${markdown ? "Markdown" : "JSON"}${truncated ? "; the project holds more than the list keeps" : ""}.`,
    "info",
  );
}

function annotationRowOf(event) {
  const node = event.target instanceof Element ? event.target.closest(".annotations-row") : null;
  return node ? Number(node.dataset.index) : null;
}

function installAnnotationsHandlers() {
  elements.annotationsButton.addEventListener("click", toggleAnnotations);
  elements.annotationsClose.addEventListener("click", closeAnnotations);
  elements.annotationsRetry.addEventListener("click", () => readAnnotations());
  elements.annotationsFilter.addEventListener("input", () => {
    clearTimeout(annotationsBox.timer);
    annotationsBox.timer = window.setTimeout(restartAnnotations, 200);
  });
  elements.annotationsFilter.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" && !event.altKey && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      elements.annotationsList.querySelector(".annotations-row")?.focus();
    } else if (event.key === "Enter") {
      event.preventDefault();
      restartAnnotations();
    }
  });
  elements.annotationsKind.addEventListener("change", restartAnnotations);
  elements.annotationsPrevious.addEventListener("click", () =>
    readAnnotations({ offset: Math.max(annotationsBox.offset - ANNOTATIONS_PAGE, 0) }),
  );
  elements.annotationsNext.addEventListener("click", () =>
    readAnnotations({ offset: annotationsBox.offset + ANNOTATIONS_PAGE }),
  );
  elements.annotationsExportMd.addEventListener("click", () => exportAnnotations("md"));
  elements.annotationsExportJson.addEventListener("click", () => exportAnnotations("json"));
  elements.annotationsList.addEventListener("click", (event) => {
    const index = annotationRowOf(event);
    if (index === null) {
      return;
    }
    if (event.target instanceof Element && event.target.closest(".annotations-remove")) {
      deleteAnnotation(index);
    } else {
      openAnnotation(index);
    }
  });
  elements.annotationsList.addEventListener("keydown", (event) => {
    // The keys of a row are the row's; those of its delete button are the button's.
    const onRow = event.target instanceof Element && event.target.classList.contains("annotations-row");
    if (event.key === " " && onRow) {
      // Space is the list's: it never toggles the listing's bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const index = onRow ? annotationRowOf(event) : null;
    const action = annotationsKeyAction(event.key, {
      ctrl: event.ctrlKey,
      alt: event.altKey,
      meta: event.metaKey,
    });
    if (index === null || action === null) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const rows = [...elements.annotationsList.querySelectorAll(".annotations-row")];
    if ("move" in action) {
      const page = Math.max(Math.floor(elements.annotationsList.clientHeight / 56), 1);
      const target = {
        first: 0,
        last: rows.length - 1,
        "page-up": index - page,
        "page-down": index + page,
      }[action.move] ?? index + action.move;
      rows[Math.min(Math.max(target, 0), rows.length - 1)]?.focus();
    } else if (action.act === "open") {
      openAnnotation(index);
    } else {
      deleteAnnotation(index);
    }
  });
  window.addEventListener("resize", placeAnnotations);
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target !== elements.annotationsList) {
        placeAnnotations();
      }
    },
    { capture: true, passive: true },
  );
}

// --- Renames, comments and tags of the bound project.

// True while the listing shows the image of the bound project: the only
// time its notes apply and can be written.
function projectShown() {
  return state.project !== null && state.project.image.imageId === state.imageId;
}

// The annotations of a project by function address ("0x..." in lower
// case): `{ rename, comments, tags }`. The newest rename
// wins; an entry that is not an annotation of an address is left out.
function noteIndex(annotations) {
  const index = new Map();
  if (!Array.isArray(annotations)) {
    return index;
  }
  for (const entry of annotations) {
    if (
      entry === null ||
      typeof entry !== "object" ||
      typeof entry.value !== "string" ||
      entry.value === ""
    ) {
      continue;
    }
    const address = normalAddress(entry.address);
    if (address === null) {
      continue;
    }
    if (!index.has(address)) {
      index.set(address, { rename: null, comments: [], tags: [] });
    }
    const note = index.get(address);
    if (entry.kind === "rename") {
      note.rename = entry.value;
    } else if (entry.kind === "comment") {
      note.comments.push(entry.value);
    } else if (entry.kind === "tag") {
      note.tags.push(entry.value);
    }
  }
  return index;
}

// What the listing shows above a row: the names (a rename takes the place
// of the symbols, which are kept as `replaced`; a function the project knows
// that has neither is named by its address), the tags and the comments.
// Null when the row starts no symbol and no function and has no note.
function labelLines(labels, note, functionStart = false, address = null) {
  const symbols = Array.isArray(labels)
    ? labels.filter((label) => typeof label === "string" && label !== "")
    : [];
  const rename = note?.rename ?? null;
  const comments = note?.comments ?? [];
  const tags = note?.tags ?? [];
  let names = rename === null ? symbols : [rename];
  if (names.length === 0 && (functionStart || comments.length > 0 || tags.length > 0)) {
    const start = normalAddress(address);
    names = start === null ? [] : [`sub_${start.slice(2)}`];
  }
  if (names.length === 0 && comments.length === 0 && tags.length === 0) {
    return null;
  }
  return { names, replaced: rename === null ? [] : symbols, comments, tags };
}

// The functions of a project from the answer of its functions route, in
// address order: `{ address, name }` with the address as "0x..." in lower
// case. Entries the page cannot use are left out.
function functionList(answer) {
  const list = [];
  for (const entry of Array.isArray(answer?.functions) ? answer.functions : []) {
    const address = normalAddress(entry?.address);
    if (address !== null) {
      list.push({ address, name: typeof entry.name === "string" ? entry.name : null });
    }
  }
  return list.sort((a, b) => (BigInt(a.address) < BigInt(b.address) ? -1 : 1));
}

const NOTE_LIMIT = 4096;

// The body of a request to add a note to the function at `address`, or the
// reason the page does not send one. The server checks again.
function noteRequest(kind, address, value) {
  const target = normalAddress(address);
  if (target === null) {
    return { body: null, message: "The selected row is in no function the listing names." };
  }
  const text = kind === "comment" ? value.trim() : value.trim().replace(/\s+/g, " ");
  if (text === "") {
    return { body: null, message: "Type the text first." };
  }
  if (new TextEncoder().encode(text).length > NOTE_LIMIT) {
    return { body: null, message: `The text is longer than ${NOTE_LIMIT} bytes.` };
  }
  if (kind === "rename" && /^0x/i.test(text)) {
    return { body: null, message: "A name cannot start with 0x." };
  }
  return { body: { function: target, kind, value: text }, message: "" };
}

// The function the selected row is in: the last function of the project
// that starts at or before the row. Its name is the one the listing shows.
// Null when the project knows no function there.
function noteTarget(instructions, index, notes, functions) {
  if (
    !Array.isArray(instructions) ||
    !Array.isArray(functions) ||
    !Number.isInteger(index) ||
    index < 0 ||
    index >= instructions.length
  ) {
    return null;
  }
  const row = normalAddress(formatAddress(instructions[index]?.address));
  if (row === null) {
    return null;
  }
  let found = null;
  for (const entry of functions) {
    if (BigInt(entry.address) > BigInt(row)) {
      break;
    }
    found = entry;
  }
  if (found === null) {
    return null;
  }
  const start = instructions.find(
    (instruction) => normalAddress(formatAddress(instruction?.address)) === found.address,
  );
  const lines = labelLines(start?.labels, notes.get(found.address), true, found.address);
  // The start may be above the listing: then the project's name for it.
  const name = start === undefined && found.name !== null ? found.name : lines.names[0];
  return { address: found.address, name };
}

function projectAnnotationsUrl(suffix = "") {
  return `/api/projects/${encodeURIComponent(state.project.id)}/annotations${suffix}`;
}

// Reads the project's notes and the functions around the listing again and
// draws the listing with them. Only the newest read is used; a failed read
// keeps what the page has.
let projectRead = 0;
async function refreshNotes() {
  projectRead += 1;
  const read = projectRead;
  if (state.project === null) {
    state.notes = new Map();
    state.functions = [];
    return;
  }
  const rows = projectShown() ? (state.disasm?.instructions ?? []) : [];
  const first = normalAddress(formatAddress(rows[0]?.address));
  const last = normalAddress(formatAddress(rows[rows.length - 1]?.address));
  const answer = async (url) => {
    const response = await apiFetch(url);
    return response.ok ? response.json() : null;
  };
  let notes = null;
  let functions = null;
  try {
    const base = `/api/projects/${encodeURIComponent(state.project.id)}`;
    const window = new URLSearchParams({ from: first ?? "", to: last ?? "", limit: "100000" });
    [notes, functions] = await Promise.all([
      answer(projectAnnotationsUrl()),
      first === null || last === null ? null : answer(`${base}/functions?${window}`),
    ]);
  } catch (error) {
    return;
  }
  if (read !== projectRead) {
    return;
  }
  if (notes !== null) {
    state.notes = noteIndex(notes.annotations);
  }
  if (functions !== null) {
    state.functions = functionList(functions);
  }
  if (state.disasm) {
    renderDisasm();
    renderInspector();
  }
  // A rename shows in the list of references and the calls too.
  renderXrefs();
  renderCalls();
  // And in the annotations panel, which lists the notes themselves.
  if (annotationsOpen() && notes !== null) {
    await readAnnotations({ keepRows: true });
  }
}

const noteBox = { kind: "rename", target: null, opener: null, busy: false };

// True while notes can be written; else says what is missing.
function needProject() {
  if (projectShown()) {
    return true;
  }
  setBanner(
    state.project === null
      ? "Renames and comments are kept in a project. Start the server with --project to use them."
      : `Renames and comments belong to the project ${state.project.name}; another file is loaded.`,
    "info",
  );
  return false;
}

function openNote(kind) {
  if (!needProject()) {
    return;
  }
  const target = noteTarget(
    state.disasm?.instructions,
    state.selectedInstructionIndex,
    state.notes,
    state.functions,
  );
  if (target === null) {
    setBanner("The project knows no function at the selected row.", "info");
    return;
  }
  noteBox.kind = kind;
  noteBox.target = target;
  noteBox.opener = document.activeElement;
  elements.noteLabel.textContent =
    kind === "rename" ? `Rename ${target.name}` : `Comment on ${target.name}`;
  elements.noteInput.value = kind === "rename" ? target.name : "";
  elements.noteMessage.textContent = "";
  elements.noteOverlay.hidden = false;
  elements.noteInput.focus();
  elements.noteInput.select();
}

function closeNote() {
  if (elements.noteOverlay.hidden) {
    return;
  }
  elements.noteOverlay.hidden = true;
  elements.noteInput.blur();
  const opener = noteBox.opener;
  noteBox.opener = null;
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus();
  }
}

// The message of a refused note request, from the server's error body.
async function refusalDetails(response) {
  try {
    const payload = await response.json();
    if (payload && typeof payload.message === "string") {
      return { message: payload.message, code: typeof payload.code === "string" ? payload.code : "" };
    }
  } catch (error) {
    // No JSON body.
  }
  return { message: `The server answered ${response.status}.`, code: "" };
}

async function refusal(response) {
  return (await refusalDetails(response)).message;
}

async function submitNote() {
  if (noteBox.busy || noteBox.target === null || !projectShown()) {
    return;
  }
  const { body, message } = noteRequest(
    noteBox.kind,
    noteBox.target.address,
    elements.noteInput.value,
  );
  if (body === null) {
    elements.noteMessage.textContent = message;
    return;
  }
  noteBox.busy = true;
  try {
    const response = await apiFetch(projectAnnotationsUrl(), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!response.ok) {
      elements.noteMessage.textContent = await refusal(response);
      return;
    }
  } catch (error) {
    elements.noteMessage.textContent = "The server could not be reached.";
    return;
  } finally {
    noteBox.busy = false;
  }
  annotationsHistoryReset(annotationsBox.history);
  closeNote();
  setBanner(
    body.kind === "rename" ? `Renamed to ${body.value}.` : "Comment saved.",
    "info",
  );
  await refreshNotes();
  refreshFunctions();
}

async function undoNote() {
  if (noteBox.busy || !needProject()) {
    return;
  }
  noteBox.busy = true;
  try {
    const response = await apiFetch(projectAnnotationsUrl("/undo"), { method: "POST" });
    if (!response.ok) {
      setBanner(await refusal(response));
      return;
    }
    const undone = (await response.json()).annotation;
    annotationsHistoryReset(annotationsBox.history);
    setBanner(
      undone && typeof undone.kind === "string"
        ? `Undid the ${undone.kind} "${undone.value}".`
        : "Nothing to undo.",
      "info",
    );
  } catch (error) {
    setBanner("The server could not be reached.");
    return;
  } finally {
    noteBox.busy = false;
  }
  await refreshNotes();
  refreshFunctions();
}

function installNoteHandlers() {
  elements.inspectorWhere.addEventListener("click", goToFunctionStart);
  elements.noteForm.addEventListener("submit", (event) => {
    event.preventDefault();
    submitNote();
  });
  elements.noteInput.addEventListener("input", () => {
    elements.noteMessage.textContent = "";
  });
  elements.noteOverlay.addEventListener("mousedown", (event) => {
    if (event.target === elements.noteOverlay) {
      closeNote();
    }
  });
}

function installGotoHandlers() {
  elements.gotoForm.addEventListener("submit", (event) => {
    event.preventDefault();
    submitGoto();
  });
  const typed = () => {
    gotoBox.ticket += 1;
    elements.gotoMessage.textContent = "";
  };
  suggest.goto = createSuggestBox({
    input: elements.gotoInput,
    box: elements.gotoSuggest,
    list: elements.gotoSuggestions,
    count: elements.gotoCount,
    // Names are suggested; a number or an offset needs none.
    wanted: (text) => !/^[0-9]/.test(text.trim()),
    onPick: typed,
  });
  elements.gotoInput.addEventListener("input", () => {
    typed();
    suggest.goto.type();
  });
  elements.gotoOverlay.addEventListener("mousedown", (event) => {
    if (event.target === elements.gotoOverlay) {
      closeGoto();
    }
  });
}

// --- The command palette.

// The kinds of row, in the order the palette lists them. The order between
// kinds is fixed and does not depend on the query or on any score: commands
// first, since a command is the shortest thing to type and the one that the
// reader meant most often; then the bookmarks, which the reader placed; then
// the recent places, which the page recorded; last the names of the file,
// which are the most and come from the server, so that they are never
// above what the page itself knows. Inside a kind the rows are ranked: the
// local kinds by the score of the match, the names by the server.
const PALETTE_KINDS = ["command", "bookmark", "recent", "name"];
const PALETTE_KIND_LABELS = {
  command: "Command",
  bookmark: "Bookmark",
  recent: "Recent",
  name: "Name",
};

// Rows of each local kind for a query. Commands are all listed for an empty
// query; recent places are the newest ones.
const PALETTE_LIMITS = { command: 12, bookmark: 6, recent: 8 };

// Names asked of the server: a short list, the best first.
const PALETTE_NAME_LIMIT = 20;

// The keys of the palette are not in the table of commands: the chord works
// in every state of the page, which no entry of that table does.
const PALETTE_KEY_NAMES = ["Ctrl", "K"];
const PALETTE_KEY_TEXT =
  "Open the command palette (Cmd+K on a Mac); it opens in a text field and over a panel too";

// True for Ctrl+K and Cmd+K, and for no other chord on K.
function isPaletteKey(event) {
  return (
    typeof event?.key === "string" &&
    event.key.toLowerCase() === "k" &&
    (Boolean(event.ctrlKey) || Boolean(event.metaKey)) &&
    !event.altKey &&
    !event.shiftKey &&
    !event.isComposing
  );
}

// Whether `query` is a subsequence of `text`, and how well it fits:
// `{ score, ranges }`, or null when it is not one. The letters of the query
// (white space left out) are looked for in order, without regard to case; the
// match is the tightest one that ends where the first match ends. `ranges`
// are `[start, end)` pairs in characters, as the server gives them for names,
// so that `matchParts` reads them. A higher score is a better match: letters
// in a row, letters that start a word, the start of the text and a short text
// score higher. An empty query matches everything with score 0.
function subsequenceMatch(query, text) {
  const wanted = Array.from(String(query ?? ""))
    .filter((character) => !/\s/u.test(character))
    .map((character) => character.toLowerCase());
  if (wanted.length === 0) {
    return { score: 0, ranges: [] };
  }
  const characters = Array.from(String(text ?? ""));
  const lower = characters.map((character) => character.toLowerCase());
  let found = 0;
  let last = -1;
  for (let index = 0; index < lower.length && found < wanted.length; index += 1) {
    if (lower[index] === wanted[found]) {
      found += 1;
      last = index;
    }
  }
  if (found < wanted.length) {
    return null;
  }
  // From the end of that match back to its tightest start.
  const at = new Array(wanted.length);
  let want = wanted.length - 1;
  for (let index = last; index >= 0 && want >= 0; index -= 1) {
    if (lower[index] === wanted[want]) {
      at[want] = index;
      want -= 1;
    }
  }
  let score = 0;
  const ranges = [];
  at.forEach((index, order) => {
    score += 10;
    if (order > 0 && at[order - 1] === index - 1) {
      score += 8;
      ranges[ranges.length - 1][1] = index + 1;
    } else {
      if (order > 0) {
        score -= Math.min(index - at[order - 1] - 1, 5);
      }
      ranges.push([index, index + 1]);
    }
    if (index === 0 || !/[\p{L}\p{N}]/u.test(characters[index - 1])) {
      score += 6;
    }
  });
  if (at[0] === 0) {
    score += 10;
  }
  return { score: score - characters.length * 0.1, ranges };
}

// Why `command` cannot run in the state `ctx`, as `{ available, reason }`.
function commandAvailability(command, ctx) {
  const reason = command.available(ctx);
  return reason === null ? { available: true, reason: null } : { available: false, reason };
}

// The rows of the palette for `query`, in the order of PALETTE_KINDS, as the
// page draws them. Rows hold data only: the page draws every name, note and
// title from them as text. `ctx` is what `commandContext()` gives;
// `bookmarks` and `recent` are the page's lists, `names` the rows of the
// server's answer (`{ name, ranges }`). An empty query lists the commands
// and the recent places and asks nothing of the names.
//   command:  { kind, key, action, title, ranges, score, keys, available, reason }
//   bookmark, recent: { kind, key, address, label, labelRanges, addressRanges, score }
//   name:     { kind, key, name, ranges }
function paletteRows({ query, ctx, bookmarks = [], recent = [], names = [] }) {
  const text = String(query ?? "").trim();
  const asked = text !== "";
  const best = (rows, limit) =>
    rows
      .filter((row) => row !== null)
      // The sort is stable: equal scores keep the order of the list.
      .sort((a, b) => b.score - a.score)
      .slice(0, limit);

  const commands = SHORTCUTS.map((command) => {
    const match = subsequenceMatch(text, command.title);
    return match === null
      ? null
      : {
          kind: "command",
          key: `command:${command.action}`,
          action: command.action,
          title: command.title,
          ranges: match.ranges,
          score: match.score,
          keys: shortcutKeys(command),
          ...commandAvailability(command, ctx),
        };
  });

  const place = (kind, entry) => {
    const byLabel = subsequenceMatch(text, entry.label);
    const byAddress = subsequenceMatch(text, entry.address);
    // The marks go on the one field that matched better.
    const useLabel = byLabel !== null && (byAddress === null || byLabel.score >= byAddress.score);
    const match = useLabel ? byLabel : byAddress;
    return match === null
      ? null
      : {
          kind,
          key: `${kind}:${entry.address}`,
          address: entry.address,
          label: entry.label,
          labelRanges: useLabel ? match.ranges : [],
          addressRanges: useLabel ? [] : match.ranges,
          score: match.score,
        };
  };

  const rows = best(commands, asked ? PALETTE_LIMITS.command : commands.length);
  if (!asked) {
    return [
      ...rows,
      ...best(
        recent.map((entry) => place("recent", entry)),
        PALETTE_LIMITS.recent,
      ),
    ];
  }
  const marked = best(
    bookmarks.map((entry) => place("bookmark", entry)),
    PALETTE_LIMITS.bookmark,
  );
  // A place that is listed as a bookmark is not listed again.
  const listed = new Set(marked.map((row) => row.address));
  const places = best(
    recent.filter((entry) => !listed.has(entry.address)).map((entry) => place("recent", entry)),
    PALETTE_LIMITS.recent,
  );
  const found = names.map((row) => ({
    kind: "name",
    key: `name:${row.name}`,
    name: row.name,
    ranges: Array.isArray(row.ranges) ? row.ranges : [],
  }));
  return [...rows, ...marked, ...places, ...found];
}

// What the palette knows of the page: see `needsImage` and the checks of the
// table for the meaning of each field.
function commandContext() {
  const instructions = state.disasm?.instructions;
  const rows = Boolean(instructions?.[state.selectedInstructionIndex]);
  const shown = projectShown();
  return {
    image: Boolean(state.imageId),
    rows,
    project: shown ? "ready" : state.project === null ? "none" : "other",
    references: xrefsOpen(),
    target:
      shown &&
      rows &&
      noteTarget(instructions, state.selectedInstructionIndex, state.notes, state.functions) !==
        null,
  };
}

// The rows on show, the row that Enter acts on (by its key), the text of
// the field, the names the server last answered for it, the line under the
// list, a message for a command that cannot run, and the element that had the
// focus before the palette opened.
const paletteBox = {
  rows: [],
  active: null,
  query: "",
  names: [],
  status: "",
  message: "",
  opener: null,
  search: null,
  swallowUntil: 0,
};

// `box` as it is after the file or the project of the page changed: the
// names and their count line belong to the file that went, and so do the
// message and the chosen row. What the reader typed stays.
function paletteCleared(box) {
  return { ...box, names: [], status: "", message: "", active: null };
}

// The file or the project changed: the palette drops the names of the old
// file, gives up the search for them (a late answer is dropped), and, if
// open, looks the typed text up again in the new file and is drawn again.
function resetPalette() {
  if (paletteBox.search === null) {
    return;
  }
  paletteBox.search.cancel();
  Object.assign(paletteBox, paletteCleared(paletteBox));
  if (!paletteOpen()) {
    return;
  }
  const text = paletteBox.query.trim();
  if (text !== "" && state.imageId) {
    paletteBox.status = "Looking up names.";
    paletteBox.search.type(text);
  }
  renderPalette();
}

function paletteOpen() {
  return !elements.paletteOverlay.hidden;
}

// One option of the list. Every name, note and title goes in as text.
function paletteRowNode(row, index) {
  const item = document.createElement("li");
  item.id = `palette-option-${index}`;
  item.className = `palette-row is-${row.kind}`;
  item.setAttribute("role", "option");
  item.setAttribute("aria-selected", "false");
  const kind = document.createElement("span");
  kind.className = "palette-kind";
  kind.textContent = PALETTE_KIND_LABELS[row.kind];
  const main = document.createElement("span");
  main.className = "palette-main";
  const tail = document.createElement("span");
  tail.className = "palette-tail";
  if (row.kind === "command") {
    appendMatchParts(main, row.title, row.ranges);
    if (row.available) {
      for (const key of row.keys) {
        const cap = document.createElement("kbd");
        cap.textContent = key;
        tail.append(cap);
      }
    } else {
      item.classList.add("is-unavailable");
      item.setAttribute("aria-disabled", "true");
      const reason = document.createElement("span");
      reason.className = "palette-reason";
      reason.textContent = row.reason;
      tail.append(reason);
    }
  } else if (row.kind === "name") {
    main.classList.add("mono");
    appendMatchParts(main, row.name, row.ranges);
  } else {
    const address = document.createElement("span");
    address.className = "mono";
    appendMatchParts(address, row.address, row.addressRanges);
    const label = document.createElement("span");
    label.className = "palette-label";
    const shown = row.label === row.address ? "" : row.label;
    appendMatchParts(label, shown, row.labelRanges);
    main.append(address, label);
  }
  item.append(kind, main, tail);
  return item;
}

function paletteActiveIndex() {
  return paletteBox.rows.findIndex((row) => row.key === paletteBox.active);
}

// Row `index` is the one Enter acts on: marked, in view and named to the
// field for a screen reader.
function setPaletteActive(index) {
  const options = elements.paletteList.children;
  for (const option of options) {
    option.setAttribute("aria-selected", "false");
  }
  const row = paletteBox.rows[index];
  const option = options[index];
  if (!row || !option) {
    paletteBox.active = null;
    elements.paletteInput.removeAttribute("aria-activedescendant");
    return;
  }
  paletteBox.active = row.key;
  option.setAttribute("aria-selected", "true");
  option.scrollIntoView({ block: "nearest" });
  elements.paletteInput.setAttribute("aria-activedescendant", option.id);
}

function renderPalette() {
  paletteBox.rows = paletteRows({
    query: paletteBox.query,
    ctx: commandContext(),
    bookmarks: state.bookmarks,
    recent: state.recent,
    names: paletteBox.names,
  });
  elements.paletteList.replaceChildren(...paletteBox.rows.map(paletteRowNode));
  const kept = paletteActiveIndex();
  // The best match is the first row; a row the reader moved to stays.
  setPaletteActive(paletteBox.rows.length === 0 ? -1 : Math.max(kept, 0));
  elements.paletteInput.setAttribute("aria-expanded", String(paletteBox.rows.length > 0));
  elements.paletteStatus.textContent =
    paletteBox.message ||
    paletteBox.status ||
    (paletteBox.rows.length === 0 ? "Nothing matches." : "");
}

function openPalette() {
  if (paletteOpen()) {
    elements.paletteInput.focus();
    return;
  }
  paletteBox.opener = document.activeElement;
  hidePreview();
  paletteBox.query = "";
  paletteBox.names = [];
  paletteBox.status = "";
  paletteBox.message = "";
  paletteBox.active = null;
  elements.paletteInput.value = "";
  elements.paletteOverlay.hidden = false;
  elements.paletteButton.setAttribute("aria-expanded", "true");
  renderPalette();
  elements.paletteInput.focus();
}

// Closes the palette, and nothing else, and gives the focus back to the
// element that had it. An answer that is still on its way is for a palette
// that is gone.
function closePalette() {
  if (!paletteOpen()) {
    return;
  }
  paletteBox.search.cancel();
  elements.paletteOverlay.hidden = true;
  elements.paletteButton.setAttribute("aria-expanded", "false");
  elements.paletteInput.blur();
  const opener = paletteBox.opener;
  paletteBox.opener = null;
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus();
  }
}

function togglePalette() {
  if (paletteOpen()) {
    closePalette();
  } else {
    openPalette();
  }
}

// Enter on a row, or a click. A command that cannot run says why and the
// palette stays; anything else closes the palette first, so that the focus is
// back where it was before the command moves it, and then acts once.
function runPaletteRow(row) {
  if (!row) {
    return;
  }
  if (row.kind === "command") {
    const command = SHORTCUTS.find((entry) => entry.action === row.action);
    const now = commandAvailability(command, commandContext());
    if (!now.available) {
      paletteBox.message = now.reason;
      renderPalette();
      return;
    }
    closePalette();
    // Only the commands of the view keep it; the rest act on the listing
    // behind it, so the view closes first and the focus is back there.
    if (!paletteRowKeepsGraph(row)) {
      closeGraph();
    }
    command.run();
  } else if (row.kind === "name") {
    closePalette();
    closeGraph();
    goToSymbol(row.name);
  } else {
    closePalette();
    closeGraph();
    goWithHistory(row.address);
  }
}

// Decodes the symbol `name`; the history keeps the row the reader was on.
function goToSymbol(name) {
  if (!state.imageId) {
    return;
  }
  places.visit(selectedRowAddress());
  decodeSymbol(name);
}

function installPaletteHandlers() {
  paletteBox.search = createSymbolSearch({
    ask: (query, signal) => askSymbols(query, signal, PALETTE_NAME_LIMIT),
    show: (answer) => {
      paletteBox.names = answer === null ? [] : answer.rows;
      paletteBox.status = answer === null ? "" : symbolCountText(answer);
      renderPalette();
    },
  });
  elements.paletteButton.addEventListener("click", openPalette);
  elements.paletteInput.addEventListener("input", () => {
    paletteBox.query = elements.paletteInput.value;
    paletteBox.message = "";
    paletteBox.names = [];
    paletteBox.active = null;
    const text = paletteBox.query.trim();
    if (text !== "" && state.imageId) {
      paletteBox.status = "Looking up names.";
      paletteBox.search.type(text);
    } else {
      paletteBox.search.cancel();
      paletteBox.status = "";
    }
    renderPalette();
  });
  elements.paletteInput.addEventListener("keydown", (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    if (event.key === "Enter") {
      // Not a key press for a button that gets the focus as the palette closes.
      event.preventDefault();
      if (!event.repeat) {
        runPaletteRow(paletteBox.rows[paletteActiveIndex()]);
      }
      return;
    }
    if (event.key === "Tab") {
      // The field is all there is to reach in the palette.
      event.preventDefault();
      return;
    }
    const next = suggestStep(paletteBox.rows.length, paletteActiveIndex(), event.key);
    if (next !== null) {
      event.preventDefault();
      setPaletteActive(next);
    }
  });
  // A press anywhere in the panel but the field must not take the focus
  // from the field.
  elements.palettePanel.addEventListener("mousedown", (event) => {
    if (event.target !== elements.paletteInput) {
      event.preventDefault();
    }
  });
  elements.paletteList.addEventListener("click", (event) => {
    const item = event.target instanceof Element ? event.target.closest(".palette-row") : null;
    const index = item === null ? -1 : Array.prototype.indexOf.call(elements.paletteList.children, item);
    if (index >= 0) {
      // The second click of a double click would land on the page under
      // the palette that this click closes.
      paletteBox.swallowUntil = Date.now() + 500;
      runPaletteRow(paletteBox.rows[index]);
    }
  });
  document.addEventListener(
    "click",
    (event) => {
      if (event.detail > 1 && Date.now() < paletteBox.swallowUntil) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
    true,
  );
  elements.paletteOverlay.addEventListener("mousedown", (event) => {
    if (event.target === elements.paletteOverlay) {
      closePalette();
    }
  });
  // Before every other handler of the page, so that the chord opens the
  // palette in each state, and Escape closes the palette and no layer under it.
  document.addEventListener(
    "keydown",
    (event) => {
      if (isPaletteKey(event)) {
        // Browsers take Ctrl+K for their own search field.
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) {
          togglePalette();
        }
      } else if (paletteOpen() && event.key === "Escape" && !event.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        closePalette();
      }
    },
    true,
  );
}

// --- end of the command palette.

// --- The pseudocode pane.

// The answers the pane holds, by function (the key is image id and symbol
// name), the request under way and its number. An answer to an older
// request is dropped. A failed request is held as a message, so that it is
// not sent again for every row of the same function. The oldest answer
// goes when there are more than `PSEUDO_HELD`.
const PSEUDO_HELD = 32;
const pseudoHeld = { answers: new Map(), shown: null, pending: null, sequence: 0 };

function togglePseudocode() {
  state.view = { ...state.view, pseudocode: !state.view.pseudocode };
  saveSettings(pageStorage("localStorage"), currentSettings());
  renderPseudocode();
}

// On a wide window the pane takes the place of the inspector and stays in
// view while the page scrolls: it is laid over the part of the inspector
// column that shows. On a narrow window it is part of the page flow.
function placePseudocode() {
  const pane = elements.pseudoPane;
  if (pane.hidden) {
    return;
  }
  const column = elements.inspectorPane.getBoundingClientRect();
  const stacked = window.matchMedia("(max-width: 80rem)").matches;
  if (stacked || column.width === 0) {
    pane.style.cssText = "";
    return;
  }
  const top = Math.max(column.top, 0);
  const bottom = Math.min(column.bottom, window.innerHeight);
  pane.style.left = `${column.left}px`;
  pane.style.width = `${column.width}px`;
  pane.style.top = `${top}px`;
  pane.style.height = `${Math.max(bottom - top, 0)}px`;
}

function drawPseudocode(title, lines, message) {
  elements.pseudoTitle.textContent = title;
  elements.pseudoMessage.textContent = message;
  elements.pseudoMessage.hidden = message === "";
  let shown = null;
  elements.pseudoLines.replaceChildren(
    ...lines.map((line, index) => {
      const item = document.createElement("li");
      item.textContent = line.text;
      item.dataset.line = String(index);
      if (line.mark) {
        item.classList.add(`is-${line.mark}`);
      }
      if (line.mark === "exact" || (line.mark === "block" && shown === null)) {
        shown = shown?.classList.contains("is-exact") ? shown : item;
      }
      if (line.addresses.length) {
        item.title = line.addresses.at(-1);
        item.classList.add("has-row");
      }
      return item;
    }),
  );
  // Bring the marked line into view inside the pane. The page itself is
  // not scrolled: on a narrow window the pane is below the listing.
  const pane = elements.pseudoPane;
  if (shown && pane.scrollHeight > pane.clientHeight) {
    const top =
      shown.getBoundingClientRect().top - pane.getBoundingClientRect().top + pane.scrollTop;
    if (top < pane.scrollTop || top + shown.offsetHeight > pane.scrollTop + pane.clientHeight) {
      pane.scrollTop = Math.max(top - pane.clientHeight / 3, 0);
    }
  }
}

// Shows the pseudocode of the function of the selected row, if the pane
// is on, and marks the lines of that row. The server is asked once per
// function.
async function renderPseudocode() {
  const on = Boolean(state.view?.pseudocode);
  elements.pseudoPane.hidden = !on;
  elements.pseudoButton.setAttribute("aria-pressed", String(on));
  elements.inspectorPane.dataset.pseudo = on ? "on" : "off";
  if (!on) {
    return;
  }
  placePseudocode();
  const instructions = state.disasm?.instructions;
  const instruction = instructions?.[state.selectedInstructionIndex];
  // Until an answer is drawn the pane shows no lines of any function.
  pseudoHeld.shown = null;
  if (!state.imageId || !instruction) {
    drawPseudocode("Pseudocode", [], "Select a row to see the pseudocode of its function.");
    return;
  }
  const target = pseudocodeTarget(instructions, state.selectedInstructionIndex);
  if (target === null) {
    drawPseudocode(
      "Pseudocode",
      [],
      "No symbol starts at or above the selected row in this listing, so its function is not known.",
    );
    return;
  }
  const imageId = state.imageId;
  const key = `${imageId}:${target.address}:${target.name}`;
  const title = `Pseudocode · ${target.name}`;
  const held = pseudoHeld.answers.get(key);
  if (held) {
    pseudoHeld.shown = held;
    drawPseudocode(title, pseudocodeView(held.payload, instruction.address), held.message);
    return;
  }
  // Whatever was shown belongs to another function.
  drawPseudocode(title, [], "Decompiling…");
  if (pseudoHeld.pending === key) {
    return;
  }
  pseudoHeld.pending = key;
  pseudoHeld.sequence += 1;
  const sequence = pseudoHeld.sequence;
  let payload = null;
  let message = "";
  // An answer that says the function cannot be decompiled is held. A
  // request that did not get through is asked again on the next row.
  let lasting = true;
  try {
    const response = await apiFetch(`/api/images/${imageId}/decompile`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(pseudocodeRequest(target)),
    });
    const answer = await response.json().catch(() => null);
    if (response.ok) {
      payload = answer;
    } else {
      const reason = typeof answer?.message === "string" ? `: ${answer.message}` : "";
      message = `This function could not be decompiled${reason}.`;
      lasting = response.status >= 400 && response.status < 500;
    }
  } catch (error) {
    message = "The pseudocode could not be read.";
    lasting = false;
  }
  if (sequence !== pseudoHeld.sequence) {
    // A newer request replaced this one.
    return;
  }
  pseudoHeld.pending = null;
  if (payload !== null && pseudocodeView(payload, null).length === 0) {
    payload = null;
    message = "The server sent no pseudocode for this function.";
  }
  if (!lasting) {
    // Shown for the row that is selected now, if it is still in this
    // function; not held.
    const now = pseudocodeTarget(state.disasm?.instructions, state.selectedInstructionIndex);
    if (now?.name === target.name && now.address === target.address) {
      drawPseudocode(title, [], message);
      return;
    }
  } else {
    pseudoHeld.answers.set(key, { payload, message });
    if (pseudoHeld.answers.size > PSEUDO_HELD) {
      pseudoHeld.answers.delete(pseudoHeld.answers.keys().next().value);
    }
  }
  // The selection may have moved while the answer came: draw for the row
  // that is selected now, which asks again if it is in another function.
  renderPseudocode();
}

function installPseudocodeHandlers() {
  elements.pseudoButton.addEventListener("click", togglePseudocode);
  elements.pseudoLines.addEventListener("click", (event) => {
    const item = event.target.closest("li[data-line]");
    const instructions = state.disasm?.instructions;
    if (!item || !instructions) {
      return;
    }
    const lines = pseudocodeView(pseudoHeld.shown?.payload, null);
    // A row that the filter hides cannot be selected: the listing would
    // select another row, maybe of another function.
    const kept = filterInstructions(instructions, state.filter, state.sections);
    const index = pseudocodeRow(lines[Number(item.dataset.line)], instructions, kept);
    if (index >= 0 && index !== state.selectedInstructionIndex) {
      selectInstruction(index);
    }
  });
  window.addEventListener("resize", placePseudocode);
  document.addEventListener("scroll", placePseudocode, { capture: true, passive: true });
}

// --- The graph view.

// What the view holds while it is open: the element that had the focus
// before, the number of the request under way and its controller, the
// answers read (by function; the oldest goes past `GRAPH_HELD`), the model
// and the layout that are drawn, the view (shift and scale), the active
// block and the block that holds the listing's row, the elements of the
// blocks and of the edges by block, and a drag under way.
const GRAPH_HELD = 16;
const graphBox = {
  opener: null,
  sequence: 0,
  request: null,
  held: new Map(),
  target: null,
  last: null,
  model: null,
  content: null,
  layout: null,
  view: { x: 0, y: 0, k: 1 },
  active: null,
  cursor: null,
  svg: null,
  world: null,
  blocks: new Map(),
  edges: [],
  drag: null,
};

function graphOpen() {
  return inPage && !elements.graphOverlay.hidden;
}

// True while no layer above the view is open: the help list, the go-to box,
// the note box and the palette are above it, and the topmost layer owns the
// keys.
function graphOnTop() {
  return (
    elements.shortcutOverlay.hidden &&
    elements.gotoOverlay.hidden &&
    elements.noteOverlay.hidden &&
    elements.paletteOverlay.hidden
  );
}

// An SVG element with attributes, and text if given. Names and instruction
// text only ever come in as `text`, which is a text node.
function svgNode(name, attributes = {}, text = null) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [key, value] of Object.entries(attributes)) {
    node.setAttribute(key, String(value));
  }
  if (text !== null) {
    node.textContent = text;
  }
  return node;
}

// The function the view shows: the function of the selected row, as
// `{ name, address, project }`, or null. A project's own function list names
// it; without one (or where it knows none) the nearest symbol at or above
// the row does, as for the pseudocode. A listing that starts inside the
// function (after Enter in the view, which decodes from the block) has no
// symbol row above the selected one; then the function drawn last holds the
// row if its blocks reach that far.
function graphTarget() {
  const instructions = state.disasm?.instructions;
  const where = selectedWhere();
  if (where?.start && (where.name || projectShown())) {
    return {
      name: where.name ?? `sub_${where.start.slice(2)}`,
      address: where.start,
      project: projectShown() ? state.project.id : null,
    };
  }
  const found = pseudocodeTarget(instructions, state.selectedInstructionIndex);
  const address = normalAddress(found?.address);
  if (found !== null && address !== null) {
    return { name: found.name, address, project: null };
  }
  const last = graphBox.last;
  const row = addressBigInt(selectedRowAddress());
  if (last !== null && last.imageId === state.imageId && row !== null && row >= last.from && row < last.to) {
    return last.target;
  }
  return null;
}

// `Graph` button and `f`: shows the view over the page and reads the graph
// of the function of the selected row.
function openGraph() {
  if (graphOpen()) {
    focusGraph();
    return;
  }
  graphBox.opener = document.activeElement;
  hidePreview();
  elements.copyMenu.hidden = true;
  closeSettings();
  graphBox.cursor = selectedRowAddress();
  graphBox.target = graphTarget();
  elements.graphOverlay.hidden = false;
  elements.shell.inert = true;
  // The page behind does not scroll while the view is open; closing it
  // lifts the lock, and the page is where it was.
  document.documentElement.classList.add("graph-open");
  elements.graphButton.setAttribute("aria-expanded", "true");
  elements.graphClose.focus({ preventScroll: true });
  loadGraph();
}

// Closes the view, and nothing else. An answer still on its way is for a
// view that is gone; the focus goes back to where it was.
function closeGraph() {
  if (!graphOpen()) {
    return;
  }
  graphBox.sequence += 1;
  graphBox.request?.abort();
  graphBox.request = null;
  elements.graphOverlay.hidden = true;
  elements.shell.inert = false;
  document.documentElement.classList.remove("graph-open");
  elements.graphButton.setAttribute("aria-expanded", "false");
  forgetGraphDrawing();
  const opener = graphBox.opener;
  graphBox.opener = null;
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus({ preventScroll: true });
  } else {
    document.activeElement?.blur?.();
  }
}

// What is drawn goes; the answers read stay.
function forgetGraphDrawing() {
  graphBox.model = null;
  graphBox.content = null;
  graphBox.layout = null;
  graphBox.active = null;
  graphBox.svg = null;
  graphBox.world = null;
  graphBox.blocks = new Map();
  graphBox.edges = [];
  graphBox.drag = null;
  elements.graphStage.replaceChildren();
  elements.graphList.replaceChildren();
  elements.graphList.hidden = true;
  elements.graphAnnounce.textContent = "";
}

// The image or the project changed: what the view shows is of another.
function forgetGraph() {
  graphBox.held.clear();
  graphBox.last = null;
  closeGraph();
}

// Puts the focus on what the reader works with in the view.
function focusGraph() {
  const target = graphBox.svg ?? (!elements.graphList.hidden ? elements.graphList.querySelector("a") : null);
  (target ?? elements.graphClose).focus({ preventScroll: true });
}

// A state without a drawing: the text says what happened. `retry` offers to
// ask again.
function showGraphState(kind, message, retry = false) {
  forgetGraphDrawing();
  elements.graphPanel.dataset.state = kind;
  elements.graphStage.setAttribute("aria-busy", String(kind === "loading"));
  elements.graphStatus.textContent = message;
  elements.graphRetry.hidden = !retry;
}

// Reads the graph of the function and draws it. One request is under way
// at a time: a new one cancels the old, and an answer of an old one is
// dropped.
async function loadGraph() {
  graphBox.sequence += 1;
  const sequence = graphBox.sequence;
  graphBox.request?.abort();
  graphBox.request = null;
  const target = graphBox.target;
  elements.graphTitle.textContent = target === null ? "Graph" : `Graph · ${target.name}`;
  if (!state.imageId) {
    showGraphState("none", "Load a binary first: the graph is read from the file and the function at the selected row.");
    return;
  }
  if (target === null) {
    showGraphState(
      "not-function",
      "The selected row is not in a function the page knows: no symbol starts at or above it. If the list of functions is still coming, try again.",
      true,
    );
    return;
  }
  const request = graphRequest({
    project: target.project,
    imageId: state.imageId,
    name: target.name,
    address: target.address,
  });
  if (request === null) {
    showGraphState("not-function", "The selected row has no function to read a graph for.");
    return;
  }
  const key = `${state.imageId}|${request.url}|${request.init.body ?? ""}`;
  const held = graphBox.held.get(key);
  if (held) {
    drawGraph(held);
    return;
  }
  showGraphState("loading", `Reading the graph of ${target.name}…`);
  const controller = new AbortController();
  graphBox.request = controller;
  let payload = null;
  let failure = null;
  try {
    const response = await apiFetch(request.url, { ...request.init, signal: controller.signal });
    const body = await response.json().catch(() => null);
    if (response.ok) {
      payload = body;
    } else {
      failure = graphFailure(response.status, body);
    }
  } catch (error) {
    failure = graphFailure(0, null);
  }
  if (sequence !== graphBox.sequence || !graphOpen()) {
    return;
  }
  graphBox.request = null;
  if (failure !== null || payload === null) {
    const shown = failure ?? graphFailure(0, null);
    showGraphState(shown.state, shown.message, shown.retry);
    return;
  }
  graphBox.held.set(key, payload);
  if (graphBox.held.size > GRAPH_HELD) {
    graphBox.held.delete(graphBox.held.keys().next().value);
  }
  drawGraph(payload);
}

// The width of a character of the boxes' monospace text, measured in the
// page; null if it cannot be measured.
function measureGraphChar() {
  const svg = svgNode("svg", { class: "graph-svg graph-measure", "aria-hidden": "true" });
  const text = svgNode("text", { class: "graph-line", x: 0, y: 20 }, "M".repeat(40));
  svg.append(text);
  elements.graphStage.append(svg);
  let width = null;
  try {
    width = text.getBBox().width / 40;
  } catch (error) {
    width = null;
  }
  svg.remove();
  return Number.isFinite(width) && width > 2 ? width : null;
}

// The answer is a graph or a list. The model is made from the answer and
// the rows of the listing; if the layout cannot be made the list shows.
function drawGraph(payload) {
  forgetGraphDrawing();
  const instructions = state.disasm?.instructions;
  const model = graphModel(payload, instructions);
  if (model?.tooLarge) {
    const plan = graphPlan(model);
    showGraphState("too-large", plan.message);
    return;
  }
  if (model !== null && graphBox.target !== null) {
    const lastNode = model.nodes[model.nodes.length - 1].id;
    graphBox.last = {
      imageId: state.imageId,
      target: graphBox.target,
      from: BigInt(model.nodes[0].id),
      to: graphLastBlockEnd(instructions, lastNode) ?? BigInt(lastNode) + 1n,
    };
  }
  const measured = measureGraphChar();
  const content = graphContent(model, instructions);
  const cursor = graphBlockAt(model, graphBox.cursor);
  if (cursor !== null) {
    content.get(cursor).tag = "cursor";
  }
  const plan = graphPlan(model, { content, metrics: measured === null ? {} : { char: measured } });
  elements.graphRetry.hidden = true;
  elements.graphStage.setAttribute("aria-busy", "false");
  graphBox.model = model;
  graphBox.content = content;
  if (plan.mode === "list") {
    drawGraphList(plan);
    return;
  }
  elements.graphPanel.dataset.state = "graph";
  const layout = plan.layout;
  graphBox.layout = layout;
  const svg = svgNode("svg", {
    class: "graph-svg",
    role: "listbox",
    tabindex: "0",
    "aria-label": `Blocks of ${model.name || graphBox.target?.name || "the function"}, drawn as a graph`,
    "aria-orientation": "vertical",
  });
  const defs = svgNode("defs");
  for (const kind of ["taken", "fallthrough", "branch"]) {
    const marker = svgNode("marker", {
      id: `graph-arrow-${kind}`,
      viewBox: "0 0 10 10",
      refX: 9,
      refY: 5,
      markerWidth: 9,
      markerHeight: 9,
      markerUnits: "userSpaceOnUse",
      orient: "auto",
    });
    marker.append(svgNode("path", { d: "M0 1 L10 5 L0 9 z", class: `graph-arrow is-${kind}` }));
    defs.append(marker);
    // The mark at the start of a back edge: a diamond.
    const start = svgNode("marker", {
      id: `graph-back-${kind}`,
      viewBox: "0 0 10 10",
      refX: 5,
      refY: 5,
      markerWidth: 9,
      markerHeight: 9,
      markerUnits: "userSpaceOnUse",
    });
    start.append(svgNode("path", { d: "M5 0 L10 5 L5 10 L0 5 z", class: `graph-arrow is-${kind}` }));
    defs.append(start);
  }
  const world = svgNode("g", { class: "graph-world" });
  const edgeLayer = svgNode("g", { class: "graph-edges" });
  const blockLayer = svgNode("g", { class: "graph-blocks" });
  graphBox.edges = layout.edges.map((edge) => {
    const path = drawGraphEdge(edge);
    edgeLayer.append(path);
    return { edge, path };
  });
  const nodes = new Map(model.nodes.map((node) => [node.id, node]));
  graphBox.blocks = new Map();
  for (const box of layout.boxes) {
    const group = drawGraphBlock(box, nodes.get(box.id), content.get(box.id), layout, box.id === cursor);
    graphBox.blocks.set(box.id, group);
    blockLayer.append(group);
  }
  world.append(edgeLayer, blockLayer);
  svg.append(defs, world);
  elements.graphStage.replaceChildren(svg);
  graphBox.svg = svg;
  graphBox.world = world;
  const outside = model.outside.length;
  elements.graphStatus.textContent =
    `${model.nodes.length} ${model.nodes.length === 1 ? "block" : "blocks"}, ` +
    `${model.edges.length} ${model.edges.length === 1 ? "edge" : "edges"}` +
    (outside > 0 ? `, ${outside} ${outside === 1 ? "jump leaves" : "jumps leave"} the function` : "") +
    (cursor === null ? "" : `. The block of the selected row is marked.`);
  const start = cursor ?? model.entry;
  setGraphActive(start, { reveal: false });
  graphBox.view = graphHomeView();
  applyGraphView();
  svg.focus({ preventScroll: true });
}

// The view that opens the drawing and that `0` returns to: scale 1, with
// the active block in the middle of the area.
function graphHomeView() {
  const box = graphBox.layout?.boxes.find((entry) => entry.id === graphBox.active);
  return graphCenterOn(box, graphArea(), 1) ?? { x: 0, y: 0, k: 1 };
}

function graphArea() {
  const rect = elements.graphStage.getBoundingClientRect();
  return { width: rect.width, height: rect.height };
}

function applyGraphView() {
  const { x, y, k } = graphBox.view;
  graphBox.world?.setAttribute("transform", `translate(${x} ${y}) scale(${k})`);
}

// The legend, from the same table as the lines: a short sample of each line
// beside its words. Built once, from DOM calls.
function drawGraphLegend() {
  const list = elements.graphLegend;
  list.replaceChildren();
  for (const item of graphLegend()) {
    const sample = svgNode("svg", {
      class: "graph-key",
      width: 38,
      height: 12,
      viewBox: "0 0 38 12",
      "aria-hidden": "true",
      focusable: "false",
    });
    sample.append(
      svgNode("line", {
        class: `graph-edge is-${item.kind}`,
        x1: item.start ? 8 : 1,
        y1: 6,
        x2: 37,
        y2: 6,
        "stroke-dasharray": item.dash,
      }),
    );
    if (item.start) {
      sample.append(svgNode("path", { class: `graph-arrow is-${item.kind}`, d: "M5 1 L10 6 L5 11 L0 6 z" }));
    }
    const row = document.createElement("li");
    row.append(sample, document.createTextNode(item.label));
    list.append(row);
  }
}

// One edge as a path: kind and direction are in its class, and in the
// title, which a pointer or a screen reader finds.
function drawGraphEdge(edge) {
  const style = graphEdgeStyle(edge.kind, edge.back);
  const arrow = style.kind;
  const d = edge.points
    .map((point, at) => `${at === 0 ? "M" : "L"}${Math.round(point.x * 100) / 100} ${Math.round(point.y * 100) / 100}`)
    .join(" ");
  const path = svgNode("path", {
    d,
    class: `graph-edge is-${arrow}${edge.back ? " is-back" : ""}`,
    "stroke-dasharray": style.dash,
    "marker-end": `url(#graph-arrow-${arrow})`,
    "data-from": edge.from,
    "data-to": edge.to,
  });
  if (style.start) {
    path.setAttribute("marker-start", `url(#graph-back-${arrow})`);
  }
  const inside = edge.at !== edge.to ? `, into the block at ${edge.at}` : "";
  const label = { taken: "taken", fallthrough: "falls through", branch: "unconditional" }[arrow];
  path.append(
    svgNode("title", {}, `${label}${edge.back ? ", back edge" : ""}: ${edge.from} to ${edge.to}${inside}`),
  );
  return path;
}

// One block as a group: a box, its address, its instructions (the first
// ones; the rest is counted) and a tag if it holds the selected row.
function drawGraphBlock(box, node, held, layout, cursor) {
  const m = layout.metrics;
  const group = svgNode("g", {
    id: `graph-b-${box.id}`,
    class: `graph-block${cursor ? " is-cursor" : ""}`,
    role: "option",
    "aria-selected": "false",
    "aria-label": graphBlockLabel(node, held, layout, cursor),
    "data-id": box.id,
  });
  group.append(svgNode("rect", { x: box.x, y: box.y, width: box.width, height: box.height, rx: 4 }));
  const row = (at) => box.y + m.pad + (at > 0 ? m.rule : 0) + (at + 0.78) * m.line;
  const left = box.x + m.pad;
  group.append(svgNode("text", { class: "graph-title", x: left, y: row(0) }, graphTitle(node, held)));
  if (held?.tag) {
    group.append(
      svgNode("text", { class: "graph-tag", x: box.x + box.width - m.pad, y: row(0), "text-anchor": "end" }, held.tag),
    );
  }
  const lines = held?.lines ?? [];
  if (lines.length > 0 || (held?.more ?? 0) > 0) {
    const ruleY = box.y + m.pad + m.line + m.rule / 2;
    group.append(svgNode("line", { class: "graph-rule", x1: box.x, x2: box.x + box.width, y1: ruleY, y2: ruleY }));
  }
  lines.forEach((text, at) => {
    group.append(svgNode("text", { class: "graph-line", x: left, y: row(at + 1) }, text));
  });
  if ((held?.more ?? 0) > 0) {
    group.append(svgNode("text", { class: "graph-more", x: left, y: row(lines.length + 1) }, graphMoreText(held.more)));
  }
  return group;
}

// The blocks as a list, for a function that is not drawn: block, size, and
// where it goes; the addresses are links to the listing. The reason is said
// above the list.
function drawGraphList(plan) {
  elements.graphPanel.dataset.state = "list";
  elements.graphStatus.textContent = plan.message;
  const list = elements.graphList;
  list.hidden = false;
  list.replaceChildren(
    ...plan.rows.map((row) => {
      const item = document.createElement("li");
      item.className = "graph-list-row";
      const link = (address) => {
        const anchor = document.createElement("a");
        anchor.href = formatLocationHash(address);
        anchor.dataset.address = address;
        anchor.textContent = address;
        return anchor;
      };
      const head = document.createElement("span");
      head.className = "graph-list-head";
      head.append(link(row.address), ` · ${row.size}`);
      if (row.terminator) {
        head.append(` · ${row.terminator.replaceAll("_", " ")}`);
      }
      item.append(head);
      const exits = document.createElement("span");
      exits.className = "graph-list-exits";
      if (row.successors.length === 0 && row.outside.length === 0) {
        exits.append("leaves the function or ends");
      } else {
        exits.append("goes to ");
        row.successors.forEach((successor, at) => {
          if (at > 0) {
            exits.append(", ");
          }
          exits.append(link(successor.to), ` (${successor.kind}${successor.back ? ", back" : ""})`);
        });
        row.outside.forEach((out, at) => {
          if (at > 0 || row.successors.length > 0) {
            exits.append(", ");
          }
          exits.append(`${out.to} (${out.kind}, outside the function)`);
        });
      }
      item.append(exits);
      return item;
    }),
  );
  (list.querySelector("a") ?? elements.graphClose).focus({ preventScroll: true });
}

// Makes `id` the active block: marks it, tells the screen reader, and with
// `reveal` pans so that it is in view.
function setGraphActive(id, { reveal = true } = {}) {
  const layout = graphBox.layout;
  if (!layout || !graphBox.blocks.has(id)) {
    return;
  }
  graphBox.blocks.get(graphBox.active)?.classList.remove("is-active");
  graphBox.blocks.get(graphBox.active)?.setAttribute("aria-selected", "false");
  graphBox.active = id;
  const group = graphBox.blocks.get(id);
  group.classList.add("is-active");
  group.setAttribute("aria-selected", "true");
  graphBox.svg.setAttribute("aria-activedescendant", group.id);
  elements.graphAnnounce.textContent = group.getAttribute("aria-label");
  for (const { edge, path } of graphBox.edges) {
    path.classList.toggle("is-linked", edge.from === id || edge.to === id);
  }
  if (reveal) {
    revealGraphBlock(id);
  }
}

// Pans, if the block is not whole in view, so that it is in the middle.
function revealGraphBlock(id) {
  const box = graphBox.layout.boxes.find((entry) => entry.id === id);
  const area = graphArea();
  const { x, y, k } = graphBox.view;
  const margin = 12;
  const out =
    box.x * k + x < margin ||
    box.y * k + y < margin ||
    (box.x + box.width) * k + x > area.width - margin ||
    (box.y + box.height) * k + y > area.height - margin;
  if (out) {
    graphBox.view = graphCenterOn(box, area, k);
    applyGraphView();
  }
}

// A key in the open view; true if the view took it. Keys it does not take
// go on to the page, which treats the view as a dialog: only `?` and Escape
// act. In the list the arrows and Enter are the browser's.
function handleGraphKey(event) {
  if (event.isComposing) {
    return false;
  }
  if (event.key === "Tab") {
    const reachable = [
      ...elements.graphPanel.querySelectorAll("button, a[href], [tabindex='0']"),
    ].filter((node) => !node.hidden && !node.closest("[hidden]") && !node.disabled);
    if (reachable.length === 0) {
      return false;
    }
    const at = reachable.indexOf(document.activeElement);
    const next = event.shiftKey ? (at <= 0 ? reachable.length - 1 : at - 1) : at === reachable.length - 1 ? 0 : at + 1;
    event.preventDefault();
    reachable[next].focus({ preventScroll: true });
    return true;
  }
  if (graphBox.layout === null) {
    return false;
  }
  const typed = graphKeyAction(event.key, {
    shift: event.shiftKey,
    ctrl: event.ctrlKey,
    alt: event.altKey,
    meta: event.metaKey,
  });
  if (typed === null) {
    return false;
  }
  // Enter and Space on a button press it.
  if ((typed.action === "go" || typed.action === "none") && event.target instanceof Element && event.target.closest("button, a[href]")) {
    return false;
  }
  event.preventDefault();
  if (event.repeat && typed.action === "go") {
    return true;
  }
  const area = graphArea();
  switch (typed.action) {
    case "zoom":
      graphBox.view = graphZoomAt(graphBox.view, typed.factor, { x: area.width / 2, y: area.height / 2 });
      applyGraphView();
      break;
    case "reset":
      graphBox.view = graphHomeView();
      applyGraphView();
      break;
    case "pan":
      graphBox.view = graphPan(graphBox.view, typed.dx, typed.dy);
      applyGraphView();
      break;
    case "move": {
      const next = graphNeighbor(graphBox.model, graphBox.layout, graphBox.active, typed.key);
      if (next !== null) {
        setGraphActive(next);
      }
      break;
    }
    case "go":
      goToGraphBlock(graphBox.active);
      break;
    default:
      // "none": Space is the view's, and does nothing.
      break;
  }
  return true;
}

// Closes the view and goes to the first row of the block in the listing;
// the history keeps the row the reader was on, so that Back returns.
function goToGraphBlock(address) {
  const target = normalAddress(address);
  if (target === null) {
    return;
  }
  closeGraph();
  goWithHistory(target);
}

function zoomGraphBy(factor) {
  if (graphBox.layout === null) {
    return;
  }
  const area = graphArea();
  graphBox.view = graphZoomAt(graphBox.view, factor, { x: area.width / 2, y: area.height / 2 });
  applyGraphView();
}

function installGraphHandlers() {
  const stage = elements.graphStage;
  elements.graphButton.addEventListener("click", openGraph);
  elements.graphClose.addEventListener("click", closeGraph);
  // Asking again finds the function afresh: the list of functions may have
  // come since the view was opened.
  elements.graphRetry.addEventListener("click", () => {
    if (graphBox.target === null) {
      graphBox.target = graphTarget();
    }
    loadGraph();
  });
  // A new place that the view did not make (the browser's Back, a changed
  // fragment) is a place the drawing is not of.
  window.addEventListener("popstate", closeGraph);
  window.addEventListener("hashchange", closeGraph);
  drawGraphLegend();
  elements.graphZoomIn.addEventListener("click", () => zoomGraphBy(1.25));
  elements.graphZoomOut.addEventListener("click", () => zoomGraphBy(0.8));
  elements.graphReset.addEventListener("click", () => {
    if (graphBox.layout !== null) {
      graphBox.view = graphHomeView();
      applyGraphView();
    }
  });
  elements.graphFit.addEventListener("click", () => {
    if (graphBox.layout !== null) {
      graphBox.view = graphFit(graphBox.layout, graphArea());
      applyGraphView();
    }
  });
  elements.graphList.addEventListener("click", (event) => {
    const link = event.target instanceof Element ? event.target.closest("a[data-address]") : null;
    if (link) {
      event.preventDefault();
      goToGraphBlock(link.dataset.address);
    }
  });
  // The wheel zooms around the pointer.
  stage.addEventListener(
    "wheel",
    (event) => {
      if (graphBox.layout === null) {
        return;
      }
      event.preventDefault();
      const rect = stage.getBoundingClientRect();
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      graphBox.view = graphZoomAt(graphBox.view, Math.exp(-delta * (event.ctrlKey ? 0.01 : 0.0015)), {
        x: event.clientX - rect.left,
        y: event.clientY - rect.top,
      });
      applyGraphView();
    },
    { passive: false },
  );
  // A drag pans; a press that did not move picks the block under it.
  stage.addEventListener("pointerdown", (event) => {
    if (graphBox.layout === null || event.button !== 0) {
      return;
    }
    graphBox.drag = { id: event.pointerId, x: event.clientX, y: event.clientY, moved: false };
  });
  stage.addEventListener("pointermove", (event) => {
    const drag = graphBox.drag;
    if (drag === null || drag.id !== event.pointerId) {
      return;
    }
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 4) {
      return;
    }
    if (!drag.moved) {
      // From here the drag is the stage's, wherever the pointer goes; a
      // press that never moves keeps its own target, for the click.
      stage.setPointerCapture?.(event.pointerId);
    }
    drag.moved = true;
    drag.x = event.clientX;
    drag.y = event.clientY;
    graphBox.view = graphPan(graphBox.view, dx, dy);
    applyGraphView();
    stage.classList.add("is-dragging");
  });
  const endDrag = (event) => {
    const drag = graphBox.drag;
    if (drag === null || drag.id !== event.pointerId) {
      return;
    }
    graphBox.drag = null;
    stage.classList.remove("is-dragging");
    stage.releasePointerCapture?.(event.pointerId);
    if (!drag.moved && event.type === "pointerup") {
      const block = event.target instanceof Element ? event.target.closest(".graph-block") : null;
      if (block) {
        setGraphActive(block.dataset.id);
      }
      graphBox.svg?.focus({ preventScroll: true });
    }
  };
  stage.addEventListener("pointerup", endDrag);
  stage.addEventListener("pointercancel", endDrag);
  stage.addEventListener("dblclick", (event) => {
    const block = event.target instanceof Element ? event.target.closest(".graph-block") : null;
    if (block) {
      goToGraphBlock(block.dataset.id);
    }
  });
}

// --- end of the graph view.

// --- The hex pane.

// The rows the pane holds, the image they are of, the request under way and
// its number. An answer to an older request is dropped.
const hexHeld = { imageId: null, payload: null, pending: null, sequence: 0 };

function toggleHex() {
  state.view = { ...state.view, hex: !state.view.hex };
  saveSettings(pageStorage("localStorage"), currentSettings());
  renderHex();
}

function drawHex(rows, message) {
  elements.hexMessage.textContent = message;
  elements.hexMessage.hidden = message === "";
  elements.hexRows.replaceChildren(
    ...rows.map((row) => {
      const line = document.createElement("tr");
      const address = line.insertCell();
      address.className = "hex-address";
      address.textContent = row.address;
      const bytes = line.insertCell();
      bytes.className = "hex-bytes";
      const ascii = line.insertCell();
      ascii.className = "hex-ascii";
      for (const byte of row.bytes) {
        for (const [cell, text] of [
          [bytes, byte.hex],
          [ascii, byte.char],
        ]) {
          const span = document.createElement("span");
          span.textContent = text;
          span.classList.toggle("is-selected", byte.selected);
          cell.append(span);
        }
      }
      return line;
    }),
  );
}

// Draws the pane from the rows that are held, for the row that is selected
// now. False if the held rows do not hold that row's bytes.
function drawHeldHex({ whatever = false } = {}) {
  const instruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
  if (!state.imageId || !instruction) {
    drawHex([], "Select a row to see its bytes.");
    return true;
  }
  if (hexRequest(instruction.address, state.sections) === null) {
    drawHex([], "This address is not inside a section of the file.");
    return true;
  }
  const held = hexHeld.imageId === state.imageId ? hexHeld.payload : null;
  if (!whatever && !hexCovers(held, instruction.address, instruction.size)) {
    return false;
  }
  const rows = hexView(held, instruction);
  drawHex(rows, rows.length ? "" : "The file holds no bytes for this address.");
  return true;
}

// Shows the bytes around the selected row, if the pane is on. The server is
// asked only when the selection leaves the rows that are held, and once per
// window of rows.
async function renderHex() {
  const on = Boolean(state.view?.hex);
  elements.hexPane.hidden = !on;
  elements.hexButton.setAttribute("aria-pressed", String(on));
  elements.body.dataset.hex = on ? "on" : "off";
  if (!on || drawHeldHex()) {
    return;
  }
  const instruction = state.disasm.instructions[state.selectedInstructionIndex];
  const request = hexRequest(instruction.address, state.sections);
  const imageId = state.imageId;
  const key = `${imageId}:${request.address}:${request.length}`;
  if (hexHeld.pending === key) {
    // The answer under way is drawn for whatever row is selected by then.
    return;
  }
  hexHeld.pending = key;
  hexHeld.sequence += 1;
  const sequence = hexHeld.sequence;
  let payload = null;
  try {
    const response = await apiFetch(
      `/api/images/${imageId}/hex?address=${request.address}&length=${request.length}`,
    );
    payload = response.ok ? expandHex(await response.json()) : null;
  } catch (error) {
    payload = null;
  }
  if (sequence !== hexHeld.sequence) {
    // A newer request replaced this one.
    return;
  }
  hexHeld.pending = null;
  if (imageId !== state.imageId || !state.view?.hex) {
    return;
  }
  if (payload === null) {
    drawHex([], "The bytes could not be read.");
    return;
  }
  hexHeld.imageId = imageId;
  hexHeld.payload = payload;
  // The selection may have moved while the answer came: draw the row that
  // is selected now. If it left these rows, ask once more.
  if (!drawHeldHex()) {
    const now = state.disasm?.instructions?.[state.selectedInstructionIndex];
    const again = now ? hexRequest(now.address, state.sections) : null;
    if (again && `${imageId}:${again.address}:${again.length}` !== key) {
      renderHex();
    } else {
      drawHeldHex({ whatever: true });
    }
  }
}

// --- The data inspector: the selected bytes read as typed values.

const DATA_STRING_BYTES = 64;
const DATA_NUMBER_BYTES = 16;
const DATA_INTEGERS = [
  [1, "int8", "uint8"],
  [2, "int16", "uint16"],
  [4, "int32", "uint32"],
  [8, "int64", "uint64"],
];

// The byte order of the image. Every supported target (arm64, arm64e,
// x86_64) is little-endian; the reader can flip it in the inspector.
function dataEndianness(architecture) {
  return "little";
}

// The integer of `width` bytes at the start of `bytes`, as a BigInt (a
// Number would round above 2^53), or null if there are fewer bytes.
function readInteger(bytes, width, signed, little) {
  if (!Array.isArray(bytes) || bytes.length < width) {
    return null;
  }
  let value = 0n;
  for (let step = 0; step < width; step += 1) {
    const byte = bytes[little ? width - 1 - step : step];
    value = (value << 8n) | BigInt(byte & 0xff);
  }
  return signed ? BigInt.asIntN(width * 8, value) : value;
}

// The float of `width` bytes (4 or 8) at the start of `bytes`, or null.
function readFloat(bytes, width, little) {
  if (!Array.isArray(bytes) || bytes.length < width) {
    return null;
  }
  const view = new DataView(new ArrayBuffer(width));
  for (let at = 0; at < width; at += 1) {
    view.setUint8(at, bytes[at] & 0xff);
  }
  return width === 4 ? view.getFloat32(0, little) : view.getFloat64(0, little);
}

// A float as text: the shortest form that reads back as the same value of
// that width, "NaN", "Infinity", "-Infinity" and "-0" named.
function formatFloat(value, width) {
  if (Number.isNaN(value)) {
    return "NaN";
  }
  if (value === Infinity || value === -Infinity) {
    return value > 0 ? "Infinity" : "-Infinity";
  }
  if (value === 0) {
    return Object.is(value, -0) ? "-0" : "0";
  }
  if (width === 4) {
    for (let digits = 1; digits <= 9; digits += 1) {
      const candidate = Number(value.toPrecision(digits));
      if (Math.fround(candidate) === value) {
        return String(candidate);
      }
    }
  }
  return String(value);
}

// The C string at the start of `bytes`: up to the first NUL or 64 bytes.
// `text` holds printable ASCII; the rest is escaped, so the text is safe to
// show. `length` counts the bytes read.
function cstringPreview(bytes) {
  const list = Array.isArray(bytes) ? bytes : [];
  const escapes = { 9: "\\t", 10: "\\n", 13: "\\r", 34: '\\"', 92: "\\\\" };
  let text = "";
  let length = 0;
  let terminated = false;
  for (const byte of list) {
    if (length >= DATA_STRING_BYTES) {
      break;
    }
    if (byte === 0) {
      terminated = true;
      break;
    }
    text +=
      escapes[byte] ??
      (byte >= 0x20 && byte <= 0x7e
        ? String.fromCharCode(byte)
        : `\\x${(byte & 0xff).toString(16).padStart(2, "0")}`);
    length += 1;
  }
  const truncated = !terminated && length >= DATA_STRING_BYTES && list.length > DATA_STRING_BYTES;
  return { text, length, terminated, truncated };
}

// Where a 64-bit pointer lands in the image: `{ address, section, symbol }`,
// or null if it lands in no section. `symbol` is the function (from the
// project's list) that starts exactly there, else null.
function pointerTarget(value, sections, functions) {
  if (typeof value !== "bigint" || !Array.isArray(sections)) {
    return null;
  }
  const holder = sections.find((section) => {
    const start = addressBigInt(section?.address);
    const size = addressBigInt(section?.size);
    return start !== null && size !== null && value >= start && value - start < size;
  });
  if (!holder) {
    return null;
  }
  const address = `0x${value.toString(16)}`;
  const found = Array.isArray(functions)
    ? functions.find((entry) => addressBigInt(entry?.address) === value && typeof entry?.name === "string")
    : null;
  return { address, section: String(holder.name ?? ""), symbol: found ? found.name : null };
}

// The bytes to ask the hex route for: from `address` to 64 bytes on, inside
// the section that holds it. Null if no section does.
function dataRequest(address, sections) {
  const at = addressBigInt(address);
  if (at === null || !Array.isArray(sections)) {
    return null;
  }
  for (const section of sections) {
    const start = addressBigInt(section?.address);
    const size = addressBigInt(section?.size);
    if (start === null || size === null || at < start || at - start >= size) {
      continue;
    }
    const left = start + size - at;
    const wanted = BigInt(DATA_STRING_BYTES);
    return { address: `0x${at.toString(16)}`, length: Number(left < wanted ? left : wanted) };
  }
  return null;
}

// The bytes of a hex route answer as numbers, or null if it is damaged.
function dataBytes(payload) {
  const expanded = expandHex(payload);
  if (!Array.isArray(expanded?.rows) || (typeof payload?.data === "string" && expanded.rows.length === 0 && payload.data !== "")) {
    return null;
  }
  return expanded.rows.flatMap((row) => row.hex.map((byte) => Number.parseInt(byte, 16)));
}

// The rows of the inspector from `bytes`: `{ id, label, values, note,
// short }`. Each value is `{ text, copy, jump? }`; `short` says what is
// missing when the bytes run out, and then `values` is empty.
function dataRows(bytes, { little, sections, functions }) {
  const list = Array.isArray(bytes) ? bytes : [];
  const numbers = list.slice(0, DATA_NUMBER_BYTES);
  const missing = (width) => ({
    values: [],
    note: "",
    short: `needs ${width} byte${width === 1 ? "" : "s"}, ${list.length} here`,
  });
  const rows = [];
  for (const [width, signedId, unsignedId] of DATA_INTEGERS) {
    for (const [id, signed] of [
      [signedId, true],
      [unsignedId, false],
    ]) {
      const value = readInteger(numbers, width, signed, little);
      if (value === null) {
        rows.push({ id, label: id, ...missing(width) });
        continue;
      }
      const hex = `0x${BigInt.asUintN(width * 8, value).toString(16).padStart(width * 2, "0")}`;
      rows.push({
        id,
        label: id,
        note: "",
        values: [
          { text: value.toString(), copy: value.toString() },
          { text: hex, copy: hex },
        ],
      });
    }
  }
  for (const [id, width] of [
    ["float32", 4],
    ["float64", 8],
  ]) {
    const value = readFloat(numbers, width, little);
    if (value === null) {
      rows.push({ id, label: id, ...missing(width) });
      continue;
    }
    const text = formatFloat(value, width);
    rows.push({ id, label: id, note: "", values: [{ text, copy: text }] });
  }
  const pointer = readInteger(numbers, 8, false, little);
  if (pointer === null) {
    rows.push({ id: "pointer", label: "pointer", ...missing(8) });
  } else {
    const hex = `0x${pointer.toString(16)}`;
    const target = pointerTarget(pointer, sections, functions);
    const value = { text: hex, copy: hex };
    if (target !== null) {
      value.jump = target.address;
    }
    rows.push({
      id: "pointer",
      label: "pointer",
      note: target === null ? "" : [target.symbol, target.section].filter((part) => part).join(" · "),
      values: [value],
    });
  }
  const preview = cstringPreview(list);
  const shown = `"${preview.text}"${preview.truncated ? "…" : ""}`;
  rows.push({
    id: "string",
    label: "string",
    note: preview.terminated ? `${preview.length} bytes` : preview.truncated ? "first 64 bytes" : "no NUL in view",
    values: [{ text: shown, copy: preview.text }],
  });
  return rows;
}

// What the inspector holds: the bytes of the selected row, the byte order
// the reader picked (null: the image's own), and the request in flight.
const dataBox = { key: null, bytes: null, little: null, controller: null, status: "" };

function dataLittle() {
  return dataBox.little ?? dataEndianness(state.architecture) === "little";
}

function forgetData() {
  dataBox.controller?.abort();
  Object.assign(dataBox, { key: null, bytes: null, little: null, controller: null, status: "" });
  if (inPage) {
    elements.dataInspector.hidden = true;
    elements.dataRows.replaceChildren();
    elements.dataStatus.textContent = "";
  }
}

function drawData() {
  const rows = elements.dataRows;
  rows.replaceChildren();
  elements.dataEndian.textContent = dataLittle() ? "little-endian" : "big-endian";
  elements.dataEndian.setAttribute("aria-pressed", String(!dataLittle()));
  elements.dataStatus.textContent = dataBox.status;
  if (dataBox.bytes === null) {
    return;
  }
  const functions = projectShown() ? state.functions : null;
  for (const entry of dataRows(dataBox.bytes, { little: dataLittle(), sections: state.sections, functions })) {
    const line = document.createElement("div");
    line.className = "detail-row data-row";
    line.dataset.dataRow = entry.id;
    const label = document.createElement("span");
    label.className = "detail-key";
    label.textContent = entry.label;
    line.append(label);
    const cell = document.createElement("span");
    cell.className = "mono data-values";
    if (entry.short) {
      cell.textContent = entry.short;
      cell.classList.add("data-short");
    }
    for (const value of entry.values) {
      const part = document.createElement(value.jump ? "button" : "span");
      part.className = "data-value";
      part.textContent = value.text;
      if (value.jump) {
        part.type = "button";
        part.classList.add("data-link");
        part.title = `Go to ${value.jump}`;
        part.addEventListener("click", () => jumpToAddress(value.jump));
      }
      const copy = document.createElement("button");
      copy.type = "button";
      copy.className = "data-copy";
      copy.textContent = "copy";
      copy.title = `Copy ${entry.label} ${value.copy}`;
      copy.setAttribute("aria-label", `Copy ${entry.label} value`);
      copy.addEventListener("click", async () => {
        try {
          await window.navigator.clipboard.writeText(value.copy);
          setBanner(`Copied ${entry.label} ${value.text}.`, "info");
        } catch (error) {
          setBanner("The browser did not allow writing to the clipboard.");
        }
      });
      cell.append(part, copy);
    }
    if (entry.note) {
      const note = document.createElement("span");
      note.className = "data-note";
      note.textContent = entry.note;
      cell.append(note);
    }
    line.append(cell);
    rows.append(line);
  }
}

// Reads the bytes at the selected row, once per selection: the request of
// the selection before is dropped.
async function renderData(instruction) {
  const section = elements.dataInspector;
  const address = instruction ? formatAddress(instruction.address) : "n/a";
  const request = dataRequest(address, state.sections);
  if (request === null) {
    const little = dataBox.little;
    forgetData();
    dataBox.little = little;
    section.hidden = false;
    dataBox.status = address === "n/a" ? "" : "This address is not inside a section of the file.";
    drawData();
    return;
  }
  section.hidden = false;
  const key = `${state.imageId}:${request.address}`;
  if (key === dataBox.key) {
    drawData();
    return;
  }
  dataBox.controller?.abort();
  const controller = new AbortController();
  Object.assign(dataBox, { key, bytes: null, controller, status: "Reading bytes…" });
  drawData();
  const imageId = state.imageId;
  let bytes = null;
  let status = null;
  try {
    const response = await apiFetch(
      `/api/images/${imageId}/hex?address=${request.address}&length=${request.length}`,
      { signal: controller.signal },
    );
    status = response.status;
    bytes = response.ok ? dataBytes(await response.json()) : null;
  } catch (error) {
    bytes = null;
  }
  if (controller.signal.aborted || dataBox.controller !== controller || imageId !== state.imageId) {
    return;
  }
  dataBox.controller = null;
  if (!dataReadIsFinal(status)) {
    // Selecting the row again reads it again.
    dataBox.key = null;
  }
  dataBox.bytes = bytes;
  dataBox.status = bytes === null ? "The bytes could not be read." : bytes.length === 0 ? "The file holds no bytes here." : "";
  drawData();
}

// Whether the answer of a read of the inspector's bytes stands for the
// row: an answer, or a refusal (4xx). No answer (`null`, the request
// failed) or a server error may pass, so the row is read again when it is
// selected again.
export function dataReadIsFinal(status) {
  return Number.isInteger(status) && status < 500;
}

// --- Hover preview.

async function fetchPreview(address) {
  if (!state.imageId) {
    throw new Error("no image");
  }
  const response = await apiFetch(`/api/images/${state.imageId}/disasm`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(previewRequest(address)),
  });
  if (response.status >= 400 && response.status < 500 && response.status !== 401) {
    // Nothing decodes there. That answer is kept like any other, so that
    // the address is not asked for again on every hover.
    return { instructions: [] };
  }
  if (!response.ok) {
    throw new Error(`preview: ${response.status}`);
  }
  return response.json();
}

const previews = createPreviewCache(fetchPreview);
// The button the pointer or the focus rests on, and the timer of its preview.
const preview = { anchor: null, timer: null };

function hidePreview() {
  clearTimeout(preview.timer);
  preview.anchor = null;
  preview.timer = null;
  if (inPage) {
    elements.previewPopover.hidden = true;
  }
}

function previewAnchorOf(node) {
  return node instanceof Element ? node.closest("[data-target], [data-jump-target]") : null;
}

function watchPreview(node) {
  const anchor = previewAnchorOf(node);
  if (anchor === preview.anchor) {
    return;
  }
  hidePreview();
  if (!anchor) {
    return;
  }
  preview.anchor = anchor;
  preview.timer = window.setTimeout(async () => {
    const address = anchor.dataset.target ?? anchor.dataset.jumpTarget;
    const payload = await previews.get(address);
    if (preview.anchor === anchor && anchor.isConnected) {
      showPreview(anchor, address, payload);
    }
  }, PREVIEW_DELAY_MS);
}

// Names and text of the binary go in as text, never as HTML.
function showPreview(anchor, address, payload) {
  const popover = elements.previewPopover;
  const title = document.createElement("p");
  title.className = "preview-title";
  // The full address, and the section form when the target is in a section.
  const relative = displayAddress(address, "relative", state.sections);
  title.textContent = relative === address ? address : `${address} · ${relative}`;
  const lines = previewLines(payload);
  const body = document.createElement(lines.length ? "table" : "p");
  if (lines.length) {
    for (const line of lines) {
      const row = body.insertRow();
      const where = row.insertCell();
      where.className = "preview-address";
      where.textContent = shownAddress(line.address);
      row.insertCell().textContent = line.text;
    }
  } else {
    body.className = "preview-empty";
    body.textContent = "No instructions could be decoded at this address.";
  }
  popover.replaceChildren(title, body);
  popover.hidden = false;
  const rect = anchor.getBoundingClientRect();
  const { width, height } = popover.getBoundingClientRect();
  const below = rect.bottom + 6;
  const top = below + height + 4 <= window.innerHeight ? below : rect.top - height - 6;
  popover.style.left = `${Math.max(4, Math.min(rect.left, window.innerWidth - width - 4))}px`;
  popover.style.top = `${Math.max(4, top)}px`;
}

function installPreviewHandlers() {
  document.addEventListener("mouseover", (event) => watchPreview(event.target));
  document.addEventListener("focusin", (event) => watchPreview(event.target));
  document.addEventListener("focusout", hidePreview);
  document.addEventListener("mousedown", hidePreview);
  document.addEventListener("scroll", hidePreview, true);
  document.documentElement.addEventListener("mouseleave", hidePreview);
}

function persistSession() {
  if (!state.imageId) {
    return;
  }
  saveSession(pageStorage("sessionStorage"), sessionToken, {
    image: sessionImage(state),
    location: places.current(),
  });
}

// After a decode: the place goes into the URL, the history and the recent
// list, and is kept for a reload.
function recordPlace() {
  const data = state.disasm;
  const address = normalAddress(data?.start_address ?? data?.instructions?.[0]?.address);
  if (address === null) {
    return;
  }
  places.visit(address, minimapLanding(address));
  state.pendingLocation = null;
  state.recent = recordRecent(state.recent, {
    address,
    label: typeof data.target === "string" ? data.target : "",
    time: Date.now(),
  });
  saveRecent(pageStorage("localStorage"), state.fileName, state.recent);
  renderRecent();
  persistSession();
}

// True for the repeats of a held Space that the page takes as its own key.
function spaceHeld(key, { repeat = false, typing = false, modal = false, modified = false } = {}) {
  return key === " " && repeat && !typing && !modal && !modified;
}

function toggleSelectedBookmark() {
  const instruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
  const address = normalAddress(formatAddress(instruction?.address));
  if (!state.imageId || address === null) {
    return;
  }
  const had = state.bookmarks.length;
  if (had >= BOOKMARK_LIMIT && !state.bookmarks.some((mark) => mark.address === address)) {
    setBanner(`This file already has ${BOOKMARK_LIMIT} bookmarks.`, "info");
    return;
  }
  const note = projectShown() ? state.notes.get(address) : null;
  state.bookmarks = toggleBookmark(state.bookmarks, address, bookmarkText(instruction, note));
  saveBookmarks(pageStorage("localStorage"), state.fileName, state.bookmarks);
  setBanner(
    state.bookmarks.length > had ? `Bookmarked ${address}.` : `Removed the bookmark at ${address}.`,
    "info",
  );
  renderDisasm();
  renderBookmarks();
}

function renderBookmarks() {
  syncMinimap();
  elements.bookmarkSection.hidden = state.bookmarks.length === 0;
  elements.bookmarkList.replaceChildren(
    ...state.bookmarks.map((mark) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "recent-item";
      const address = document.createElement("span");
      address.className = "mono";
      address.textContent = mark.address;
      const label = document.createElement("span");
      label.className = "recent-label";
      label.textContent = mark.label;
      button.append(address, label);
      button.addEventListener("click", () => {
        jumpToAddress(mark.address);
      });
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "bookmark-remove";
      remove.textContent = "×";
      remove.title = `Remove the bookmark at ${mark.address}`;
      remove.setAttribute("aria-label", remove.title);
      remove.addEventListener("click", () => {
        const at = state.bookmarks.findIndex((entry) => entry.address === mark.address);
        state.bookmarks = toggleBookmark(state.bookmarks, mark.address, mark.label);
        saveBookmarks(pageStorage("localStorage"), state.fileName, state.bookmarks);
        renderDisasm();
        renderBookmarks();
        // The focus stays in the list: on the entry that took this place,
        // or on the run button once the list is empty.
        const buttons = elements.bookmarkList.querySelectorAll(".bookmark-remove");
        (buttons[Math.min(at, buttons.length - 1)] ?? elements.runButton).focus();
      });
      const item = document.createElement("li");
      item.className = "bookmark-item";
      item.append(button, remove);
      return item;
    }),
  );
}

function renderRecent() {
  elements.recentSection.hidden = state.recent.length === 0;
  elements.recentList.replaceChildren(
    ...state.recent.map((place) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "recent-item";
      button.title = new Date(place.time).toLocaleString();
      const address = document.createElement("span");
      address.className = "mono";
      address.textContent = place.address;
      // A jump to an address has the address itself as its target name.
      const label = document.createElement("span");
      label.className = "recent-label";
      label.textContent = place.label === place.address ? "" : place.label;
      const time = document.createElement("time");
      time.className = "recent-time";
      time.dateTime = new Date(place.time).toISOString();
      time.textContent = new Date(place.time).toLocaleTimeString([], {
        hour: "2-digit",
        minute: "2-digit",
      });
      button.append(address, label, time);
      button.addEventListener("click", () => {
        jumpToAddress(place.address);
      });
      const item = document.createElement("li");
      item.append(button);
      return item;
    }),
  );
}

// Opens a place the user moved to with back, forward or a pasted link.
function openLocation(address) {
  if (!state.imageId) {
    state.pendingLocation = { address, fileName: null };
    return;
  }
  jumpToAddress(address);
}

function toggleShortcutOverlay() {
  if (elements.shortcutOverlay.hidden) {
    elements.shortcutOverlay.innerHTML = renderShortcutOverlay();
  }
  elements.shortcutOverlay.hidden = !elements.shortcutOverlay.hidden;
}

function showCopyMenu(x, y) {
  elements.copyMenu.hidden = false;
  const { width, height } = elements.copyMenu.getBoundingClientRect();
  elements.copyMenu.style.left = `${Math.max(0, Math.min(x, window.innerWidth - width - 4))}px`;
  elements.copyMenu.style.top = `${Math.max(0, Math.min(y, window.innerHeight - height - 4))}px`;
  elements.copyMenu.querySelector("button")?.focus();
}

// What the key `action` of the table does; the palette runs the same `run`.
function runShortcut(action) {
  SHORTCUTS.find((command) => command.action === action)?.run();
}

// Escape: one press closes one layer.
function cancelLayers() {
  // The graph view is a layer of its own: Escape closes it and nothing
  // under it. The help list, which opens over it, closes first.
  if (graphOpen()) {
    const layer = graphEscapeLayer({
      help: !elements.shortcutOverlay.hidden,
      goto: !elements.gotoOverlay.hidden,
      note: !elements.noteOverlay.hidden,
    });
    if (layer === "help") {
      elements.shortcutOverlay.hidden = true;
    } else if (layer === "goto") {
      closeGoto();
    } else if (layer === "note") {
      closeNote();
    } else {
      closeGraph();
    }
    return;
  }
  // One press closes one layer: the references only when nothing else
  // is open or running and the key is not for a text field.
  const busy = {
    help: !elements.shortcutOverlay.hidden,
    goto: !elements.gotoOverlay.hidden,
    note: !elements.noteOverlay.hidden,
    copy: !elements.copyMenu.hidden || !elements.exportMenu.hidden || exportBox.request !== null,
    settings: !elements.settingsPopover.hidden,
    preview: preview.anchor !== null,
    highlight: state.highlight !== null,
    request: elements.body.dataset.phase !== "idle",
  };
  // With the focus in the strings panel or the function list the press is
  // the panel's: it clears the panel's filter or closes the panel.
  const strings = escapeClosesReferences(busy) && escapeInStrings();
  // The same for the calls panel; else the references close first, then
  // the calls.
  const found =
    !strings &&
    escapeClosesReferences(busy) &&
    (escapeInFindBytes() || escapeInFindInstructions());
  const functions = !strings && !found && escapeClosesReferences(busy) && escapeInFunctions();
  const imports =
    !strings && !found && !functions && escapeClosesReferences(busy) && escapeInImports();
  const sections =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    escapeClosesReferences(busy) &&
    escapeInSections();
  const annotations =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    !sections &&
    escapeClosesReferences(busy) &&
    escapeInAnnotations();
  const overview =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    !sections &&
    !annotations &&
    escapeClosesReferences(busy) &&
    escapeInOverview();
  const callPath =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    !sections &&
    !annotations &&
    !overview &&
    escapeClosesReferences(busy) &&
    escapeInCallPath();
  const calls =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    !sections &&
    !annotations &&
    !overview &&
    !callPath &&
    escapeClosesReferences(busy) &&
    escapeInCalls();
  const alone =
    !strings &&
    !found &&
    !functions &&
    !imports &&
    !sections &&
    !annotations &&
    !overview &&
    !callPath &&
    !calls &&
    escapeClosesReferences({ ...busy, typing: isTextEntry(document.activeElement) });
  elements.shortcutOverlay.hidden = true;
  if (alone) {
    if (xrefsOpen()) {
      closeXrefs();
    } else {
      closeCalls();
    }
  }
  closeGoto();
  closeNote();
  elements.copyMenu.hidden = true;
  elements.exportMenu.hidden = true;
  abortExport();
  closeSettings();
  hidePreview();
  minimapEndDrag();
  if (state.highlight !== null) {
    state.highlight = null;
    renderDisasm();
  }
  // With nothing in flight this does nothing.
  requests.cancel();
}

// The exact bytes of an instruction, from the hex route. The opcode field
// of a row is not enough: an x86 instruction can be longer than it holds.
async function fetchInstructionBytes(instruction) {
  const address = formatAddress(instruction.address);
  const size = Number(instruction.size);
  if (address === "n/a" || !Number.isInteger(size) || size <= 0) {
    return null;
  }
  try {
    const response = await apiFetch(
      `/api/images/${state.imageId}/hex?address=${address}&length=${size}`,
    );
    return response.ok ? bytesFromHexRows(expandHex(await response.json()), size) : null;
  } catch (error) {
    return null;
  }
}

async function copySelected(kind) {
  const instruction = state.disasm?.instructions?.[state.selectedInstructionIndex];
  if (!instruction) {
    setBanner("Select a row to copy from.", "info");
    return;
  }
  const needsBytes = kind === "bytes" || kind === "c-array";
  const bytes = needsBytes ? await fetchInstructionBytes(instruction) : null;
  if (needsBytes && bytes === null) {
    setBanner("The server did not return the bytes of this instruction.");
    return;
  }
  const hash = formatLocationHash(instruction.address);
  const text = copyText(kind, instruction, {
    bytes,
    architecture: state.architecture,
    permalink:
      hash === "" ? "" : window.location.origin + window.location.pathname + window.location.search + hash,
  });
  if (text === null) {
    setBanner(`This row has no ${COPY_LABELS[kind]} to copy.`, "info");
    return;
  }
  try {
    await window.navigator.clipboard.writeText(text);
    setBanner(`Copied the ${COPY_LABELS[kind]}.`, "info");
  } catch (error) {
    setBanner("The browser did not allow writing to the clipboard.");
  }
}

// What the export menu offers, in order.
const EXPORT_MODES = [
  ["copy-text", "Copy as text"],
  ["copy-markdown", "Copy as Markdown"],
  ["download", "Download as .s"],
];

// The export in flight, if any: one at a time, a new one aborts the old.
const exportBox = { request: null };

// Stops the export in flight and clears the "Reading…" banner it left.
function abortExport() {
  const request = exportBox.request;
  if (request !== null) {
    exportBox.request = null;
    request.abort();
    setBanner("");
  }
}

// Whether an export that started on `started` still belongs to the loaded
// image: a file opened in between makes its rows another file's.
function exportIsCurrent(started, now) {
  return (
    typeof started?.imageId === "string" && started.imageId !== "" && now?.imageId === started.imageId
  );
}

function showExportMenu() {
  hidePreview();
  elements.copyMenu.hidden = true;
  elements.exportMenu.hidden = false;
  const { width, height } = elements.exportMenu.getBoundingClientRect();
  elements.exportMenu.style.left = `${Math.max(0, (window.innerWidth - width) / 2)}px`;
  elements.exportMenu.style.top = `${Math.max(0, window.innerHeight / 3 - height / 2)}px`;
  elements.exportMenu.querySelector("button")?.focus();
}

// The rows of a function from the disassembly route, `to` its end when the
// page knows it, else until a label ends it. The server answers a page at a
// time; the next starts where the last ended. Null if the server does not
// answer or the request was aborted; `{ rows, over }` otherwise, `over` set
// when there are more than LISTING_LIMIT of them.
async function fetchListingRows(extent, signal) {
  let from = extent.start;
  let rows = [];
  for (let page = 0; page < Math.ceil(LISTING_LIMIT / LISTING_PAGE) + 2; page += 1) {
    const window =
      extent.end === null ? { limit: String(LISTING_PAGE) } : { to: extent.end };
    const response = await apiFetch(`/api/images/${state.imageId}/disasm`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        target: { kind: "address", value: from },
        window,
        options: { includeAnnotations: true, includeValueFlow: false, includeAnalysis: false },
      }),
      signal,
    });
    if (!response.ok) {
      return null;
    }
    const payload = await response.json();
    const got = Array.isArray(payload?.instructions) ? payload.instructions : [];
    rows = rows.concat(got);
    const trimmed = trimListing(rows, extent.start, extent.end, extent.capOnly === true);
    const next = normalAddress(payload?.end_address);
    const finished =
      got.length === 0 ||
      next === null ||
      next === from ||
      trimmed.length < rows.length ||
      (extent.end !== null && BigInt(next) >= BigInt(extent.end));
    if (trimmed.length > LISTING_LIMIT) {
      return { rows: trimmed, over: true };
    }
    if (finished) {
      return { rows: trimmed, over: false };
    }
    from = next;
  }
  return { rows: trimListing(rows, extent.start, extent.end, extent.capOnly === true), over: true };
}

// Saves `text` as a file through a temporary link; the page is not left.
function downloadText(fileName, text) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = fileName;
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

// `c f`, and the export menu: the listing of the function of the selected
// row as text or Markdown, copied or downloaded. With no function known, the
// rows the page shows are the listing.
async function exportListing(mode) {
  const instructions = state.disasm?.instructions;
  if (!state.imageId || !Array.isArray(instructions) || instructions.length === 0) {
    setBanner("Select a row to export from.", "info");
    return;
  }
  const extent = listingExtent(
    instructions,
    state.selectedInstructionIndex,
    state.sections,
    projectShown() ? state.functions : null,
    state.notes,
  );
  const first = formatAddress(instructions[0]?.address);
  const last = formatAddress(instructions[instructions.length - 1]?.address);
  const name = extent?.name ?? `${first}-${last}`;
  abortExport();
  const started = {
    imageId: state.imageId,
    fileName: state.fileName,
    architecture: state.architecture,
  };
  const controller = new AbortController();
  exportBox.request = controller;
  setBanner(`Reading the listing of ${stringDisplay(name)}…`, "info");
  let rows = instructions;
  try {
    if (extent !== null) {
      const answer = await fetchListingRows(extent, controller.signal);
      if (controller.signal.aborted || !exportIsCurrent(started, state)) {
        return;
      }
      if (answer === null) {
        setBanner("The server did not return the function's listing.");
        return;
      }
      rows = answer.rows;
      if (answer.over) {
        setBanner(listingTooLarge(listingText(name)));
        return;
      }
    }
  } catch (error) {
    if (!controller.signal.aborted && exportIsCurrent(started, state)) {
      setBanner("The server did not return the function's listing.");
    }
    return;
  } finally {
    if (exportBox.request === controller) {
      exportBox.request = null;
    }
  }
  if (controller.signal.aborted || !exportIsCurrent(started, state)) {
    return;
  }
  const inProject = projectShown();
  const result = formatListing({
    file: started.fileName ?? "",
    architecture: started.architecture ?? "",
    name,
    rows,
    notes: inProject ? state.notes : null,
    functionStarts: inProject ? new Set(state.functions.map((entry) => entry.address)) : null,
    format: mode === "copy-markdown" ? "markdown" : "text",
  });
  if (!result.ok) {
    setBanner(result.message, "info");
    return;
  }
  if (mode === "download") {
    downloadText(listingFileName(started.fileName, name), result.text);
    setBanner(`Downloaded ${result.count} instructions of ${stringDisplay(name)}.`, "info");
    return;
  }
  try {
    await window.navigator.clipboard.writeText(result.text);
    if (!exportIsCurrent(started, state)) {
      return;
    }
    setBanner(
      `Copied ${result.count} instructions of ${stringDisplay(name)} as ${mode === "copy-markdown" ? "Markdown" : "text"}.`,
      "info",
    );
  } catch (error) {
    setBanner("The browser did not allow writing to the clipboard.");
  }
}

// The project the server was started with, from the answer to
// `GET /api/session`, or null when there is none or the answer is not usable.
function boundProject(answer) {
  const project = answer !== null && typeof answer === "object" ? answer.project : null;
  if (
    project === null ||
    typeof project !== "object" ||
    typeof project.id !== "string" ||
    typeof project.name !== "string" ||
    !Array.isArray(project.sources) ||
    !usableImage(project.image)
  ) {
    return null;
  }
  return {
    id: project.id,
    name: project.name,
    image: project.image,
    sources: project.sources
      .filter((source) => source !== null && typeof source === "object")
      .map((source) => ({
        id: source.id,
        kind: typeof source.kind === "string" ? source.kind : "",
        label: typeof source.label === "string" ? source.label : "",
      })),
  };
}

function projectSummary(project) {
  if (project === null) {
    return "";
  }
  const count = project.sources.length;
  return `project ${project.name} · ${count} ${count === 1 ? "source" : "sources"}`;
}

// Where the page opens a bound project: a place in the URL first, then the
// place a reload of this same image left, else null for the default section.
function placeAfterStart(project, stored, fromUrl) {
  if (fromUrl !== null) {
    return fromUrl;
  }
  return stored !== null && stored.image.imageId === project.image.imageId
    ? stored.location
    : null;
}

async function fetchBoundProject() {
  try {
    const response = await apiFetch("/api/session");
    return response.ok ? boundProject(await response.json()) : null;
  } catch (error) {
    // A server without the route, or no server: the page starts idle.
    return null;
  }
}

// When the page starts: the bound project if the server has one, else, after
// a reload in the same tab, the image the server still holds and the place
// the tab was at. A place in the URL wins over the stored one.
async function restorePlace() {
  const fromUrl = places.current();
  const session = loadSession(pageStorage("sessionStorage"), sessionToken);
  const launch = sessionToken;
  const project = await fetchBoundProject();
  if (launch !== sessionToken || state.imageId) {
    // While the answer was on its way the tab moved to another launch, or
    // a file was loaded: that newer state stays.
    if (launch === sessionToken) {
      state.project = project;
      forgetFunctions();
      forgetFindBytes();
      forgetFindInstructions();
      forgetImports();
      forgetSections();
      forgetAnnotations();
      forgetOverview();
      forgetCallPath();
      updateFileSummary();
      refreshNotes();
      resetPalette();
    }
    return;
  }
  state.project = project;
  forgetFunctions();
  forgetFindBytes();
  forgetFindInstructions();
  forgetImports();
  forgetSections();
  forgetAnnotations();
  forgetOverview();
  forgetCallPath();
  forgetData();
  resetPalette();
  state.notes = new Map();
  // The notes arrive on their own; the listing is drawn again with them.
  refreshNotes();
  // A tab that had another file loaded keeps that file over a reload.
  if (project !== null && (session === null || session.image.imageId === project.image.imageId)) {
    adoptImage(project.image);
    if (project.image.defaultSection) {
      elements.sectionSelect.value = project.image.defaultSection;
    }
    persistSession();
    const place = placeAfterStart(project, session, fromUrl);
    if (place === null || !(await jumpToAddress(place))) {
      document.querySelector('input[name="target-kind"][value="section"]').checked = true;
      updateTargetControls();
      await runDisasm();
    }
    return;
  }
  if (session === null) {
    state.pendingLocation = fromUrl === null ? null : { address: fromUrl, fileName: null };
    return;
  }
  adoptImage(session.image);
  if (session.image.defaultSection) {
    elements.sectionSelect.value = session.image.defaultSection;
  }
  const place = fromUrl ?? session.location;
  if (place === null) {
    await runDisasm();
    return;
  }
  // If the server no longer holds the image, the place waits for the file.
  state.pendingLocation = { address: place, fileName: session.image.fileName };
  await jumpToAddress(place);
}

// --- The minimap.

// A strip beside the listing that shows the section of the selected row
// from the coverage route: how much of each stretch of the section the
// functions cover, where the strings and the much-referenced addresses
// are, and where the reader is (the rows in view, the cursor, the
// bookmarks). A click or a drag on it goes to that address.
//
// The strip is two canvases and no element for each bucket: a section is
// cut into as many buckets as the strip has pixels to spare, up to 4096,
// and that many elements would cost more to lay out than the whole
// listing. One canvas holds the numbers of the route and is drawn when an
// answer, the size or the theme changes; the other holds the marks and is
// drawn again when the page scrolls or the cursor moves. What a screen
// reader or a keyboard sees is the one element around them (a slider
// whose value is the bucket in focus and whose text is the words for it).
//
// The pure helpers come first, then the page's own part.

const MINIMAP_PIXELS_PER_BUCKET = 4;
const MINIMAP_MAX_BUCKETS = 4096;
// Answers kept, by section and count: enough to go back and forth
// between a few sections and a resize without asking again.
const MINIMAP_HELD = 6;
// The wait after the strip's size stops changing, before the server is
// asked for the new count.
const MINIMAP_SETTLE_MS = 250;
// The wait before a section or a count that is not held is asked for.
const MINIMAP_ASK_MS = 120;
// A drag goes to a new address at most this often, and at the end.
const MINIMAP_DRAG_GAP_MS = 250;
// How long a drag's history entry stays open after the pointer is up, for
// the answer still on its way.
const MINIMAP_DRAG_GRACE_MS = 4000;

// Buckets to ask for a strip `height` pixels high: one for each few
// pixels, from 1 to the route's most. Null when the strip has no height.
function minimapBucketCount(height) {
  if (typeof height !== "number" || !Number.isFinite(height) || height <= 0) {
    return null;
  }
  return Math.min(
    MINIMAP_MAX_BUCKETS,
    Math.max(1, Math.floor(height / MINIMAP_PIXELS_PER_BUCKET)),
  );
}

// The route's address for a section cut into `buckets`, or, with no
// section, for the list of the sections.
function minimapUrl(project, section, buckets) {
  const base = `/api/projects/${encodeURIComponent(project)}/coverage`;
  return section === null
    ? base
    : `${base}?section=${encodeURIComponent(section)}&buckets=${buckets}`;
}

function minimapAddress(value) {
  return typeof value === "string" && /^0x[0-9a-f]+$/i.test(value) ? addressBigInt(value) : null;
}

function minimapNumber(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : null;
}

// The answer of the route for one section as the page uses it, with the
// addresses as BigInt, or null if it is not an answer the page can draw.
function minimapAnswer(payload) {
  const section = payload?.section;
  if (section === null || typeof section !== "object" || typeof section.name !== "string") {
    return null;
  }
  const start = minimapAddress(section.start);
  const end = minimapAddress(section.end);
  const width = minimapNumber(payload.bucket_bytes);
  if (
    start === null ||
    end === null ||
    end < start ||
    width === null ||
    !Array.isArray(payload.buckets) ||
    payload.buckets.length > MINIMAP_MAX_BUCKETS ||
    (payload.buckets.length > 0 && width === 0)
  ) {
    return null;
  }
  const buckets = [];
  for (const entry of payload.buckets) {
    const from = minimapAddress(entry?.start);
    const to = minimapAddress(entry?.end);
    const counts = [
      entry?.functions,
      entry?.function_bytes,
      entry?.estimated_bytes,
      entry?.xref_targets,
      entry?.strings,
    ].map(minimapNumber);
    if (from === null || to === null || to <= from || counts.includes(null)) {
      return null;
    }
    buckets.push({
      start: from,
      end: to,
      functions: counts[0],
      functionBytes: counts[1],
      estimatedBytes: counts[2],
      xrefTargets: counts[3],
      strings: counts[4],
    });
  }
  return { name: section.name, start, end, bucketBytes: BigInt(width), buckets };
}

// The sections of the route's list: `{ name, start, end }`. An entry that
// is not one is left out.
function minimapSections(payload) {
  const list = [];
  for (const entry of Array.isArray(payload?.sections) ? payload.sections : []) {
    const start = minimapAddress(entry?.start);
    const end = minimapAddress(entry?.end);
    if (typeof entry?.name === "string" && start !== null && end !== null && end >= start) {
      list.push({ name: entry.name, start, end });
    }
  }
  return list;
}

// The name of the first section of `list` that holds `address`, or null.
function minimapSectionAt(list, address) {
  const at = addressBigInt(address);
  if (at === null || !Array.isArray(list)) {
    return null;
  }
  return list.find((section) => at >= section.start && at < section.end)?.name ?? null;
}

// The geometry of an answer: the section's range, the width of a bucket
// and how many there are. Null for a section with no bytes.
function minimapLayout(answer) {
  if (
    !answer ||
    answer.bucketBytes <= 0n ||
    answer.end <= answer.start ||
    answer.buckets.length === 0
  ) {
    return null;
  }
  return {
    start: answer.start,
    end: answer.end,
    bucketBytes: answer.bucketBytes,
    count: answer.buckets.length,
  };
}

// The bucket that holds `address`, or null outside the section.
function minimapBucketOf(layout, address) {
  const at = addressBigInt(address);
  if (!layout || at === null || at < layout.start || at >= layout.end) {
    return null;
  }
  return Math.min(Number((at - layout.start) / layout.bucketBytes), layout.count - 1);
}

// The first address of bucket `index`, and the first one after it (the
// end of the last bucket is the end of the section).
function minimapBucketStart(layout, index) {
  if (!layout || !Number.isInteger(index) || index < 0 || index >= layout.count) {
    return null;
  }
  return layout.start + BigInt(index) * layout.bucketBytes;
}

function minimapBucketEnd(layout, index) {
  const start = minimapBucketStart(layout, index);
  if (start === null) {
    return null;
  }
  const end = start + layout.bucketBytes;
  return end < layout.end ? end : layout.end;
}

// A strip of `height` pixels shows the section from its first byte at the
// top to its end at the bottom. Pixel row `row` is the address at its top
// edge, and a bucket is drawn on the rows from `minimapPixelOf` of its
// start to that of its end, so a row inside a bucket always gives an
// address inside it.
function minimapAddressAt(layout, row, height) {
  if (!layout || !Number.isInteger(height) || height <= 0 || !Number.isFinite(row)) {
    return null;
  }
  const pixel = Math.min(Math.max(Math.floor(row), 0), height - 1);
  const size = layout.end - layout.start;
  return `0x${(layout.start + (BigInt(pixel) * size) / BigInt(height)).toString(16)}`;
}

// Where a click or a key on the strip lands. A pixel gives any byte of its
// bucket, and a listing that starts in the middle of an instruction decodes
// as data. So: the place of `known` ("0x..." addresses of rows of the
// listing and starts of functions, whatever the page holds) nearest to the
// address inside its bucket (the lower one on a tie); else, on arm64 and
// arm64e, the address aligned down to 4 from the start of the section (never
// below it); else, on x86_64 where any byte can start an instruction, and
// when the architecture or the address is not known, the address as it came.
function minimapSnap({ address, layout, architecture, known = [] }) {
  const at = addressBigInt(address);
  const index = minimapBucketOf(layout, address);
  if (at === null || index === null) {
    return address;
  }
  const low = minimapBucketStart(layout, index);
  const high = minimapBucketEnd(layout, index);
  let best = null;
  for (const entry of Array.isArray(known) ? known : []) {
    const place = addressBigInt(entry);
    if (place === null || place < low || place >= high) {
      continue;
    }
    const gap = place > at ? place - at : at - place;
    if (best === null || gap < best.gap || (gap === best.gap && place < best.place)) {
      best = { place, gap };
    }
  }
  if (best !== null) {
    return `0x${best.place.toString(16)}`;
  }
  if (architecture === "arm64" || architecture === "arm64e") {
    return `0x${(at - ((at - layout.start) % 4n)).toString(16)}`;
  }
  return address;
}

// The first pixel row of a strip of `height` rows that is at or past
// `address`; the end of the section is row `height`. Null outside.
function minimapPixelOf(layout, address, height) {
  const at = addressBigInt(address);
  if (
    !layout ||
    at === null ||
    !Number.isInteger(height) ||
    height <= 0 ||
    at < layout.start ||
    at > layout.end
  ) {
    return null;
  }
  const size = layout.end - layout.start;
  return Number(((at - layout.start) * BigInt(height) + size - 1n) / size);
}

// The rows to mark on a strip of `height` rows: `window` is the stretch of
// addresses in view (`from` up to, not including, `to`), `cursor` an
// address, `bookmarks` addresses. Each is a pixel row, or for the window
// `{ top, bottom }` (at least one row); what is outside the section has no
// mark, and a window is cut at the ends. Bookmarks that share a row are one
// mark, in order from the top.
function minimapMarks({ layout, height, window = null, cursor = null, bookmarks = [] }) {
  const none = { window: null, cursor: null, bookmarks: [] };
  if (!layout || !Number.isInteger(height) || height <= 0) {
    return none;
  }
  const size = layout.end - layout.start;
  const rowOf = (value) => {
    const at = addressBigInt(value);
    if (at === null || at < layout.start || at >= layout.end) {
      return null;
    }
    return Math.min(Number(((at - layout.start) * BigInt(height)) / size), height - 1);
  };
  let band = null;
  const from = addressBigInt(window?.from);
  const to = addressBigInt(window?.to);
  if (from !== null && to !== null && from < layout.end && (to > layout.start || from >= layout.start)) {
    const low = from > layout.start ? from : layout.start;
    const stop = to > from ? to : from;
    const high = stop < layout.end ? stop : layout.end;
    const top = Math.min(Number(((low - layout.start) * BigInt(height)) / size), height - 1);
    const bottom = Math.min(
      Math.max(minimapPixelOf(layout, high, height), top + 1),
      height,
    );
    band = { top, bottom };
  }
  const rows = new Set();
  for (const mark of Array.isArray(bookmarks) ? bookmarks : []) {
    const row = rowOf(mark);
    if (row !== null) {
      rows.add(row);
    }
  }
  return {
    window: band,
    cursor: rowOf(cursor),
    bookmarks: [...rows].sort((a, b) => a - b),
  };
}

// How a bucket is shaded: `kind` is "empty" with no byte covered by a
// function, "estimated" when half or more of the covered bytes rest on the
// next function start alone, else "known"; `known` and `estimated` are the
// parts of the bucket (0 to 1) covered by each sort, which together are the
// share a function covers. `span` is the width of the bucket in bytes.
function minimapShade(bucket, span) {
  const width = Number(span);
  const covered = bucket?.functionBytes ?? 0;
  if (!(covered > 0) || !(width > 0)) {
    return { kind: "empty", known: 0, estimated: 0 };
  }
  const guess = Math.min(Math.max(bucket.estimatedBytes ?? 0, 0), covered);
  const known = Math.min((covered - guess) / width, 1);
  const estimated = Math.min(guess / width, 1 - known);
  return { kind: guess * 2 >= covered ? "estimated" : "known", known, estimated };
}

function minimapPlural(count, one, many) {
  return `${count} ${count === 1 ? one : many}`;
}

// What a bucket holds, in words, for the tooltip and for a screen reader:
// where it is, then the numbers of the route. `index` counts from 0.
function minimapWords(name, layout, index, bucket) {
  const start = minimapBucketStart(layout, index);
  const end = minimapBucketEnd(layout, index);
  if (start === null || !bucket) {
    return "";
  }
  const span = Number(end - start);
  const where =
    `${name}, bucket ${index + 1} of ${layout.count}: 0x${start.toString(16)} up to ` +
    `0x${end.toString(16)}, ${minimapPlural(span, "byte", "bytes")}.`;
  const functions =
    bucket.functions === 0
      ? "No function starts here."
      : `${minimapPlural(bucket.functions, "function starts", "functions start")} here.`;
  let covered = "No byte is covered by a function.";
  if (bucket.functionBytes > 0) {
    const guess =
      bucket.estimatedBytes > 0
        ? `, ${bucket.estimatedBytes} of them estimated from the next function start`
        : "";
    covered = `Functions cover ${bucket.functionBytes} of ${minimapPlural(span, "byte", "bytes")}${guess}.`;
  }
  const targets =
    bucket.xrefTargets === 0
      ? "No reference target."
      : `${minimapPlural(bucket.xrefTargets, "reference target", "reference targets")}.`;
  const strings =
    bucket.strings === 0 ? "No string." : `${minimapPlural(bucket.strings, "string", "strings")}.`;
  return [where, functions, covered, targets, strings].join(" ");
}

// What a key does on the strip: `{ index, go }` for the bucket to be in
// focus next and whether to go there, or null for a key the strip does not
// take. `index` is the bucket now in focus, or null when none is yet.
function minimapKeyStep(key, index, count) {
  if (!Number.isInteger(count) || count <= 0) {
    return null;
  }
  const page = Math.max(1, Math.round(count / 10));
  const moves = {
    ArrowDown: 1,
    ArrowRight: 1,
    ArrowUp: -1,
    ArrowLeft: -1,
    PageDown: page,
    PageUp: -page,
  };
  const clamp = (value) => Math.min(Math.max(value, 0), count - 1);
  if (key === "Home") {
    return { index: 0, go: false };
  }
  if (key === "End") {
    return { index: count - 1, go: false };
  }
  if (key === "Enter") {
    return index === null ? null : { index: clamp(index), go: true };
  }
  if (!Object.hasOwn(moves, key)) {
    return null;
  }
  if (index === null) {
    return { index: moves[key] > 0 ? 0 : count - 1, go: false };
  }
  return { index: clamp(index + moves[key]), go: false };
}

// The rows of a list of `count` that show in `clip` (`{ top, bottom }`),
// as `{ first, last }`, or null. `rectOf(index)` is the row's rectangle;
// the rows run down the page, so two searches find the ends and only the
// rows they look at are measured.
function minimapVisibleRange(count, rectOf, clip) {
  if (!(count > 0) || !(clip.bottom > clip.top)) {
    return null;
  }
  let low = 0;
  let high = count;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rectOf(middle).bottom > clip.top) {
      high = middle;
    } else {
      low = middle + 1;
    }
  }
  const first = low;
  if (first >= count || rectOf(first).top >= clip.bottom) {
    return null;
  }
  high = count;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rectOf(middle).top < clip.bottom) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return { first, last: low - 1 };
}

function minimapCacheKey(project, section, count) {
  return JSON.stringify([project, section, count]);
}

// The last `limit` answers used, by key; the one used longest ago goes.
function createMinimapCache(limit) {
  const bound = Math.max(1, Math.floor(limit) || 1);
  const held = new Map();
  return {
    get size() {
      return held.size;
    },
    get(key) {
      if (!held.has(key)) {
        return undefined;
      }
      const value = held.get(key);
      held.delete(key);
      held.set(key, value);
      return value;
    },
    set(key, value) {
      held.delete(key);
      held.set(key, value);
      while (held.size > bound) {
        held.delete(held.keys().next().value);
      }
    },
    clear() {
      held.clear();
    },
  };
}

// The one request that counts: a new `begin()` aborts the one before, so
// an answer that comes late can tell that it is no longer wanted.
function createMinimapLatest() {
  let current = null;
  return {
    begin() {
      current?.controller.abort();
      const controller = new AbortController();
      current = { controller, signal: controller.signal };
      return current;
    },
    isCurrent(token) {
      return token !== null && token === current;
    },
    cancel() {
      current?.controller.abort();
      current = null;
    },
  };
}

// What one drag does to the history: the first place it lands on is a new
// entry (so that Back returns to where the drag began) and every later
// place takes that entry, so that the whole drag is one. `clock()` gives
// milliseconds; after `release()` the drag lives for a short while, for
// the answer still on its way, and then it is over.
function createDragHistory(clock) {
  let made = false;
  let until = Infinity;
  const expired = () => clock() > until;
  return {
    replacing: () => !expired() && made,
    // A step found its place in the listing and made the entry itself.
    made() {
      made = true;
    },
    // A place was landed on: true if it takes the entry the drag made.
    landed() {
      if (expired()) {
        return false;
      }
      const replace = made;
      made = true;
      return replace;
    },
    release() {
      until = clock() + MINIMAP_DRAG_GRACE_MS;
    },
    expired,
  };
}

// Passes the places of a drag on to `go`: the first at once, then at most
// one in each `gap` milliseconds (the latest one), and the last when the
// drag ends. The clock and the timers are given, for the tests.
function createDragStepper({ gap, now, schedule, cancel, go }) {
  let sentAt = null;
  let sent = null;
  let latest = null;
  let timer = null;
  const send = (address) => {
    sentAt = now();
    sent = address;
    go(address);
  };
  return {
    move(address) {
      latest = address;
      const wait = sentAt === null ? 0 : sentAt + gap - now();
      if (wait <= 0) {
        if (timer !== null) {
          cancel(timer);
          timer = null;
        }
        if (address !== sent) {
          send(address);
        }
      } else if (timer === null) {
        timer = schedule(() => {
          timer = null;
          if (latest !== sent) {
            send(latest);
          }
        }, wait);
      }
    },
    end() {
      if (timer !== null) {
        cancel(timer);
        timer = null;
      }
      if (latest !== null && latest !== sent) {
        send(latest);
      }
    },
  };
}

// The page's part: what the strip holds, and how it is drawn, kept up to
// date and driven by the pointer and the keys.

const MINIMAP_BODY_X = 7;

const minimap = {
  // The section asked about (null if none holds the selected row), the
  // bucket count last asked for, and the key of the last request, so
  // that the same one is not made twice.
  section: null,
  asked: null,
  // The strip's height when the count was last chosen. A resize changes
  // it only after it has settled.
  height: 0,
  answer: null,
  layout: null,
  message: "",
  held: createMinimapCache(MINIMAP_HELD),
  latest: createMinimapLatest(),
  // The sections of the project, for a row that the page's own list of
  // sections does not place: `{ project, list }`, the list null until read.
  ranges: null,
  pageSections: null,
  // The bucket in keyboard focus and the one under the pointer.
  probe: null,
  hover: null,
  drag: null,
  frame: 0,
  settle: 0,
  waiting: 0,
  // What the number layer was last drawn from; see `minimapDrawData`.
  drawn: null,
  hatch: null,
};

if (inPage) {
  Object.assign(elements, {
    minimap: document.getElementById("minimap"),
    minimapStrip: document.getElementById("minimap-strip"),
    minimapData: document.getElementById("minimap-data"),
    minimapMarks: document.getElementById("minimap-marks"),
    minimapTip: document.getElementById("minimap-tip"),
    minimapTipWords: document.getElementById("minimap-tip-words"),
    minimapShell: document.querySelector(".table-shell"),
  });
}

// True when the strip is to show: there is a project, its file is the one
// loaded, a row is selected and the reader has not hidden the strip.
function minimapWanted() {
  return (
    Boolean(state.view?.minimap) &&
    projectShown() &&
    Boolean(state.disasm?.instructions?.[state.selectedInstructionIndex])
  );
}

// The strip is drawn again soon, once for any number of calls before then.
function syncMinimap() {
  if (!inPage || minimap.frame !== 0) {
    return;
  }
  minimap.frame = window.requestAnimationFrame(minimapFrame);
}

// The file or the project of the page changed: nothing held is of the new
// one, and a request or a drag still going must not act on it.
function forgetMinimap() {
  if (!inPage) {
    return;
  }
  minimap.latest.cancel();
  minimap.held.clear();
  if (minimap.drag !== null) {
    minimap.drag.dead = true;
  }
  Object.assign(minimap, {
    section: null,
    asked: null,
    answer: null,
    layout: null,
    message: "",
    ranges: null,
    probe: null,
    hover: null,
    drag: null,
    drawn: null,
  });
  hideMinimapTip();
  syncMinimap();
}

// The key `m` or the command: shows or hides the strip, and remembers it.
function toggleMinimap() {
  if (!projectShown()) {
    setBanner(needsProject(commandContext()) ?? "", "info");
    return;
  }
  state.view = { ...state.view, minimap: !state.view.minimap };
  saveSettings(pageStorage("localStorage"), currentSettings());
  if (state.view.minimap && !minimapWanted()) {
    setBanner("The minimap shows once a row of the listing is selected.", "info");
  }
  syncMinimap();
}

// The visible window of the listing as `{ from, to }` addresses (`to` is
// past the last row in view), or null.
function minimapWindow() {
  const rows = elements.instructionRows.querySelectorAll("tr[data-index]");
  const instructions = state.disasm?.instructions;
  if (rows.length === 0 || !Array.isArray(instructions)) {
    return null;
  }
  const clip = { top: 0, bottom: window.innerHeight };
  const shell = elements.minimapShell.getBoundingClientRect();
  clip.top = Math.max(clip.top, shell.top);
  clip.bottom = Math.min(clip.bottom, shell.bottom);
  // The header of the table stays at the top and covers the rows under it.
  const head = elements.minimapShell.querySelector("thead");
  if (head) {
    clip.top = Math.max(clip.top, head.getBoundingClientRect().bottom);
  }
  const range = minimapVisibleRange(rows.length, (index) => rows[index].getBoundingClientRect(), clip);
  if (range === null) {
    return null;
  }
  const at = (row) => addressBigInt(formatAddress(instructions[Number(row.dataset.index)]?.address));
  const from = at(rows[range.first]);
  const last = at(rows[range.last]);
  return from === null || last === null ? null : { from, to: last + 1n };
}

// The sections of the loaded file as the page holds them (`state.sections`),
// as ranges for `minimapSectionAt`; made again only when the file changes.
function minimapPageSections() {
  if (minimap.pageSections?.source !== state.sections) {
    minimap.pageSections = {
      source: state.sections,
      list: state.sections.flatMap((section) => {
        const start = addressBigInt(formatAddress(section?.address));
        const size = addressBigInt(formatAddress(section?.size));
        return typeof section?.name === "string" && start !== null && size !== null
          ? [{ name: section.name, start, end: start + size }]
          : [];
      }),
    };
  }
  return minimap.pageSections.list;
}

// Reads the sections of the project once, for a row that the page's list
// of sections does not place, and draws again with them.
async function minimapLoadRanges(project) {
  const ranges = { project, list: null };
  minimap.ranges = ranges;
  let list = [];
  try {
    const response = await apiFetch(minimapUrl(project, null, null));
    if (response.ok) {
      list = minimapSections(await response.json());
    }
  } catch (error) {
    // The row then has no section.
  }
  if (minimap.ranges === ranges) {
    ranges.list = list;
    syncMinimap();
  }
}

// Where the strip is: at the right edge of the listing, as high as the
// window shows the listing, and as tall as the window allows. The page
// scrolls and the strip stays in view, so it is placed from the listing's
// rectangle each time (the listing's own frame cuts off a sticky strip).
function minimapPlace() {
  const strip = elements.minimapStrip;
  const pane = elements.listingPane.getBoundingClientRect();
  const shell = elements.minimapShell.getBoundingClientRect();
  // The pane moves two pixels for a moment after each decode (a pulse);
  // the strip stays where the pane rests.
  const lift = new DOMMatrix(window.getComputedStyle(elements.listingPane).transform).f;
  const height = strip.offsetHeight;
  const gap = 12;
  const rest = shell.top - lift;
  const top = Math.max(Math.min(Math.max(rest + 8, gap), pane.bottom - lift - gap - height), gap);
  const inView = pane.bottom > height / 2 && rest < window.innerHeight - 48;
  elements.minimap.style.left = `${Math.round(pane.right - strip.offsetWidth - 6)}px`;
  elements.minimap.style.top = `${Math.round(top)}px`;
  elements.minimap.style.visibility = inView ? "" : "hidden";
}

// Brings the strip up to date with the page: shown or hidden, the section
// of the selected row, the request for it, and the drawing.
function minimapFrame() {
  minimap.frame = 0;
  const wanted = minimapWanted();
  elements.minimap.hidden = !wanted;
  elements.body.dataset.minimap = wanted ? "on" : "off";
  if (!wanted) {
    minimap.latest.cancel();
    minimap.asked = null;
    minimap.height = 0;
    minimap.hover = null;
    minimap.probe = null;
    hideMinimapTip();
    if (elements.minimap.contains(document.activeElement)) {
      document.activeElement.blur();
    }
    return;
  }
  minimapPlace();
  const height = elements.minimapStrip.clientHeight;
  if (minimap.height === 0 && height > 0) {
    minimap.height = height;
  } else if (height !== minimap.height) {
    minimapSettleSoon();
  }

  // The section of the selected row: the page's own list of sections
  // names it, as it does for the inspector's header; where that has none
  // the project's list is asked.
  const project = state.project.id;
  const cursor = selectedRowAddress();
  let name = minimapSectionAt(minimapPageSections(), cursor);
  if (name === null) {
    if (minimap.ranges?.project !== project) {
      minimapLoadRanges(project);
    }
    name = minimapSectionAt(minimap.ranges?.list, cursor);
  }
  if (name !== minimap.section) {
    minimap.latest.cancel();
    Object.assign(minimap, {
      section: name,
      asked: null,
      answer: null,
      layout: null,
      probe: null,
      hover: null,
      message: name === null ? "No section holds the selected row." : "",
    });
    hideMinimapTip();
  }
  minimapAsk();
  minimapDraw();
}

// The strip changed size: the count of buckets is chosen again once the
// size has stopped changing for a moment.
function minimapSettleSoon() {
  window.clearTimeout(minimap.settle);
  minimap.settle = window.setTimeout(() => {
    minimap.settle = 0;
    const height = elements.minimapStrip.clientHeight;
    if (height > 0 && minimapWanted() && height !== minimap.height) {
      minimap.height = height;
      minimapAsk();
    }
    syncMinimap();
  }, MINIMAP_SETTLE_MS);
}

// Asks the route for the section in as many buckets as the strip has room
// for, unless that was asked already; an answer held is used at once.
function minimapAsk() {
  const name = minimap.section;
  const count = minimapBucketCount(minimap.height);
  if (name === null || count === null || !projectShown()) {
    return;
  }
  const project = state.project.id;
  const key = minimapCacheKey(project, name, count);
  if (key === minimap.asked) {
    return;
  }
  minimap.asked = key;
  window.clearTimeout(minimap.waiting);
  const held = minimap.held.get(key);
  if (held !== undefined) {
    minimapTake(held);
    return;
  }
  // A moment's wait, so that a cursor that crosses sections quickly asks
  // only for the one it stops in. A new key, a reset or a hidden strip
  // makes the request stale before it is made.
  minimap.waiting = window.setTimeout(() => {
    if (minimap.asked === key) {
      minimapRead(project, name, count, key);
    }
  }, MINIMAP_ASK_MS);
}

function minimapTake(answer) {
  minimap.answer = answer;
  minimap.layout = minimapLayout(answer);
  minimap.message = minimap.layout === null ? "The section has no bytes." : "";
  minimap.drawn = null;
  syncMinimap();
}

// One request. An answer that comes after a newer request or after the
// strip was reset is dropped.
async function minimapRead(project, name, count, key) {
  const token = minimap.latest.begin();
  let answer = null;
  let message = "The server could not be reached.";
  try {
    const response = await apiFetch(minimapUrl(project, name, count), { signal: token.signal });
    if (response.ok) {
      answer = minimapAnswer(await response.json());
      message = "The server did not answer with a map of the section.";
    } else {
      message = await refusal(response);
    }
  } catch (error) {
    // Aborted by a newer request, or the server did not answer.
  }
  if (!minimap.latest.isCurrent(token) || state.project?.id !== project) {
    return;
  }
  if (answer === null) {
    minimap.message = `The map could not be read. ${message}`;
    minimap.drawn = null;
    syncMinimap();
    return;
  }
  minimap.held.set(key, answer);
  minimapTake(answer);
}

// The theme's colours for the strip, from the custom properties that
// styles.css gives it.
function minimapColors() {
  const style = window.getComputedStyle(elements.minimap);
  const read = (name, fallback) => style.getPropertyValue(name).trim() || fallback;
  return {
    known: read("--minimap-known", "#82c3ff"),
    estimated: read("--minimap-estimated", "#82c3ff"),
    string: read("--minimap-string", "#8fdc8f"),
    target: read("--minimap-target", "#ffc44d"),
    track: read("--minimap-track", "#222222"),
    window: read("--minimap-window", "#f2f2f2"),
    cursor: read("--minimap-cursor", "#ffc44d"),
    bookmark: read("--minimap-bookmark", "#ff6b5c"),
    edge: read("--minimap-edge", "#181818"),
  };
}

// A canvas at the pixel size of the screen, cleared, drawn in CSS pixels.
function minimapFit(canvas) {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const ratio = window.devicePixelRatio || 1;
  const ctx = canvas.getContext("2d");
  if (!ctx || width === 0 || height === 0) {
    return null;
  }
  if (canvas.width !== Math.round(width * ratio) || canvas.height !== Math.round(height * ratio)) {
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
  }
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  return { ctx, width, height };
}

// Diagonal lines on a lighter ground: the fill of the bytes that are only
// estimated, which a shade of the same colour could not tell from the
// known ones.
function minimapHatch(ctx, color) {
  if (minimap.hatch?.color !== color) {
    const tile = document.createElement("canvas");
    tile.width = 6;
    tile.height = 6;
    const pen = tile.getContext("2d");
    pen.fillStyle = color;
    pen.globalAlpha = 0.28;
    pen.fillRect(0, 0, 6, 6);
    pen.globalAlpha = 1;
    pen.strokeStyle = color;
    pen.lineWidth = 1.2;
    pen.beginPath();
    pen.moveTo(-1, 7);
    pen.lineTo(7, -1);
    pen.moveTo(-1, 1);
    pen.lineTo(1, -1);
    pen.moveTo(5, 7);
    pen.lineTo(7, 5);
    pen.stroke();
    minimap.hatch = { color, pattern: ctx.createPattern(tile, "repeat") };
  }
  return minimap.hatch.pattern;
}

// The numbers of the route. The bar of a bucket is as wide as the share
// of the bucket that functions cover: solid where the bounds are known,
// hatched where they are estimated. Strings are ticks at the left edge and
// the reference targets ticks at the right edge, longer for more.
function minimapDrawData() {
  const frame = minimapFit(elements.minimapData);
  if (frame === null) {
    return;
  }
  const { ctx, width, height } = frame;
  const colors = minimapColors();
  const bodyWidth = width - 2 * MINIMAP_BODY_X;
  ctx.fillStyle = colors.track;
  ctx.fillRect(MINIMAP_BODY_X, 0, bodyWidth, height);
  const { layout, answer } = minimap;
  if (layout === null || answer === null) {
    return;
  }
  const most = (key) => Math.max(1, ...answer.buckets.map((bucket) => bucket[key]));
  const mostStrings = most("strings");
  const mostTargets = most("xrefTargets");
  const hatch = minimapHatch(ctx, colors.estimated);
  for (const bucket of answer.buckets) {
    const top = minimapPixelOf(layout, bucket.start, height);
    const bottom = minimapPixelOf(layout, bucket.end, height);
    if (top === null || bottom === null || bottom <= top) {
      continue;
    }
    // A thin line of the track's colour between buckets that are tall
    // enough to spare it.
    const high = bottom - top > 2 ? bottom - top - 1 : bottom - top;
    const shade = minimapShade(bucket, bucket.end - bucket.start);
    let x = MINIMAP_BODY_X;
    if (shade.known > 0) {
      const known = Math.max(1, Math.round(shade.known * bodyWidth));
      ctx.fillStyle = colors.known;
      ctx.fillRect(x, top, known, high);
      x += known;
    }
    if (shade.estimated > 0) {
      const guess = Math.min(
        Math.max(2, Math.round(shade.estimated * bodyWidth)),
        MINIMAP_BODY_X + bodyWidth - x,
      );
      if (guess > 0) {
        ctx.fillStyle = hatch;
        ctx.fillRect(x, top, guess, high);
      }
    }
    if (bucket.strings > 0) {
      ctx.fillStyle = colors.string;
      ctx.fillRect(0, top, 2 + Math.round((3 * bucket.strings) / mostStrings), high);
    }
    if (bucket.xrefTargets > 0) {
      const tick = 2 + Math.round((3 * bucket.xrefTargets) / mostTargets);
      ctx.fillStyle = colors.target;
      ctx.fillRect(width - tick, top, tick, high);
    }
  }
}

// The marks over the numbers; see `minimapMarks`. Each has a shape of its
// own: the window is a bracket at both edges around a faint band, the
// cursor a line with a triangle, a bookmark a dot, the bucket in focus or
// under the pointer a dashed box.
function minimapDrawMarks() {
  const frame = minimapFit(elements.minimapMarks);
  if (frame === null || minimap.layout === null) {
    return;
  }
  const { ctx, width, height } = frame;
  const colors = minimapColors();
  const { layout, answer } = minimap;
  const marks = minimapMarks({
    layout,
    height,
    window: minimapWindow(),
    cursor: selectedRowAddress(),
    bookmarks: state.bookmarks.map((mark) => mark.address),
  });
  if (marks.window !== null) {
    // A window of a few rows in a section of megabytes is a hair; the
    // bracket is drawn at least a little taller, around the same place.
    const middle = (marks.window.top + marks.window.bottom) / 2;
    const top = Math.max(0, Math.min(marks.window.top, Math.round(middle - 5)));
    const bottom = Math.min(height, Math.max(marks.window.bottom, Math.round(middle + 5)));
    ctx.globalAlpha = 0.16;
    ctx.fillStyle = colors.window;
    ctx.fillRect(0, top, width, bottom - top);
    ctx.globalAlpha = 1;
    ctx.fillRect(0, top, width, 1);
    ctx.fillRect(0, bottom - 1, width, 1);
    // The serifs of the bracket: both ends turn in towards the window.
    ctx.fillRect(0, top, 2, Math.min(5, bottom - top));
    ctx.fillRect(width - 2, top, 2, Math.min(5, bottom - top));
    ctx.fillRect(0, Math.max(top, bottom - 5), 2, Math.min(5, bottom - top));
    ctx.fillRect(width - 2, Math.max(top, bottom - 5), 2, Math.min(5, bottom - top));
  }
  for (const row of marks.bookmarks) {
    ctx.beginPath();
    // Kept whole at the ends of the strip.
    ctx.arc(width / 2, Math.min(Math.max(row + 0.5, 4), height - 4), 3.5, 0, Math.PI * 2);
    ctx.fillStyle = colors.bookmark;
    ctx.fill();
    ctx.lineWidth = 1.5;
    ctx.strokeStyle = colors.edge;
    ctx.stroke();
  }
  if (marks.cursor !== null) {
    const row = marks.cursor;
    ctx.fillStyle = colors.cursor;
    ctx.fillRect(0, row, width, 2);
    ctx.beginPath();
    ctx.moveTo(0, row - 4);
    ctx.lineTo(7, row + 1);
    ctx.lineTo(0, row + 6);
    ctx.closePath();
    ctx.fill();
  }
  const focused = minimap.hover ?? minimap.probe;
  if (focused !== null && answer !== null) {
    const top = minimapPixelOf(layout, minimapBucketStart(layout, focused), height);
    const bottom = minimapPixelOf(layout, minimapBucketEnd(layout, focused), height);
    if (top !== null && bottom !== null) {
      ctx.setLineDash([3, 2]);
      ctx.lineWidth = 1;
      ctx.strokeStyle = colors.window;
      ctx.strokeRect(0.5, top + 0.5, width - 1, Math.max(bottom - top, 4) - 1);
      ctx.setLineDash([]);
    }
  }
}

// The strip as the page and a reader that cannot see it know it: the
// section, the bucket in focus and its words.
function minimapDescribe() {
  const strip = elements.minimapStrip;
  const { layout, answer } = minimap;
  strip.setAttribute(
    "aria-label",
    minimap.section === null ? "Map of the section" : `Map of the section ${minimap.section}`,
  );
  if (layout === null || answer === null) {
    strip.setAttribute("aria-valuemax", "0");
    strip.setAttribute("aria-valuenow", "0");
    strip.setAttribute("aria-valuetext", minimap.message || "Reading the map of the section.");
    return;
  }
  const index =
    minimap.probe ?? minimapBucketOf(layout, selectedRowAddress()) ?? 0;
  strip.setAttribute("aria-valuemax", String(layout.count - 1));
  strip.setAttribute("aria-valuenow", String(index));
  strip.setAttribute(
    "aria-valuetext",
    minimapWords(answer.name, layout, index, answer.buckets[index]),
  );
}

function minimapDraw() {
  const height = elements.minimapStrip.clientHeight;
  const key = `${minimap.answer?.name}|${minimap.answer?.buckets.length}|${height}|${document.documentElement.dataset.theme}|${window.devicePixelRatio}|${elements.minimapData.clientWidth}`;
  if (minimap.drawn !== key || minimap.layout === null) {
    minimap.drawn = key;
    minimapDrawData();
  }
  minimapDrawMarks();
  minimapDescribe();
  // The words under the pointer or at the focus follow the answer.
  const shown = minimap.hover ?? minimap.probe;
  if (shown === null && !elements.minimapTip.hidden && !minimap.drag?.active) {
    hideMinimapTip();
  } else if (shown !== null) {
    showMinimapTip(shown);
  }
}

function hideMinimapTip() {
  if (elements.minimapTip) {
    elements.minimapTip.hidden = true;
  }
}

// The words for bucket `index` beside the strip, with the legend under
// them. Set as text.
function showMinimapTip(index) {
  const { layout, answer } = minimap;
  const tip = elements.minimapTip;
  const words =
    layout === null || answer === null
      ? minimap.message
      : minimapWords(answer.name, layout, index, answer.buckets[index]);
  if (words === "") {
    hideMinimapTip();
    return;
  }
  elements.minimapTipWords.textContent = words;
  tip.hidden = false;
  const height = elements.minimapStrip.clientHeight;
  const top =
    layout === null
      ? 0
      : minimapPixelOf(layout, minimapBucketStart(layout, index), height) ?? 0;
  // Beside the bucket, kept inside the window.
  const stripTop = elements.minimapMarks.getBoundingClientRect().top;
  const room = window.innerHeight - tip.offsetHeight - 8;
  const at = Math.min(Math.max(stripTop + top - tip.offsetHeight / 2, 8), Math.max(room, 8));
  tip.style.top = `${Math.round(at - elements.minimap.getBoundingClientRect().top)}px`;
}

// The bucket under a pointer event.
function minimapBucketAt(event) {
  // Rows count from the top of the canvases, inside the strip's border.
  const row = event.clientY - elements.minimapMarks.getBoundingClientRect().top;
  const address = minimapAddressAt(minimap.layout, row, elements.minimapMarks.clientHeight);
  return { address, bucket: address === null ? null : minimapBucketOf(minimap.layout, address) };
}

// The place the page goes to for the address `pointed` on the strip: a row
// of the listing or a function start inside its bucket, else an address the
// architecture can start an instruction at; see `minimapSnap`.
function minimapTarget(pointed) {
  const known = (state.disasm?.instructions ?? []).map((instruction) =>
    formatAddress(instruction?.address),
  );
  if (projectShown()) {
    for (const entry of state.functions) {
      known.push(entry.address);
    }
  }
  return minimapSnap({
    address: pointed,
    layout: minimap.layout,
    architecture: state.architecture,
    known,
  });
}

// A step of a drag, or a click: the first goes through the page's history
// like any jump (Back returns to where the reader was); the rest of the
// same drag take the entry that the first made.
function minimapGo(pointed, drag) {
  if (drag.dead || !projectShown()) {
    return;
  }
  minimap.probe = minimapBucketOf(minimap.layout, pointed);
  const address = minimapTarget(pointed);
  if (!drag.history.replacing()) {
    drag.awaiting = address;
    goWithHistory(address);
    if (selectedRowAddress() === address) {
      drag.awaiting = null;
      drag.history.made();
    }
    return;
  }
  const row = (state.disasm?.instructions ?? []).findIndex(
    (instruction) => normalAddress(formatAddress(instruction?.address)) === address,
  );
  if (row >= 0) {
    drag.awaiting = null;
    showAddress(address);
    places.visit(address, true);
  } else {
    drag.awaiting = address;
    jumpToAddress(address);
  }
}

// A decode landed on `address`: true if it is the place that a drag is
// waiting for and the drag has made its entry already, so that the place
// replaces the entry instead of adding one.
function minimapLanding(address) {
  const drag = minimap.drag;
  if (!inPage || drag === null) {
    return false;
  }
  if (drag.history.expired()) {
    minimap.drag = null;
    return false;
  }
  if (drag.awaiting !== address) {
    return false;
  }
  drag.awaiting = null;
  return drag.history.landed();
}

// The pointer is up (or Escape was pressed): the drag goes to where it is
// and is over. Its entry in the history stays open a moment for the answer
// still on its way.
function minimapEndDrag() {
  const drag = minimap?.drag;
  if (!drag || !drag.active) {
    return;
  }
  drag.active = false;
  drag.stepper.end();
  drag.history.release();
  try {
    elements.minimapStrip.releasePointerCapture(drag.pointer);
  } catch (error) {
    // The pointer is gone already.
  }
}

function installMinimapHandlers() {
  const strip = elements.minimapStrip;
  const follow = (event, drag) => {
    const { address, bucket } = minimapBucketAt(event);
    if (address === null) {
      return;
    }
    minimap.hover = bucket;
    if (drag) {
      drag.stepper.move(address);
    }
    syncMinimap();
  };
  strip.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || minimap.layout === null) {
      return;
    }
    event.preventDefault();
    strip.focus({ preventScroll: true });
    try {
      strip.setPointerCapture(event.pointerId);
    } catch (error) {
      // The drag still works while the pointer stays over the strip.
    }
    minimapEndDrag();
    const drag = {
      pointer: event.pointerId,
      active: true,
      dead: false,
      awaiting: null,
      history: createDragHistory(() => Date.now()),
      stepper: null,
    };
    drag.stepper = createDragStepper({
      gap: MINIMAP_DRAG_GAP_MS,
      now: () => Date.now(),
      schedule: (run, wait) => window.setTimeout(run, wait),
      cancel: (timer) => window.clearTimeout(timer),
      go: (address) => minimapGo(address, drag),
    });
    minimap.drag = drag;
    follow(event, drag);
  });
  strip.addEventListener("pointermove", (event) => {
    const drag = minimap.drag;
    follow(event, drag?.active && drag.pointer === event.pointerId ? drag : null);
  });
  for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) {
    strip.addEventListener(name, (event) => {
      if (minimap.drag?.pointer === event.pointerId) {
        minimapEndDrag();
      }
    });
  }
  strip.addEventListener("pointerleave", () => {
    if (!minimap.drag?.active) {
      minimap.hover = null;
      syncMinimap();
    }
  });
  strip.addEventListener("focus", () => {
    // Focus from the keyboard starts at the bucket of the cursor and shows
    // its words; focus from a click shows nothing until a key or the
    // pointer asks.
    if (minimap.layout !== null && minimap.probe === null && strip.matches(":focus-visible")) {
      minimap.probe = minimapBucketOf(minimap.layout, selectedRowAddress()) ?? 0;
    }
    syncMinimap();
  });
  strip.addEventListener("blur", () => {
    minimap.probe = null;
    hideMinimapTip();
    syncMinimap();
  });
  strip.addEventListener("keydown", (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    if (event.key === " ") {
      // Space is not a key of the strip, and never toggles the bookmark.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const layout = minimap.layout;
    const from = minimap.probe ?? (layout === null ? null : minimapBucketOf(layout, selectedRowAddress()));
    const step = layout === null ? null : minimapKeyStep(event.key, from, layout.count);
    if (step === null) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    minimap.probe = step.index;
    if (step.go && !event.repeat) {
      const address = minimapBucketStart(layout, step.index);
      goWithHistory(minimapTarget(`0x${address.toString(16)}`));
    }
    syncMinimap();
  });
  if (typeof ResizeObserver === "function") {
    new ResizeObserver(() => {
      syncMinimap();
      minimapSettleSoon();
    }).observe(strip);
  }
  document.addEventListener("scroll", syncMinimap, { capture: true, passive: true });
  window.addEventListener("resize", syncMinimap);
  // A change of theme draws the strip again in the new colours.
  new MutationObserver(syncMinimap).observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme"],
  });
}

// --- end of the minimap.

const places = inPage ? createNavigator(window, openLocation) : null;

if (inPage) {
  installEventHandlers();
  state.recentFiles = loadRecentFiles(pageStorage("localStorage"));
  renderRecentFiles();
  elements.dataEndian.addEventListener("click", () => {
    dataBox.little = !dataLittle();
    drawData();
  });
  applySettings(loadSettings(pageStorage("localStorage")));
  updateTargetControls();
  updateFileSummary();
  renderDisasm();
  renderInspector();
  syncWorkbenchState();
  restorePlace().catch(() => {
    // Stored state that cannot be used must not stop the page.
    forgetImage();
  });
}

// Pure helpers, for the tests in ui/test/. The page imports nothing from here.
export {
  stopReasonLabel,
  cstringPreview,
  dataBytes,
  dataEndianness,
  dataRequest,
  dataRows,
  formatFloat,
  pointerTarget,
  readFloat,
  readInteger,
  MINIMAP_MAX_BUCKETS,
  MINIMAP_PIXELS_PER_BUCKET,
  createDragHistory,
  createDragStepper,
  createMinimapCache,
  createMinimapLatest,
  minimapAddressAt,
  minimapAnswer,
  minimapBucketCount,
  minimapBucketEnd,
  minimapBucketOf,
  minimapBucketStart,
  minimapCacheKey,
  minimapKeyStep,
  minimapLayout,
  minimapMarks,
  minimapPixelOf,
  minimapSectionAt,
  minimapSections,
  minimapShade,
  minimapSnap,
  minimapUrl,
  minimapVisibleRange,
  minimapWords,
  GRAPH_BLOCK_LINES,
  GRAPH_MAX_BLOCKS,
  GRAPH_MAX_EDGES,
  GRAPH_ZOOM,
  graphBackEdges,
  graphBlockAt,
  graphBlockLabel,
  graphCenterOn,
  graphContent,
  graphFailure,
  graphFit,
  graphKeyAction,
  graphLayers,
  graphLayout,
  graphListRows,
  graphModel,
  graphNeighbor,
  graphPan,
  graphPlan,
  graphRequest,
  graphZoomAt,
  GRAPH_EDGE_STYLES,
  GRAPH_HARD_BLOCKS,
  GRAPH_HARD_EDGES,
  commandKeepsGraph,
  graphEdgeStyle,
  graphEscapeLayer,
  graphLegend,
  paletteRowKeepsGraph,
  paletteCleared,
  PALETTE_KINDS,
  PALETTE_LIMITS,
  PALETTE_NAME_LIMIT,
  commandAvailability,
  isPaletteKey,
  paletteRows,
  subsequenceMatch,
  SYMBOL_SEARCH_DELAY,
  SYMBOL_SEARCH_LIMIT,
  createSymbolSearch,
  matchParts,
  suggestStep,
  symbolCountText,
  symbolSearchAnswer,
  symbolSearchRequest,
  HEX_ROWS,
  gotoSymbolAddress,
  hexCovers,
  hexRequest,
  hexView,
  pseudocodeRow,
  pseudocodeTarget,
  pseudocodeView,
  parseGoto,
  ADDRESS_MODES,
  COPY_KINDS,
  LISTING_LIMIT,
  formatListing,
  exportIsCurrent,
  listingExtent,
  listingFileName,
  trimListing,
  DEFAULT_SETTINGS,
  FILTER_LIMIT,
  FONT_SIZES,
  PREVIEW_ROWS,
  RECENT_LIMIT,
  SHORTCUTS,
  addressBigInt,
  appearanceTokens,
  applyAppearance,
  createPreviewCache,
  displayAddress,
  filterInstructions,
  loadFilters,
  operandKey,
  opcodeText,
  previewLines,
  previewRequest,
  pseudocodeRequest,
  removeFilter,
  renderRenderedText,
  saveFilter,
  selectionAfterFilter,
  storeFilters,
  tokenizeRendered,
  bytesFromHexRows,
  targetKindAfterLoad,
  fileReplaced,
  RECENT_FILES_LIMIT,
  checkTypedPath,
  focusAfterForget,
  openFailureText,
  unusableAnswer,
  cleanTypedPath,
  forgetRecentFile,
  loadRecentFiles,
  openRequest,
  pathFileName,
  recordRecentFile,
  saveRecentFiles,
  sessionImage,
  expandHex,
  copyText,
  createNavigator,
  createRequestSlot,
  describeRequestFailure,
  escapeHtml,
  formatAddress,
  formatLocationHash,
  formatValue,
  installTokenRefresh,
  isKeyRepeatActivation,
  launchTag,
  loadRecent,
  loadSession,
  boundProject,
  noteIndex,
  whereAmI,
  whereText,
  functionStep,
  toggleBookmark,
  loadBookmarks,
  saveBookmarks,
  bookmarkText,
  spaceHeld,
  labelLines,
  noteRequest,
  noteTarget,
  functionList,
  xrefList,
  xrefPlace,
  xrefStep,
  escapeClosesReferences,
  SPACE_KEEPERS,
  CALLS_PAGE,
  callgraphPage,
  callgraphRequest,
  callName,
  callTreeKey,
  callTabKey,
  callActiveRow,
  callsSummary,
  callsText,
  createCallGraph,
  unresolvedText,
  STRINGS_HELD,
  STRINGS_PAGE,
  stringRowParts,
  stringsAnchor,
  stringsSelectionAfterDrop,
  STRING_CLASSES,
  filterStrings,
  stringDisplay,
  stringsHeld,
  FIND_BYTES_PAGE,
  FIND_BYTES_MAX,
  parseBytePattern,
  findBytesRequest,
  findBytesPage,
  findBytesStatus,
  findBytesAfterPage,
  findBytesAfterStop,
  findBytesWhere,
  FIND_INSTRUCTIONS_PAGE,
  FIND_INSTRUCTIONS_MAX_QUERY,
  FIND_INSTRUCTIONS_MAX_WILDCARDS,
  checkInstructionQuery,
  findInstructionsRequest,
  findInstructionsPage,
  findInstructionsStatus,
  findInstructionsWhere,
  findInstructionsStep,
  findInstructionsListKey,
  findInstructionsContinues,
  findInstructionsLine,
  findInstructionsAfterPage,
  findInstructionsAfterStop,
  findInstructionsProgress,
  findInstructionsSearching,
  findInstructionsProgressText,
  readFindInstructionsResponse,
  FIND_INSTRUCTIONS_MAX_CONTINUATIONS,
  FIND_INSTRUCTIONS_HINT,
  stringsPage,
  stringsRequest,
  stringsStatus,
  stringsStep,
  usedByText,
  FUNCTIONS_PAGE,
  FUNCTIONS_ROW_HEIGHT,
  createFunctionFetcher,
  createFunctionList,
  functionsKnownTotal,
  functionsNeedsAll,
  setTextIfChanged,
  functionRowParts,
  functionsCountText,
  IMPORTS_PAGE,
  exportOpenAction,
  exportRowParts,
  exportsCountText,
  exportsPage,
  exportsRequest,
  importOpenAction,
  IMPORTS_MODES,
  importsModeLabel,
  importRowParts,
  importsCountText,
  importsPage,
  importsRequest,
  ENTROPY_PACKED,
  entropyFraction,
  entropyLevel,
  entropyText,
  sectionFlags,
  sectionRangeText,
  sectionSizeText,
  sectionBackingText,
  callPathAnswer,
  callPathContinues,
  callPathElisionText,
  callPathRound,
  callPathVisibleSteps,
  callPathOriginText,
  callPathProgressText,
  callPathRequest,
  callPathSearching,
  callPathStatusText,
  callPathStepLabel,
  callPathTargetTyped,
  sectionsAnswer,
  sectionsRequest,
  sectionsStatusText,
  ANNOTATIONS_PAGE,
  annotationBody,
  annotationRowParts,
  annotationsCountText,
  annotationsExportName,
  annotationsHistory,
  annotationsHistoryPush,
  annotationsHistoryReset,
  annotationsHistoryUndo,
  annotationsJson,
  annotationsKeyAction,
  annotationsMarkdown,
  annotationRefusalFollowUp,
  annotationsRestoreFollowUp,
  annotationsNeedText,
  annotationsPage,
  annotationsRangeText,
  annotationsRequest,
  overviewAnswer,
  overviewFacts,
  overviewNeedsRender,
  overviewStatusText,
  overviewRequest,
  functionsPage,
  functionsRequest,
  functionsScrollFor,
  functionsWindow,
  projectSummary,
  placeAfterStart,
  loadSettings,
  parseLocationHash,
  pendingPlaceFor,
  readSessionToken,
  recordRecent,
  renderObjectBlock,
  renderShortcutOverlay,
  runClickAction,
  runControlState,
  saveRecent,
  saveSession,
  saveSettings,
  shortcutAction,
  shortcutKeys,
};

// The server names why a listing stopped with an identifier such as
// `InstructionLimitReached`; the header shows it as words.
function stopReasonLabel(reason) {
  const known = {
    InstructionLimitReached: "row limit reached",
    TargetRangeEnd: "end of range",
  };
  if (!reason) return "";
  if (known[reason]) return known[reason];
  return String(reason).replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();
}
