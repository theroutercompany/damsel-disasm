import Combine
import Foundation

public enum InstructionClipboardPayload: Sendable {
    case address
    case instruction
    case row
    case route
    case bytes
    case bytesAsCArray
}

@MainActor
public final class WorkbenchStore: ObservableObject {
    /// Which main surface is shown (plan feature 20b/c).
    public enum SurfaceMode: String, CaseIterable, Identifiable {
        case disassembly
        case pseudocode
        case graph
        case hex

        public var id: String { rawValue }

        public var title: String {
            switch self {
            case .disassembly: return "Disassembly"
            case .pseudocode: return "Pseudocode"
            case .graph: return "Graph"
            case .hex: return "Hex"
            }
        }
    }

    @Published public var surfaceMode: SurfaceMode = .disassembly
    @Published public private(set) var serverState: ServerState = .stopped
    @Published public private(set) var loadedImage: ImageUploadResponse?
    @Published public private(set) var selectedFileURL: URL?
    @Published public private(set) var disassembly: DisassemblyResponse? = nil {
        didSet {
            refreshFindMatches()
            scheduleFollowSelection()
            scheduleCallsSync()
            scheduleFunctionSummarySync()
            scheduleDataInspectorSync()
        }
    }
    @Published public private(set) var pseudocode: PseudocodeResponse?
    @Published public private(set) var cfg: CfgResponse?
    @Published public private(set) var hexData: HexResponse?
    @Published public var hexAddressText = ""
    @Published public var hexLengthText = "256"
    /// The addresses Show in Hex marks in the hex rows (MAC-F28).
    @Published public private(set) var hexHighlight: Range<UInt64>?
    @Published public private(set) var symbolSuggestions: [String] = []
    @Published public private(set) var isBusy = false
    @Published public private(set) var statusText = "Awaiting local binary"
    /// Progress of the running upload or decode, nil when idle (MAC-F23).
    @Published public private(set) var operationProgress: OperationProgress?
    @Published public private(set) var bannerMessage: String? {
        didSet {
            // The offer belongs to the message that was set with it.
            if bannerOffersReopen {
                bannerOffersReopen = false
            }
        }
    }
    /// True while the banner says that the file changed on disk and
    /// offers `reopenFile` (#519).
    @Published public private(set) var bannerOffersReopen = false

    @Published public var targetKind: TargetKind = .section {
        didSet {
            symbolSuggestionGeneration += 1
            if targetKind != .symbol {
                symbolSuggestions = []
            }
        }
    }
    @Published public var selectedSection: String = ""
    @Published public var symbolText: String = "" {
        didSet {
            if normalizedSymbolQuery.count < 2 {
                symbolSuggestions = []
            }
        }
    }
    @Published public var addressText: String = ""
    @Published public var fromText: String = ""
    @Published public var toText: String = ""
    @Published public var bytesText: String = ""
    /// The limit of the next decode. It shows the default limit of the
    /// preferences until the user changes it (MAC-F21).
    @Published public var limitText: String = String(PreferenceDefaults.decodeLimit) {
        didSet {
            // The same text again is not an edit.
            if !isApplyingDefaultLimit, limitText != oldValue {
                limitFollowsDefault = false
            }
        }
    }
    @Published public var includeAnnotations = true
    @Published public var includeValueFlow = false
    @Published public var includeAnalysis = false
    @Published public var instructionFilterText = "" {
        didSet {
            refreshFindMatches()
            reconcileSelectedInstructionWithFilter()
            if disassembly != nil {
                statusText = resultSubtitle
            }
        }
    }
    /// Filter hides the rows that do not match the text. Find keeps
    /// every row and marks the rows that match (MAC-F19).
    @Published public var instructionSearchMode: InstructionSearchMode = .filter {
        didSet {
            guard instructionSearchMode != oldValue else {
                return
            }
            defaults?.set(instructionSearchMode.rawValue, forKey: InstructionSearchMode.defaultsKey)
            refreshFindMatches()
            reconcileSelectedInstructionWithFilter()
            if disassembly != nil {
                statusText = resultSubtitle
            }
        }
    }
    /// Shows the pseudocode beside the listing on the Disassembly
    /// surface, with the selection linked both ways (MAC-F07).
    @Published public var showsPseudocodeBesideListing = false {
        didSet {
            guard showsPseudocodeBesideListing != oldValue else {
                return
            }
            defaults?.set(showsPseudocodeBesideListing, forKey: PseudocodeLink.splitDefaultsKey)
        }
    }
    /// Shows a label line above each instruction at the address of a
    /// symbol (MAC-F13). On until the user turns it off.
    @Published public var showsSymbolLabels = true {
        didSet {
            guard showsSymbolLabels != oldValue else {
                return
            }
            defaults?.set(showsSymbolLabels, forKey: ListingLayout.labelsDefaultsKey)
        }
    }
    /// The rows Find marks. Empty in Filter mode.
    @Published public private(set) var findMatches = FindMatches.empty
    /// The recent and the pinned queries of the search field (MAC-F20).
    @Published public private(set) var savedQueries = SavedQueries()
    /// The bookmarks of the loaded binary, in address order (MAC-F11).
    @Published public private(set) var bookmarks = BookmarkList()
    @Published public private(set) var selectedInstructionAddress: UInt64? {
        didSet {
            if selectedInstructionAddress != oldValue {
                scheduleFollowSelection()
                scheduleCallsSync()
                scheduleFunctionSummarySync()
                scheduleDataInspectorSync()
            }
        }
    }
    /// Counts the jumps that selected a row of the current listing. The
    /// table brings the selected row into view when this changes, also
    /// when the row was selected already (MAC-D11, MAC-D22).
    @Published public private(set) var selectionRevealRequest = 0
    @Published public private(set) var recentAddressRoutes: [UInt64] = []
    @Published public private(set) var backAddressRoutes: [UInt64] = []
    @Published public private(set) var forwardAddressRoutes: [UInt64] = []
    /// The analysed project that is open. Nil when a binary was opened
    /// on its own.
    @Published public private(set) var project: ProjectSession?
    /// The rows of the Functions list of the open project: the pages
    /// the server was asked for so far, in address order.
    @Published public private(set) var projectFunctions: [ProjectFunction] = [] {
        didSet {
            // The list can tell the function of the selection.
            scheduleCallsSync()
            scheduleFunctionSummarySync()
        }
    }
    /// True when the server may have more functions than the list shows.
    @Published public private(set) var projectFunctionsHaveMore = false
    /// The text of the filter field of the Functions list. The server
    /// applies it, see `ProjectFunctionList.query`.
    @Published public var functionFilterText = ""
    /// How far the first page of the Functions list is. The list says
    /// so while it has no rows.
    @Published public private(set) var projectFunctionsLoad: ProjectFunctionsLoad = .loaded
    // MARK: Strings navigator state (MAC-F27)
    /// The list at the bottom of the control pane: the functions or the
    /// strings of the open project.
    @Published public var projectNavigator: ProjectNavigator = .functions
    /// The rows of the Strings navigator: the pages the server was asked
    /// for so far, in address order.
    @Published public private(set) var projectStrings: [ProjectString] = []
    /// How many strings of the class the project has, on every page. Nil
    /// before the first answer.
    @Published public private(set) var projectStringsTotal: Int?
    /// The address to ask the next page after, nil on the last page.
    @Published public private(set) var projectStringsNext: UInt64?
    /// How far the Strings navigator is. A refusal keeps the rows that
    /// were loaded.
    @Published public private(set) var projectStringsLoad: ProjectStringsLoad = .idle
    /// The `after` of the page request that runs, nil while none runs.
    @Published public private(set) var loadingStringsPageAfter: UInt64?
    /// The text of the filter field of the Strings navigator. It narrows
    /// the loaded rows, the server is not asked.
    @Published public var stringFilterText = ""
    /// The class the server is asked for, nil for every class.
    @Published public private(set) var projectStringClass: String?
    /// The string that was gone to or listed the references of last.
    @Published public private(set) var selectedProjectStringAddress: UInt64?
    // MARK: Project search state (issue 489)
    /// The text of the field of the Search list. A pause after the last
    /// key, the server is asked for the text, see `ProjectSearchList`.
    @Published public var projectSearchText = "" {
        didSet {
            if projectSearchText != oldValue {
                scheduleProjectSearch()
            }
        }
    }
    /// The hits of the last answer, best first.
    @Published public private(set) var projectSearchHits: [ProjectSearchHit] = []
    /// How many names the last answer matched, nil before an answer.
    @Published public private(set) var projectSearchTotal: Int?
    /// True when the project has more names than one search reads.
    @Published public private(set) var projectSearchTruncated = false
    @Published public private(set) var projectSearchLoad: ProjectSearchLoad = .idle
    // MARK: Coverage navigator state (issue 531)
    /// The sections of the image with what the analysis recovered in each.
    @Published public private(set) var projectCoverageSections: [ProjectCoverageSection] = []
    /// How far the Coverage navigator is.
    @Published public private(set) var projectCoverageLoad: ProjectCoverageLoad = .idle
    /// The id of the section that shows its ranges, nil when none does.
    @Published public private(set) var expandedCoverageSectionID: String?
    /// The strip and the ranges of the opened section, nil until they
    /// come.
    @Published public private(set) var coverageDetail: ProjectCoverageDetail?
    /// How far the ranges of the opened section are.
    @Published public private(set) var coverageDetailLoad: ProjectCoverageLoad = .idle
    // MARK: Bytes navigator state (issue 537)
    /// The pattern the field of the Bytes navigator shows. The server is
    /// asked when the field is submitted, not when it changes.
    @Published public var findBytesPattern = ""
    /// The section the Bytes navigator searches, empty for every section.
    @Published public var findBytesSection = ""
    /// The answer of the last search, with the pages that Load More added.
    @Published public private(set) var findBytes = FindBytesState()
    // MARK: Imports navigator state (issue 542)
    /// The text of the filter field of the Imports navigator. A pause after
    /// the last key, the server is asked for the text, see `ImportsList`.
    @Published public var importsFilterText = "" {
        didSet {
            if importsFilterText != oldValue {
                scheduleImports()
            }
        }
    }
    /// The rows of the last answer, with the pages that Load More added.
    @Published public private(set) var importsState = ImportsState()
    // MARK: Sections navigator state (issue 553)
    /// The sections of the image and the summary of its file, as the
    /// server last answered.
    @Published public private(set) var sectionsState = SectionsState()
    // MARK: Calls panel state (issue 402)
    /// True while the Calls panel shows in the inspector.
    @Published public private(set) var showsCallsPanel = false
    /// The direction the panel shows.
    @Published public private(set) var callsDirection: CallDirection = .callers
    /// The start address of the function the lists belong to. Nil while
    /// the panel is closed or the selection is in no known function.
    @Published public private(set) var callsFunctionStart: UInt64?
    /// The functions that call the function.
    @Published public private(set) var callers = ProjectCalls()
    /// The functions the function calls.
    @Published public private(set) var callees = ProjectCalls()
    /// What the Function section of the inspector shows (issue 518): the
    /// summary of the function that holds the selected instruction.
    @Published public private(set) var functionSummary = ProjectFunctionSummaryState()
    /// What the Data section of the inspector shows (issue 543): the bytes
    /// at the selected address.
    @Published public private(set) var dataInspector = DataInspectorState()
    /// The byte order of the Data section. It stays while the selection
    /// moves and while another binary opens.
    @Published public var dataEndianness: DataEndianness = .little
    /// The renames and the comments of the open project, by the start
    /// address of their function (MAC-F14). They are read with the
    /// project and again after each edit.
    @Published public private(set) var projectAnnotations: [UInt64: ProjectFunctionNotes] = [:]
    /// What Undo took back since the last new edit, the newest last.
    /// Redo does the last one again.
    @Published public private(set) var annotationRedoStack: [ProjectAnnotationRedo] = []
    /// What the References panel shows: the references to one address
    /// of the open project (MAC-F10). Nil while the panel is closed.
    @Published public private(set) var references: ProjectReferences?
    /// The binaries and projects that were opened, the newest first, for
    /// Open Recent (MAC-F12).
    @Published public private(set) var recentItems = RecentItems()

    /// The server the client talks to. Another binding needs another
    /// server process, so this changes when a project is opened and
    /// when a binary is opened after a project.
    private var serverProcess: any DamselServerStarting
    /// The project directory the server was started with, nil for a
    /// server without a project.
    private var serverProjectDirectory: URL?
    private let makeServerProcess: () -> any DamselServerStarting
    private let makeClient: (URL) -> any WorkbenchAPIClient
    /// Counts the requests for the first page of the Functions list. An
    /// answer for an older request is dropped.
    private var projectFunctionsGeneration = 0
    /// True while a step to the next or the previous function waits for
    /// the server or for the jump it asked for (MAC-F30). A step asked
    /// for in that time is dropped.
    private var isSteppingFunction = false
    /// True while a step to the next or the previous unexplored range waits
    /// for the server or for the jump it asked for (issue 538). A step
    /// asked for in that time is dropped.
    private var isSteppingUnexploredRange = false
    /// The sheet of Export Function Listing, nil while none shows
    /// (issue 544).
    @Published public private(set) var listingExport: ListingExportState?
    /// The most instructions an export holds. A test sets a smaller bound.
    var listingExportLimit = ListingExport.instructionLimit
    /// Counts the exports asked for. An answer for an older one is
    /// dropped.
    private var listingExportRequestID = 0
    /// Counts the requests for a first page of strings, and the images
    /// and projects that were shown. An answer for an older count is
    /// dropped (MAC-F27).
    private var projectStringsRequestID = 0
    /// Counts the requests for the sections of the Coverage navigator, and
    /// the images and projects that were shown. An answer for an older
    /// count is dropped (issue 531).
    private var projectCoverageRequestID = 0
    /// The same for the ranges of one section.
    private var coverageDetailRequestID = 0
    /// Counts the searches and the pages of the Bytes navigator, and the
    /// images and projects that were shown. An answer for an older count is
    /// dropped (issue 537).
    private var findBytesRequestID = 0
    /// Counts the filters and the pages of the Imports navigator, and the
    /// images and projects that were shown. An answer for an older count is
    /// dropped (issue 542).
    private var importsRequestID = 0
    /// The pause and the request of the newest filter of the Imports
    /// navigator.
    private(set) var importsTask: Task<Void, Never>?
    /// Counts the requests of the Sections navigator, and the images and
    /// projects that were shown. An answer for an older count is dropped
    /// (issue 553).
    private var sectionsRequestID = 0
    /// Waits for the typing to rest before the filter is asked for. A test
    /// puts a wait in its place that it ends itself.
    var importsDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: ImportsList.delayNanoseconds)
    }
    /// Counts the texts of the Search list, and the images and projects
    /// that were shown. An answer for an older count is dropped
    /// (issue 489).
    private var projectSearchRequestID = 0
    /// The pause and the request of the newest text of the Search list.
    private(set) var projectSearchTask: Task<Void, Never>?
    /// Waits for the typing to rest before the text is asked for. A test
    /// puts a wait in its place that it ends itself.
    var projectSearchDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: ProjectSearchList.delayNanoseconds)
    }
    /// Counts the requests for the first page of each direction of the
    /// Calls panel, and the functions, images and projects that were
    /// shown. An answer for an older count is dropped (issue 402).
    private var callsRequestIDs: [CallDirection: Int] = [:]
    /// The selected instruction that the lists of the Calls panel were
    /// last checked for. Nil while no function is shown.
    private var callsSelectionAddress: UInt64?
    /// The check of the Calls panel against the selection, after the
    /// newest change of the selection.
    private(set) var callsSyncTask: Task<Void, Never>?
    /// Waits for the selection to rest before the scheduled check of the
    /// Calls panel. A test puts a wait in its place that it ends itself.
    var callsSyncDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: ProjectCallList.syncDelayNanoseconds)
    }
    /// Counts the requests for a summary, and the functions, images and
    /// projects that were shown. An answer for an older count is dropped
    /// (issue 518).
    private var functionSummaryRequestID = 0
    /// The selected instruction that the Function section was last
    /// checked for. Nil while no function is shown.
    private var functionSummarySelection: UInt64?
    /// The check of the Function section against the selection, after
    /// the newest change of the selection.
    private(set) var functionSummarySyncTask: Task<Void, Never>?
    /// Waits for the selection to rest before the scheduled check of the
    /// Function section. A test puts a wait in its place that it ends
    /// itself.
    var functionSummarySyncDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: FunctionSummaryList.syncDelayNanoseconds)
    }
    /// True while the Data section shows in the inspector. Nothing is asked
    /// for the section while it does not.
    public private(set) var dataInspectorVisible = false
    /// Counts the requests for the bytes of the Data section, and the
    /// images that were shown. An answer for an older count is dropped.
    private var dataInspectorRequestID = 0
    /// The check of the Data section against the selection, after the
    /// newest change of the selection.
    private(set) var dataInspectorSyncTask: Task<Void, Never>?
    /// Waits for the selection to rest before the scheduled check of the
    /// Data section. A test puts a wait in its place that it ends itself.
    var dataInspectorSyncDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: DataInspector.syncDelayNanoseconds)
    }
    /// Counts the project opens. A newer open ends an older one that
    /// still waits for its server.
    private var projectOpenID = 0
    /// The folder of the last project open, also of one that failed. Its
    /// path stays out of the diagnostics report.
    private var lastProjectDirectory: URL?
    /// Who the server writes annotations as. Edit Comment takes the
    /// place of the comments of this actor only, because the server
    /// removes no annotation of another actor. Each answer of the server
    /// to an edit says who it wrote as.
    private var annotationActor: String
    /// Counts the images and projects that were shown. The answer to an
    /// annotation request of an earlier one is dropped.
    private var annotationEpoch = 0
    /// Counts the renames that reached the rows of the Functions list. A
    /// list request that ran across a rename is asked again, because its
    /// answer can hold the name from before.
    private var functionNameEditCount = 0
    /// Counts the reads of the annotations, so an older answer is dropped.
    private var annotationReadID = 0
    /// The annotation edit that was asked for last. The next edit waits
    /// for it, so the edits reach the server one at a time, in the order
    /// they were asked for.
    private var annotationEditTail: Task<Bool, Never>?
    /// The last edit, when it was a comment edit that replaced or
    /// removed comments. An Undo right after it puts those comments
    /// back, which the undo of the server does not do. Any other edit
    /// that changes the annotations, that Undo, and another image or
    /// project end it.
    private var lastCommentEdit: CommentEdit?
    /// Counts the requests for the References panel, and the images and
    /// projects that were shown. An answer for an older count is dropped.
    private var referencesRequestID = 0
    /// The name filter of the request that the rows of the Functions
    /// list came from, nil without one. With a name filter the list
    /// leaves functions out between its rows, and then it does not tell
    /// which function holds an address.
    private var listedFunctionsNameFilter: String?
    /// The first page the Functions list was last asked for, nil before
    /// the list of the project was asked for.
    private var askedFunctionsQuery: ProjectFunctionsQuery?
    private var client: (any WorkbenchAPIClient)?
    private var bootstrapTask: Task<URL, Error>?
    /// The server exited while `bootstrap` was still finishing its start.
    private var serverExitedDuringBootstrap = false
    private var loadRequestID = 0
    private var disassemblyRequestID = 0
    /// The newest decode while it runs, from its first line to its return.
    /// Other busy work (upload, pseudocode, graph, hex) does not set it.
    private var runningDecodeID: Int?
    private var symbolSuggestionGeneration = 0
    /// Each running operation holds an ID in `busyOperations` until it ends,
    /// so one operation cannot clear another's busy state.
    private var nextOperationID = 0
    private var busyOperations: Set<Int> = []
    /// Cancels the request of each running operation, keyed by the
    /// operation's busy id (MAC-D04).
    private var requestCancellers: [Int: @Sendable () -> Void] = [:]
    /// The operation `operationProgress` describes.
    private var progressOperationID: Int?
    /// The newest request per surface; an older surface result is dropped.
    private var latestSurfaceRequests: [SurfaceMode: Int] = [:]
    /// The target of the listing the pseudocode was decompiled for. Nil
    /// when the pseudocode was decompiled for something else than the
    /// listing that was on screen. The split shows pseudocode only
    /// beside its own listing (MAC-F07).
    private var pseudocodeListingTarget: String?
    /// The function the pseudocode and the graph on screen were asked
    /// for, and the place of the bytes the Hex surface shows, as their
    /// requests had them. The session keeps what is shown (MAC-F12).
    private var shownSurfaceTargets: [SurfaceMode: DisasmTarget] = [:]
    /// The start address of the function the pseudocode and the graph on
    /// screen were asked for, when a follow reload asked for them
    /// (MAC-F08). Two functions can have one name, and the start tells
    /// them apart. Nil for a surface that was asked for by its target
    /// alone. The session keeps it with the target, and a restored
    /// surface is asked for with it again (MAC-F12).
    private var shownFunctionStarts: [SurfaceMode: UInt64] = [:]
    private var shownHexPlace: (address: String?, length: Int)?
    private var lastDisassemblyRequest: DisasmAPIRequest?
    private var activeAddressRoute: UInt64?
    /// The controls a running jump replaced, keyed by the jump's
    /// disassembly request id. Cancel puts them back (MAC-D26).
    private var pendingJump: (requestID: Int, controls: JumpControls)?
    private let validatesLocalFiles: Bool
    private let recordRecentDocument: (URL) -> Void
    /// Where the search mode, the saved queries and the view choices
    /// are kept. Nil keeps them in memory only.
    private let defaults: UserDefaults?
    /// The preferences of the Settings window (MAC-F21). A change of a
    /// preference is announced as a change of this store, so a view that
    /// observes the store follows it.
    public let preferences: PreferenceStore
    /// The shortcuts of the commands (MAC-F22). A change is announced as
    /// a change of this store.
    public let keymap: KeymapStore
    private var preferenceObservations: Set<AnyCancellable> = []
    /// True while the limit field shows the default limit. An edit of
    /// the field ends it. A new binary starts it again.
    private var limitFollowsDefault = true
    private var isApplyingDefaultLimit = false
    /// The previews of jump targets for the Inspector (MAC-F17), and the
    /// client that fetches them. `TargetPreview.swift` holds the logic.
    let targetPreviews = TargetPreviewCache()
    var targetPreviewClient: (any WorkbenchAPIClient)? { client }
    /// The file that keeps the bookmarks of each binary. Nil keeps them
    /// in memory only.
    private let bookmarkStore: BookmarkStore?
    /// The loaded binary in the bookmark file. Nil when the binary could
    /// not be read, so its bookmarks stay in memory.
    private var bookmarkFileKey: BookmarkFileKey?
    /// Where the launch is with the last session (MAC-F12).
    private var sessionTracking = SessionTracking.waiting
    /// Stores the session a moment after each change, once the launch
    /// decided about the last session.
    private var sessionObservation: AnyCancellable?
    /// The binary or the project folder of the session that was read at
    /// launch, also when it was gone. Its path stays out of the
    /// diagnostics report.
    private var storedSessionLocation: URL?
    /// The load and decode counts, the selected row and what the user
    /// can change right after the first listing of the newest open came
    /// on screen. The restore of the last session goes on only while
    /// they are unchanged, so Cancel or a click while the open still
    /// reads the project ends it.
    private var firstListingMark: ListingMark?
    /// Counts the rows selected, by a click, a key or a jump inside the
    /// listing. The restore of the last session ends after one.
    private var selectionActions = 0

    public init(
        serverProcess: DamselServerProcess = DamselServerProcess(),
        recordRecentDocument: @escaping (URL) -> Void = { _ in },
        defaults: UserDefaults = .standard,
        bookmarkStore: BookmarkStore? = BookmarkStore.standard
    ) {
        self.serverProcess = serverProcess
        makeServerProcess = { DamselServerProcess() }
        makeClient = { DamselAPIClient(baseURL: $0) }
        validatesLocalFiles = true
        self.recordRecentDocument = recordRecentDocument
        self.defaults = defaults
        preferences = PreferenceStore(defaults: defaults)
        keymap = KeymapStore(defaults: defaults)
        self.bookmarkStore = bookmarkStore
        annotationActor = ProjectNotes.serverActor(in: ProcessInfo.processInfo.environment)
        instructionSearchMode = Self.storedSearchMode(in: defaults)
        savedQueries = SavedQueries(defaults: defaults)
        recentItems = RecentItems(defaults: defaults)
        showsPseudocodeBesideListing = defaults.bool(forKey: PseudocodeLink.splitDefaultsKey)
        showsSymbolLabels = Self.storedShowsSymbolLabels(in: defaults)
        observePreferences()
    }

    init(
        serverProcess: any DamselServerStarting = DamselServerProcess(),
        client: (any WorkbenchAPIClient)?,
        loadedImage: ImageUploadResponse? = nil,
        validatesLocalFiles: Bool = false,
        recordRecentDocument: @escaping (URL) -> Void = { _ in },
        defaults: UserDefaults? = nil,
        bookmarkStore: BookmarkStore? = nil,
        makeServerProcess: @escaping () -> any DamselServerStarting = { DamselServerProcess() },
        makeClient: @escaping (URL) -> any WorkbenchAPIClient = { DamselAPIClient(baseURL: $0) },
        annotationActor: String = ProjectNotes.defaultActor
    ) {
        self.serverProcess = serverProcess
        self.makeServerProcess = makeServerProcess
        self.makeClient = makeClient
        self.client = client
        self.loadedImage = loadedImage
        self.validatesLocalFiles = validatesLocalFiles
        self.recordRecentDocument = recordRecentDocument
        self.defaults = defaults
        preferences = PreferenceStore(defaults: defaults)
        keymap = KeymapStore(defaults: defaults)
        self.bookmarkStore = bookmarkStore
        self.annotationActor = annotationActor
        selectedSection = loadedImage?.defaultSection ?? loadedImage?.sections.first?.name ?? ""
        if let defaults {
            instructionSearchMode = Self.storedSearchMode(in: defaults)
            savedQueries = SavedQueries(defaults: defaults)
            recentItems = RecentItems(defaults: defaults)
            showsPseudocodeBesideListing = defaults.bool(forKey: PseudocodeLink.splitDefaultsKey)
            showsSymbolLabels = Self.storedShowsSymbolLabels(in: defaults)
        }
        observePreferences()
    }

    /// Follows the preferences (MAC-F21): announces each change, puts
    /// the default limit in a limit field the user has not edited, and
    /// starts or ends the wait of Follow the Selection when that setting
    /// changes.
    private func observePreferences() {
        preferences.objectWillChange
            .sink { [weak self] _ in
                self?.objectWillChange.send()
            }
            .store(in: &preferenceObservations)
        keymap.objectWillChange
            .sink { [weak self] _ in
                self?.objectWillChange.send()
            }
            .store(in: &preferenceObservations)
        // The publisher sends the stored limit at once, then each new one.
        preferences.$defaultDecodeLimit
            .sink { [weak self] limit in
                guard let self else {
                    return
                }
                // A preference changes on the main actor.
                MainActor.assumeIsolated {
                    self.applyDefaultLimit(limit)
                }
            }
            .store(in: &preferenceObservations)
        // Follow the Selection can change in the Settings window, which
        // knows the preferences only (MAC-F08). The first value is the
        // stored one, which is no change.
        preferences.$followsSelection
            .dropFirst()
            .sink { [weak self] follows in
                guard let self else {
                    return
                }
                MainActor.assumeIsolated {
                    self.scheduleFollowSelection(follows: follows)
                }
            }
            .store(in: &preferenceObservations)
    }

    /// Shows the default limit in the limit field. Text the user typed
    /// stays, and so does a limit that Bytes removed.
    private func applyDefaultLimit(_ limit: Int) {
        guard limitFollowsDefault else {
            return
        }
        let text = String(limit)
        guard limitText != text else {
            return
        }
        isApplyingDefaultLimit = true
        limitText = text
        isApplyingDefaultLimit = false
    }

    private static func storedSearchMode(in defaults: UserDefaults) -> InstructionSearchMode {
        defaults.string(forKey: InstructionSearchMode.defaultsKey)
            .flatMap(InstructionSearchMode.init(rawValue:)) ?? .filter
    }

    /// The stored choice to show the label lines. They show when
    /// nothing is stored and when the stored value is not a flag.
    private static func storedShowsSymbolLabels(in defaults: UserDefaults) -> Bool {
        (defaults.object(forKey: ListingLayout.labelsDefaultsKey) as? Bool) ?? true
    }

    deinit {
        serverProcess.stop()
    }

    public var selectedInstruction: InstructionRow? {
        guard let instructions = disassembly?.instructions, !instructions.isEmpty else {
            return nil
        }
        if let selectedInstructionAddress,
           let selected = instructions.first(where: { $0.address == selectedInstructionAddress }) {
            return selected
        }
        if !activeFilterQuery.isEmpty {
            return nil
        }
        return instructions.first
    }

    public var selectedRoute: WorkbenchRoute? {
        guard let instruction = selectedInstruction else {
            return nil
        }
        return route(for: instruction)
    }

    public var selectedRouteLabel: String? {
        selectedRoute?.displayLabel
    }

    public var selectedRouteClipboardText: String? {
        selectedRoute?.rawValue
    }

    public var recentRoutes: [WorkbenchRoute] {
        recentAddressRoutes.map(route(for:))
    }

    public var resultTitle: String {
        disassembly?.target ?? "No target"
    }

    public var resultSubtitle: String {
        guard let disassembly else {
            return "Load a Mach-O, ELF or dyld-cache projected image to begin."
        }

        let analysisText = disassembly.analysis.map { analysis in
            analysisSubtitle(analysis)
        } ?? ""
        let freshnessText = disassemblyNeedsRefresh ? " · Needs refresh" : ""

        let filterText = activeFilterQuery
        let rowText = filterText.isEmpty
            ? "\(disassembly.instructionCount) rows"
            : "\(visibleInstructions.count) of \(disassembly.instructionCount) rows"
        return "\(rowText) · \(DamselFormat.stopReason(disassembly.stopReason))\(analysisText)\(freshnessText)"
    }

    private func analysisSubtitle(_ analysis: AnalysisPayload) -> String {
        let summary = analysis.summary
        let facts: [(Int, String, String)] = [
            (summary.basicBlockCount ?? analysis.basicBlocks.count, "block", "blocks"),
            (summary.edgeCount ?? analysis.edges.count, "edge", "edges"),
            (summary.directCallCount ?? analysis.directCalls.count, "call", "calls"),
            (summary.branchCount ?? analysis.branchTargets.count, "branch", "branches"),
            (summary.dataReferenceCount ?? analysis.dataReferences.count, "data ref", "data refs"),
            (analysis.indirectControls.count, "indirect", "indirect"),
            (summary.importCount ?? analysis.imports.count, "import", "imports"),
            (summary.cacheLinkCount ?? analysis.cacheLinks.count, "cache link", "cache links"),
            (analysis.objcReferences.count, "ObjC", "ObjC"),
            (summary.jumpTableCount ?? analysis.jumpTables.count, "jump table", "jump tables"),
            (summary.recoveredValueCount ?? analysis.recoveredValues.count, "recovered", "recovered"),
        ]

        let text = facts
            .filter { count, _, _ in count > 0 }
            .map { count, singular, plural in
                "\(count) \(count == 1 ? singular : plural)"
            }
            .joined(separator: " · ")

        return text.isEmpty ? "" : " · \(text)"
    }

    public var toolbarStatusText: String {
        guard let disassembly else {
            switch serverState {
            case .stopped:
                return "Idle"
            case .starting:
                return "Starting"
            case .ready:
                return loadedImage == nil ? "Ready" : "Loaded"
            case .failed:
                return "Error"
            }
        }

        let filterText = activeFilterQuery
        let rowText = filterText.isEmpty
            ? "\(disassembly.instructionCount) rows"
            : "\(visibleInstructions.count)/\(disassembly.instructionCount) rows"
        return disassemblyNeedsRefresh ? "\(rowText) *" : rowText
    }

    public var toolbarStatusDetail: String {
        if isBusy || bannerMessage != nil {
            return statusText
        }
        if disassembly != nil {
            return resultSubtitle
        }
        return statusText
    }

    public var diagnosticsReport: String {
        var lines = [
            "Damsel Workbench Diagnostics",
            "",
            "Server: \(diagnosticText(serverState.displayText))",
            "Busy: \(isBusy ? "yes" : "no")",
            "Status: \(diagnosticText(statusText))"
        ]

        if let bannerMessage {
            lines.append("Banner: \(diagnosticText(bannerMessage))")
        }

        if let loadedImage {
            lines.append("Binary: \(diagnosticText(loadedImage.fileName))")
            lines.append("Binary path: \(selectedFileURL == nil ? "none" : "omitted")")
            lines.append("Architecture: \(diagnosticText(loadedImage.architecture))")
            lines.append("Entry point: \(DamselFormat.address(loadedImage.entryPoint))")
            lines.append("Sections: \(loadedImage.sections.count)")
            lines.append("Selected section: \(diagnosticValue(selectedSection))")
        } else {
            lines.append("Binary: none")
        }

        lines.append("Target: \(diagnosticsTargetSummary)")
        lines.append("Range: \(diagnosticsRangeSummary)")
        lines.append(
            "Options: annotations=\(diagnosticFlag(includeAnnotations)), " +
                "recovered_values=\(diagnosticFlag(includeValueFlow)), " +
                "summary_graph=\(diagnosticFlag(includeAnalysis))"
        )
        lines.append("Validation: \(diagnosticText(decodeValidationMessage ?? "ok"))")

        if let disassembly {
            lines.append("Disassembly: \(diagnosticText(disassembly.target))")
            lines.append("Instructions: \(disassembly.instructionCount)")
            lines.append("Visible instructions: \(visibleInstructions.count)")
            lines.append("Stop reason: \(diagnosticText(DamselFormat.stopReason(disassembly.stopReason)))")
            lines.append("Start address: \(DamselFormat.address(disassembly.startAddress))")
            lines.append("End address: \(DamselFormat.address(disassembly.endAddress ?? disassembly.windowEnd))")
            lines.append("Needs refresh: \(diagnosticFlag(disassemblyNeedsRefresh))")
            lines.append("Filter: \(diagnosticValue(instructionFilterText))")
            lines.append("Search mode: \(instructionSearchMode.rawValue)")
            lines.append("Selected instruction: \(DamselFormat.address(selectedInstructionAddress))")
            lines.append("Recent address routes: \(recentAddressRoutes.count)")
            lines.append("Back address routes: \(backAddressRoutes.count)")
            lines.append("Forward address routes: \(forwardAddressRoutes.count)")
            if let analysis = disassembly.analysis {
                lines.append("Analysis facts: \(diagnosticsAnalysisSummary(analysis))")
            }
        } else {
            lines.append("Disassembly: none")
        }

        return lines.joined(separator: "\n")
    }

    public var visibleInstructions: [InstructionRow] {
        guard let instructions = disassembly?.instructions else {
            return []
        }

        let filterText = activeFilterQuery
        guard !filterText.isEmpty else {
            return instructions
        }

        return instructions.filter { InstructionFilter.matches($0, query: filterText) }
    }

    public var canRunDisassembly: Bool {
        loadedImage != nil && !isBusy && decodeValidationMessage == nil
    }

    public var canUseDisassemblyAction: Bool {
        canRunDisassembly || canCancelOperation
    }

    public var canCancelOperation: Bool {
        isBusy
    }

    public var canNavigateBack: Bool {
        !isBusy && !backAddressRoutes.isEmpty
    }

    public var canNavigateForward: Bool {
        !isBusy && !forwardAddressRoutes.isEmpty
    }

    public var disassemblyActionTitle: String {
        if canCancelOperation {
            return "Cancel"
        }
        return disassemblyNeedsRefresh ? "Update Disassembly" : "Disassemble"
    }

    public var disassemblyActionSystemImage: String {
        if canCancelOperation {
            return "xmark.circle"
        }
        return disassemblyNeedsRefresh ? "arrow.clockwise" : "play.fill"
    }

    public var disassemblyActionHelp: String {
        if isBusy {
            return "Cancel the current Damsel operation."
        }
        guard loadedImage != nil else {
            return "Load a Mach-O or ELF binary before disassembling."
        }
        if let decodeValidationMessage {
            return decodeValidationMessage
        }
        return disassemblyNeedsRefresh
            ? "Refresh disassembly to apply the current controls."
            : "Run disassembly for the selected target."
    }

    public func cancelCurrentOperation() {
        guard isBusy else {
            return
        }
        // A cancelled jump leaves the old listing on screen, so the
        // controls go back to the ones that produced it.
        if let pendingJump, pendingJump.requestID == disassemblyRequestID {
            restoreJumpControls(pendingJump.controls)
        }
        pendingJump = nil
        loadRequestID += 1
        disassemblyRequestID += 1
        latestSurfaceRequests.removeAll()
        // Cancelling the task cancels its URL session request, so the
        // connection closes instead of the result only being dropped.
        let cancellers = Array(requestCancellers.values)
        requestCancellers.removeAll()
        cancellers.forEach { $0() }
        busyOperations.removeAll()
        endFollowSelection()
        isBusy = false
        operationProgress = nil
        progressOperationID = nil
        statusText = "Canceled"
    }

    /// Runs one request in a task that `cancelCurrentOperation` can
    /// cancel. Cancelling the caller's task cancels the request too.
    private func cancellableRequest<T: Sendable>(
        _ operationID: Int,
        _ work: @escaping @MainActor () async throws -> T
    ) async throws -> T {
        let task = Task { @MainActor in
            try await work()
        }
        requestCancellers[operationID] = { task.cancel() }
        defer { requestCancellers[operationID] = nil }
        return try await withTaskCancellationHandler {
            try await task.value
        } onCancel: {
            task.cancel()
        }
    }

    private func beginProgress(_ title: String, operationID: Int) {
        operationProgress = OperationProgress(title: title, startedAt: Date())
        progressOperationID = operationID
    }

    /// Applies one upload progress report. Reports arrive through separate
    /// main-actor hops, so they can be late or out of order: a report for
    /// another operation, or one that does not move forward, is dropped.
    /// Small steps are dropped too, so a large upload does not publish
    /// thousands of changes.
    private func noteUploadProgress(operationID: Int, sent: Int64, total: Int64) {
        guard progressOperationID == operationID, total > 0, var progress = operationProgress else {
            return
        }
        let previous = progress.bytesSent ?? -1
        let step = max(1, total / 200)
        guard sent > previous, sent >= total || sent - max(previous, 0) >= step || previous < 0 else {
            return
        }
        progress.bytesSent = sent
        progress.totalBytes = total
        operationProgress = progress
    }

    private func beginBusy() -> Int {
        nextOperationID += 1
        busyOperations.insert(nextOperationID)
        isBusy = true
        return nextOperationID
    }

    private func endBusy(_ operationID: Int) {
        busyOperations.remove(operationID)
        isBusy = !busyOperations.isEmpty
        if !isBusy || progressOperationID == operationID {
            operationProgress = nil
            progressOperationID = nil
        }
    }

    public var canCopySelectedInstruction: Bool {
        selectedInstruction != nil
    }

    public func commandAvailability(for commandID: DamselCommandID) -> DamselCommandAvailability {
        switch commandID {
        case .openBinary, .openProject, .showCommandPalette, .copyDiagnostics:
            return .enabled
        case .revealBinary, .copyBinaryPath:
            guard selectedFileURL != nil else {
                return .disabled("Load a local binary first.")
            }
            return .enabled
        case .reloadFile:
            guard selectedFileURL != nil else {
                return .disabled("Load a local binary first.")
            }
            guard !isBusy else {
                return .disabled("Wait for the current Damsel operation to finish.")
            }
            return .enabled
        case .runDisassembly, .refreshDisassembly:
            guard loadedImage != nil else {
                return .disabled("Load a Mach-O or ELF binary before disassembling.")
            }
            guard !isBusy else {
                return .disabled("Wait for the current Damsel operation to finish.")
            }
            if let decodeValidationMessage {
                return .disabled(decodeValidationMessage)
            }
            return .enabled
        case .cancelAnalysis:
            return canCancelOperation
                ? .enabled
                : .disabled("No Damsel operation is running.")
        case .navigateBack:
            guard !isBusy else {
                return .disabled("Wait for the current Damsel operation to finish.")
            }
            guard !backAddressRoutes.isEmpty else {
                return .disabled("No previous address route.")
            }
            return .enabled
        case .navigateForward:
            guard !isBusy else {
                return .disabled("Wait for the current Damsel operation to finish.")
            }
            guard !forwardAddressRoutes.isEmpty else {
                return .disabled("No forward address route.")
            }
            return .enabled
        case .focusInstructionFilter:
            guard disassembly?.instructions.isEmpty == false else {
                return .disabled("Run disassembly before searching instructions.")
            }
            return .enabled
        case .clearInstructionFilter:
            guard !instructionFilterText.isEmpty else {
                return .disabled("No instruction filter is active.")
            }
            return .enabled
        case .findNext, .findPrevious:
            guard disassembly?.instructions.isEmpty == false else {
                return .disabled("Run disassembly before searching instructions.")
            }
            guard instructionSearchMode == .find else {
                return .disabled("Switch the instruction search to Find first.")
            }
            guard !normalizedInstructionFilter.isEmpty else {
                return .disabled("Type a search in the Find field first.")
            }
            guard !findMatches.isEmpty else {
                return .disabled("No instruction matches the search.")
            }
            return .enabled
        case .copySelectedAddress, .copySelectedInstruction, .copySelectedRow, .copySelectedRoute:
            guard canCopySelectedInstruction else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .copyBytes, .copyBytesAsCArray:
            guard canCopySelectedInstruction else {
                return .disabled("Select an instruction first.")
            }
            let payload: InstructionClipboardPayload = commandID == .copyBytes ? .bytes : .bytesAsCArray
            guard selectedInstructionClipboardText(payload) != nil else {
                return .disabled("The bytes of the selected instruction are not known.")
            }
            return .enabled
        case .followTarget:
            guard let instruction = selectedInstruction else {
                return .disabled("Select an instruction first.")
            }
            guard instruction.followTargetAddress != nil else {
                return .disabled("The selected instruction has no branch, call or data target.")
            }
            guard !isBusy else {
                return .disabled("Wait for the current Damsel operation to finish.")
            }
            return .enabled
        case .showInHex:
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .showDisassembly, .showPseudocode, .showGraph, .showHex, .togglePseudocodeSplit, .toggleSymbolLabels:
            return .enabled
        case .toggleBookmark:
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .renameBookmark:
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            guard selectedBookmark != nil else {
                return .disabled("Bookmark the selected instruction first.")
            }
            return .enabled
        case .nextBookmark, .previousBookmark:
            guard !bookmarks.isEmpty else {
                return .disabled("Add a bookmark first.")
            }
            return .enabled
        case .renameFunction, .editFunctionComment:
            guard project != nil else {
                return .disabled(Self.annotationsNeedProjectReason)
            }
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .undoAnnotation:
            // The server knows what there is to undo, also from before
            // this project was opened here.
            guard project != nil else {
                return .disabled(Self.annotationsNeedProjectReason)
            }
            return .enabled
        case .redoAnnotation:
            guard project != nil else {
                return .disabled(Self.annotationsNeedProjectReason)
            }
            guard !annotationRedoStack.isEmpty else {
                return .disabled("Nothing to redo.")
            }
            return .enabled
        case .showReferences:
            guard project != nil else {
                return .disabled(ProjectReferenceList.needsProjectReason)
            }
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .nextReference:
            return referenceStepAvailability(.next)
        case .previousReference:
            return referenceStepAvailability(.previous)
        case .nextFunction, .previousFunction:
            guard project != nil else {
                return .disabled(FunctionStep.needsProjectReason)
            }
            guard functionStepOrigin != nil else {
                return .disabled(FunctionStep.noListingReason)
            }
            return .enabled
        case .nextUnexploredRange, .previousUnexploredRange:
            guard project != nil else {
                return .disabled(CoverageStep.needsProjectReason)
            }
            guard functionStepOrigin != nil else {
                return .disabled(FunctionStep.noListingReason)
            }
            return .enabled
        case .exportFunctionListing:
            guard disassembly != nil else {
                return .disabled(ListingExport.noListingReason)
            }
            guard selectedInstruction != nil else {
                return .disabled("Select an instruction first.")
            }
            return .enabled
        case .followSelection:
            return .enabled
        case .graphSuccessorBlock, .graphPredecessorBlock, .graphNextBlockInLayer, .graphPreviousBlockInLayer,
             .goToGraphBlock:
            return graphCommandAvailability(commandID)
        case .showStrings, .stringXrefs:
            return stringsCommandAvailability(commandID)
        case .showCallers, .showCallees:
            return callsCommandAvailability()
        case .searchNames:
            return project == nil ? .disabled(ProjectSearchList.needsProjectReason) : .enabled
        }
    }

    /// Whether Next Reference or Previous Reference can step, and why
    /// not.
    private func referenceStepAvailability(_ direction: FindDirection) -> DamselCommandAvailability {
        guard project != nil else {
            return .disabled(ProjectReferenceList.needsProjectReason)
        }
        guard let listed = references else {
            return .disabled(ProjectReferenceList.notListedReason)
        }
        switch listed.load {
        case .loading:
            return .disabled(ProjectReferenceList.loadingReason)
        case .failed:
            return .disabled(ProjectReferenceList.failedReason)
        case .loaded:
            break
        }
        guard !listed.xrefs.isEmpty else {
            return .disabled(ProjectReferenceList.emptyReason)
        }
        guard ProjectReferenceList.step(from: listed.position, direction, count: listed.xrefs.count) != nil else {
            switch direction {
            case .next:
                return .disabled(ProjectReferenceList.lastReason)
            case .previous:
                return .disabled(ProjectReferenceList.firstReason)
            }
        }
        return .enabled
    }

    private static let annotationsNeedProjectReason =
        "Open an analysed project first. Renames and comments are kept in a project."

    /// The surface a View command shows, nil for any other command (MAC-F06).
    nonisolated public static func surfaceMode(for commandID: DamselCommandID) -> SurfaceMode? {
        switch commandID {
        case .showDisassembly:
            return .disassembly
        case .showPseudocode:
            return .pseudocode
        case .showGraph:
            return .graph
        case .showHex:
            return .hex
        default:
            return nil
        }
    }

    public func showSurface(_ mode: SurfaceMode) {
        surfaceMode = mode
    }

    // MARK: - Label lines (MAC-F13)

    /// Shows the label lines of the listing, or hides them.
    public func toggleSymbolLabels() {
        showsSymbolLabels.toggle()
    }

    // MARK: - Listing beside pseudocode (MAC-F07)

    /// True while the listing and the pseudocode show side by side.
    public var isPseudocodeSplitVisible: Bool {
        showsPseudocodeBesideListing && surfaceMode == .disassembly
    }

    /// Shows the pseudocode beside the listing, or hides it. The split
    /// belongs to the Disassembly surface, so turning it on shows that
    /// surface.
    public func togglePseudocodeSplit() {
        showsPseudocodeBesideListing.toggle()
        if showsPseudocodeBesideListing {
            surfaceMode = .disassembly
        }
    }

    /// True when the pseudocode was decompiled for the listing on
    /// screen.
    private var pseudocodeBelongsToListing: Bool {
        guard pseudocode != nil, let recorded = pseudocodeListingTarget else {
            return false
        }
        return recorded == disassembly?.target
    }

    /// The pseudocode the split shows: only the one that was decompiled
    /// for the listing on screen, or for the function that holds the
    /// selected instruction (MAC-F08). The Pseudocode surface shows
    /// `pseudocode`, whatever it was decompiled for.
    public var pseudocodeForSplit: PseudocodeResponse? {
        pseudocodeBelongsToListing || pseudocodeBelongsToSelection ? pseudocode : nil
    }

    /// The target the split decompiles without being asked: the symbol
    /// of a symbol listing. The server ends the pseudocode of a symbol
    /// at the end of its function. For an address and for a section it
    /// decompiles to the end of the section, which is costly, so beside
    /// those listings the pane keeps its Decompile button.
    private var splitAutomaticTarget: DisasmTarget? {
        guard let target = lastDisassemblyRequest?.target, target.kind == .symbol else {
            return nil
        }
        return target
    }

    /// True when a Decompile from the controls asks for the code of the
    /// listing on screen. The section control decompiles at the selected
    /// instruction, which is a row of the listing. A symbol or an
    /// address control must name the target of the listing itself.
    private var controlsDecompileTheListing: Bool {
        guard let listing = lastDisassemblyRequest?.target, let target = functionTarget else {
            return false
        }
        if targetKind == .section {
            return true
        }
        return target.kind == listing.kind && target.value == listing.value
    }

    /// Decompiles when the split shows without the pseudocode of the
    /// listing on screen. It sends no request when the split is hidden
    /// or when that pseudocode is loaded already.
    public func loadPseudocodeForSplitIfNeeded() async {
        guard !pseudocodeBelongsToListing else {
            return
        }
        await reloadPseudocodeForSplit()
    }

    /// Decompiles the symbol of the listing when another listing comes
    /// on screen, so the pseudocode of the split follows the listing. It
    /// sends no request when the split is hidden and beside an address
    /// or a section listing. Pseudocode of another listing stays loaded
    /// for the Pseudocode surface; the split does not show it. A change
    /// of the selection inside one listing never calls this.
    public func reloadPseudocodeForSplit() async {
        guard isPseudocodeSplitVisible, loadedImage != nil, let target = splitAutomaticTarget else {
            return
        }
        await loadPseudocode(listingTarget: target)
    }

    /// The pseudocode lines whose source addresses contain the address
    /// of the selected instruction.
    public var highlightedPseudocodeLines: [Int] {
        guard let lines = pseudocodeForSplit?.lines else {
            return []
        }
        return PseudocodeLink.highlightedLines(for: selectedInstructionAddress, in: lines)
    }

    /// Selects the instruction at the first source address of a
    /// pseudocode line and brings it into view. A row of the current
    /// listing is selected in place and is not a Back entry. Any other
    /// address takes the jump path, which decodes it and records the
    /// place it left. Returns false for a line without addresses and
    /// when the jump did not happen.
    @discardableResult
    public func selectPseudocodeLine(_ line: PseudocodeLine) async -> Bool {
        guard let address = PseudocodeLink.firstSourceAddress(of: line) else {
            return false
        }
        if runningDecodeID == nil,
           let instructions = disassembly?.instructions,
           let row = PseudocodeLink.instructionRow(for: address, in: instructions) {
            if !visibleInstructions.contains(where: { $0.address == address }) {
                // The filter hides the row.
                clearInstructionFilter()
            }
            selectionRevealRequest += 1
            return selectInstruction(instructions[row])
        }
        return await jumpReportingResult(to: address)
    }

    // MARK: - Follow the selection (MAC-F08)

    /// Waits for the selection to rest before a follow reload. A test
    /// puts a wait in its place that it ends itself.
    var followSelectionDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: FollowSelection.delayNanoseconds)
    }
    /// The wait after the newest change of the selection, and the reload
    /// after it. A newer change ends the wait.
    private(set) var followSelectionTask: Task<Void, Never>?
    /// The follow reload that runs, per surface.
    private var followLoadsInFlight: [SurfaceMode: FollowLoad] = [:]
    private var followLoadCount = 0

    /// A follow reload: the function it loads, and a number that tells
    /// it from an older reload of the same function.
    private struct FollowLoad: Equatable {
        let function: SelectionFunction
        let id: Int
    }

    /// The function that holds the selected instruction, nil when the
    /// listing, its analysis and the Functions list do not tell.
    public var selectionFunction: SelectionFunction? {
        guard let instruction = selectedInstruction, let listing = disassembly else {
            return nil
        }
        return FollowSelection.function(
            holding: instruction.address,
            instructions: listing.instructions,
            analysis: listing.analysis,
            // A symbol listing with a From address starts where From
            // says, so its first row is not named after the symbol.
            listingSymbol: FollowSelection.listingSymbol(of: lastDisassemblyRequest),
            // With a name filter the list leaves functions out between
            // its rows, and then it does not tell.
            projectFunctions: listedFunctionsNameFilter == nil ? projectFunctions : [],
            projectFunctionsHaveMore: projectFunctionsHaveMore
        )
    }

    /// True when the pseudocode is the pseudocode of the function that
    /// holds the selected instruction.
    private var pseudocodeBelongsToSelection: Bool {
        guard let function = selectionFunction else {
            return false
        }
        return surfaceShows(.pseudocode, function, shownName: pseudocode?.function)
    }

    /// True when `surface`, whose answer names `shownName` as its
    /// function, shows `function`. The name must be the symbol of the
    /// function. Two functions can have one name, so after a follow
    /// reload the start it asked for must be the start of the function
    /// too. An answer that was asked for by the name alone has no start,
    /// and the name decides.
    private func surfaceShows(_ surface: SurfaceMode, _ function: SelectionFunction, shownName: String?) -> Bool {
        guard let symbol = function.symbol, shownName == symbol else {
            return false
        }
        guard let start = shownFunctionStarts[surface] else {
            return true
        }
        return start == function.start
    }

    /// True while the pseudocode shows: on its surface or beside the
    /// listing.
    private var isPseudocodeOnScreen: Bool {
        surfaceMode == .pseudocode || isPseudocodeSplitVisible
    }

    /// Turns Follow the Selection on or off. Turned on, it loads what the
    /// selection needs at once, as it does when the Settings window turns
    /// it on.
    public func toggleFollowSelection() {
        preferences.setFollowsSelection(!preferences.followsSelection)
        scheduleFollowSelection()
    }

    /// Starts the wait for the selection to rest, after a change of the
    /// selection or of the listing and when the pseudocode or the graph
    /// comes on screen. A newer call ends the older wait, so a burst of
    /// changes loads once. Nothing waits while the setting is off or
    /// neither surface is on screen.
    public func scheduleFollowSelection() {
        scheduleFollowSelection(follows: preferences.followsSelection)
    }

    /// Starts the wait when `follows`, the setting, is on. A change of
    /// the setting passes the new value: the preference announces a
    /// change before it holds that value.
    private func scheduleFollowSelection(follows: Bool) {
        followSelectionTask?.cancel()
        followSelectionTask = nil
        guard follows,
              loadedImage != nil,
              isPseudocodeOnScreen || surfaceMode == .graph
        else {
            return
        }
        let delay = followSelectionDelay
        followSelectionTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            // The reload runs in a task of its own: a newer change ends
            // the wait, not a reload that runs. A newer reload of the
            // same surface cancels it, and an answer for a function the
            // selection has left is dropped.
            let reload = Task { @MainActor in
                await self.followSelectionNow()
            }
            await reload.value
        }
    }

    /// Loads the pseudocode and the graph that are on screen for the
    /// function that holds the selected instruction, when they show
    /// another function, also another function of the same name. Nothing
    /// is loaded while the setting is off, for a surface that is not on
    /// screen, and when the function or its symbol cannot be told.
    func followSelectionNow() async {
        guard preferences.followsSelection, loadedImage != nil else {
            return
        }
        guard let function = selectionFunction, let symbol = function.symbol else {
            return
        }
        if isPseudocodeOnScreen,
           !surfaceShows(.pseudocode, function, shownName: pseudocode?.function),
           followLoadsInFlight[.pseudocode]?.function != function,
           !splitDecompilesItself(symbol) {
            await followPseudocode(function, symbol: symbol)
        }
        if surfaceMode == .graph,
           !surfaceShows(.graph, function, shownName: cfg?.function),
           followLoadsInFlight[.graph]?.function != function {
            await followGraph(function, symbol: symbol)
        }
    }

    /// True when the split decompiles `symbol` itself: it is the symbol
    /// of the listing beside it (MAC-F07).
    private func splitDecompilesItself(_ symbol: String) -> Bool {
        isPseudocodeSplitVisible && splitAutomaticTarget?.value == symbol
    }

    private func beginFollowLoad(_ surface: SurfaceMode, _ function: SelectionFunction) -> FollowLoad {
        followLoadCount += 1
        let load = FollowLoad(function: function, id: followLoadCount)
        followLoadsInFlight[surface] = load
        return load
    }

    /// Ends the wait and forgets the reloads that run, when another
    /// image comes or the user cancels: a reload of the image that left
    /// does not hold back the same function of the next one. A reload
    /// that still runs drops its answer.
    private func endFollowSelection() {
        followSelectionTask?.cancel()
        followSelectionTask = nil
        followLoadsInFlight.removeAll()
    }

    // A follow reload does not mark the store busy: it was not asked
    // for, and Back and the other commands stay open while it runs. It
    // asks for `symbol`, the symbol of `function`, and sends the start of
    // the function with it, which tells the server which function of that
    // name is meant.
    private func followPseudocode(_ function: SelectionFunction, symbol: String) async {
        let load = beginFollowLoad(.pseudocode, function)
        defer {
            if followLoadsInFlight[.pseudocode] == load {
                followLoadsInFlight[.pseudocode] = nil
            }
        }
        let target = (kind: TargetKind.symbol, value: symbol)
        await loadFunctionSurface(
            .pseudocode,
            target: target,
            functionStart: function.start,
            marksBusy: false
        ) { client, imageId, request in
            try await client.decompile(imageId: imageId, request: request)
        } into: { (payload: PseudocodeResponse) in
            // An answer for a function the selection has left is dropped.
            guard self.selectionFunction == function else {
                return false
            }
            self.pseudocode = payload
            // It is the pseudocode of the listing when the listing is the
            // listing of that symbol.
            let listing = self.lastDisassemblyRequest?.target
            self.pseudocodeListingTarget = listing?.kind == .symbol && listing?.value == symbol
                ? self.disassembly?.target
                : nil
            return true
        }
    }

    private func followGraph(_ function: SelectionFunction, symbol: String) async {
        let load = beginFollowLoad(.graph, function)
        defer {
            if followLoadsInFlight[.graph] == load {
                followLoadsInFlight[.graph] = nil
            }
        }
        let target = (kind: TargetKind.symbol, value: symbol)
        await loadFunctionSurface(
            .graph,
            target: target,
            functionStart: function.start,
            marksBusy: false
        ) { client, imageId, request in
            try await client.cfg(imageId: imageId, request: request)
        } into: { (payload: CfgResponse) in
            guard self.selectionFunction == function else {
                return false
            }
            self.cfg = payload
            self.selectedGraphBlockAddress = nil
            return true
        }
    }

    // MARK: - Graph blocks (MAC-F09)

    /// The block of the graph that the arrow keys move and Return goes
    /// to. A block of an earlier graph counts as none.
    @Published public private(set) var selectedGraphBlockAddress: String?

    /// The selected block of the graph on screen.
    public var selectedGraphBlock: CfgBlock? {
        guard let address = selectedGraphBlockAddress else {
            return nil
        }
        return cfg?.blocks.first(where: { $0.address == address })
    }

    /// The block that holds the selected instruction, which the graph
    /// marks. Nil when the graph does not tell.
    public var markedGraphBlockAddress: String? {
        guard let graph = cfg, let address = selectedInstruction?.address else {
            return nil
        }
        return CfgNavigation.blockAddress(holding: address, in: graph, inFunction: graphBelongsToSelection(graph))
    }

    /// True when `graph`, the graph on screen, is the graph of the
    /// function that holds the selected instruction: by its symbol, or
    /// by its start address.
    private func graphBelongsToSelection(_ graph: CfgResponse) -> Bool {
        guard let function = selectionFunction else {
            return false
        }
        if surfaceShows(.graph, function, shownName: graph.function) {
            return true
        }
        guard graph.function.hasPrefix("0x"), let start = UInt64(graph.function.stripHexPrefix, radix: 16) else {
            return false
        }
        return start == function.start
    }

    /// The move of a graph command, nil for any other command.
    nonisolated public static func graphMove(for commandID: DamselCommandID) -> CfgMove? {
        switch commandID {
        case .graphSuccessorBlock:
            return .successor
        case .graphPredecessorBlock:
            return .predecessor
        case .graphNextBlockInLayer:
            return .nextInLayer
        case .graphPreviousBlockInLayer:
            return .previousInLayer
        default:
            return nil
        }
    }

    /// Selects a block of the graph, and its first instruction when the
    /// listing shows that row. The click is no Back entry and leaves the
    /// place Back returns to: Return or a double click goes to the block
    /// on the jump path.
    public func selectGraphBlock(_ block: CfgBlock) {
        selectedGraphBlockAddress = block.address
        guard let address = block.numericAddress,
              visibleInstructions.contains(where: { $0.address == address })
        else {
            return
        }
        selectedInstructionAddress = address
        selectionRevealRequest += 1
    }

    /// Moves the selected block (MAC-F09). Without a selected block the
    /// move starts at the marked block, and without that the entry block
    /// is selected. Returns false when there is no block to go to.
    @discardableResult
    public func moveGraphSelection(_ move: CfgMove) -> Bool {
        guard let graph = cfg, let entry = graph.blocks.first else {
            return false
        }
        guard let current = selectedGraphBlock?.address ?? markedGraphBlockAddress else {
            selectGraphBlock(entry)
            return true
        }
        guard let next = CfgNavigation.neighbour(of: current, move, in: graph),
              let block = graph.blocks.first(where: { $0.address == next })
        else {
            return false
        }
        selectGraphBlock(block)
        return true
    }

    /// The block Return goes to: the selected one, else the marked one.
    private var graphBlockToOpen: CfgBlock? {
        if let selected = selectedGraphBlock {
            return selected
        }
        guard let marked = markedGraphBlockAddress else {
            return nil
        }
        return cfg?.blocks.first(where: { $0.address == marked })
    }

    /// Shows the disassembly and goes to the first instruction of the
    /// selected block on the jump path, so Back returns. Returns false
    /// when there is no block or the jump did not happen.
    @discardableResult
    public func openSelectedGraphBlock() async -> Bool {
        guard let address = graphBlockToOpen?.numericAddress else {
            return false
        }
        showSurface(.disassembly)
        return await jumpReportingResult(to: address)
    }

    /// Selects a block and goes to it: a double click.
    @discardableResult
    public func openGraphBlock(_ block: CfgBlock) async -> Bool {
        selectedGraphBlockAddress = block.address
        return await openSelectedGraphBlock()
    }

    /// Whether a graph command can run, and why not.
    private func graphCommandAvailability(_ commandID: DamselCommandID) -> DamselCommandAvailability {
        guard surfaceMode == .graph, let graph = cfg, !graph.blocks.isEmpty else {
            return .disabled(CfgNavigation.noGraphReason)
        }
        guard let move = Self.graphMove(for: commandID) else {
            return graphBlockToOpen?.numericAddress == nil
                ? .disabled(CfgNavigation.noBlockReason)
                : .enabled
        }
        guard let current = selectedGraphBlock?.address ?? markedGraphBlockAddress else {
            // The first move selects the entry block.
            return .enabled
        }
        return CfgNavigation.neighbour(of: current, move, in: graph) == nil
            ? .disabled(CfgNavigation.unavailableReason(move))
            : .enabled
    }

    // MARK: - Bookmarks (MAC-F11)

    /// The bookmark of the selected instruction, nil when it has none.
    public var selectedBookmark: Bookmark? {
        guard let instruction = selectedInstruction else {
            return nil
        }
        return bookmarks.bookmark(at: instruction.address)
    }

    /// Adds a bookmark on the instruction, or removes the one it has.
    /// A new bookmark takes the symbol of the address as its name, else
    /// the address. Returns true when the instruction has a bookmark
    /// afterwards.
    @discardableResult
    public func toggleBookmark(on instruction: InstructionRow) -> Bool {
        let name = BookmarkList.defaultName(
            for: instruction,
            blocks: disassembly?.analysis?.basicBlocks ?? []
        )
        var updated = bookmarks
        let added = updated.toggle(address: instruction.address, defaultName: name)
        bookmarks = updated
        saveBookmarks()
        return added
    }

    /// Toggles the bookmark of the selected instruction. Returns false
    /// when no instruction is selected and when the bookmark was removed.
    @discardableResult
    public func toggleBookmarkOnSelection() -> Bool {
        guard let instruction = selectedInstruction else {
            return false
        }
        return toggleBookmark(on: instruction)
    }

    /// Returns true when the bookmark has another name afterwards.
    @discardableResult
    public func renameBookmark(at address: UInt64, to name: String) -> Bool {
        var updated = bookmarks
        guard updated.rename(address: address, to: name) else {
            return false
        }
        bookmarks = updated
        saveBookmarks()
        return true
    }

    /// Goes to the next or the previous bookmark in address order, seen
    /// from the selected instruction. The step wraps around at the ends.
    /// A row of the current listing is selected in place and brought
    /// into view, and is not a Back entry, as a Find step. Any other
    /// address takes the jump path, which decodes it and records the
    /// place it left. Returns false when there is no bookmark or the
    /// jump did not happen.
    @discardableResult
    public func selectBookmark(_ direction: FindDirection) async -> Bool {
        let current = selectedInstruction?.address
        let target: Bookmark?
        switch direction {
        case .next:
            target = bookmarks.next(after: current)
        case .previous:
            target = bookmarks.previous(before: current)
        }
        guard let target else {
            return false
        }
        if runningDecodeID == nil,
           let row = disassembly?.instructions.first(where: { $0.address == target.address }) {
            if !visibleInstructions.contains(where: { $0.address == target.address }) {
                // The filter hides the row.
                clearInstructionFilter()
            }
            selectionRevealRequest += 1
            return selectInstruction(row)
        }
        return await jumpReportingResult(to: target.address)
    }

    /// Writes the bookmarks of the loaded binary. A failed write keeps
    /// them in memory and shows no message.
    private func saveBookmarks() {
        guard let bookmarkStore, let bookmarkFileKey else {
            return
        }
        bookmarkStore.save(bookmarks, for: bookmarkFileKey)
    }

    /// Reads the bookmarks the binary had when it was last open, off
    /// the main actor. They are shown only while the image they were
    /// read for is still the loaded one.
    private func restoreBookmarks(
        for key: BookmarkFileKey,
        imageId: String,
        from bookmarkStore: BookmarkStore
    ) async {
        let stored = await Self.readBookmarks(for: key, from: bookmarkStore)
        guard loadedImage?.imageId == imageId, bookmarkFileKey == key else {
            return
        }
        bookmarks = stored
    }

    /// The key of the binary as it is on disk now.
    nonisolated private static func readBookmarkFileKey(for url: URL) async -> BookmarkFileKey? {
        BookmarkFileKey.make(for: url)
    }

    nonisolated private static func readBookmarks(
        for key: BookmarkFileKey,
        from bookmarkStore: BookmarkStore
    ) async -> BookmarkList {
        bookmarkStore.load(for: key)
    }

    public var disassemblyNeedsRefresh: Bool {
        guard disassembly != nil, let lastDisassemblyRequest else {
            return false
        }
        return (try? buildRequest()) != lastDisassemblyRequest
    }

    public var decodeValidationMessage: String? {
        guard loadedImage != nil else {
            return nil
        }
        do {
            _ = try buildRequest()
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    public func bootstrap() async {
        guard client == nil else {
            return
        }

        if let bootstrapTask {
            await finishBootstrap(bootstrapTask)
            return
        }

        serverState = .starting
        statusText = "Starting local Damsel analysis server"
        // The handler is in place before the server starts, so an exit
        // right after the ready line is not missed.
        serverExitedDuringBootstrap = false
        observeUnexpectedExit(of: serverProcess)
        // A server that died is started again with the binding it had.
        let bootstrapTask = Task { @MainActor [serverProcess, serverProjectDirectory] in
            try await serverProcess.start(project: serverProjectDirectory)
        }
        self.bootstrapTask = bootstrapTask
        await finishBootstrap(bootstrapTask)
    }

    private func finishBootstrap(_ task: Task<URL, Error>) async {
        let result = await task.result
        guard bootstrapTask == task else {
            // Another caller finished this start already, or another
            // server took the place of the one that was starting.
            return
        }
        switch result {
        case let .success(url):
            if serverExitedDuringBootstrap {
                // The server died between its ready line and this point.
                serverState = .failed(Self.serverStoppedMessage)
                bannerMessage = Self.serverStoppedMessage
                statusText = "Server stopped"
            } else {
                client = makeClient(url)
                serverState = .ready(url)
                statusText = loadedImage == nil ? "Awaiting local binary" : "Ready"
            }
        case let .failure(error):
            serverState = .failed(error.localizedDescription)
            bannerMessage = error.localizedDescription
            statusText = "Server unavailable"
        }
        bootstrapTask = nil
    }

    /// Reports an exit of `process` after its ready line. The exit of
    /// the server in use drops its client. The exit of a server that
    /// was started beside it is noted in `flag`, so that server never
    /// takes the place of the one in use.
    private func observeUnexpectedExit(of process: any DamselServerStarting, noting flag: ServerExitFlag? = nil) {
        process.onUnexpectedExit = { [weak self, weak process, weak flag] _ in
            Task { @MainActor [weak self, weak process, weak flag] in
                guard let self, let process else {
                    return
                }
                if process === self.serverProcess {
                    self.serverDidExit()
                } else {
                    flag?.exited = true
                }
            }
        }
    }

    /// Starts a server with the wanted binding beside the server in
    /// use, which keeps serving until `adoptPendingServer` replaces it.
    /// So a start that fails, for example for a directory that is not an
    /// analysed project, leaves the loaded binary and its server as
    /// they were.
    ///
    /// The start belongs to the running operation `operationID`: Cancel
    /// stops the server that is starting, which ends its start with an
    /// error.
    private func startPendingServer(
        project directory: URL?,
        operationID: Int
    ) async throws -> PendingServer {
        let process = makeServerProcess()
        let exitFlag = ServerExitFlag()
        // In place before the start, so an exit right after the ready
        // line is not missed.
        observeUnexpectedExit(of: process, noting: exitFlag)
        requestCancellers[operationID] = { process.stop() }
        defer { requestCancellers[operationID] = nil }
        do {
            let url = try await process.start(project: directory)
            return PendingServer(process: process, url: url, client: makeClient(url), exitFlag: exitFlag)
        } catch {
            process.onUnexpectedExit = nil
            process.stop()
            throw error
        }
    }

    /// Makes a server that was started beside the server in use the one
    /// in use, and stops the other one.
    private func adoptPendingServer(_ pending: PendingServer, project directory: URL?) throws {
        guard !pending.exitFlag.exited else {
            throw WorkbenchValidationError(Self.serverStoppedMessage)
        }
        let previous = serverProcess
        // A start of the previous server that still runs reports nothing.
        bootstrapTask?.cancel()
        bootstrapTask = nil
        serverExitedDuringBootstrap = false
        serverProcess = pending.process
        serverProjectDirectory = directory
        client = pending.client
        serverState = .ready(pending.url)
        previous.onUnexpectedExit = nil
        previous.stop()
    }

    private func discardPendingServer(_ pending: PendingServer) {
        pending.process.onUnexpectedExit = nil
        pending.process.stop()
    }

    // MARK: - Projects

    /// Opens the analysed project in `directory`, the `.damsel` folder
    /// that `damsel analyze` writes. A server is started bound to the
    /// project, and the image of the project is loaded from the session
    /// of that server, without an upload.
    ///
    /// The server refuses a directory that is not an analysed project.
    /// Then the banner says so, and the loaded binary and its server
    /// stay as they were.
    public func openProject(_ directory: URL) async {
        // An open that fails leaves the loaded binary as it was, with a
        // load or a decode of it that still runs. So this open takes the
        // place of those requests only when its server is in use.
        projectOpenID += 1
        let openID = projectOpenID
        let loadsAtStart = loadRequestID
        lastProjectDirectory = directory
        let name = directory.lastPathComponent

        let busyID = beginBusy()
        bannerMessage = nil
        statusText = "Opening \(name)"
        beginProgress("Opening \(name)", operationID: busyID)
        defer { endBusy(busyID) }
        var pendingServer: PendingServer?
        defer {
            if let pendingServer {
                discardPendingServer(pendingServer)
            }
        }

        let opened: ProjectSession
        do {
            let pending = try await startPendingServer(project: directory, operationID: busyID)
            pendingServer = pending
            guard isCurrentProjectOpen(openID, startedAtLoad: loadsAtStart) else {
                return
            }
            let session = try await cancellableRequest(busyID) {
                try await pending.client.serverSession()
            }
            guard isCurrentProjectOpen(openID, startedAtLoad: loadsAtStart) else {
                return
            }
            guard let bound = session.project else {
                throw WorkbenchValidationError("The Damsel server did not bind the project.")
            }
            try adoptPendingServer(pending, project: directory)
            pendingServer = nil
            opened = bound
        } catch {
            // Cancel and a newer request end this open without a word.
            guard isCurrentProjectOpen(openID, startedAtLoad: loadsAtStart) else {
                return
            }
            bannerMessage = Self.projectOpenFailureMessage(error, directory: directory)
            statusText = "Open failed"
            return
        }

        // The project is in use and replaces what was loaded. A load
        // that still runs is dropped, and the decode below takes the
        // place of a decode that still runs.
        loadRequestID += 1
        let requestID = loadRequestID
        resetForLoadedImage(opened.image, url: nil, project: opened)
        recordRecentItem(.project, url: directory)
        statusText = "\(opened.image.fileName) · \(opened.image.architecture) · \(opened.image.sections.count) sections"
        do {
            if try await runDisassembly() {
                firstListingMark = currentListingMark
            }
        } catch {
            if requestID == loadRequestID {
                bannerMessage = error.localizedDescription
                statusText = "Decode failed"
            }
        }
        // The functions belong to the project, however its first decode
        // ended. A cancelled decode leaves the project open.
        if project?.id == opened.id {
            await loadProjectFunctions()
            await loadProjectAnnotations()
        }
    }

    /// False when a newer project open, a newer load or Cancel took the
    /// place of the project open `openID`, which started when
    /// `loadRequestID` was `loads`.
    private func isCurrentProjectOpen(_ openID: Int, startedAtLoad loads: Int) -> Bool {
        openID == projectOpenID && loads == loadRequestID
    }

    /// The banner text for a project that could not be opened. The
    /// server ends a start with `--project` before its ready line and
    /// writes `error [project_not_found]: ...` to stderr when the
    /// directory is not an analysed project. The text names the folder
    /// and leaves its path out.
    static func projectOpenFailureMessage(_ error: Error, directory: URL) -> String {
        let name = directory.lastPathComponent
        if let serverError = error as? DamselServerError,
           case let .terminatedBeforeReady(output) = serverError,
           output.contains("[project_not_found]") {
            return "\(name) is not an analysed project. Run `damsel analyze` on the binary, "
                + "then open the .damsel folder that it writes."
        }
        var text = error.localizedDescription.trimmingCharacters(in: .whitespacesAndNewlines)
        for path in [directory.path, directory.resolvingSymlinksInPath().path] where path.count > 1 {
            text = text.replacingOccurrences(of: path, with: name)
        }
        return "Could not open \(name) as a project. \(text)"
    }

    /// Asks the server for the first page of the Functions list, for
    /// the text of the filter field. Without an open project the list
    /// is empty.
    public func loadProjectFunctions() async {
        projectFunctionsGeneration += 1
        let generation = projectFunctionsGeneration
        guard let opened = project else {
            projectFunctions = []
            projectFunctionsHaveMore = false
            projectFunctionsLoad = .loaded
            return
        }
        projectFunctionsLoad = .loading
        askedFunctionsQuery = ProjectFunctionList.query(filter: functionFilterText)
        await bootstrap()
        guard let client else {
            // The server did not start, and `bootstrap` said why.
            if generation == projectFunctionsGeneration, project?.id == opened.id {
                projectFunctions = []
                projectFunctionsHaveMore = false
                projectFunctionsLoad = .failed
            }
            return
        }
        let query = ProjectFunctionList.query(filter: functionFilterText)
        if generation == projectFunctionsGeneration {
            askedFunctionsQuery = query
        }
        let nameEdits = functionNameEditCount
        do {
            let answer = try await client.projectFunctions(projectId: opened.id, query: query)
            // A newer request owns the list and its state.
            guard generation == projectFunctionsGeneration, project?.id == opened.id else {
                return
            }
            let page = ProjectFunctionList.page(from: answer, for: query)
            listedFunctionsNameFilter = query.name
            projectFunctions = page.functions
            projectFunctionsHaveMore = page.hasMore
            projectFunctionsLoad = .loaded
            if nameEdits != functionNameEditCount {
                // A function was renamed while the request ran.
                await loadProjectFunctions()
            }
        } catch {
            guard generation == projectFunctionsGeneration, project?.id == opened.id else {
                return
            }
            projectFunctions = []
            projectFunctionsHaveMore = false
            projectFunctionsLoad = .failed
            bannerMessage = error.localizedDescription
        }
    }

    /// Asks for the Functions list again when the filter field has a
    /// text the list was not asked for. The Functions pane calls this
    /// when it shows: it gives up its waiting request when it goes
    /// away, so a text typed just before the Strings navigator showed
    /// was never asked for. A list that failed is asked for again too.
    public func resumeProjectFunctionsFilter() async {
        guard project != nil, let asked = askedFunctionsQuery else {
            // The list of a project is asked for when the project opens.
            return
        }
        // A request that did not answer is made again: one that ended
        // with the pane fails the list for the text it was asked for.
        guard ProjectFunctionList.query(filter: functionFilterText) != asked
            || projectFunctionsLoad == .failed
        else {
            return
        }
        await loadProjectFunctions()
    }

    /// Adds the next page of the Functions list: the functions after
    /// the last one listed that match the filter.
    public func loadMoreProjectFunctions() async {
        guard projectFunctionsHaveMore,
              let opened = project,
              let client,
              let last = projectFunctions.last?.address
        else {
            return
        }
        let generation = projectFunctionsGeneration
        let query = ProjectFunctionList.query(filter: functionFilterText, after: last)
        let nameEdits = functionNameEditCount
        // The filter field can have a text the list was not asked for
        // yet. A page for another name filter does not belong to the
        // rows of the list. The list is asked again for the new text.
        guard query.name == listedFunctionsNameFilter else {
            return
        }
        do {
            let answer = try await client.projectFunctions(projectId: opened.id, query: query)
            // Dropped when the filter, the project or the list changed
            // while the request ran.
            guard generation == projectFunctionsGeneration,
                  project?.id == opened.id,
                  projectFunctions.last?.address == last
            else {
                return
            }
            guard nameEdits == functionNameEditCount else {
                // A function was renamed while the request ran, so the
                // page is asked again.
                await loadMoreProjectFunctions()
                return
            }
            let page = ProjectFunctionList.page(from: answer, for: query, after: last)
            projectFunctions += page.functions
            projectFunctionsHaveMore = page.hasMore
        } catch {
            guard generation == projectFunctionsGeneration, project?.id == opened.id else {
                return
            }
            bannerMessage = error.localizedDescription
        }
    }

    /// Goes to the start of a function of the Functions list on the
    /// jump path: a row of the listing is selected in place, any other
    /// address is decoded, and the place it left becomes a Back entry.
    /// Returns false when the jump did not happen.
    @discardableResult
    public func openProjectFunction(_ function: ProjectFunction) async -> Bool {
        await jumpReportingResult(to: function.address)
    }

    // MARK: - Renames and comments (MAC-F14)

    /// The open project, its client and the count of shown images at the
    /// time an annotation request was asked for.
    private struct AnnotationContext {
        let projectId: String
        let epoch: Int
        let client: any WorkbenchAPIClient
    }

    /// A comment edit that replaced or removed comments, as Undo needs
    /// it.
    private struct CommentEdit {
        let address: UInt64
        /// What the edit made the comment, empty for an edit that
        /// removed it. Redo makes it the comment again.
        let text: String
        /// The texts the edit removed. Undo adds them again.
        var removed: [String]
        /// True when the edit added `text` and the server still has to
        /// take it back.
        var addedText: Bool
    }

    /// Nil without an open project or without a server.
    private func annotationContext() -> AnnotationContext? {
        guard let project, let client else {
            return nil
        }
        return AnnotationContext(projectId: project.id, epoch: annotationEpoch, client: client)
    }

    /// The context of an edit. When a project is open and its server
    /// stopped, the server is started again first, as for the Functions
    /// list. A server that does not start says why in the banner, so
    /// the edit does not end without a word.
    private func annotationContextStartingServer() async -> AnnotationContext? {
        if let opened = project, client == nil {
            // Another project can take the place of this one while its
            // server starts. The edit was meant for this one, so it ends.
            let epoch = annotationEpoch
            await bootstrap()
            guard project?.id == opened.id, epoch == annotationEpoch else {
                return nil
            }
        }
        return annotationContext()
    }

    /// False when another image or project took the place of the
    /// project of `context`. Its answers are dropped then.
    private func isCurrent(_ context: AnnotationContext) -> Bool {
        context.epoch == annotationEpoch && project?.id == context.projectId
    }

    /// Runs `edit` after the edits that were asked for before it.
    private func enqueueAnnotationEdit(_ edit: @escaping @MainActor () async -> Bool) async -> Bool {
        let previous = annotationEditTail
        let task = Task<Bool, Never> { @MainActor in
            _ = await previous?.value
            return await edit()
        }
        annotationEditTail = task
        return await task.value
    }

    /// Reads the renames and the comments of the open project. A read
    /// that fails keeps what was read before and shows no message.
    public func loadProjectAnnotations() async {
        guard let context = annotationContext() else {
            projectAnnotations = [:]
            return
        }
        await reloadProjectAnnotations(in: context)
    }

    private func reloadProjectAnnotations(in context: AnnotationContext) async {
        guard isCurrent(context) else {
            return
        }
        // Only the newest read is shown. An older read, such as the one of
        // the project open, can answer after the read that follows an edit.
        annotationReadID += 1
        let readID = annotationReadID
        guard let annotations = try? await context.client.projectAnnotations(projectId: context.projectId),
              isCurrent(context),
              readID == annotationReadID
        else {
            return
        }
        projectAnnotations = ProjectNotes.index(annotations)
    }

    /// Asks the server for the function that starts at `address` and
    /// shows its answer in the row of that function. The other rows, the
    /// filter and the pages of the Functions list stay as they are. A
    /// function that the list does not show needs no request.
    private func refreshProjectFunctionRow(at address: UInt64, in context: AnnotationContext) async {
        functionNameEditCount += 1
        guard isCurrent(context), projectFunctions.contains(where: { $0.address == address }) else {
            return
        }
        // The server starts a window at the function that holds its
        // first address, which is this function.
        let query = ProjectFunctionsQuery(from: address, limit: 1)
        guard let answer = try? await context.client.projectFunctions(projectId: context.projectId, query: query),
              isCurrent(context),
              let current = answer.first(where: { $0.address == address }),
              let index = projectFunctions.firstIndex(where: { $0.address == address })
        else {
            return
        }
        projectFunctions[index] = current
    }

    /// Reads what an edit changed: the annotations, and for a rename
    /// the row of its function, because a rename is the name of the
    /// function on the functions route.
    private func refreshAfterAnnotationEdit(
        of annotation: ProjectAnnotation,
        in context: AnnotationContext
    ) async {
        await reloadProjectAnnotations(in: context)
        if annotation.kind == ProjectAnnotationKind.rename.rawValue, let address = annotation.address {
            await refreshProjectFunctionRow(at: address, in: context)
            // The Calls panel lists functions by name.
            await reloadCallsAfterRename()
            // The summary names the function.
            await reloadFunctionSummaryAfterRename(of: address)
        }
    }

    /// Shows why an annotation request failed, with the text of the
    /// server for a request that it refused. Returns false, the result
    /// of the edit.
    private func annotationRequestFailed(_ error: Error, in context: AnnotationContext) -> Bool {
        if isCurrent(context) {
            bannerMessage = error.localizedDescription
        }
        return false
    }

    /// True when the server answered the request and refused it (a
    /// status from 400 to 499). The same request would be refused
    /// again. A request that did not reach the server is none.
    private static func isRefusal(_ error: Error) -> Bool {
        guard let clientError = error as? DamselClientError,
              case let .httpStatus(status, _) = clientError
        else {
            return false
        }
        return (400..<500).contains(status)
    }

    /// Takes the newest entry off the Redo stack: Redo did it again, or
    /// the server refused it.
    private func dropNewestRedo() {
        if !annotationRedoStack.isEmpty {
            annotationRedoStack.removeLast()
        }
    }

    /// The function of the open project that holds `address`: the one
    /// with the greatest start at or before it. The server is asked,
    /// because the Functions list holds only the pages and the filter it
    /// shows. Without such a function the banner says so.
    public func projectFunction(holding address: UInt64) async -> ProjectFunction? {
        guard let context = await annotationContextStartingServer() else {
            return nil
        }
        do {
            // The server starts a window at the function that holds its
            // first address. Without one, the first function of the
            // answer starts after the address.
            let answer = try await context.client.projectFunctions(
                projectId: context.projectId,
                query: ProjectFunctionsQuery(from: address, limit: 1)
            )
            guard isCurrent(context) else {
                return nil
            }
            guard let function = answer.first, function.address <= address else {
                bannerMessage = ProjectNotes.noFunctionMessage
                return nil
            }
            return function
        } catch {
            _ = annotationRequestFailed(error, in: context)
            return nil
        }
    }

    /// The function that holds the selected instruction, for Rename
    /// Function and Edit Comment.
    public func functionOfSelection() async -> ProjectFunction? {
        guard let instruction = selectedInstruction else {
            return nil
        }
        return await projectFunction(holding: instruction.address)
    }

    // MARK: - Next and previous function (MAC-F30)

    /// The address a step to a neighbouring function starts from: the
    /// selected instruction, else the first row of the listing.
    private var functionStepOrigin: UInt64? {
        selectedInstruction?.address ?? disassembly?.instructions.first?.address
    }

    /// Goes to the next or the previous function of the open project.
    /// Next goes to the function that starts after the selected
    /// instruction (the first row of the listing without a selection).
    /// Previous goes to the last function that starts before it, which
    /// from inside a function is the start of that function. The server
    /// is asked, because the Functions list holds only the pages and the
    /// filter it shows. A row of the listing is selected in place and any
    /// other address takes the jump path, which decodes it and records
    /// the place it left. Returns false when there is no such function,
    /// the request failed, the selection moved while it waited, or the
    /// jump did not happen. Without such a function the banner says so.
    @discardableResult
    public func selectFunction(_ direction: FindDirection) async -> Bool {
        guard !isSteppingFunction, let origin = functionStepOrigin else {
            return false
        }
        isSteppingFunction = true
        defer { isSteppingFunction = false }
        guard let context = await annotationContextStartingServer() else {
            return false
        }
        let target: ProjectFunction?
        do {
            target = try await FunctionStep.find(direction, from: origin) { query in
                try await context.client.projectFunctions(projectId: context.projectId, query: query)
            }
        } catch {
            return annotationRequestFailed(error, in: context)
        }
        guard isCurrent(context), functionStepOrigin == origin else {
            return false
        }
        guard let target else {
            bannerMessage = direction == .next ? FunctionStep.noNextMessage : FunctionStep.noPreviousMessage
            return false
        }
        return await jumpReportingResult(to: target.address)
    }

    // MARK: - Export a function's listing (issue 544)

    /// Opens the sheet of Export Function Listing for the function that
    /// holds the selected instruction. The rows come from the listing when
    /// it holds the whole function, else the server is asked for them
    /// from the start of the function to its end. In a project the next
    /// function ends it; without one the next name of the listing does.
    /// Without a function, with no rows, with more rows than the bound and
    /// when the server fails, the banner says why and no sheet opens.
    /// Returns true when the sheet opens.
    @discardableResult
    public func exportFunctionListing() async -> Bool {
        listingExportRequestID += 1
        let requestID = listingExportRequestID
        guard let image = loadedImage, disassembly != nil, selectedInstruction != nil else {
            return false
        }
        guard let function = selectionFunction else {
            bannerMessage = ListingExport.noFunctionMessage
            return false
        }
        let imageId = image.imageId
        let limit = listingExportLimit
        let name = currentFunctionName
            ?? FunctionStep.displayName(start: function.start, listedName: nil, symbol: function.symbol)
        var next: UInt64?
        if project != nil {
            guard let context = await annotationContextStartingServer() else {
                return false
            }
            do {
                let found = try await FunctionStep.find(.next, from: function.start) { query in
                    try await context.client.projectFunctions(projectId: context.projectId, query: query)
                }
                next = found?.address
            } catch {
                return annotationRequestFailed(error, in: context)
            }
            guard isCurrent(context) else {
                return false
            }
        }
        guard requestID == listingExportRequestID, loadedImage?.imageId == imageId,
              let listing = disassembly, selectionFunction == function
        else {
            return false
        }
        let extent = ListingExport.extent(
            start: function.start,
            next: next,
            inProject: project != nil,
            listing: listing.instructions,
            sections: image.sections
        )
        let held = ListingExport.trim(listing.instructions, to: extent)
        var rows = held.rows
        if !(held.isClosed && rows.first?.address == function.start) {
            await bootstrap()
            guard let client else {
                bannerMessage = ListingExport.fetchFailedMessage
                return false
            }
            do {
                guard let fetched = try await fetchListingRows(
                    extent,
                    client: client,
                    imageId: imageId,
                    requestID: requestID,
                    limit: limit
                ) else {
                    return false
                }
                rows = fetched.rows
                if fetched.isOver {
                    bannerMessage = ListingExport.tooLargeMessage(for: name, limit: limit)
                    return false
                }
            } catch {
                if requestID == listingExportRequestID, loadedImage?.imageId == imageId {
                    bannerMessage = ListingExport.fetchFailedMessage
                }
                return false
            }
        }
        guard requestID == listingExportRequestID, loadedImage?.imageId == imageId else {
            return false
        }
        guard !rows.isEmpty else {
            bannerMessage = ListingExport.noRowsMessage(for: name)
            return false
        }
        guard rows.count <= limit else {
            bannerMessage = ListingExport.tooLargeMessage(for: name, limit: limit)
            return false
        }
        listingExport = ListingExportState(
            functionName: name,
            fileName: image.fileName,
            architecture: image.architecture,
            rows: rows
        )
        return true
    }

    /// Asks the server for the rows of the function, page after page.
    /// Returns nil when a newer export or another image took the place of
    /// this one. The pages go on while the function is not whole and its
    /// rows are within `limit`. `isOver` is true when the rows pass
    /// `limit`, or the requests allowed for the bound do not reach the end
    /// of the function.
    private func fetchListingRows(
        _ extent: ListingExtent,
        client: any WorkbenchAPIClient,
        imageId: String,
        requestID: Int,
        limit: Int
    ) async throws -> (rows: [InstructionRow], isOver: Bool)? {
        var from = extent.start
        var rows: [InstructionRow] = []
        let maxRequests = ListingExport.maxRequests(limit: limit)
        var requestCount = 0
        while requestCount < maxRequests {
            requestCount += 1
            let window = extent.end.map { DisasmWindow(to: AddressValue($0).requestString) }
                ?? DisasmWindow(limit: String(ListingExport.pageSize))
            let request = DisasmAPIRequest(
                target: DisasmTarget(kind: .address, value: AddressValue(from).requestString),
                window: window,
                options: DisasmOptions(
                    includeAnnotations: includeAnnotations,
                    includeValueFlow: false,
                    includeAnalysis: false
                )
            )
            let payload = try await client.disassemble(imageId: imageId, request: request)
            guard requestID == listingExportRequestID, loadedImage?.imageId == imageId else {
                return nil
            }
            rows += payload.instructions
            let trimmed = ListingExport.trim(rows, to: extent)
            if trimmed.rows.count > limit {
                return (rows: trimmed.rows, isOver: true)
            }
            guard let after = payload.endAddress, after != from, !payload.instructions.isEmpty,
                  !trimmed.isClosed
            else {
                return (rows: trimmed.rows, isOver: false)
            }
            if let end = extent.end, after >= end {
                return (rows: trimmed.rows, isOver: false)
            }
            from = after
        }
        return (rows: ListingExport.trim(rows, to: extent).rows, isOver: true)
    }

    /// Shows the export in `format`.
    public func setListingExportFormat(_ format: ListingExportFormat) {
        listingExport?.show(format)
    }

    /// Closes the sheet. An export that still waits for the server is
    /// dropped.
    public func closeListingExport() {
        listingExportRequestID += 1
        listingExport = nil
    }

    /// The name of the function that holds the selected instruction, for
    /// the subtitle of the window. The Functions list gives the current
    /// name, a rename included, else the listing gives its symbol. A
    /// function without either is `sub_` and its start. Nil when the
    /// listing, its analysis and the Functions list tell no function.
    public var currentFunctionName: String? {
        guard let function = selectionFunction else {
            return nil
        }
        return FunctionStep.displayName(
            start: function.start,
            listedName: projectFunctions.first { $0.address == function.start }?.name,
            symbol: function.symbol
        )
    }

    /// The text Edit Comment starts with: the comments of the function
    /// that the actor of the server wrote, one after the other. Empty
    /// when it wrote none.
    public func editableComment(of address: UInt64) -> String {
        (projectAnnotations[address]?.comments(by: annotationActor) ?? []).joined(separator: "\n")
    }

    /// Names the open project and its image for a dialog. A dialog takes
    /// it before it shows and drops its result when it changed, so text
    /// typed for one project is never written into another. Nil without
    /// an open project.
    public var annotationSessionKey: String? {
        guard let project else {
            return nil
        }
        return "\(annotationEpoch) \(project.id)"
    }

    /// The comment to start an edit with, read from the server first.
    /// The cache can be empty or old while the read of the project open
    /// still runs or after it failed, and saving an editor that started
    /// empty would remove a comment the user never saw. Nil when the
    /// read fails: the banner says why and nothing is edited.
    public func commentForEditing(of address: UInt64) async -> (text: String, othersWrote: Bool)? {
        guard let context = await annotationContextStartingServer() else {
            return nil
        }
        annotationReadID += 1
        let readID = annotationReadID
        do {
            let annotations = try await context.client.projectAnnotations(projectId: context.projectId)
            guard isCurrent(context) else {
                return nil
            }
            if readID == annotationReadID {
                projectAnnotations = ProjectNotes.index(annotations)
            }
        } catch {
            _ = annotationRequestFailed(error, in: context)
            return nil
        }
        return (editableComment(of: address), hasCommentOfAnotherActor(on: address))
    }

    /// True when the function has a comment that another actor than the
    /// actor of the server wrote. Edit Comment leaves such a comment as
    /// it is.
    public func hasCommentOfAnotherActor(on address: UInt64) -> Bool {
        projectAnnotations[address]?.comments.contains { $0.actor != annotationActor } ?? false
    }

    /// Gives the function that starts at `address` the name `name`. The
    /// name takes the place of a rename the function had. A name the
    /// server refuses shows its message in the banner and changes
    /// nothing. Returns true when the function has the name afterwards.
    @discardableResult
    public func renameFunction(_ address: UInt64, to name: String) async -> Bool {
        let value = ProjectNotes.cleanName(name)
        guard !value.isEmpty, let context = await annotationContextStartingServer() else {
            return false
        }
        return await enqueueAnnotationEdit {
            await self.applyAnnotation(
                ProjectAnnotationRequest(address: address, kind: .rename, value: value),
                asRedo: false,
                in: context
            )
        }
    }

    /// Adds one annotation and shows it. A new edit ends the edits that
    /// Redo could do again. Redo itself keeps the others, and takes off
    /// the entry it did. An entry the server refuses is taken off too:
    /// the server would refuse it every time.
    private func applyAnnotation(
        _ request: ProjectAnnotationRequest,
        asRedo: Bool,
        in context: AnnotationContext
    ) async -> Bool {
        guard isCurrent(context) else {
            return false
        }
        bannerMessage = nil
        let added: ProjectAnnotation
        do {
            added = try await context.client.addProjectAnnotation(projectId: context.projectId, request: request)
        } catch {
            if asRedo, Self.isRefusal(error), isCurrent(context) {
                dropNewestRedo()
            }
            return annotationRequestFailed(error, in: context)
        }
        guard isCurrent(context) else {
            return false
        }
        annotationActor = added.actor
        lastCommentEdit = nil
        if asRedo {
            dropNewestRedo()
        } else {
            annotationRedoStack = []
        }
        await refreshAfterAnnotationEdit(of: added, in: context)
        if asRedo, isCurrent(context) {
            statusText = "Redid " + ProjectNotes.statusText(of: added)
        }
        return true
    }

    /// Makes `text` the comment of the function that starts at
    /// `address`. An empty text removes the comment.
    ///
    /// The server keeps every comment that is added to a function, so
    /// the new text is added first and the comments it takes the place
    /// of are removed after it. Then a text the server refuses changes
    /// nothing. Only the comments of the actor of the server are
    /// replaced or removed: the server removes no comment of another
    /// actor. Returns true when the edit is done. When a request fails
    /// after another one changed the comments, the banner says why and
    /// the list shows what the server has.
    @discardableResult
    public func setComment(_ text: String, on address: UInt64) async -> Bool {
        let value = ProjectNotes.cleanComment(text)
        guard let context = await annotationContextStartingServer() else {
            return false
        }
        return await enqueueAnnotationEdit {
            await self.applyComment(value, on: address, asRedo: false, in: context)
        }
    }

    private func applyComment(
        _ value: String,
        on address: UInt64,
        asRedo: Bool,
        in context: AnnotationContext
    ) async -> Bool {
        guard isCurrent(context) else {
            return false
        }
        bannerMessage = nil
        var addedText = false
        var removed: [String] = []
        var failure: Error?
        do {
            // The comments as the server has them now, which may be
            // more than the ones read with the project.
            let listed = try await context.client.projectAnnotations(projectId: context.projectId)
            guard isCurrent(context) else {
                return false
            }
            projectAnnotations = ProjectNotes.index(listed)
            let own = projectAnnotations[address]?.comments(by: annotationActor) ?? []
            guard value != own.joined(separator: "\n") else {
                // The text Edit Comment started with, or no text for a
                // function without a comment. Redo has nothing to do.
                if asRedo {
                    dropNewestRedo()
                }
                return false
            }
            if !value.isEmpty, !own.contains(value) {
                let added = try await context.client.addProjectAnnotation(
                    projectId: context.projectId,
                    request: ProjectAnnotationRequest(address: address, kind: .comment, value: value)
                )
                guard isCurrent(context) else {
                    return false
                }
                annotationActor = added.actor
                addedText = true
            }
            for old in own where old != value {
                try await context.client.removeProjectAnnotation(
                    projectId: context.projectId,
                    request: ProjectAnnotationRequest(address: address, kind: .comment, value: old)
                )
                guard isCurrent(context) else {
                    return false
                }
                removed.append(old)
            }
        } catch {
            failure = error
        }
        guard isCurrent(context) else {
            return false
        }
        let changed = addedText || !removed.isEmpty
        if changed {
            if asRedo {
                dropNewestRedo()
            } else {
                annotationRedoStack = []
            }
            // The undo of the server takes back a text that was added.
            // It does not put back a text that was removed, so Undo
            // needs those.
            lastCommentEdit = removed.isEmpty
                ? nil
                : CommentEdit(address: address, text: value, removed: removed, addedText: addedText)
        } else if asRedo, let failure, Self.isRefusal(failure) {
            dropNewestRedo()
        }
        if changed || failure != nil {
            // Also after a request that failed: the list shows what the
            // server has, whatever part of the edit was done.
            await reloadProjectAnnotations(in: context)
        }
        if let failure {
            return annotationRequestFailed(failure, in: context)
        }
        if changed, asRedo, isCurrent(context) {
            statusText = ProjectNotes.commentRedoStatus(address: address, text: value)
        }
        return changed
    }

    /// Takes back the last edit and keeps it for Redo. The status line
    /// says what was taken back.
    ///
    /// The server takes back the newest rename, comment or tag that its
    /// actor wrote in the open project, and it decides which one that
    /// is. When it has none, the banner says so.
    ///
    /// The server does not put back a comment that an edit replaced or
    /// removed. So when the last edit was such a comment edit, Undo
    /// adds those comments again: after the server took back the new
    /// text, or without the server for an edit that only removed.
    /// Returns true when something was taken back.
    @discardableResult
    public func undoAnnotation() async -> Bool {
        guard let context = await annotationContextStartingServer() else {
            return false
        }
        return await enqueueAnnotationEdit {
            await self.applyUndo(in: context)
        }
    }

    private func applyUndo(in context: AnnotationContext) async -> Bool {
        guard isCurrent(context) else {
            return false
        }
        bannerMessage = nil
        if let edit = lastCommentEdit, !edit.addedText {
            // The edit only removed comments. The server keeps no undo
            // of a removal, and its undo would take back an older edit.
            return await restoreComments(of: edit, tookBack: nil, in: context)
        }
        let answer: ProjectAnnotation?
        do {
            answer = try await context.client.undoProjectAnnotation(projectId: context.projectId)
        } catch {
            return annotationRequestFailed(error, in: context)
        }
        guard isCurrent(context) else {
            return false
        }
        let edit = lastCommentEdit
        lastCommentEdit = nil
        guard let undone = answer else {
            bannerMessage = ProjectNotes.nothingToUndoMessage
            return false
        }
        annotationActor = undone.actor
        if let edit,
           undone.address == edit.address,
           undone.kind == ProjectAnnotationKind.comment.rawValue,
           undone.value == edit.text {
            // The server took back the new text of the comment edit.
            // The comments that text replaced come back.
            return await restoreComments(of: edit, tookBack: undone.value, in: context)
        }
        annotationRedoStack.append(.add(undone))
        await refreshAfterAnnotationEdit(of: undone, in: context)
        if isCurrent(context) {
            statusText = "Undid " + ProjectNotes.statusText(of: undone)
        }
        return true
    }

    /// Adds the comments again that the comment edit `edit` removed,
    /// and keeps the edit for Redo. `text` is the new text of the edit
    /// when the server took it back just before, for the status line.
    ///
    /// When an add fails, the comments that are still missing stay for
    /// the next Undo, unless the server refused: it would refuse again.
    private func restoreComments(
        of edit: CommentEdit,
        tookBack text: String?,
        in context: AnnotationContext
    ) async -> Bool {
        var missing = edit.removed
        var failure: Error?
        while let old = missing.first {
            do {
                let added = try await context.client.addProjectAnnotation(
                    projectId: context.projectId,
                    request: ProjectAnnotationRequest(address: edit.address, kind: .comment, value: old)
                )
                guard isCurrent(context) else {
                    return false
                }
                annotationActor = added.actor
                missing.removeFirst()
            } catch {
                failure = error
                break
            }
        }
        guard isCurrent(context) else {
            return false
        }
        if let failure {
            // The new text of the edit is gone by now, so the server has
            // nothing more to take back for it.
            lastCommentEdit = Self.isRefusal(failure)
                ? nil
                : CommentEdit(address: edit.address, text: edit.text, removed: missing, addedText: false)
            await reloadProjectAnnotations(in: context)
            return annotationRequestFailed(failure, in: context)
        }
        lastCommentEdit = nil
        annotationRedoStack.append(.setComment(address: edit.address, text: edit.text))
        await reloadProjectAnnotations(in: context)
        if isCurrent(context) {
            statusText = ProjectNotes.commentUndoStatus(
                address: edit.address,
                tookBack: text,
                restored: edit.removed
            )
        }
        return true
    }

    /// Does again what Undo took back last, and says so in the status
    /// line. The server has no redo, so the store keeps what Undo took
    /// back until the next new edit. An entry the server refuses is
    /// dropped. Returns true when it was done again.
    @discardableResult
    public func redoAnnotation() async -> Bool {
        guard let context = await annotationContextStartingServer() else {
            return false
        }
        return await enqueueAnnotationEdit {
            await self.applyRedo(in: context)
        }
    }

    private func applyRedo(in context: AnnotationContext) async -> Bool {
        guard isCurrent(context), let entry = annotationRedoStack.last else {
            return false
        }
        switch entry {
        case let .add(undone):
            guard let address = undone.address else {
                // Not on an address, so there is no function to name in
                // a request.
                dropNewestRedo()
                return false
            }
            return await applyAnnotation(
                ProjectAnnotationRequest(
                    function: AddressValue(address).requestString,
                    kind: undone.kind,
                    value: undone.value
                ),
                asRedo: true,
                in: context
            )
        case let .setComment(address, text):
            return await applyComment(text, on: address, asRedo: true, in: context)
        }
    }

    // MARK: - References to an address (MAC-F10)

    /// The places in the list of references that the References panel
    /// shows. A list of very many references shows a part of them, see
    /// `ProjectReferenceList.shownRows`.
    public var referenceRowRange: Range<Int> {
        guard let references else {
            return 0..<0
        }
        return ProjectReferenceList.shownRows(count: references.xrefs.count, position: references.position)
    }

    /// The rows of the References panel. The function of a row comes
    /// from the rows of the Functions list, so no row needs a request.
    /// It is nil when the list does not tell: with a name filter, or for
    /// an address outside the pages the list shows. The rows are made
    /// for the shown part of the list only, so a long list costs no
    /// more than a short one.
    public var referenceRows: [ProjectReferenceRow] {
        guard let references else {
            return []
        }
        let listTells = listedFunctionsNameFilter == nil
        return referenceRowRange.map { index in
            let xref = references.xrefs[index]
            return ProjectReferenceRow(
                index: index,
                kind: xref.kind,
                address: xref.from,
                function: listTells
                    ? ProjectReferenceList.holder(
                        of: xref.from,
                        in: projectFunctions,
                        hasMore: projectFunctionsHaveMore
                    )
                    : nil
            )
        }
    }

    /// Lists the references to the selected instruction in the
    /// References panel. Returns false without a selection or an open
    /// project, and when the server did not answer with a list.
    @discardableResult
    public func showReferencesToSelection() async -> Bool {
        guard let instruction = selectedInstruction else {
            return false
        }
        return await showReferences(to: instruction.address)
    }

    /// Asks the server for the references to `address` in the open
    /// project and shows them in the References panel, by the address
    /// that refers. A request the server refuses shows its message in
    /// the panel. An answer that arrives after a newer request, or after
    /// another project or binary was opened, is dropped. Returns true
    /// when the panel shows the answer of the server.
    @discardableResult
    public func showReferences(to address: UInt64) async -> Bool {
        guard let opened = project else {
            return false
        }
        referencesRequestID += 1
        let requestID = referencesRequestID
        guard let client else {
            references = ProjectReferences(
                target: address,
                load: .failed(ProjectReferenceList.noServerMessage)
            )
            return false
        }
        references = ProjectReferences(target: address, load: .loading)
        do {
            let answer = try await client.projectXrefs(projectId: opened.id, to: address)
            guard requestID == referencesRequestID, project?.id == opened.id else {
                return false
            }
            references = ProjectReferences(
                target: address,
                load: .loaded,
                xrefs: ProjectReferenceList.ordered(answer)
            )
            return true
        } catch {
            guard requestID == referencesRequestID, project?.id == opened.id else {
                return false
            }
            references = ProjectReferences(target: address, load: .failed(error.localizedDescription))
            return false
        }
    }

    /// Closes the References panel. An answer that is still on its way
    /// is dropped.
    public func closeReferences() {
        referencesRequestID += 1
        references = nil
    }

    /// Goes to the address of the row `index` of the References panel on
    /// the jump path: a row of the listing is selected in place, any
    /// other address is decoded, and the place it left becomes a Back
    /// entry. The row becomes the place Next Reference and Previous
    /// Reference step from, also when the jump did not happen, so the
    /// steps can pass a row that cannot be shown. The row is marked
    /// before the jump starts: a row opened while an older jump still
    /// decodes stays marked when that older jump ends last, as the
    /// listing shows the newer row too. Returns false when the jump did
    /// not happen.
    @discardableResult
    public func openReference(at index: Int) async -> Bool {
        guard let listed = references, listed.xrefs.indices.contains(index) else {
            return false
        }
        references?.position = index
        return await jumpReportingResult(to: listed.xrefs[index].from)
    }

    /// Goes to the reference after or before the one that was gone to
    /// last, in the order of the panel. Without one, Next goes to the
    /// first reference and Previous to the last. A step stops at the
    /// ends of the list. Returns false when there is no such reference
    /// or the jump did not happen. A reference whose jump did not happen
    /// is still the one the next step starts from.
    @discardableResult
    public func selectReference(_ direction: FindDirection) async -> Bool {
        guard let listed = references,
              let index = ProjectReferenceList.step(from: listed.position, direction, count: listed.xrefs.count)
        else {
            return false
        }
        return await openReference(at: index)
    }

    public func loadFile(_ url: URL) async {
        loadRequestID += 1
        disassemblyRequestID += 1
        let requestID = loadRequestID

        if validatesLocalFiles {
            // The checks read the disk, so they run off the main actor
            // (MAC-D24).
            let validationMessage = await Task.detached(priority: .userInitiated) {
                LocalFileValidator.message(for: url, enforcesUploadLimit: false)
            }.value
            guard requestID == loadRequestID else {
                // A newer load replaced this one while the checks ran.
                return
            }
            if let validationMessage {
                bannerMessage = validationMessage
                statusText = "Load failed"
                return
            }
        }

        // The key describes the file that is opened, so it is read
        // before the request starts.
        var loadedBookmarkKey: BookmarkFileKey?
        if bookmarkStore != nil {
            loadedBookmarkKey = await Self.readBookmarkFileKey(for: url)
            guard requestID == loadRequestID else {
                return
            }
        }

        // A server that is bound to a project serves that project. A
        // binary gets a server without a project, started beside the
        // bound one, which serves the project until the upload is done.
        let replacesProjectServer = serverProjectDirectory != nil
        if !replacesProjectServer {
            await bootstrap()
            guard requestID == loadRequestID else {
                // A newer load, or a project with its own server, took
                // the place of this one while the server started.
                return
            }
        }
        guard replacesProjectServer || client != nil else {
            return
        }

        let busyID = beginBusy()
        bannerMessage = nil
        statusText = "Loading \(url.lastPathComponent)"
        beginProgress("Uploading \(url.lastPathComponent)", operationID: busyID)
        defer { endBusy(busyID) }
        var pendingServer: PendingServer?
        defer {
            if let pendingServer {
                discardPendingServer(pendingServer)
            }
        }

        do {
            let uploadClient: any WorkbenchAPIClient
            if replacesProjectServer {
                let pending = try await startPendingServer(project: nil, operationID: busyID)
                pendingServer = pending
                guard requestID == loadRequestID else {
                    return
                }
                uploadClient = pending.client
            } else if let client {
                uploadClient = client
            } else {
                return
            }
            // The URL session reports progress off the main actor.
            let onProgress: UploadProgressHandler = { [weak self] sent, total in
                Task { @MainActor [weak self] in
                    self?.noteUploadProgress(operationID: busyID, sent: sent, total: total)
                }
            }
            // A local file is opened by its path, so the upload limit
            // applies only when the file has to be uploaded (#482).
            let checksUploadLimit = validatesLocalFiles
            let upload = try await cancellableRequest(busyID) {
                try await uploadClient.openLocalFile(url, onProgress: onProgress) {
                    guard checksUploadLimit else {
                        return
                    }
                    let message = await Task.detached(priority: .userInitiated) {
                        LocalFileValidator.uploadLimitMessage(for: url)
                    }.value
                    if let message {
                        throw WorkbenchValidationError(message)
                    }
                }
            }
            guard requestID == loadRequestID else {
                return
            }
            if let pending = pendingServer {
                try adoptPendingServer(pending, project: nil)
                pendingServer = nil
            }
            resetForLoadedImage(upload, url: url)
            recordRecentDocument(url)
            recordRecentItem(.binary, url: url)
            statusText = "\(upload.fileName) · \(upload.architecture) · \(upload.sections.count) sections"
            if let bookmarkStore, let loadedBookmarkKey {
                bookmarkFileKey = loadedBookmarkKey
                await restoreBookmarks(for: loadedBookmarkKey, imageId: upload.imageId, from: bookmarkStore)
                guard requestID == loadRequestID else {
                    return
                }
            }
            if try await runDisassembly() {
                firstListingMark = currentListingMark
            }
        } catch {
            guard requestID == loadRequestID else {
                return
            }
            bannerMessage = error.localizedDescription
            statusText = "Load failed"
        }
    }

    /// The target for the pseudocode/graph surfaces: symbol or address
    /// (sections are not function targets).
    private var functionTarget: (kind: TargetKind, value: String)? {
        switch targetKind {
        case .symbol:
            let symbol = symbolText.trimmingCharacters(in: .whitespacesAndNewlines)
            return symbol.isEmpty ? nil : (.symbol, symbol)
        case .address:
            guard let address = AddressValue(text: addressText) else { return nil }
            return (.address, address.requestString)
        case .section:
            // Fall back to the selected instruction's enclosing symbol
            // when the current target is a section.
            guard let instruction = selectedInstruction else { return nil }
            return (.address, AddressValue(instruction.address).requestString)
        }
    }

    /// The request of the pseudocode and the graph routes. With
    /// `functionStart` it carries that address as `window.from`: in an
    /// image that has several symbols of the name, the server answers the
    /// one that starts there. Without such a symbol the server answers as
    /// it does without the address.
    private func surfaceRequest(kind: TargetKind, value: String, functionStart: UInt64? = nil) -> DisasmAPIRequest {
        DisasmAPIRequest(
            target: DisasmTarget(kind: kind, value: value),
            window: DisasmWindow(from: functionStart.map { AddressValue($0).requestString }),
            options: DisasmOptions(includeAnnotations: false, includeValueFlow: false, includeAnalysis: false)
        )
    }

    /// Load the pseudocode surface (plan feature 20b).
    public func loadPseudocode() async {
        await loadPseudocode(listingTarget: nil)
    }

    /// Decompiles `listingTarget`, the target of the listing on screen,
    /// or the target of the controls when it is nil. The result is tied
    /// to the listing that is on screen now only when it was decompiled
    /// for that listing, so a listing that comes later, or pseudocode of
    /// another target, never counts as belonging (MAC-F07).
    private func loadPseudocode(listingTarget: DisasmTarget?) async {
        if let listingTarget {
            await requestPseudocode(
                (kind: listingTarget.kind, value: listingTarget.value),
                recordedTarget: disassembly?.target
            )
        } else {
            await requestPseudocode(
                functionTarget,
                recordedTarget: controlsDecompileTheListing ? disassembly?.target : nil
            )
        }
    }

    /// Decompiles the function the Pseudocode surface of the restored
    /// session showed, with the start of the function when the session
    /// kept one. It belongs to the listing only when the controls
    /// decompile that same function for the listing.
    private func loadRestoredPseudocode(_ target: DisasmTarget, functionStart: UInt64?) async {
        let controls = functionTarget
        let ofListing = controlsDecompileTheListing
            && controls?.kind == target.kind
            && controls?.value == target.value
        await requestPseudocode(
            (kind: target.kind, value: target.value),
            recordedTarget: ofListing ? disassembly?.target : nil,
            functionStart: functionStart
        )
    }

    private func requestPseudocode(
        _ target: (kind: TargetKind, value: String)?,
        recordedTarget: String?,
        functionStart: UInt64? = nil
    ) async {
        await loadFunctionSurface(
            .pseudocode,
            target: target,
            functionStart: functionStart
        ) { client, imageId, request in
            try await client.decompile(imageId: imageId, request: request)
        } into: { payload in
            self.pseudocode = payload
            self.pseudocodeListingTarget = recordedTarget
            return true
        }
    }

    /// Load the graph surface (plan feature 20c).
    public func loadCfg() async {
        await loadGraph(target: nil)
    }

    /// Asks the graph of `target`, or of the target of the controls when
    /// it is nil. `functionStart` is the start of the function when the
    /// restored session kept one.
    private func loadGraph(target: (kind: TargetKind, value: String)?, functionStart: UInt64? = nil) async {
        await loadFunctionSurface(
            .graph,
            target: target,
            functionStart: functionStart
        ) { client, imageId, request in
            try await client.cfg(imageId: imageId, request: request)
        } into: { payload in
            self.cfg = payload
            return true
        }
    }

    /// Asks `fetch` for the function of `target`, or of the target of
    /// the controls when it is nil. `functionStart` is the start address
    /// of that function when the caller knows it, see `surfaceRequest`.
    /// `assign` takes the answer and returns true, or returns false when
    /// it drops the answer. A dropped answer changes nothing: the surface
    /// still shows what it showed, so its target and the status stay.
    private func loadFunctionSurface<T: Sendable>(
        _ surface: SurfaceMode,
        target requestedTarget: (kind: TargetKind, value: String)? = nil,
        functionStart: UInt64? = nil,
        marksBusy: Bool = true,
        fetch: @escaping @MainActor (any WorkbenchAPIClient, String, DisasmAPIRequest) async throws -> T,
        into assign: (T) -> Bool
    ) async {
        guard loadedImage != nil else {
            bannerMessage = "Load a Mach-O or ELF binary first."
            return
        }
        guard let target = requestedTarget ?? functionTarget else {
            bannerMessage = "Enter a symbol or address target for this surface."
            return
        }
        let request = surfaceRequest(kind: target.kind, value: target.value, functionStart: functionStart)
        await loadSurface(surface, marksBusy: marksBusy) { client, imageId in
            try await fetch(client, imageId, request)
        } apply: { payload in
            guard assign(payload) else {
                return
            }
            shownSurfaceTargets[surface] = request.target
            shownFunctionStarts[surface] = functionStart
            statusText = "Loaded \(request.target.value)"
        }
    }

    /// Load the hex surface (plan feature 20b).
    public func loadHex() async {
        guard loadedImage != nil else {
            bannerMessage = "Load a Mach-O or ELF binary first."
            return
        }
        let address: String?
        let length: Int
        do {
            address = try optionalIntegerRequest(hexAddressText, label: "Hex address")
            length = try optionalPositiveIntegerRequest(hexLengthText, label: "Hex length")
                .flatMap(AddressValue.init(text:))
                .map { Int(clamping: $0.rawValue) } ?? 256
        } catch {
            bannerMessage = error.localizedDescription
            return
        }
        await loadSurface(.hex) { client, imageId in
            try await client.hex(imageId: imageId, address: address, length: length)
        } apply: { hex in
            hexData = hex
            shownHexPlace = (address: address, length: length)
            // The server caps the length and stops at the section end.
            statusText = hex.length < length
                ? "Hex \(hex.address) · \(hex.length) of \(length) bytes"
                : "Hex \(hex.address)"
        }
    }

    /// Runs one surface request and applies its result only while it is the
    /// newest request for that surface and the same image is loaded.
    /// Without `marksBusy` the store does not turn busy, so Back and the
    /// other commands stay open; a newer request still cancels it.
    private func loadSurface<T: Sendable>(
        _ surface: SurfaceMode,
        marksBusy: Bool = true,
        fetch: @escaping @MainActor (any WorkbenchAPIClient, String) async throws -> T,
        apply: (T) -> Void
    ) async {
        await bootstrap()
        guard let client, let imageId = loadedImage?.imageId else { return }
        // A newer request for a surface replaces the one that still
        // runs, so the server does not finish work nobody waits for.
        if let previous = latestSurfaceRequests[surface] {
            requestCancellers[previous]?()
        }
        let requestID: Int
        if marksBusy {
            requestID = beginBusy()
        } else {
            nextOperationID += 1
            requestID = nextOperationID
        }
        latestSurfaceRequests[surface] = requestID
        defer {
            if marksBusy {
                endBusy(requestID)
            }
        }
        do {
            let payload = try await cancellableRequest(requestID) {
                try await fetch(client, imageId)
            }
            guard latestSurfaceRequests[surface] == requestID, loadedImage?.imageId == imageId else {
                return
            }
            apply(payload)
        } catch {
            guard latestSurfaceRequests[surface] == requestID, loadedImage?.imageId == imageId else {
                return
            }
            showImageRequestFailure(error)
        }
    }

    @discardableResult
    public func runDisassembly() async throws -> Bool {
        disassemblyRequestID += 1
        let requestID = disassemblyRequestID
        runningDecodeID = requestID
        defer {
            if runningDecodeID == requestID {
                runningDecodeID = nil
            }
        }

        guard loadedImage != nil else {
            bannerMessage = "Load a Mach-O or ELF binary before requesting disassembly."
            return false
        }

        await bootstrap()
        guard let client else {
            return false
        }
        guard let imageId = loadedImage?.imageId else {
            bannerMessage = "Load a Mach-O or ELF binary before requesting disassembly."
            return false
        }

        let request: DisasmAPIRequest
        do {
            request = try buildRequest()
        } catch {
            bannerMessage = error.localizedDescription
            return false
        }

        let busyID = beginBusy()
        bannerMessage = nil
        statusText = "Decoding \(request.target.value)"
        beginProgress("Decoding \(request.target.value)", operationID: busyID)
        defer { endBusy(busyID) }

        do {
            let payload = try await cancellableRequest(busyID) {
                try await client.disassemble(imageId: imageId, request: request)
            }
            guard requestID == disassemblyRequestID, loadedImage?.imageId == imageId else {
                return false
            }
            disassembly = payload
            lastDisassemblyRequest = request
            if !payload.instructions.contains(where: { $0.address == selectedInstructionAddress }) {
                selectedInstructionAddress = payload.instructions.first?.address
            }
            reconcileSelectedInstructionWithFilter()
            recordRecentRoute(for: request, fallbackAddress: selectedInstructionAddress)
            statusText = resultSubtitle
            return true
        } catch {
            guard requestID == disassemblyRequestID, loadedImage?.imageId == imageId else {
                return false
            }
            showImageRequestFailure(error)
            statusText = "Decode failed"
            return false
        }
    }

    /// Shows why a request for the loaded image failed. When the answer
    /// is `409 file_changed` and the image is a file opened by its path,
    /// the banner says so and offers Reopen.
    private func showImageRequestFailure(_ error: Error) {
        guard (error as? DamselClientError)?.isFileChanged == true, selectedFileURL != nil else {
            bannerMessage = error.localizedDescription
            return
        }
        bannerMessage = Self.fileChangedMessage
        bannerOffersReopen = true
    }

    private static let fileChangedMessage = "The file changed on disk."

    /// Opens the file of the loaded image again, through the open path
    /// of Open Binary, for a file that changed on disk (#519). The
    /// address or section that the listing showed is decoded again in
    /// the new image; when it does not map there, the first listing of
    /// the open stays and nothing is said about it. A file that is gone
    /// shows the error of the open. Returns true when the file is open
    /// again and nothing newer replaced it.
    @discardableResult
    public func reopenFile() async -> Bool {
        guard let url = selectedFileURL, project == nil else {
            return false
        }
        let route = lastDisassemblyRequest
        let loads = loadRequestID
        await loadFile(url)
        guard loadRequestID == loads + 1,
              selectedFileURL == url,
              bannerMessage == nil,
              disassembly != nil
        else {
            return false
        }
        guard let route else {
            return true
        }
        let shown = lastDisassemblyRequest
        if shown?.target == route.target, shown?.window == route.window {
            // The first listing of the open is that place.
            return true
        }
        let limit = route.window.limit.flatMap(AddressValue.init(text:)).map { String($0.rawValue) } ?? ""
        let decodesBefore = disassemblyRequestID
        let decoded = await decodeRoute(
            route.target,
            limitText: limit,
            fromText: route.window.from ?? "",
            toText: route.window.to ?? "",
            bytesText: route.window.bytes ?? ""
        )
        if !decoded, disassemblyRequestID == decodesBefore + 1, !bannerOffersReopen {
            // The place is not in the new file: its first listing stays.
            // A file_changed answer keeps its banner and offer.
            bannerMessage = nil
            statusText = resultSubtitle
        }
        return loadRequestID == loads + 1
    }

    public func fetchSymbolSuggestions() async {
        guard targetKind == .symbol else {
            symbolSuggestions = []
            return
        }

        guard let client, let imageId = loadedImage?.imageId else {
            symbolSuggestions = []
            return
        }

        let query = normalizedSymbolQuery
        let suggestionGeneration = symbolSuggestionGeneration
        guard query.count >= 2 else {
            symbolSuggestions = []
            return
        }

        do {
            let suggestions = try await client.symbolSuggestions(imageId: imageId, query: query, limit: 30)
            guard !Task.isCancelled,
                  targetKind == .symbol,
                  loadedImage?.imageId == imageId,
                  normalizedSymbolQuery == query,
                  symbolSuggestionGeneration == suggestionGeneration
            else {
                return
            }
            symbolSuggestions = suggestions
        } catch {
            if targetKind == .symbol,
               loadedImage?.imageId == imageId,
               normalizedSymbolQuery == query,
               symbolSuggestionGeneration == suggestionGeneration {
                symbolSuggestions = []
            }
        }
    }

    public func selectSymbolSuggestion(_ symbol: String) {
        symbolText = symbol
        symbolSuggestions = []
    }

    // MARK: - Symbols in the command palette (MAC-F02)

    /// Waits for the typing in the palette to pause before the symbols
    /// are asked for. A test puts a wait in its place that it ends
    /// itself.
    var paletteSymbolDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: DamselCommandPalette.symbolSearchDelayNanoseconds)
    }
    /// The wait and the request for the newest palette text. A newer
    /// text cancels it.
    private(set) var paletteSymbolTask: Task<Void, Never>?
    /// The newest answer that the palette lists, for its own text and
    /// binary only.
    @Published private var paletteSymbolAnswer: PaletteSymbolAnswer?
    /// Counts the palette texts, so an answer for an older text is
    /// dropped.
    private var paletteSymbolGeneration = 0

    /// The symbols the server answered for the palette text `query` of
    /// the binary on screen, empty before the answer and for any other
    /// text or binary.
    public func paletteSymbols(for query: String) -> [String] {
        guard let answer = paletteSymbolAnswer,
              let text = DamselCommandPalette.symbolSearchText(query),
              answer.text == text,
              answer.imageId == loadedImage?.imageId
        else {
            return []
        }
        return answer.names
    }

    /// Asks the symbols route for the palette text once the typing
    /// pauses. A newer text cancels the wait and the request of the
    /// older one. Nothing is asked without a binary and for a text that
    /// `DamselCommandPalette.symbolSearchText` refuses.
    public func searchPaletteSymbols(_ query: String) {
        paletteSymbolTask?.cancel()
        paletteSymbolTask = nil
        paletteSymbolGeneration += 1
        let generation = paletteSymbolGeneration
        guard let text = DamselCommandPalette.symbolSearchText(query),
              let imageId = loadedImage?.imageId,
              client != nil
        else {
            return
        }
        if let answer = paletteSymbolAnswer, answer.text == text, answer.imageId == imageId {
            // The palette lists this answer already.
            return
        }
        let delay = paletteSymbolDelay
        paletteSymbolTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            await self.fetchPaletteSymbols(text, imageId: imageId, generation: generation)
        }
    }

    /// Ends the wait and the request of the palette and forgets its
    /// symbols and its go-to answer, when the palette closes or another
    /// binary is loaded.
    public func endPaletteSymbolSearch() {
        paletteSymbolTask?.cancel()
        paletteSymbolTask = nil
        paletteSymbolGeneration += 1
        paletteSymbolAnswer = nil
        paletteGoToTask?.cancel()
        paletteGoToTask = nil
        paletteGoToGeneration += 1
        paletteGoToAnswer = nil
    }

    /// A refused or failed request lists no symbols and shows no
    /// banner.
    private func fetchPaletteSymbols(_ text: String, imageId: String, generation: Int) async {
        guard let client, loadedImage?.imageId == imageId else {
            return
        }
        let names: [String]
        do {
            names = try await client.symbolSuggestions(
                imageId: imageId,
                query: text,
                limit: DamselCommandPalette.symbolLimit
            )
        } catch {
            names = []
        }
        guard !Task.isCancelled,
              generation == paletteSymbolGeneration,
              loadedImage?.imageId == imageId
        else {
            return
        }
        paletteSymbolAnswer = PaletteSymbolAnswer(imageId: imageId, text: text, names: names)
    }

    // MARK: - Go to a name or an offset in the command palette (issue 432)

    /// Waits for the typing in the palette to pause before the resolve
    /// route is asked. A test puts a wait in its place that it ends
    /// itself.
    var paletteGoToDelay: @MainActor @Sendable () async -> Void = {
        _ = try? await Task.sleep(nanoseconds: DamselCommandPalette.symbolSearchDelayNanoseconds)
    }
    /// The wait and the request for the newest palette text. A newer
    /// text cancels it.
    private(set) var paletteGoToTask: Task<Void, Never>?
    /// The newest answer that the palette lists, for its own text and
    /// project only.
    @Published private var paletteGoToAnswer: PaletteGoToAnswer?
    /// Counts the palette texts, so an answer for an older text is
    /// dropped.
    private var paletteGoToGeneration = 0

    /// The row the resolve route answered for the palette text `query` of
    /// the open project, nil before the answer and for any other text or
    /// project.
    public func paletteGoTo(for query: String) -> DamselGoToPaletteResult? {
        guard let answer = paletteGoToAnswer,
              let goTo = DamselCommandPalette.goToQuery(query),
              answer.expression == goTo.expression,
              answer.projectId == project?.id
        else {
            return nil
        }
        return DamselGoToPaletteResult(expression: answer.expression, outcome: answer.outcome)
    }

    /// Asks the resolve route for the palette text once the typing
    /// pauses. A newer text cancels the wait and the request of the
    /// older one. Nothing is asked without an open project and for a text
    /// that `DamselCommandPalette.goToQuery` refuses.
    public func searchPaletteGoTo(_ query: String) {
        paletteGoToTask?.cancel()
        paletteGoToTask = nil
        paletteGoToGeneration += 1
        let generation = paletteGoToGeneration
        guard let goTo = DamselCommandPalette.goToQuery(query),
              let projectId = project?.id,
              client != nil
        else {
            return
        }
        if let answer = paletteGoToAnswer, answer.expression == goTo.expression, answer.projectId == projectId {
            // The palette lists this answer already.
            return
        }
        let delay = paletteGoToDelay
        paletteGoToTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            await self.fetchPaletteGoTo(goTo, projectId: projectId, generation: generation)
        }
    }

    /// An answer lists a row. A refusal lists a row only for a text with
    /// an offset, because a plain word is mostly a search for a command. A
    /// failed request lists nothing and shows no banner.
    private func fetchPaletteGoTo(_ goTo: DamselGoToQuery, projectId: String, generation: Int) async {
        guard let client, project?.id == projectId else {
            return
        }
        var outcome: DamselGoToPaletteResult.Outcome?
        do {
            let resolution = try await client.projectResolve(projectId: projectId, expr: goTo.expression)
            outcome = DamselGoToPaletteResult.Outcome.found(resolution)
        } catch {
            if goTo.hasOffset,
               let clientError = error as? DamselClientError,
               case let .httpStatus(status, answer) = clientError,
               (400..<500).contains(status),
               let message = answer?.message {
                outcome = DamselGoToPaletteResult.Outcome.refused(message)
            }
        }
        guard let outcome,
              !Task.isCancelled,
              generation == paletteGoToGeneration,
              project?.id == projectId
        else {
            return
        }
        paletteGoToAnswer = PaletteGoToAnswer(projectId: projectId, expression: goTo.expression, outcome: outcome)
    }

    @discardableResult
    public func selectInstruction(_ instruction: InstructionRow, recordsNavigation: Bool = false) -> Bool {
        guard disassembly?.instructions.contains(where: { $0.address == instruction.address }) == true else {
            return false
        }
        if recordsNavigation {
            pushActiveAddressRouteForNavigation(to: instruction.address)
        }
        selectionActions += 1
        selectedInstructionAddress = instruction.address
        recordRecentAddressRoute(instruction.address)
        return true
    }

    public func route(for instruction: InstructionRow) -> WorkbenchRoute {
        route(for: instruction.address)
    }

    public func route(for address: UInt64) -> WorkbenchRoute {
        if let block = basicBlock(containing: address),
           let startAddress = block.startAddress {
            return WorkbenchRoute(basicBlockID: block.id, address: startAddress)
        }
        return WorkbenchRoute(address: address)
    }

    public func selectedInstructionClipboardText(_ payload: InstructionClipboardPayload) -> String? {
        guard let instruction = selectedInstruction else {
            return nil
        }

        switch payload {
        case .address:
            return DamselFormat.address(instruction.address)
        case .instruction:
            return instruction.rendered
        case .row:
            return DamselFormat.instructionRow(instruction)
        case .route:
            return selectedRouteClipboardText
        case .bytes:
            return CopyFormatter.text(.hexBytes, rows: [instruction], architecture: loadedImage?.architecture)
        case .bytesAsCArray:
            return CopyFormatter.text(.cArray, rows: [instruction], architecture: loadedImage?.architecture)
        }
    }

    public func jump(to address: UInt64) async {
        await jumpReportingResult(to: address)
    }

    /// Decodes a symbol on the jump path (MAC-F02): the controls show
    /// the symbol, and the place the jump left becomes a Back entry.
    /// Returns false when the decode failed or a newer one replaced it.
    @discardableResult
    public func jumpToSymbol(_ name: String) async -> Bool {
        let source = activeAddressRoute
        guard await decodeRoute(DisasmTarget(kind: .symbol, value: name)) else {
            return false
        }
        // The listing starts at the symbol. A row selected before stays
        // selected when the listing holds it, so the jump selects the
        // symbol itself.
        if let first = disassembly?.instructions.first {
            let hidden = !visibleInstructions.contains(where: { $0.address == first.address })
            if hidden {
                // The filter stays through a decode and hides the
                // symbol in the new listing.
                clearInstructionFilter()
            }
            // The table shows the row again, also when it was selected
            // already and the user scrolled away from it.
            selectionRevealRequest += 1
            // Clearing the filter can select the first row by itself.
            // That selection is not a place yet, so the row is selected
            // here again and the jump has a destination for Back.
            if hidden || selectedInstructionAddress != first.address {
                selectInstruction(first)
            }
        }
        if let destination = activeAddressRoute {
            pushAddressRouteForNavigation(from: source, to: destination, clearsForward: true)
        }
        return true
    }

    @discardableResult
    private func jumpReportingResult(to address: UInt64) async -> Bool {
        // MAC-D22: the listing already shows the address. Selecting the
        // row keeps the rows before it and needs no request. While a
        // decode runs the jump decodes instead, so it replaces that
        // decode and the newest navigation wins.
        if runningDecodeID == nil, let row = disassembly?.instructions.first(where: { $0.address == address }) {
            if !visibleInstructions.contains(where: { $0.address == address }) {
                // The filter hides the row.
                clearInstructionFilter()
            }
            selectionRevealRequest += 1
            return selectInstruction(row, recordsNavigation: true)
        }
        let source = activeAddressRoute
        guard await decodeAddressRoute(address) else {
            return false
        }
        pushAddressRouteForNavigation(from: source, to: address, clearsForward: true)
        // The filter stays through a decode and can hide the address in
        // the new listing, as it can in the listing that was there.
        if let row = disassembly?.instructions.first(where: { $0.address == address }),
           !visibleInstructions.contains(where: { $0.address == address }) {
            clearInstructionFilter()
            selectionRevealRequest += 1
            selectInstruction(row)
        }
        return true
    }

    /// Follows the instruction's branch, call or data target (MAC-F04).
    /// A target inside the listing is selected without a request, any
    /// other target is decoded. The instruction becomes the Back entry.
    /// Returns false when there is no target or the move did not happen.
    @discardableResult
    public func followTarget(of instruction: InstructionRow) async -> Bool {
        guard let target = instruction.followTargetAddress,
              selectInstruction(instruction)
        else {
            return false
        }
        let isListed = disassembly?.instructions.contains(where: { $0.address == target }) == true
        guard isListed || !isBusy else {
            return false
        }
        return await jumpReportingResult(to: target)
    }

    @discardableResult
    public func followSelectedTarget() async -> Bool {
        guard let instruction = selectedInstruction else {
            return false
        }
        return await followTarget(of: instruction)
    }

    /// The Back stack as menu entries, nearest first (MAC-F05).
    public var backStackEntries: [NavigationStackEntry] {
        Self.stackEntries(backAddressRoutes)
    }

    /// The Forward stack as menu entries, nearest first (MAC-F05).
    public var forwardStackEntries: [NavigationStackEntry] {
        Self.stackEntries(forwardAddressRoutes)
    }

    private static func stackEntries(_ routes: [UInt64]) -> [NavigationStackEntry] {
        routes.enumerated().map { index, address in
            NavigationStackEntry(index: index, address: address, title: DamselFormat.address(address))
        }
    }

    public func navigateBack() async {
        await navigateBack(toStackIndex: 0)
    }

    public func navigateForward() async {
        await navigateForward(toStackIndex: 0)
    }

    /// Moves to the Back entry at `index` in one decode. The entries
    /// nearer than it, and the current position, become Forward entries.
    public func navigateBack(toStackIndex index: Int) async {
        guard !isBusy, backAddressRoutes.indices.contains(index) else {
            return
        }
        let destination = backAddressRoutes[index]
        let source = activeAddressRoute
        let skippedRoutes = Array(backAddressRoutes[..<index])
        let remainingBackRoutes = Array(backAddressRoutes[(index + 1)...])
        guard await decodeAddressRoute(destination) else {
            return
        }
        backAddressRoutes = remainingBackRoutes
        if let source, source != destination {
            insertNavigationRoute(source, into: &forwardAddressRoutes)
        }
        for route in skippedRoutes {
            insertNavigationRoute(route, into: &forwardAddressRoutes)
        }
    }

    /// Moves to the Forward entry at `index` in one decode. The entries
    /// nearer than it, and the current position, become Back entries.
    public func navigateForward(toStackIndex index: Int) async {
        guard !isBusy, forwardAddressRoutes.indices.contains(index) else {
            return
        }
        let destination = forwardAddressRoutes[index]
        let source = activeAddressRoute
        let skippedRoutes = Array(forwardAddressRoutes[..<index])
        let remainingForwardRoutes = Array(forwardAddressRoutes[(index + 1)...])
        guard await decodeAddressRoute(destination) else {
            return
        }
        forwardAddressRoutes = remainingForwardRoutes
        if let source, source != destination {
            insertNavigationRoute(source, into: &backAddressRoutes)
        }
        for route in skippedRoutes {
            insertNavigationRoute(route, into: &backAddressRoutes)
        }
    }

    /// Opens the Hex surface at the instruction and marks its bytes
    /// (MAC-F28).
    public func showInHex(_ instruction: InstructionRow) async {
        await showInHex(address: instruction.address, markedLength: byteLength(of: instruction))
    }

    public func showSelectedInstructionInHex() async {
        guard let instruction = selectedInstruction else {
            return
        }
        await showInHex(instruction)
    }

    /// Opens the Hex surface at the instruction's followed target. The
    /// length of the target is not known, so no byte is marked.
    @discardableResult
    public func showTargetInHex(of instruction: InstructionRow) async -> Bool {
        guard let target = instruction.followTargetAddress else {
            return false
        }
        await showInHex(address: target, markedLength: 0)
        return true
    }

    private func showInHex(address: UInt64, markedLength: UInt64) async {
        hexAddressText = AddressValue(address).requestString
        if markedLength > 0 {
            let (end, overflow) = address.addingReportingOverflow(markedLength)
            hexHighlight = address..<(overflow ? UInt64.max : end)
        } else {
            hexHighlight = nil
        }
        surfaceMode = .hex
        await loadHex()
    }

    /// The byte count of an instruction: its `size`. From a server that
    /// sends none, the distance to the next row, or the fixed arm64 width
    /// for the last row of a listing.
    private func byteLength(of instruction: InstructionRow) -> UInt64 {
        // No arm64 or x86_64 instruction is longer than 15 bytes.
        if let size = instruction.size, (1...15).contains(size) {
            return size
        }
        if let instructions = disassembly?.instructions,
           let index = instructions.firstIndex(where: { $0.address == instruction.address }),
           instructions.indices.contains(index + 1) {
            let next = instructions[index + 1].address
            // No arm64 or x86_64 instruction is longer than 15 bytes.
            if next > instruction.address, next - instruction.address <= 15 {
                return next - instruction.address
            }
        }
        return loadedImage?.architecture.hasPrefix("arm64") == true ? 4 : 1
    }

    /// The positions in `row.hex` that Show in Hex marked, nil when the
    /// row holds none of them.
    public func hexHighlightIndexes(in row: HexRow) -> Range<Int>? {
        guard let hexHighlight, let rowStart = row.numericAddress else {
            return nil
        }
        let (sum, overflow) = rowStart.addingReportingOverflow(UInt64(row.hex.count))
        let rowEnd = overflow ? UInt64.max : sum
        let lower = max(hexHighlight.lowerBound, rowStart)
        let upper = min(hexHighlight.upperBound, rowEnd)
        guard lower < upper else {
            return nil
        }
        return Int(lower - rowStart)..<Int(upper - rowStart)
    }

    /// MAC-D05: the server died after it was ready. Drop its client so the
    /// next action starts a new server. Image ids belonged to the old
    /// server, so the user has to open the binary again.
    private func serverDidExit() {
        guard bootstrapTask == nil else {
            // A start is still being finished; it reports the failure.
            serverExitedDuringBootstrap = true
            return
        }
        guard client != nil else {
            return
        }
        client = nil
        serverState = .failed(Self.serverStoppedMessage)
        bannerMessage = Self.serverStoppedMessage
        statusText = "Server stopped"
    }

    private static let serverStoppedMessage =
        "The Damsel server stopped unexpectedly. Open the binary again to start a new server."

    /// The controls a jump replaced. A field that only some jumps change
    /// is set when the jump changed it, so only that field goes back.
    private struct JumpControls {
        var targetKind: TargetKind
        var addressText: String
        var fromText: String
        var toText: String
        var bytesText: String
        var symbolText: String? = nil
        var selectedSection: String? = nil
        var limitText: String? = nil
        var limitFollowsDefault = true
    }

    private func restoreJumpControls(_ controls: JumpControls) {
        targetKind = controls.targetKind
        addressText = controls.addressText
        fromText = controls.fromText
        toText = controls.toText
        bytesText = controls.bytesText
        if let symbol = controls.symbolText {
            symbolText = symbol
        }
        if let section = controls.selectedSection {
            selectedSection = section
        }
        if let limit = controls.limitText {
            limitText = limit
            limitFollowsDefault = controls.limitFollowsDefault
        }
    }

    private func decodeAddressRoute(_ address: UInt64) async -> Bool {
        await decodeRoute(DisasmTarget(kind: .address, value: AddressValue(address).requestString))
    }

    /// Decodes `target` on the jump path: the controls show the target,
    /// and they go back when the decode fails or is cancelled. A limit
    /// text, empty for no limit, replaces the limit of the controls for
    /// this decode and after it. Nil keeps the limit of the controls.
    /// From, To and Bytes take the given texts, empty for a jump.
    private func decodeRoute(
        _ target: DisasmTarget,
        limitText newLimit: String? = nil,
        fromText newFrom: String = "",
        toText newTo: String = "",
        bytesText newBytes: String = ""
    ) async -> Bool {
        if let pendingJump, pendingJump.requestID == runningDecodeID {
            // An older jump still decodes, so the listing on screen is
            // still the one of the controls that jump replaced. They come
            // back first, also a limit that only the older jump set, and
            // this jump starts from them.
            restoreJumpControls(pendingJump.controls)
        }
        var controls = JumpControls(
            targetKind: targetKind,
            addressText: addressText,
            fromText: fromText,
            toText: toText,
            bytesText: bytesText
        )
        targetKind = target.kind
        switch target.kind {
        case .address:
            addressText = target.value
        case .symbol:
            if controls.symbolText == nil {
                controls.symbolText = symbolText
            }
            symbolText = target.value
        case .section:
            if controls.selectedSection == nil {
                controls.selectedSection = selectedSection
            }
            selectedSection = target.value
        }
        if let newLimit, limitText != newLimit {
            controls.limitText = limitText
            controls.limitFollowsDefault = limitFollowsDefault
            limitText = newLimit
        }
        fromText = newFrom
        toText = newTo
        bytesText = newBytes
        // runDisassembly claims this ID before its first suspension.
        let requestID = disassemblyRequestID + 1
        pendingJump = (requestID, controls)
        defer {
            if pendingJump?.requestID == requestID {
                pendingJump = nil
            }
        }
        let decoded: Bool
        do {
            decoded = try await runDisassembly()
        } catch {
            bannerMessage = error.localizedDescription
            decoded = false
        }
        // A failed jump keeps the controls that match the listing. A jump that
        // a newer request superseded leaves that request's controls alone.
        if !decoded, requestID == disassemblyRequestID {
            restoreJumpControls(controls)
        }
        return decoded
    }

    public func clearBanner() {
        bannerMessage = nil
    }

    func showBanner(_ message: String) {
        bannerMessage = message
    }

    public func clearInstructionFilter() {
        instructionFilterText = ""
    }

    /// The place of the selected row among the Find matches, for example
    /// "2 of 5". Nil when Find is off or has no text.
    public var findStatusText: String? {
        guard instructionSearchMode == .find,
              !normalizedInstructionFilter.isEmpty,
              disassembly?.instructions.isEmpty == false
        else {
            return nil
        }
        return findMatches.label(selectedRow: selectedInstructionRow)
    }

    /// Selects the next or the previous Find match and brings it into
    /// view. The step wraps around at the ends of the listing (MAC-F19).
    @discardableResult
    public func selectFindMatch(_ direction: FindDirection) -> Bool {
        guard instructionSearchMode == .find, let instructions = disassembly?.instructions else {
            return false
        }
        let current = selectedInstructionRow
        let target: Int?
        switch direction {
        case .next:
            target = findMatches.next(after: current)
        case .previous:
            target = findMatches.previous(before: current)
        }
        guard let target, instructions.indices.contains(target) else {
            return false
        }
        selectionRevealRequest += 1
        return selectInstruction(instructions[target])
    }

    /// Remembers the text of the search field as a recent query (MAC-F20).
    public func submitInstructionQuery() {
        let query = instructionFilterText
        updateSavedQueries { $0.record(query) }
    }

    /// Puts a recent or a pinned query into the search field.
    public func applySavedQuery(_ query: String) {
        instructionFilterText = query
        updateSavedQueries { $0.record(query) }
    }

    public func pinQuery(_ query: String) {
        updateSavedQueries { $0.pin(query) }
    }

    public func unpinQuery(_ query: String) {
        updateSavedQueries { $0.unpin(query) }
    }

    public func clearRecentQueries() {
        updateSavedQueries { $0.clearRecent() }
    }

    private func updateSavedQueries(_ change: (inout SavedQueries) -> Void) {
        var updated = savedQueries
        change(&updated)
        guard updated != savedQueries else {
            return
        }
        savedQueries = updated
        if let defaults {
            updated.save(to: defaults)
        }
    }

    public func setBytesText(_ text: String) {
        bytesText = IntegerTextInput.sanitize(text)
        if !bytesText.isEmpty {
            limitText = ""
        }
    }

    public func setLimitText(_ text: String) {
        limitText = IntegerTextInput.sanitize(text)
        if !limitText.isEmpty {
            bytesText = ""
        }
    }

    public func shutdown() {
        bootstrapTask?.cancel()
        bootstrapTask = nil
        serverProcess.stop()
        serverState = .stopped
        client = nil
        statusText = "Server stopped"
    }

    // MARK: - The last session (MAC-F12)

    /// Where the launch is with the last session: not decided yet, being
    /// reopened, or decided, so each change is stored.
    private enum SessionTracking {
        case waiting
        case restoring
        case tracking
    }

    /// What is open now as a stored session: the binary or the project
    /// folder, the listing on screen and the view of it. Nil when
    /// nothing is open.
    var currentSession: StoredSession? {
        guard loadedImage != nil else {
            return nil
        }
        let kind: StoredSession.Kind
        let location: URL
        if project != nil {
            guard let serverProjectDirectory else {
                return nil
            }
            kind = .project
            location = serverProjectDirectory
        } else {
            guard let selectedFileURL else {
                return nil
            }
            kind = .binary
            location = selectedFileURL
        }
        var route: StoredSession.Route?
        if disassembly != nil, let request = lastDisassemblyRequest {
            let limit = request.window.limit
                .flatMap { AddressValue(text: $0) }
                .map { Int(clamping: $0.rawValue) }
            route = StoredSession.Route(
                kind: request.target.kind,
                value: request.target.value,
                limit: limit,
                from: request.window.from,
                to: request.window.to,
                bytes: request.window.bytes
            )
        }
        // What the surface on screen shows, as it was asked for: the
        // fields may hold text that was never loaded.
        var hexAddress: String?
        var hexLength: String?
        var surfaceTarget: StoredSession.Target?
        switch surfaceMode {
        case .disassembly:
            break
        case .pseudocode:
            if pseudocode != nil, let target = shownSurfaceTargets[.pseudocode] {
                surfaceTarget = StoredSession.Target(
                    kind: target.kind,
                    value: target.value,
                    functionStart: shownFunctionStarts[.pseudocode]
                )
            }
        case .graph:
            if cfg != nil, let target = shownSurfaceTargets[.graph] {
                surfaceTarget = StoredSession.Target(
                    kind: target.kind,
                    value: target.value,
                    functionStart: shownFunctionStarts[.graph]
                )
            }
        case .hex:
            if hexData != nil, let place = shownHexPlace {
                hexAddress = place.address
                hexLength = String(place.length)
            }
        }
        return StoredSession(
            kind: kind,
            path: location.path,
            route: route,
            selectedAddress: selectedInstructionAddress,
            surface: surfaceMode.rawValue,
            filter: instructionFilterText,
            back: backAddressRoutes,
            forward: forwardAddressRoutes,
            hexAddress: hexAddress,
            hexLength: hexLength,
            surfaceTarget: surfaceTarget
        )
    }

    /// Stores what is open now, or no session when nothing is open. The
    /// app calls it at Quit; a change is stored by itself a moment after
    /// it. Nothing is stored before the launch decided about the last
    /// session, nor while that session is reopened.
    public func saveSession() {
        guard sessionTracking == .tracking, let defaults else {
            return
        }
        guard let session = currentSession, let data = session.encoded() else {
            StoredSession.clear(in: defaults)
            return
        }
        if defaults.data(forKey: StoredSession.defaultsKey) != data {
            defaults.set(data, forKey: StoredSession.defaultsKey)
        }
    }

    /// Reopens the session of the last launch, at the same place. It
    /// runs once, at launch. A file that opened the app wins over it.
    /// With the preference off the stored session is cleared. A session
    /// that cannot be read counts as none. A binary or folder that is
    /// gone is said once in the banner, and the session is cleared.
    ///
    /// The session reopens on the paths of the user: Open Binary or Open
    /// Project, then the jump path to its listing. A newer action of the
    /// user, Cancel too, ends the restore, and the stored view is put
    /// back only over the listing of the restore, all at once.
    @discardableResult
    public func restoreSessionAtLaunch(openedFile: Bool) async -> SessionRestoreOutcome {
        guard sessionTracking == .waiting else {
            return .interrupted
        }
        guard preferences.reopensLastSession else {
            if let defaults {
                StoredSession.clear(in: defaults)
            }
            startSessionTracking(storesNow: true)
            return .turnedOff
        }
        guard !openedFile else {
            // The file takes the place of the session once it shows.
            startSessionTracking(storesNow: false)
            return .openedFile
        }
        guard let defaults, let session = StoredSession.read(from: defaults) else {
            if let defaults {
                StoredSession.clear(in: defaults)
            }
            startSessionTracking(storesNow: true)
            return .nothingStored
        }
        sessionTracking = .restoring
        storedSessionLocation = session.location
        let outcome = await reopen(session)
        startSessionTracking(storesNow: true)
        return outcome
    }

    private func reopen(_ session: StoredSession) async -> SessionRestoreOutcome {
        let loads = loadRequestID
        let opens = projectOpenID
        let surfaceAtStart = surfaceMode
        // The check reads the disk, so it runs off the main actor.
        let exists = await Task.detached(priority: .userInitiated) {
            session.locationExists()
        }.value
        let untouched = loads == loadRequestID && opens == projectOpenID
        guard exists else {
            // Said once: the session is gone after this, also when its
            // folder is gone and may come back.
            if let defaults {
                StoredSession.clear(in: defaults)
            }
            if untouched {
                bannerMessage = session.missingMessage
            }
            return .missing
        }
        guard untouched else {
            return .interrupted
        }
        firstListingMark = nil
        switch session.kind {
        case .binary:
            await loadFile(session.location)
        case .project:
            await openProject(session.location)
        }
        guard showsFirstListing(of: session), firstListingMark == currentListingMark else {
            return .interrupted
        }
        if let route = session.route, !listingMatches(route) {
            let target = DisasmTarget(kind: route.kind, value: route.value)
            // A listing without a limit comes back without one.
            let limit = route.limit.map { String($0) } ?? ""
            let userBefore = currentUserMark
            let decodesBefore = disassemblyRequestID
            let decoded = await decodeRoute(
                target,
                limitText: limit,
                fromText: route.from ?? "",
                toText: route.to ?? "",
                bytesText: route.bytes ?? ""
            )
            // The first listing stays usable while the place decodes. A
            // row selected in it, a filter typed, another surface, a jump
            // or Cancel is newer than the stored view, so the restore
            // ends there. The decode of the restore is the only one.
            guard decoded,
                  disassemblyRequestID == decodesBefore + 1,
                  runningDecodeID == nil,
                  currentUserMark == userBefore
            else {
                return .interrupted
            }
        }
        applyStoredView(of: session, surfaceAtStart: surfaceAtStart)
        await loadRestoredSurface(of: session)
        return .restored
    }

    /// Loads what the restored Pseudocode, Graph or Hex surface showed,
    /// through the load path of its own button: opening the image
    /// emptied it. The function or the bytes are the stored ones, which
    /// can differ from the listing; a surface that showed nothing stays
    /// empty. It starts right after the stored view was put back, with
    /// nothing in between, and its request is taken before its first
    /// suspension. Cancel drops its answer as it drops the answer of the
    /// button. Nothing of the session is applied after it, so a newer
    /// action of the user has nothing left to protect.
    private func loadRestoredSurface(of session: StoredSession) async {
        guard let stored = SurfaceMode(rawValue: session.surface), stored == surfaceMode else {
            return
        }
        switch stored {
        case .disassembly:
            return
        case .pseudocode:
            guard let target = session.surfaceTarget else {
                return
            }
            await loadRestoredPseudocode(
                DisasmTarget(kind: target.kind, value: target.value),
                functionStart: target.functionStart
            )
        case .graph:
            guard let target = session.surfaceTarget else {
                return
            }
            await loadGraph(target: (kind: target.kind, value: target.value), functionStart: target.functionStart)
        case .hex:
            guard let length = session.hexLength else {
                return
            }
            hexAddressText = session.hexAddress ?? ""
            hexLengthText = length
            await loadHex()
        }
    }

    /// True when the binary or the project of `session` is shown with
    /// the listing its open decoded, and nothing moved since: no other
    /// listing, no decode that still runs, and no Back or Forward entry.
    private func showsFirstListing(of session: StoredSession) -> Bool {
        let path = session.location.path
        switch session.kind {
        case .binary:
            guard project == nil, selectedFileURL?.path == path else {
                return false
            }
        case .project:
            guard project != nil, serverProjectDirectory?.path == path else {
                return false
            }
        }
        guard let image = loadedImage,
              disassembly != nil,
              runningDecodeID == nil,
              backAddressRoutes.isEmpty,
              forwardAddressRoutes.isEmpty,
              let target = lastDisassemblyRequest?.target
        else {
            return false
        }
        let firstSection = image.defaultSection ?? image.sections.first?.name ?? ""
        return target.kind == .section && target.value == firstSection
    }

    /// What the user can change while the session reopens: another
    /// load or open, Cancel (it counts as a load), a row selected, the
    /// filter, the surface, the Back and Forward stacks and the Hex
    /// fields. The restore compares it after each suspension and ends
    /// when it changed. Decodes are not in it, because the restore
    /// decodes itself; it counts them on its own.
    private struct UserMark: Equatable {
        let loads: Int
        let opens: Int
        let selections: Int
        let filter: String
        let surface: SurfaceMode
        let back: [UInt64]
        let forward: [UInt64]
        let hexAddress: String
        let hexLength: String
    }

    private var currentUserMark: UserMark {
        UserMark(
            loads: loadRequestID,
            opens: projectOpenID,
            selections: selectionActions,
            filter: instructionFilterText,
            surface: surfaceMode,
            back: backAddressRoutes,
            forward: forwardAddressRoutes,
            hexAddress: hexAddressText,
            hexLength: hexLengthText
        )
    }

    /// What the user can change, the decode count and the selected row,
    /// as `firstListingMark` compares them.
    private struct ListingMark: Equatable {
        let user: UserMark
        let decodes: Int
        let selection: UInt64?
    }

    private var currentListingMark: ListingMark {
        ListingMark(user: currentUserMark, decodes: disassemblyRequestID, selection: selectedInstructionAddress)
    }

    /// True when the listing on screen is the listing of `route`.
    private func listingMatches(_ route: StoredSession.Route) -> Bool {
        guard let request = lastDisassemblyRequest else {
            return false
        }
        let limit = route.limit.map { AddressValue(UInt64(clamping: $0)).requestString }
        return request.target.kind == route.kind
            && request.target.value == route.value
            && request.window.limit == limit
            && request.window.from == route.from
            && request.window.to == route.to
            && request.window.bytes == route.bytes
    }

    /// Puts the filter, the selected row, the Back and Forward stacks and
    /// the surface of `session` over the listing on screen, all at once.
    /// A filter or a surface that the user chose while the session
    /// reopened stays.
    private func applyStoredView(of session: StoredSession, surfaceAtStart: SurfaceMode) {
        if instructionFilterText.isEmpty, !session.filter.isEmpty {
            instructionFilterText = session.filter
        }
        if let address = session.selectedAddress,
           let row = disassembly?.instructions.first(where: { $0.address == address }),
           visibleInstructions.contains(where: { $0.address == address }) {
            selectInstruction(row)
        }
        selectionRevealRequest += 1
        backAddressRoutes = Array(session.back.prefix(Self.maxNavigationAddressRoutes))
        forwardAddressRoutes = Array(session.forward.prefix(Self.maxNavigationAddressRoutes))
        if surfaceMode == surfaceAtStart, let mode = SurfaceMode(rawValue: session.surface) {
            surfaceMode = mode
        }
    }

    /// From now on each change is stored, a moment after it, so typing
    /// in the filter does not write each key.
    private func startSessionTracking(storesNow: Bool) {
        sessionTracking = .tracking
        if storesNow {
            saveSession()
        }
        guard sessionObservation == nil else {
            return
        }
        sessionObservation = objectWillChange
            .debounce(for: .milliseconds(500), scheduler: DispatchQueue.main)
            .sink { [weak self] _ in
                guard let self else {
                    return
                }
                // The debounce delivers on the main queue.
                MainActor.assumeIsolated {
                    self.saveSession()
                }
            }
    }

    // MARK: - Open Recent (MAC-F12)

    /// Opens an entry of Open Recent: a binary as Open Binary does, a
    /// project as Open Project does.
    public func openRecentItem(_ item: RecentItem) async {
        switch item.kind {
        case .binary:
            await loadFile(item.url)
        case .project:
            await openProject(item.url)
        }
    }

    public func clearRecentItems() {
        recentItems = RecentItems()
        defaults?.removeObject(forKey: RecentItems.defaultsKey)
    }

    private func recordRecentItem(_ kind: RecentItem.Kind, url: URL) {
        var updated = recentItems
        updated.record(kind, url: url)
        guard updated != recentItems else {
            return
        }
        recentItems = updated
        if let defaults {
            updated.save(to: defaults)
        }
    }

    /// Shows a newly loaded image: an uploaded binary with the file it
    /// was read from, or the image of `project`, which has no file of
    /// its own here.
    private func resetForLoadedImage(_ upload: ImageUploadResponse, url: URL?, project: ProjectSession? = nil) {
        selectedFileURL = url
        loadedImage = upload
        self.project = project
        functionFilterText = ""
        projectFunctions = []
        projectFunctionsHaveMore = false
        // The list of a project is asked for right after this.
        projectFunctionsLoad = project == nil ? .loaded : .loading
        projectFunctionsGeneration += 1
        // The annotations of a project are asked for after its functions.
        projectAnnotations = [:]
        annotationRedoStack = []
        lastCommentEdit = nil
        annotationEpoch += 1
        // The references belong to the project that was shown.
        references = nil
        referencesRequestID += 1
        listedFunctionsNameFilter = nil
        askedFunctionsQuery = nil
        // The strings belong to the project that was shown.
        resetProjectStrings()
        // The calls belong to the project that was shown.
        resetProjectCalls()
        // So does the coverage.
        resetProjectCoverage()
        // So does the byte search.
        resetFindBytes()
        // So do the imports.
        resetImports()
        // So do the sections.
        resetSections()
        // So does the summary of the function.
        resetFunctionSummary()
        // So do the bytes of the Data section.
        resetDataInspector()
        // So does the search.
        resetProjectSearch()
        targetKind = .section
        selectedSection = upload.defaultSection ?? upload.sections.first?.name ?? ""
        symbolText = ""
        addressText = ""
        fromText = ""
        toText = ""
        bytesText = ""
        limitFollowsDefault = true
        applyDefaultLimit(preferences.defaultDecodeLimit)
        symbolSuggestions = []
        endPaletteSymbolSearch()
        instructionFilterText = ""
        endFollowSelection()
        disassembly = nil
        pseudocode = nil
        pseudocodeListingTarget = nil
        cfg = nil
        hexData = nil
        shownSurfaceTargets.removeAll()
        shownFunctionStarts.removeAll()
        shownHexPlace = nil
        hexHighlight = nil
        latestSurfaceRequests.removeAll()
        lastDisassemblyRequest = nil
        selectedInstructionAddress = nil
        recentAddressRoutes = []
        backAddressRoutes = []
        forwardAddressRoutes = []
        activeAddressRoute = nil
        targetPreviews.reset()
        bookmarks = BookmarkList()
        bookmarkFileKey = nil
    }

    private func recordRecentRoute(for request: DisasmAPIRequest, fallbackAddress: UInt64?) {
        switch request.target.kind {
        case .address:
            recordRecentAddressRoute(AddressValue(text: request.target.value)?.rawValue ?? fallbackAddress)
        case .section, .symbol:
            recordRecentAddressRoute(fallbackAddress)
        }
    }

    private func recordRecentAddressRoute(_ address: UInt64?) {
        guard let address else {
            return
        }

        activeAddressRoute = address
        recentAddressRoutes.removeAll { $0 == address }
        recentAddressRoutes.insert(address, at: 0)
        if recentAddressRoutes.count > Self.maxRecentAddressRoutes {
            recentAddressRoutes.removeSubrange(Self.maxRecentAddressRoutes...)
        }
    }

    private func pushActiveAddressRouteForNavigation(to destination: UInt64) {
        pushAddressRouteForNavigation(from: activeAddressRoute, to: destination, clearsForward: true)
    }

    private func pushAddressRouteForNavigation(from source: UInt64?, to destination: UInt64, clearsForward: Bool) {
        guard let source, source != destination else {
            return
        }

        insertNavigationRoute(source, into: &backAddressRoutes)
        if clearsForward {
            forwardAddressRoutes = []
        }
    }

    private func insertNavigationRoute(_ address: UInt64, into routes: inout [UInt64]) {
        routes.removeAll { $0 == address }
        routes.insert(address, at: 0)
        if routes.count > Self.maxNavigationAddressRoutes {
            routes.removeSubrange(Self.maxNavigationAddressRoutes...)
        }
    }

    private var diagnosticsTargetSummary: String {
        switch targetKind {
        case .section:
            return "section \(diagnosticValue(selectedSection))"
        case .symbol:
            return "symbol \(diagnosticValue(symbolText))"
        case .address:
            return "address \(diagnosticValue(addressText))"
        }
    }

    private var diagnosticsRangeSummary: String {
        let fields = [
            ("from", fromText),
            ("to", toText),
            ("bytes", bytesText),
            ("limit", limitText)
        ]
        let populated = fields.compactMap { label, value -> String? in
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : "\(label)=\(diagnosticText(trimmed))"
        }
        return populated.isEmpty ? "default" : populated.joined(separator: ", ")
    }

    private func diagnosticsAnalysisSummary(_ analysis: AnalysisPayload) -> String {
        [
            "blocks=\(analysis.basicBlocks.count)",
            "edges=\(analysis.edges.count)",
            "calls=\(analysis.directCalls.count)",
            "branches=\(analysis.branchTargets.count)",
            "data_refs=\(analysis.dataReferences.count)",
            "indirect=\(analysis.indirectControls.count)",
            "imports=\(analysis.imports.count)",
            "cache_links=\(analysis.cacheLinks.count)",
            "objc=\(analysis.objcReferences.count)",
            "jump_tables=\(analysis.jumpTables.count)",
            "recovered_values=\(analysis.recoveredValues.count)",
        ].joined(separator: ", ")
    }

    private func diagnosticValue(_ value: String) -> String {
        diagnosticText(value)
    }

    private func diagnosticText(_ value: String) -> String {
        var redacted = value.trimmingCharacters(in: .whitespacesAndNewlines)
        for path in diagnosticsPathRedactions {
            redacted = redacted.replacingOccurrences(of: path, with: "[omitted-path]")
        }
        redacted = redacted
            .replacingOccurrences(of: "\r\n", with: "\\n")
            .replacingOccurrences(of: "\n", with: "\\n")
            .replacingOccurrences(of: "\r", with: "\\n")
        return redacted.isEmpty ? "none" : redacted
    }

    /// The paths that the report leaves out, the longest first: the
    /// loaded binary, the folder of the project the server is bound to,
    /// the folder of the last project open, also of one that the server
    /// refused, the binary or folder of the session read at launch, and
    /// the id of the open project, which is the full path of its folder
    /// as the server resolved it. Each with the folder that holds it.
    private var diagnosticsPathRedactions: [String] {
        var locations: [URL] = []
        if let selectedFileURL {
            locations.append(selectedFileURL)
        }
        for directory in [serverProjectDirectory, lastProjectDirectory, storedSessionLocation] {
            if let directory {
                locations.append(directory)
                locations.append(directory.resolvingSymlinksInPath())
            }
        }
        var paths: [String] = []
        if let id = project?.id {
            paths.append(id)
            locations.append(URL(fileURLWithPath: id))
        }
        for location in locations {
            paths.append(location.path)
            paths.append(location.deletingLastPathComponent().path)
        }
        return paths
            .filter { !$0.isEmpty && $0 != "/" }
            .sorted { $0.count > $1.count }
    }

    private func diagnosticFlag(_ value: Bool) -> String {
        value ? "yes" : "no"
    }

    private static let maxRecentAddressRoutes = 20
    private static let maxNavigationAddressRoutes = 100

    private func buildRequest() throws -> DisasmAPIRequest {
        guard loadedImage != nil else {
            throw WorkbenchValidationError("Load a Mach-O or ELF binary before requesting disassembly.")
        }

        let targetValue: String
        switch targetKind {
        case .section:
            guard !selectedSection.isEmpty else {
                throw WorkbenchValidationError("Choose a section target.")
            }
            targetValue = selectedSection
        case .symbol:
            let symbol = symbolText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !symbol.isEmpty else {
                throw WorkbenchValidationError("Enter a symbol name.")
            }
            targetValue = symbol
        case .address:
            guard let address = AddressValue(text: addressText) else {
                throw WorkbenchValidationError("Enter a valid decimal or hex decode address.")
            }
            targetValue = address.requestString
        }

        let from = targetKind == .address
            ? nil
            : try optionalIntegerRequest(fromText, label: "From")
        let to = try optionalIntegerRequest(toText, label: "To")
        let bytes = try optionalPositiveIntegerRequest(bytesText, label: "Bytes")
        let limit = try optionalPositiveIntegerRequest(limitText, label: "Limit")

        if bytes != nil && limit != nil {
            throw WorkbenchValidationError("Bytes cannot be combined with limit.")
        }
        if to != nil && (bytes != nil || limit != nil) {
            throw WorkbenchValidationError("To cannot be combined with bytes or limit.")
        }
        if targetKind != .address,
           let fromValue = AddressValue(text: fromText),
           let toValue = AddressValue(text: toText),
           toValue.rawValue <= fromValue.rawValue {
            throw WorkbenchValidationError("To must be greater than from.")
        }
        if let startHint = startAddressHint(),
           let toValue = AddressValue(text: toText),
           toValue.rawValue <= startHint.rawValue {
            throw WorkbenchValidationError("To must be greater than the decode start.")
        }

        return DisasmAPIRequest(
            target: DisasmTarget(kind: targetKind, value: targetValue),
            window: DisasmWindow(
                from: targetKind == .address ? nil : from,
                to: to,
                bytes: bytes,
                limit: limit
            ),
            options: DisasmOptions(
                includeAnnotations: includeAnnotations,
                includeValueFlow: includeValueFlow,
                includeAnalysis: includeAnalysis
            )
        )
    }

    private func startAddressHint() -> AddressValue? {
        switch targetKind {
        case .address:
            return AddressValue(text: addressText)
        case .section:
            guard let section = loadedImage?.sections.first(where: { $0.name == selectedSection }) else {
                return nil
            }
            return AddressValue(section.address)
        case .symbol:
            return AddressValue(text: fromText)
        }
    }

    private func optionalIntegerRequest(_ text: String, label: String) throws -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return nil
        }
        guard let value = AddressValue(text: trimmed) else {
            throw WorkbenchValidationError("\(label) must be a decimal or hex integer.")
        }
        return value.requestString
    }

    private func optionalPositiveIntegerRequest(_ text: String, label: String) throws -> String? {
        guard let value = try optionalIntegerRequest(text, label: label) else {
            return nil
        }
        guard let parsed = AddressValue(text: value), parsed.rawValue > 0 else {
            throw WorkbenchValidationError("\(label) must be greater than 0.")
        }
        return value
    }

    private var normalizedInstructionFilter: String {
        instructionFilterText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The text that hides rows. Empty in Find mode, which hides none.
    private var activeFilterQuery: String {
        instructionSearchMode == .filter ? normalizedInstructionFilter : ""
    }

    /// The row number of the selected instruction in the whole listing.
    private var selectedInstructionRow: Int? {
        guard let selectedInstructionAddress, let instructions = disassembly?.instructions else {
            return nil
        }
        return instructions.firstIndex(where: { $0.address == selectedInstructionAddress })
    }

    private func refreshFindMatches() {
        var matches = FindMatches.empty
        if instructionSearchMode == .find, let instructions = disassembly?.instructions {
            matches = FindMatches.matching(instructionFilterText, in: instructions)
        }
        if matches != findMatches {
            findMatches = matches
        }
    }

    private var normalizedSymbolQuery: String {
        symbolText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func reconcileSelectedInstructionWithFilter() {
        guard let disassembly, !disassembly.instructions.isEmpty else {
            selectedInstructionAddress = nil
            return
        }

        let visible = visibleInstructions
        guard !visible.isEmpty else {
            selectedInstructionAddress = nil
            return
        }

        if let selectedInstructionAddress,
           visible.contains(where: { $0.address == selectedInstructionAddress }) {
            return
        }
        selectedInstructionAddress = visible.first?.address
    }

    private func basicBlock(containing address: UInt64) -> BasicBlockSummary? {
        disassembly?.analysis?.basicBlocks.first { block in
            guard let startAddress = block.startAddress else {
                return false
            }
            guard let endAddress = block.endAddress else {
                return startAddress == address
            }
            return startAddress <= address && address < endAddress
        }
    }
}

/// A server that was started beside the server in use, with its client,
/// until it takes the place of that server or is stopped.
private struct PendingServer {
    let process: any DamselServerStarting
    let url: URL
    let client: any WorkbenchAPIClient
    let exitFlag: ServerExitFlag
}

/// Set when a server exits after its ready line while it is not yet the
/// server in use.
@MainActor
private final class ServerExitFlag {
    var exited = false
}

/// The checks on a file the user chose, before it is opened or uploaded.
/// They read the disk, so they are not tied to the main actor and
/// `loadFile` awaits them on another thread (MAC-D24).
enum LocalFileValidator {
    /// The server refuses a request body above this size
    /// (`MAX_UPLOAD_BYTES` in the server).
    static let maxUploadBytes: UInt64 = 128 * 1024 * 1024

    /// The largest file the app sends (MAC-D08). The limit applies to the
    /// whole request, so room is left for the multipart framing around
    /// the file. A larger file is refused before it is uploaded.
    static let maxFileBytes: UInt64 = maxUploadBytes - 64 * 1024

    /// The reason the file cannot be loaded, nil when it can. The upload
    /// limit is left out when the file is opened by its path, which has
    /// no such limit (#482); `uploadLimitMessage` checks it for an upload.
    static func message(for url: URL, enforcesUploadLimit: Bool = true) -> String? {
        let path = url.path
        let fileManager = FileManager.default
        var isDirectory: ObjCBool = false
        guard fileManager.fileExists(atPath: path, isDirectory: &isDirectory) else {
            return "Selected file does not exist: \(url.lastPathComponent)"
        }
        if isDirectory.boolValue {
            return "Choose a Mach-O or ELF file, not a folder: \(url.lastPathComponent)"
        }
        guard fileManager.isReadableFile(atPath: path) else {
            return "Selected file is not readable: \(url.lastPathComponent)"
        }
        if let attributes = try? fileManager.attributesOfItem(atPath: path),
           let size = attributes[.size] as? NSNumber {
            if size.uint64Value == 0 {
                return "Selected file is empty: \(url.lastPathComponent)"
            }
            if enforcesUploadLimit, let message = uploadLimitMessage(forSize: size.uint64Value, of: url) {
                return message
            }
        }
        switch headerKind(of: url) {
        case .machO, .universal, .elf64:
            return nil
        case .elf32:
            return "Selected file is a 32-bit ELF; Damsel opens ELF64 only: \(url.lastPathComponent)"
        case .unsupported:
            return "Selected file is not a Mach-O, universal or ELF64 binary: \(url.lastPathComponent)"
        }
    }

    /// The reason the file is too large to upload, nil when it fits.
    static func uploadLimitMessage(for url: URL) -> String? {
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: url.path),
              let size = attributes[.size] as? NSNumber
        else {
            return nil
        }
        return uploadLimitMessage(forSize: size.uint64Value, of: url)
    }

    private static func uploadLimitMessage(forSize size: UInt64, of url: URL) -> String? {
        guard size > maxFileBytes else {
            return nil
        }
        let limit = maxUploadBytes / (1024 * 1024)
        return "Selected file is too large for the \(limit) MiB upload limit: \(url.lastPathComponent)"
    }

    /// The format the first bytes of the file name; `.unsupported` when
    /// they cannot be read.
    private static func headerKind(of url: URL) -> BinaryHeaderKind {
        guard let handle = try? FileHandle(forReadingFrom: url) else {
            return .unsupported
        }
        defer {
            try? handle.close()
        }

        guard let header = try? handle.read(upToCount: BinaryHeaderKind.headerLength) else {
            return .unsupported
        }
        return BinaryHeaderKind.sniff([UInt8](header))
    }
}

/// How the launch went with the last session (MAC-F12).
public enum SessionRestoreOutcome: Equatable, Sendable {
    /// The preference is off: the app started empty and the stored
    /// session was cleared.
    case turnedOff
    /// A file opened the app, so the session was not reopened.
    case openedFile
    /// No session was stored, or it could not be read.
    case nothingStored
    /// The binary or the project folder is gone. The banner said so.
    case missing
    /// The session is back at its place.
    case restored
    /// A newer action of the user, or a failed open or decode, ended
    /// the restore before its place came back.
    case interrupted
}

/// One entry of the Back or Forward stack as a menu shows it. `index` is
/// its position in the stack, 0 for the nearest entry.
public struct NavigationStackEntry: Equatable, Identifiable, Sendable {
    public let index: Int
    public let address: UInt64
    public let title: String

    public init(index: Int, address: UInt64, title: String) {
        self.index = index
        self.address = address
        self.title = title
    }

    public var id: Int { index }
}

public extension InstructionRow {
    /// The address that Return or a double-click follows: the call or
    /// branch target, else the data target, else any reference that
    /// names an address.
    var followTargetAddress: UInt64? {
        for preferred in ["call", "branch", "data"] {
            if let reference = references.first(where: { $0.type == preferred && $0.target != nil }) {
                return reference.target
            }
        }
        return references.first(where: { $0.target != nil })?.target
    }
}

public struct WorkbenchValidationError: LocalizedError, Equatable, Sendable {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? {
        message
    }
}

// MARK: - Strings navigator (MAC-F27)

@MainActor
extension WorkbenchStore {
    /// The rows the Strings navigator shows: the loaded rows the filter
    /// text keeps.
    public var visibleProjectStrings: [ProjectString] {
        ProjectStringList.filter(projectStrings, by: stringFilterText)
    }

    /// The count beside the title of the Strings navigator.
    public var projectStringsCountText: String {
        let filtered = !stringFilterText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return ProjectStringList.countText(
            shown: filtered ? visibleProjectStrings.count : projectStrings.count,
            loaded: projectStrings.count,
            total: projectStringsTotal,
            filtered: filtered
        )
    }

    /// Shows the Strings navigator and asks for its first page when the
    /// open project was not asked yet.
    public func showStrings() async {
        projectNavigator = .strings
        await loadProjectStringsIfNeeded()
    }

    /// Asks for the first page of strings when the open project was not
    /// asked yet. The navigator calls this when it is shown.
    public func loadProjectStringsIfNeeded() async {
        guard project != nil, projectStringsLoad == .idle else {
            return
        }
        await loadProjectStrings()
    }

    /// Asks the server for the first page of strings of the class of the
    /// picker, in place of the rows that were listed. Without an open
    /// project the list is empty. An answer that arrives after a newer
    /// request, or after another project or binary was opened, is
    /// dropped. A refusal shows the message of the server in the
    /// navigator.
    public func loadProjectStrings() async {
        projectStringsRequestID += 1
        let requestID = projectStringsRequestID
        projectStrings = []
        projectStringsTotal = nil
        projectStringsNext = nil
        loadingStringsPageAfter = nil
        guard let opened = project else {
            projectStringsLoad = .idle
            return
        }
        projectStringsLoad = .loading
        await bootstrap()
        guard requestID == projectStringsRequestID, project?.id == opened.id else {
            return
        }
        guard let client else {
            projectStringsLoad = .failed(ProjectStringList.noServerMessage)
            return
        }
        let query = ProjectStringList.query(stringClass: projectStringClass)
        do {
            let answer = try await client.projectStrings(projectId: opened.id, query: query)
            guard requestID == projectStringsRequestID, project?.id == opened.id else {
                return
            }
            projectStrings = ProjectStringList.page(answer.strings, after: nil)
            projectStringsTotal = answer.total
            projectStringsNext = answer.next
            projectStringsLoad = .loaded
        } catch {
            guard requestID == projectStringsRequestID, project?.id == opened.id else {
                return
            }
            projectStringsLoad = .failed(error.localizedDescription)
        }
    }

    /// Adds the next page of strings: those after `next` of the last
    /// answer. Nothing is asked on the last page, while the first page
    /// loads, or while the same page is asked for already. A page that
    /// arrives after the list started again, or after another project
    /// or binary was opened, is dropped. A refusal keeps the rows.
    public func loadMoreProjectStrings() async {
        guard let opened = project,
              let client,
              let after = projectStringsNext,
              loadingStringsPageAfter != after
        else {
            return
        }
        switch projectStringsLoad {
        case .loaded:
            break
        case .failed:
            // Try Again after a refused page.
            guard !projectStrings.isEmpty else {
                return
            }
        case .idle, .loading:
            return
        }
        let requestID = projectStringsRequestID
        loadingStringsPageAfter = after
        projectStringsLoad = .loaded
        let query = ProjectStringList.query(stringClass: projectStringClass, after: after)
        do {
            let answer = try await client.projectStrings(projectId: opened.id, query: query)
            guard requestID == projectStringsRequestID,
                  project?.id == opened.id,
                  projectStringsNext == after
            else {
                return
            }
            loadingStringsPageAfter = nil
            projectStrings += ProjectStringList.page(answer.strings, after: projectStrings.last?.address)
            projectStringsTotal = answer.total
            projectStringsNext = answer.next
            projectStringsLoad = .loaded
        } catch {
            guard requestID == projectStringsRequestID,
                  project?.id == opened.id,
                  projectStringsNext == after
            else {
                return
            }
            loadingStringsPageAfter = nil
            projectStringsLoad = .failed(error.localizedDescription)
        }
    }

    /// Asks again for the page that was refused: the first page when no
    /// row is listed, the next page otherwise.
    public func retryProjectStrings() async {
        if projectStrings.isEmpty {
            await loadProjectStrings()
        } else {
            await loadMoreProjectStrings()
        }
    }

    /// Lists the strings of the class `value` (every class for nil or
    /// an empty text), from the first page. The class that is listed
    /// asks nothing.
    public func setProjectStringClass(_ value: String?) async {
        let chosen: String? = (value?.isEmpty ?? true) ? nil : value
        guard chosen != projectStringClass || projectStringsLoad == .idle else {
            return
        }
        projectStringClass = chosen
        await loadProjectStrings()
    }

    /// What a click or Return on a row of the Strings navigator does:
    /// selects the string and lists the references to it in the
    /// References panel. The listing stays where it is, because the
    /// address of a string holds data, not code; Next Reference goes to
    /// the code that uses the string. Returns true when the panel shows
    /// the answer of the server.
    @discardableResult
    public func selectProjectString(_ string: ProjectString) async -> Bool {
        await showReferencesToString(string)
    }

    /// Jump to Address in the menu of a row: goes to the address of a
    /// string on the jump path. A row of the listing is selected in
    /// place, any other address is decoded, and the place it left
    /// becomes a Back entry. The string becomes the selected string,
    /// also when the jump did not happen. Returns false when the jump
    /// did not happen.
    @discardableResult
    public func openProjectString(_ string: ProjectString) async -> Bool {
        selectedProjectStringAddress = string.address
        return await jumpReportingResult(to: string.address)
    }

    /// Lists the references to the address of a string in the
    /// References panel, and selects the string. Returns true when the
    /// panel shows the answer of the server.
    @discardableResult
    public func showReferencesToString(_ string: ProjectString) async -> Bool {
        selectedProjectStringAddress = string.address
        return await showReferences(to: string.address)
    }

    /// Lists the references to the selected string. Returns false
    /// without one.
    @discardableResult
    public func showReferencesToSelectedString() async -> Bool {
        guard let address = selectedProjectStringAddress else {
            return false
        }
        return await showReferences(to: address)
    }

    /// Whether Show Strings or Xrefs to Selected String can run, and
    /// why not.
    fileprivate func stringsCommandAvailability(_ commandID: DamselCommandID) -> DamselCommandAvailability {
        guard project != nil else {
            return .disabled(ProjectStringList.needsProjectReason)
        }
        if commandID == .stringXrefs, selectedProjectStringAddress == nil {
            return .disabled(ProjectStringList.noSelectionReason)
        }
        return .enabled
    }

    /// Empties the Strings navigator for another image or project. An
    /// answer that is still on its way is dropped. The navigator that
    /// was chosen stays.
    fileprivate func resetProjectStrings() {
        projectStringsRequestID += 1
        projectStrings = []
        projectStringsTotal = nil
        projectStringsNext = nil
        projectStringsLoad = .idle
        loadingStringsPageAfter = nil
        stringFilterText = ""
        projectStringClass = nil
        selectedProjectStringAddress = nil
    }
}

// MARK: - Calls panel (issue 402)

@MainActor
extension WorkbenchStore {
    /// The list of one direction.
    public func calls(for direction: CallDirection) -> ProjectCalls {
        switch direction {
        case .callers:
            return callers
        case .callees:
            return callees
        }
    }

    private func setCalls(_ calls: ProjectCalls, for direction: CallDirection) {
        switch direction {
        case .callers:
            callers = calls
        case .callees:
            callees = calls
        }
    }

    /// Changes one list in place.
    private func updateCalls(_ direction: CallDirection, _ change: (inout ProjectCalls) -> Void) {
        var list = self.calls(for: direction)
        change(&list)
        setCalls(list, for: direction)
    }

    /// Shows the Calls panel with `direction`, and lists that direction
    /// for the function of the selection when it was not listed yet.
    public func showCalls(_ direction: CallDirection) async {
        showsCallsPanel = true
        callsDirection = direction
        await syncCalls()
    }

    /// Closes the panel. An answer that is still on its way is dropped.
    public func closeCalls() {
        showsCallsPanel = false
        callsSyncTask?.cancel()
        callsSyncTask = nil
        resetProjectCalls()
    }

    /// Starts the check of the panel against the selection, after a short
    /// wait. A newer call ends a check that still waits, so a burst of
    /// changes asks once. A check that loads is not ended: it runs on in
    /// a task of its own, and an answer for a function that the selection
    /// has left is dropped. The task covers the wait and the check. The
    /// calls that a person asks for, `showCalls`, Try Again, Load More
    /// and the reload after a rename, do not wait. Nothing runs while the
    /// panel is closed.
    fileprivate func scheduleCallsSync() {
        guard showsCallsPanel else {
            return
        }
        callsSyncTask?.cancel()
        let delay = callsSyncDelay
        callsSyncTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            let check = Task { @MainActor in
                await self.syncCalls()
            }
            await check.value
        }
    }

    /// Makes the lists belong to the function of the selection. Another
    /// function empties both lists and asks for the shown direction. The
    /// same function asks for the shown direction when it was not asked
    /// yet. Nothing is asked without an open project or a function.
    public func syncCalls() async {
        guard showsCallsPanel else {
            return
        }
        guard project != nil, let start = selectionFunction?.start else {
            // A name filter hides the Functions list from the selection.
            // The lists stay only when that is all that changed: the
            // same instruction is selected and a filter is listed.
            let onlyTheFilterHides = project != nil
                && listedFunctionsNameFilter != nil
                && selectedInstructionAddress != nil
                && selectedInstructionAddress == callsSelectionAddress
            if callsFunctionStart != nil {
                if onlyTheFilterHides {
                    // The kept function can still be asked for the
                    // direction that was not listed yet.
                    await loadCallsIfNeeded(callsDirection)
                } else {
                    resetProjectCalls()
                }
            }
            return
        }
        if start != callsFunctionStart {
            resetProjectCalls()
            callsFunctionStart = start
        }
        callsSelectionAddress = selectedInstructionAddress
        await loadCallsIfNeeded(callsDirection)
    }

    /// Asks for the first page of `direction` when it was not asked
    /// yet for the function of the panel.
    private func loadCallsIfNeeded(_ direction: CallDirection) async {
        guard calls(for: direction).load == .idle else {
            return
        }
        await loadCalls(direction)
    }

    /// True while an answer of `requestID` for `function` of the project
    /// `projectID` still belongs to the panel.
    private func callsAnswerIsCurrent(
        _ direction: CallDirection,
        requestID: Int,
        project projectID: String,
        function: UInt64
    ) -> Bool {
        showsCallsPanel
            && callsRequestIDs[direction] == requestID
            && project?.id == projectID
            && callsFunctionStart == function
    }

    /// Asks the server for the first page of `direction` of the
    /// function of the panel, in place of the rows that were listed. An
    /// answer that arrives after a newer request, or after another
    /// function, project or binary was shown, is dropped. A refusal
    /// shows the message of the server in the panel.
    private func loadCalls(_ direction: CallDirection) async {
        guard let opened = project, let function = callsFunctionStart else {
            return
        }
        let requestID = (callsRequestIDs[direction] ?? 0) + 1
        callsRequestIDs[direction] = requestID
        var fresh = ProjectCalls()
        fresh.load = .loading
        setCalls(fresh, for: direction)
        await bootstrap()
        guard callsAnswerIsCurrent(direction, requestID: requestID, project: opened.id, function: function) else {
            return
        }
        guard let client else {
            updateCalls(direction) { $0.load = .failed(ProjectCallList.noServerMessage) }
            return
        }
        let query = ProjectCallList.query(function: function, direction: direction)
        do {
            let answer = try await client.projectCallgraph(projectId: opened.id, query: query)
            guard callsAnswerIsCurrent(direction, requestID: requestID, project: opened.id, function: function) else {
                return
            }
            var loaded = ProjectCalls()
            loaded.edges = ProjectCallList.page(answer.edges, after: nil)
            loaded.total = answer.total
            loaded.next = answer.next
            loaded.unresolved = answer.unresolved
            loaded.function = answer.function
            loaded.load = .loaded
            setCalls(loaded, for: direction)
        } catch {
            guard callsAnswerIsCurrent(direction, requestID: requestID, project: opened.id, function: function) else {
                return
            }
            updateCalls(direction) { $0.load = .failed(error.localizedDescription) }
        }
    }

    /// Adds the next page of `direction`: the edges after `next` of the
    /// last answer. Nothing is asked on the last page, while the first
    /// page loads, or while the same page is asked for already. A page
    /// that arrives after the list started again is dropped. A refusal
    /// keeps the rows.
    public func loadMoreCalls(_ direction: CallDirection) async {
        guard let opened = project,
              let function = callsFunctionStart,
              let client,
              let after = calls(for: direction).next,
              calls(for: direction).loadingMoreAfter != after
        else {
            return
        }
        switch calls(for: direction).load {
        case .loaded:
            break
        case .failed:
            // Try Again after a refused page.
            guard !calls(for: direction).edges.isEmpty else {
                return
            }
        case .idle, .loading:
            return
        }
        let requestID = callsRequestIDs[direction] ?? 0
        updateCalls(direction) {
            $0.loadingMoreAfter = after
            $0.load = .loaded
        }
        let query = ProjectCallList.query(function: function, direction: direction, after: after)
        do {
            let answer = try await client.projectCallgraph(projectId: opened.id, query: query)
            guard callsAnswerIsCurrent(direction, requestID: requestID, project: opened.id, function: function),
                  calls(for: direction).next == after
            else {
                return
            }
            updateCalls(direction) { list in
                let more = ProjectCallList.page(answer.edges, after: list.edges.last?.address)
                list.edges += more
                list.total = answer.total
                list.next = answer.next
                list.unresolved = answer.unresolved
                list.loadingMoreAfter = nil
                list.load = .loaded
            }
        } catch {
            guard callsAnswerIsCurrent(direction, requestID: requestID, project: opened.id, function: function),
                  calls(for: direction).next == after
            else {
                return
            }
            updateCalls(direction) { list in
                list.loadingMoreAfter = nil
                list.load = .failed(error.localizedDescription)
            }
        }
    }

    /// Asks again for the page that was refused: the first page when no
    /// row is listed, the next page otherwise.
    public func retryCalls(_ direction: CallDirection) async {
        if calls(for: direction).edges.isEmpty {
            await loadCalls(direction)
        } else {
            await loadMoreCalls(direction)
        }
    }

    /// What a click or Return on a row does: goes to the function of the
    /// row on the jump path. A row of the listing is selected in place,
    /// any other address is decoded, and the place it left becomes a Back
    /// entry. Returns false when the jump did not happen.
    @discardableResult
    public func openCallEdge(_ edge: ProjectCallEdge) async -> Bool {
        await jumpReportingResult(to: edge.address)
    }

    /// Go to Call Site: goes to the first instruction of the row that
    /// makes the call, on the jump path. Returns false when the row has
    /// no site or the jump did not happen.
    @discardableResult
    public func openCallSite(_ edge: ProjectCallEdge) async -> Bool {
        guard let site = edge.sites.first else {
            return false
        }
        return await jumpReportingResult(to: site)
    }

    /// Whether Show Callers and Show Callees can run, and why not.
    fileprivate func callsCommandAvailability() -> DamselCommandAvailability {
        guard project != nil else {
            return .disabled(ProjectCallList.needsProjectReason)
        }
        guard selectionFunction != nil else {
            return .disabled(ProjectCallList.noFunctionText)
        }
        return .enabled
    }

    /// Empties both lists for another function, image or project. An
    /// answer that is still on its way is dropped. The panel stays as it
    /// is.
    fileprivate func resetProjectCalls() {
        for direction in CallDirection.allCases {
            callsRequestIDs[direction] = (callsRequestIDs[direction] ?? 0) + 1
        }
        callers = ProjectCalls()
        callees = ProjectCalls()
        callsFunctionStart = nil
        callsSelectionAddress = nil
    }

    /// Asks again for the calls of the function of the panel after a
    /// rename, its undo or its redo: the answers hold the names of the
    /// functions. Both lists start again, an answer that is on its way
    /// is dropped, and the shown direction is asked for at once. The
    /// other direction is asked for when it is shown.
    fileprivate func reloadCallsAfterRename() async {
        guard showsCallsPanel, let function = callsFunctionStart else {
            return
        }
        let selection = callsSelectionAddress
        resetProjectCalls()
        callsFunctionStart = function
        callsSelectionAddress = selection
        await loadCalls(callsDirection)
    }
}

// MARK: - Coverage of the sections (issue 531)

@MainActor
extension WorkbenchStore {
    /// Asks for the sections when the open project was not asked yet. The
    /// navigator calls this when it is shown.
    public func loadProjectCoverageIfNeeded() async {
        guard project != nil, projectCoverageLoad == .idle else {
            return
        }
        await loadProjectCoverage()
    }

    /// Asks the server for the sections in place of the rows that were
    /// listed, and closes the opened section. Without an open project the
    /// list is empty. An answer that arrives after a newer request, or
    /// after another project or binary was opened, is dropped. A refusal
    /// shows the message of the server in the navigator.
    public func loadProjectCoverage() async {
        projectCoverageRequestID += 1
        let requestID = projectCoverageRequestID
        projectCoverageSections = []
        closeCoverageSection()
        guard let opened = project else {
            projectCoverageLoad = .idle
            return
        }
        projectCoverageLoad = .loading
        await bootstrap()
        guard requestID == projectCoverageRequestID, project?.id == opened.id else {
            return
        }
        guard let client else {
            projectCoverageLoad = .failed(ProjectCoverageList.noServerMessage)
            return
        }
        do {
            let answer = try await client.projectCoverage(projectId: opened.id)
            guard requestID == projectCoverageRequestID, project?.id == opened.id else {
                return
            }
            projectCoverageSections = answer.sections
            projectCoverageLoad = .loaded
        } catch {
            guard requestID == projectCoverageRequestID, project?.id == opened.id else {
                return
            }
            projectCoverageLoad = .failed(error.localizedDescription)
        }
    }

    /// A click on a section row: shows its ranges, or closes them when
    /// they show. Another section takes the place of the opened one. A
    /// section with no bytes has no ranges and does nothing.
    public func toggleCoverageSection(_ section: ProjectCoverageSection) async {
        guard section.size > 0 else {
            return
        }
        if expandedCoverageSectionID == section.id {
            closeCoverageSection()
            return
        }
        await loadCoverageDetail(of: section)
    }

    /// Asks the server for the buckets of `section` and shows its strip
    /// and ranges. An answer that arrives after the section was closed or
    /// another was opened, or after another project was opened, is
    /// dropped. A refusal shows its message under the row.
    private func loadCoverageDetail(of section: ProjectCoverageSection) async {
        coverageDetailRequestID += 1
        let requestID = coverageDetailRequestID
        coverageDetail = nil
        guard let opened = project else {
            expandedCoverageSectionID = nil
            coverageDetailLoad = .idle
            return
        }
        expandedCoverageSectionID = section.id
        coverageDetailLoad = .loading
        await bootstrap()
        guard requestID == coverageDetailRequestID, project?.id == opened.id else {
            return
        }
        guard let client else {
            coverageDetailLoad = .failed(ProjectCoverageList.noServerMessage)
            return
        }
        do {
            let answer = try await client.projectCoverageBuckets(
                projectId: opened.id,
                section: section.name,
                buckets: ProjectCoverageList.bucketCount
            )
            guard requestID == coverageDetailRequestID, project?.id == opened.id else {
                return
            }
            guard answer.section.start == section.start, answer.section.end == section.end else {
                // The server answers the first section of a name.
                coverageDetailLoad = .failed(ProjectCoverageList.sameNameMessage)
                return
            }
            coverageDetail = ProjectCoverageList.detail(from: answer)
            coverageDetailLoad = .loaded
        } catch {
            guard requestID == coverageDetailRequestID, project?.id == opened.id else {
                return
            }
            coverageDetailLoad = .failed(error.localizedDescription)
        }
    }

    /// Goes to the start of the next or the previous unexplored range of
    /// the section that holds the selected instruction (the first row of
    /// the listing without a selection). On arm64 the start is rounded up
    /// to a multiple of 4 inside the range, and a range with none is
    /// skipped. Forward goes to the first range whose address is after
    /// the selected one. Backward goes to the last range whose address is
    /// before it, which from inside a range is the address of that
    /// range. The sections are asked when they are not loaded, and
    /// the ranges of the section are asked when the navigator does not
    /// show them; the section is then opened in the navigator. The jump
    /// is on the jump path, so Back returns. Returns false when there is
    /// no such range, no section holds the address, the server refused,
    /// the selection moved while it waited, or the jump did not happen.
    /// The banner says why, except when the selection moved.
    @discardableResult
    public func stepUnexploredRange(forward: Bool) async -> Bool {
        guard !isSteppingUnexploredRange, let opened = project, let origin = functionStepOrigin else {
            return false
        }
        isSteppingUnexploredRange = true
        defer { isSteppingUnexploredRange = false }
        if projectCoverageLoad != .loaded {
            await loadProjectCoverage()
        }
        guard project?.id == opened.id, functionStepOrigin == origin else {
            return false
        }
        switch projectCoverageLoad {
        case .loaded:
            break
        case .failed(let message):
            bannerMessage = message
            return false
        case .idle, .loading:
            return false
        }
        guard let section = CoverageStep.section(holding: origin, in: projectCoverageSections) else {
            bannerMessage = CoverageStep.noSectionMessage
            return false
        }
        if !isShowingCoverageDetail(of: section) {
            await loadCoverageDetail(of: section)
        }
        guard project?.id == opened.id, functionStepOrigin == origin else {
            return false
        }
        guard isShowingCoverageDetail(of: section), let detail = coverageDetail else {
            if expandedCoverageSectionID == section.id, case .failed(let message) = coverageDetailLoad {
                bannerMessage = message
            }
            return false
        }
        // An arm64 instruction starts at a multiple of 4, so the step goes
        // to the first such address of the range.
        let alignment = CoverageStep.alignment(architecture: loadedImage?.architecture)
        let target = forward
            ? CoverageStep.nextStart(after: origin, in: detail.gaps, alignment: alignment)
            : CoverageStep.previousStart(before: origin, in: detail.gaps, alignment: alignment)
        guard let target else {
            bannerMessage = forward ? CoverageStep.noNextMessage : CoverageStep.noPreviousMessage
            return false
        }
        // A jump to a row of the listing does not clear the banner of an
        // earlier step that found no range.
        if bannerMessage == CoverageStep.noNextMessage || bannerMessage == CoverageStep.noPreviousMessage {
            bannerMessage = nil
        }
        return await jumpReportingResult(to: target)
    }

    /// Whether the ranges of `section` are loaded in the navigator state.
    private func isShowingCoverageDetail(of section: ProjectCoverageSection) -> Bool {
        expandedCoverageSectionID == section.id
            && coverageDetailLoad == .loaded
            && coverageDetail?.sectionID == section.id
    }

    /// Closes the opened section. An answer that is still on its way is
    /// dropped.
    private func closeCoverageSection() {
        coverageDetailRequestID += 1
        expandedCoverageSectionID = nil
        coverageDetail = nil
        coverageDetailLoad = .idle
    }

    /// A click on a range: goes to its first address on the jump path, so
    /// Back returns. On arm64 that is rounded up to an instruction boundary
    /// inside the range, as the step commands do. Returns false when the
    /// jump did not happen.
    @discardableResult
    public func openCoverageGap(_ gap: ProjectCoverageGap) async -> Bool {
        let alignment = CoverageStep.alignment(architecture: loadedImage?.architecture)
        return await jumpReportingResult(to: CoverageStep.targetStart(of: gap, alignment: alignment) ?? gap.start)
    }

    /// Empties the Coverage navigator for another image or project. An
    /// answer that is still on its way is dropped. The navigator that was
    /// chosen stays.
    fileprivate func resetProjectCoverage() {
        projectCoverageRequestID += 1
        projectCoverageSections = []
        projectCoverageLoad = .idle
        closeCoverageSection()
    }
}

// MARK: - Find bytes (issue 537)

@MainActor
extension WorkbenchStore {
    /// Searches the pattern of the field from the start of the image, in
    /// the section the filter names, in place of the rows that were
    /// listed. A pattern that is no pattern asks nothing and says why. An
    /// answer that arrives after a newer search, or after another image
    /// was shown, is dropped. A refusal shows the message of the server.
    public func searchBytes() async {
        findBytesRequestID += 1
        let requestID = findBytesRequestID
        let text = findBytesPattern
        let section = findBytesSection
        var state = FindBytesState()
        state.pattern = text
        state.section = section
        if let message = FindBytesPattern.problem(in: text) {
            state.load = .failed(message)
            findBytes = state
            return
        }
        guard let imageId = loadedImage?.imageId else {
            state.load = .failed(FindBytesPattern.noImageMessage)
            findBytes = state
            return
        }
        state.load = .loading
        findBytes = state
        await requestBytes(
            imageId: imageId,
            pattern: text,
            section: section,
            after: nil,
            requestID: requestID,
            keeping: []
        )
    }

    /// Asks for the next page of the last search and adds its matches to
    /// the rows. Nothing happens while a request runs or when the last
    /// answer reached the end.
    public func loadMoreBytes() async {
        guard findBytes.load != .loading,
              findBytes.truncated,
              let next = findBytes.next,
              let imageId = loadedImage?.imageId
        else {
            return
        }
        findBytesRequestID += 1
        let requestID = findBytesRequestID
        let kept = findBytes.matches
        findBytes.load = .loading
        await requestBytes(
            imageId: imageId,
            pattern: findBytes.pattern,
            section: findBytes.section,
            after: next,
            requestID: requestID,
            keeping: kept
        )
    }

    private func requestBytes(
        imageId: String,
        pattern: String,
        section: String,
        after: UInt64?,
        requestID: Int,
        keeping kept: [FindBytesMatch]
    ) async {
        await bootstrap()
        guard requestID == findBytesRequestID, loadedImage?.imageId == imageId else {
            return
        }
        guard let client else {
            findBytes.load = .failed(FindBytesPattern.noServerMessage)
            return
        }
        do {
            let answer = try await client.findBytes(
                imageId: imageId,
                pattern: pattern,
                section: section.isEmpty ? nil : section,
                after: after,
                limit: FindBytesPattern.pageSize
            )
            guard requestID == findBytesRequestID, loadedImage?.imageId == imageId else {
                return
            }
            findBytes.matches = kept + answer.matches
            findBytes.truncated = answer.truncated
            findBytes.next = answer.next
            findBytes.stopped = answer.stopped
            findBytes.load = .loaded
        } catch {
            guard requestID == findBytesRequestID, loadedImage?.imageId == imageId else {
                return
            }
            // The rows that were listed stay, and so does Load More.
            findBytes.load = .failed(error.localizedDescription)
        }
    }

    /// A click on a match: goes to its address on the jump path, so Back
    /// returns. Returns false when the jump did not happen.
    @discardableResult
    public func openFindBytesMatch(_ match: FindBytesMatch) async -> Bool {
        await jumpReportingResult(to: match.address)
    }

    /// Empties the Bytes navigator for another image or project. An answer
    /// that is still on its way is dropped. The navigator that was chosen
    /// stays.
    fileprivate func resetFindBytes() {
        findBytesRequestID += 1
        findBytes = FindBytesState()
        findBytesPattern = ""
        findBytesSection = ""
    }
}

// MARK: - Imports (issue 542)

@MainActor
extension WorkbenchStore {
    /// Asks for the first page when the list shows and nothing was asked
    /// for since the image was shown.
    public func loadImportsIfNeeded() async {
        guard loadedImage != nil, importsState.load == .idle else {
            return
        }
        await loadImports()
    }

    /// Asks for the first page of the filter of the field, in place of the
    /// rows that were listed. The rows stay until the answer. An answer
    /// that arrives after a newer request, or after another image was
    /// shown, is dropped. A refusal shows the message of the server.
    public func loadImports() async {
        importsTask?.cancel()
        importsTask = nil
        importsRequestID += 1
        await askImports(requestID: importsRequestID)
    }

    /// Asks for the next page of the last filter and adds its rows to the
    /// list. Nothing happens while a request runs or when every import is
    /// listed.
    public func loadMoreImports() async {
        guard ImportsList.hasMore(importsState),
              let imageId = loadedImage?.imageId
        else {
            return
        }
        importsRequestID += 1
        let requestID = importsRequestID
        let kept = importsState.imports
        importsState.load = .loading
        await requestImports(
            imageId: imageId,
            filter: importsState.filter,
            offset: kept.count,
            requestID: requestID,
            keeping: kept
        )
    }

    /// A click on a row: goes to the address of the import on the jump
    /// path, so Back returns. An import with no address is not opened, with
    /// no request and no banner. Returns false when the jump did not
    /// happen.
    @discardableResult
    public func openImport(_ entry: ImportEntry) async -> Bool {
        guard let address = entry.address else {
            return false
        }
        return await jumpReportingResult(to: address)
    }

    /// Starts the request for the typed filter, after a short wait. A newer
    /// text ends the wait and drops the answer of an older one. With no
    /// image the list is emptied and nothing is asked.
    fileprivate func scheduleImports() {
        importsTask?.cancel()
        importsTask = nil
        importsRequestID += 1
        let requestID = importsRequestID
        guard loadedImage != nil else {
            importsState = ImportsState()
            return
        }
        importsState.load = .loading
        let delay = importsDelay
        importsTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            await self.askImports(requestID: requestID)
        }
    }

    private func askImports(requestID: Int) async {
        guard requestID == importsRequestID else {
            return
        }
        guard let imageId = loadedImage?.imageId else {
            importsState = ImportsState()
            importsState.load = .failed(ImportsList.noImageMessage)
            return
        }
        importsState.load = .loading
        await requestImports(
            imageId: imageId,
            filter: ImportsList.queryText(importsFilterText) ?? "",
            offset: 0,
            requestID: requestID,
            keeping: []
        )
    }

    private func requestImports(
        imageId: String,
        filter: String,
        offset: Int,
        requestID: Int,
        keeping kept: [ImportEntry]
    ) async {
        await bootstrap()
        guard requestID == importsRequestID, loadedImage?.imageId == imageId else {
            return
        }
        guard let client else {
            failImports(ImportsList.noServerMessage, filter: filter, keeping: kept)
            return
        }
        do {
            let answer = try await client.imageImports(
                imageId: imageId,
                query: filter.isEmpty ? nil : filter,
                offset: offset,
                limit: ImportsList.pageSize
            )
            guard requestID == importsRequestID, loadedImage?.imageId == imageId else {
                return
            }
            importsState.filter = filter
            importsState.imports = kept + answer.imports
            importsState.total = answer.total
            importsState.load = .loaded
        } catch {
            guard requestID == importsRequestID, loadedImage?.imageId == imageId else {
                return
            }
            failImports(error.localizedDescription, filter: filter, keeping: kept)
        }
    }

    /// Says why the request failed. The rows of an earlier page stay, and
    /// so does Load More; the rows of another filter go.
    private func failImports(_ message: String, filter: String, keeping kept: [ImportEntry]) {
        if kept.isEmpty {
            importsState.filter = filter
            importsState.imports = []
            importsState.total = nil
        }
        importsState.load = .failed(message)
    }

    /// Empties the Imports navigator for another image or project. A
    /// request that is still on its way is dropped. The navigator that was
    /// chosen stays.
    fileprivate func resetImports() {
        // Clearing the field schedules a request when it held a text. The
        // lines below end that request, so the field is cleared first.
        importsFilterText = ""
        importsTask?.cancel()
        importsTask = nil
        importsRequestID += 1
        importsState = ImportsState()
    }
}

// MARK: - Sections (issue 553)

@MainActor
extension WorkbenchStore {
    /// Asks for the sections when the list shows and nothing was asked for
    /// since the image was shown.
    public func loadSectionsIfNeeded() async {
        guard loadedImage != nil, sectionsState.load == .idle else {
            return
        }
        await loadSections()
    }

    /// Asks for the sections. The rows stay until the answer. An answer
    /// that arrives after a newer request, or after another image was
    /// shown, is dropped. A refusal shows the message of the server and
    /// keeps the rows that were listed.
    public func loadSections() async {
        sectionsRequestID += 1
        let requestID = sectionsRequestID
        guard let imageId = loadedImage?.imageId else {
            sectionsState = SectionsState()
            sectionsState.load = .failed(SectionsList.noImageMessage)
            return
        }
        sectionsState.load = .loading
        await bootstrap()
        guard requestID == sectionsRequestID, loadedImage?.imageId == imageId else {
            return
        }
        guard let client else {
            sectionsState.load = .failed(SectionsList.noServerMessage)
            return
        }
        do {
            let answer = try await client.imageSections(imageId: imageId)
            guard requestID == sectionsRequestID, loadedImage?.imageId == imageId else {
                return
            }
            sectionsState.sections = answer.sections
            sectionsState.file = answer.file
            sectionsState.load = .loaded
        } catch {
            guard requestID == sectionsRequestID, loadedImage?.imageId == imageId else {
                return
            }
            sectionsState.load = .failed(error.localizedDescription)
        }
    }

    /// A click on a row: goes to the start of the section on the jump
    /// path, so Back returns. A section with no size is opened too; a
    /// zero-fill or unreadable one is not (nothing to decode). Returns
    /// false when the jump did not happen.
    @discardableResult
    public func openSection(_ entry: SectionEntry) async -> Bool {
        guard SectionsList.canOpen(entry) else {
            return false
        }
        return await jumpReportingResult(to: entry.address)
    }

    /// Empties the Sections navigator for another image or project. A
    /// request that is still on its way is dropped. The navigator that was
    /// chosen stays.
    fileprivate func resetSections() {
        sectionsRequestID += 1
        sectionsState = SectionsState()
    }
}

// MARK: - Data section (issue 543)

@MainActor
extension WorkbenchStore {
    /// Starts the check of the section against the selection, after a
    /// short wait. A newer call ends a check that still waits, so a burst
    /// of changes asks once. A check that loads is not ended: it runs on,
    /// and an answer for an address that the selection has left is
    /// dropped. Nothing runs while the section is not shown.
    fileprivate func scheduleDataInspectorSync() {
        guard dataInspectorVisible else {
            return
        }
        dataInspectorSyncTask?.cancel()
        let delay = dataInspectorSyncDelay
        dataInspectorSyncTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            let check = Task { @MainActor in
                await self.syncDataInspector()
            }
            await check.value
        }
    }

    /// The Data section tells the store when it shows and when it goes. A
    /// section that goes ends the check that waits and empties the state.
    public func setDataInspectorVisible(_ visible: Bool) {
        guard visible != dataInspectorVisible else {
            return
        }
        dataInspectorVisible = visible
        if visible {
            scheduleDataInspectorSync()
        } else {
            dataInspectorSyncTask?.cancel()
            dataInspectorSyncTask = nil
            resetDataInspector()
        }
    }

    /// Makes the section belong to the selected address. Another address
    /// empties it and asks for the bytes there. The same address is asked
    /// for once: a refusal stays until Try Again. Nothing is asked
    /// without a shown section, an image or a selection.
    public func syncDataInspector() async {
        guard dataInspectorVisible,
              loadedImage != nil,
              let address = selectedInstructionAddress
        else {
            if dataInspector != DataInspectorState() {
                resetDataInspector()
            }
            return
        }
        guard dataInspector.address != address || dataInspector.load == .idle else {
            return
        }
        await loadDataInspector(at: address)
    }

    /// Asks again for the bytes of the section after a refusal.
    public func retryDataInspector() async {
        guard dataInspectorVisible, let address = dataInspector.address else {
            return
        }
        await loadDataInspector(at: address)
    }

    /// The 64-bit value of the section as an address, in the byte order
    /// that is chosen. Nil until the bytes are there.
    public var dataPointer: DataPointer? {
        guard dataInspector.load == .loaded else {
            return nil
        }
        return DataInspector.pointer(
            in: dataInspector.bytes,
            endianness: dataEndianness,
            sections: loadedImage?.sections ?? []
        )
    }

    /// Jumps to the pointer of the section on the jump path, so Back
    /// returns. Nothing happens when no section of the image holds it.
    public func jumpToDataPointer() async {
        guard let pointer = dataPointer, pointer.section != nil else {
            return
        }
        await jump(to: pointer.value)
    }

    /// True while an answer of `requestID` for `address` of the image
    /// `imageID` still belongs to the section.
    private func dataInspectorAnswerIsCurrent(requestID: Int, image imageID: String, address: UInt64) -> Bool {
        dataInspectorRequestID == requestID
            && loadedImage?.imageId == imageID
            && dataInspector.address == address
    }

    /// Asks the server for the bytes at `address`. An answer that arrives
    /// after a newer request, or after another address or image was
    /// shown, is dropped. A refusal shows the message of the server in
    /// the section.
    private func loadDataInspector(at address: UInt64) async {
        guard let imageID = loadedImage?.imageId else {
            return
        }
        dataInspectorRequestID += 1
        let requestID = dataInspectorRequestID
        var fresh = DataInspectorState()
        fresh.address = address
        fresh.load = .loading
        dataInspector = fresh
        guard let client else {
            dataInspector.load = .failed(DataInspector.noServerMessage)
            return
        }
        do {
            let answer = try await client.hex(
                imageId: imageID,
                address: "0x" + String(address, radix: 16),
                length: DataInspector.requestLength
            )
            guard dataInspectorAnswerIsCurrent(requestID: requestID, image: imageID, address: address) else {
                return
            }
            dataInspector.bytes = DataInspector.bytes(of: answer)
            dataInspector.load = .loaded
        } catch {
            guard dataInspectorAnswerIsCurrent(requestID: requestID, image: imageID, address: address) else {
                return
            }
            dataInspector.load = .failed(error.localizedDescription)
        }
    }

    /// Empties the section for another address, image or no selection. An
    /// answer that is still on its way is dropped.
    fileprivate func resetDataInspector() {
        dataInspectorRequestID += 1
        dataInspector = DataInspectorState()
    }
}

// MARK: - Function section (issue 518)

@MainActor
extension WorkbenchStore {
    /// Starts the check of the section against the selection, after a
    /// short wait. A newer call ends a check that still waits, so a burst
    /// of changes asks once. A check that loads is not ended: it runs on,
    /// and an answer for a function that the selection has left is
    /// dropped. Nothing runs without an open project.
    fileprivate func scheduleFunctionSummarySync() {
        guard project != nil else {
            return
        }
        functionSummarySyncTask?.cancel()
        let delay = functionSummarySyncDelay
        functionSummarySyncTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            let check = Task { @MainActor in
                await self.syncFunctionSummary()
            }
            await check.value
        }
    }

    /// Makes the section belong to the function of the selection. Another
    /// function empties it and asks for that function. The same function
    /// is asked for once: a refusal stays until Try Again. Nothing is
    /// asked without an open project or a function.
    public func syncFunctionSummary() async {
        guard project != nil, let start = selectionFunction?.start else {
            // A name filter hides the Functions list from the selection.
            // The summary stays only when that is all that changed: the
            // same instruction is selected and a filter is listed.
            let onlyTheFilterHides = project != nil
                && listedFunctionsNameFilter != nil
                && selectedInstructionAddress != nil
                && selectedInstructionAddress == functionSummarySelection
            if functionSummary.function != nil && !onlyTheFilterHides {
                resetFunctionSummary()
            }
            return
        }
        if start != functionSummary.function {
            resetFunctionSummary()
            functionSummary.function = start
        }
        functionSummarySelection = selectedInstructionAddress
        guard functionSummary.load == .idle else {
            return
        }
        await loadFunctionSummary()
    }

    /// Asks again for the function of the section after a refusal.
    public func retryFunctionSummary() async {
        guard functionSummary.function != nil else {
            return
        }
        await loadFunctionSummary()
    }

    /// True while an answer of `requestID` for `function` of the project
    /// `projectID` still belongs to the section.
    private func functionSummaryAnswerIsCurrent(
        requestID: Int,
        project projectID: String,
        function: UInt64
    ) -> Bool {
        functionSummaryRequestID == requestID
            && project?.id == projectID
            && functionSummary.function == function
    }

    /// Asks the server for the summary of the function of the section.
    /// An answer that arrives after a newer request, or after another
    /// function, project or binary was shown, is dropped. A refusal shows
    /// the message of the server in the section.
    private func loadFunctionSummary() async {
        guard let opened = project, let function = functionSummary.function else {
            return
        }
        functionSummaryRequestID += 1
        let requestID = functionSummaryRequestID
        var fresh = ProjectFunctionSummaryState()
        fresh.function = function
        fresh.load = .loading
        functionSummary = fresh
        guard let client else {
            functionSummary.load = .failed(FunctionSummaryList.noServerMessage)
            return
        }
        do {
            let answer = try await client.projectSummary(projectId: opened.id, function: function)
            guard functionSummaryAnswerIsCurrent(requestID: requestID, project: opened.id, function: function) else {
                return
            }
            functionSummary.summary = answer
            functionSummary.load = .loaded
        } catch {
            guard functionSummaryAnswerIsCurrent(requestID: requestID, project: opened.id, function: function) else {
                return
            }
            functionSummary.load = .failed(error.localizedDescription)
        }
    }

    /// Empties the section for another function, image or project. An
    /// answer that is still on its way is dropped.
    fileprivate func resetFunctionSummary() {
        functionSummaryRequestID += 1
        functionSummary = ProjectFunctionSummaryState()
        functionSummarySelection = nil
    }

    /// Asks again after a rename of the function of the section, its undo
    /// or its redo: the summary holds the name.
    fileprivate func reloadFunctionSummaryAfterRename(of address: UInt64) async {
        guard functionSummary.function == address else {
            return
        }
        await loadFunctionSummary()
    }
}

// MARK: - Search the names of a project (issue 489)

@MainActor
extension WorkbenchStore {
    /// Shows the Search list and asks its field to take the focus, also
    /// when the list already shows. The server is asked when a text is
    /// typed.
    public func showSearch() async {
        projectNavigator = .search
        NotificationCenter.default.post(name: .damselFocusProjectSearchCommand, object: nil)
    }

    /// Starts the request for the typed text, after a short wait. A newer
    /// text ends the wait and drops the answer of an older one. A text
    /// without a character, or no open project, empties the list and asks
    /// nothing.
    fileprivate func scheduleProjectSearch() {
        projectSearchTask?.cancel()
        projectSearchTask = nil
        projectSearchRequestID += 1
        let requestID = projectSearchRequestID
        guard let text = ProjectSearchList.searchText(projectSearchText), project != nil else {
            clearProjectSearchAnswer()
            return
        }
        projectSearchLoad = .loading
        let delay = projectSearchDelay
        projectSearchTask = Task { [weak self] in
            guard !Task.isCancelled else {
                return
            }
            await delay()
            guard !Task.isCancelled, let self else {
                return
            }
            await self.loadProjectSearch(text, requestID: requestID)
        }
    }

    /// Asks the server for `text` and lists the answer in place of the
    /// rows of the last one. An answer that arrives after a newer text, or
    /// after another project or binary was shown, is dropped. A refusal
    /// shows the message of the server in the list.
    private func loadProjectSearch(_ text: String, requestID: Int) async {
        guard let opened = project else {
            return
        }
        await bootstrap()
        guard requestID == projectSearchRequestID, project?.id == opened.id else {
            return
        }
        guard let client else {
            clearProjectSearchAnswer()
            projectSearchLoad = .failed(ProjectSearchList.noServerMessage)
            return
        }
        do {
            let answer = try await client.projectSearch(
                projectId: opened.id,
                query: ProjectSearchList.query(text: text)
            )
            guard requestID == projectSearchRequestID, project?.id == opened.id else {
                return
            }
            projectSearchHits = answer.results
            projectSearchTotal = answer.total
            projectSearchTruncated = answer.truncated
            projectSearchLoad = .loaded
        } catch {
            guard requestID == projectSearchRequestID, project?.id == opened.id else {
                return
            }
            clearProjectSearchAnswer()
            projectSearchLoad = .failed(error.localizedDescription)
        }
    }

    private func clearProjectSearchAnswer() {
        projectSearchHits = []
        projectSearchTotal = nil
        projectSearchTruncated = false
        projectSearchLoad = .idle
    }

    /// What a click or Return on a row does: goes to the hit on the jump
    /// path, so Back returns. A function goes to its address. A symbol has
    /// no address in the answer and is decoded by its name, as a symbol of
    /// the palette is. An import has no address in this binary: it is not
    /// opened, with no request and no banner. Returns false when the jump
    /// did not happen.
    @discardableResult
    public func openProjectSearchHit(_ hit: ProjectSearchHit) async -> Bool {
        if hit.kind == "import" {
            return false
        }
        if let address = hit.address {
            return await jumpReportingResult(to: address)
        }
        return await jumpToSymbol(hit.name)
    }

    /// Empties the Search list for another image or project. An answer
    /// that is still on its way is dropped. The list that was chosen
    /// stays.
    fileprivate func resetProjectSearch() {
        projectSearchTask?.cancel()
        projectSearchTask = nil
        projectSearchRequestID += 1
        clearProjectSearchAnswer()
        projectSearchText = ""
    }
}
