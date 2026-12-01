import AppKit
import SwiftUI

/// The pseudocode surface (plan feature 20b): decompiled lines with a
/// source-address gutter and an unknown-count badge.
struct PseudocodePane: View {
    @ObservedObject var store: WorkbenchStore
    /// True beside the listing (MAC-F07): a click on a line selects its
    /// instruction, and the selected instruction marks its lines.
    var linksSelection = false
    /// The address a click on a line asked the listing to select. The
    /// selection change that follows must not scroll this pane: the
    /// clicked line would move away from the pointer.
    @State private var clickedAddress: UInt64? = nil

    /// Beside the listing the pane shows only the pseudocode of that
    /// listing, in the header and in the lines alike.
    private var shownPseudocode: PseudocodeResponse? {
        linksSelection ? store.pseudocodeForSplit : store.pseudocode
    }

    var body: some View {
        VStack(spacing: 0) {
            surfaceHeader
            Divider()
            content
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            if linksSelection {
                Task { await store.loadPseudocodeForSplitIfNeeded() }
            }
            // The pseudocode follows the selection while it shows (MAC-F08).
            store.scheduleFollowSelection()
        }
        .onChange(of: store.disassembly?.target) { _, _ in
            // Another listing is on screen: its pseudocode goes beside it.
            if linksSelection {
                Task { await store.reloadPseudocodeForSplit() }
            }
        }
    }

    private var surfaceHeader: some View {
        HStack(spacing: 10) {
            Button {
                Task { await store.loadPseudocode() }
            } label: {
                // Beside the listing the pane is narrow: the button
                // shows its symbol only.
                if linksSelection {
                    Image(systemName: "play.fill")
                } else {
                    Label("Decompile", systemImage: "play.fill")
                }
            }
            .disabled(store.loadedImage == nil)
            .help("Decompile")
            .accessibilityLabel("Decompile")

            if let pseudocode = shownPseudocode {
                Text(pseudocode.function)
                    .font(.system(.headline, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 0)
                Text("\(pseudocode.lines.count) lines")
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                if pseudocode.unknownCount > 0 {
                    Text("\(pseudocode.unknownCount) unknown")
                        .font(.caption.weight(.semibold))
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.orange.opacity(0.25), in: Capsule())
                } else {
                    Text("clean")
                        .font(.caption.weight(.semibold))
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.green.opacity(0.2), in: Capsule())
                }
            } else {
                Spacer()
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private var content: some View {
        if linksSelection, let pseudocode = shownPseudocode {
            linkedLines(pseudocode)
        } else if linksSelection {
            SurfaceEmptyState(
                systemImage: "curlybraces.square",
                title: "No pseudocode for this listing",
                message: "Press Decompile to show pseudocode for this listing."
            )
        } else if let pseudocode = shownPseudocode {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(pseudocode.lines.enumerated()), id: \.offset) { _, line in
                        HStack(alignment: .top, spacing: 12) {
                            Text(line.addressLabel ?? "")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(.secondary)
                                .frame(width: 90, alignment: .trailing)
                            Text(line.text)
                                .font(.system(size: 12, design: .monospaced))
                                .textSelection(.enabled)
                        }
                    }
                }
                .padding(14)
            }
        } else {
            SurfaceEmptyState(
                systemImage: "curlybraces.square",
                title: "No pseudocode loaded",
                message: "Set a symbol or address target and press Decompile."
            )
        }
    }

    /// The lines beside the listing. The lines that name the address of
    /// the selected instruction are marked, and the first of them is
    /// brought into view when the selection changes.
    private func linkedLines(_ pseudocode: PseudocodeResponse) -> some View {
        let marked = Set(store.highlightedPseudocodeLines)
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(pseudocode.lines.enumerated()), id: \.offset) { index, line in
                        linkedLine(line, isMarked: marked.contains(index))
                            .id(index)
                    }
                }
                .padding(14)
            }
            .onChange(of: store.selectedInstructionAddress) { _, selected in
                let cameFromClick = selected != nil && selected == clickedAddress
                clickedAddress = nil
                guard !cameFromClick else {
                    return
                }
                // Without an anchor the view moves only as far as it
                // must, and not at all when the line shows already.
                if let first = store.highlightedPseudocodeLines.first {
                    proxy.scrollTo(first)
                }
            }
        }
    }

    private func copyToPasteboard(_ text: String) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        if !pasteboard.setString(text, forType: .string) {
            NSSound.beep()
        }
    }

    @ViewBuilder
    private func linkedLine(_ line: PseudocodeLine, isMarked: Bool) -> some View {
        let row = HStack(alignment: .top, spacing: 12) {
            Text(line.addressLabel ?? "")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(.secondary)
                .frame(width: 90, alignment: .trailing)
            Text(line.text)
                .font(.system(size: 12, design: .monospaced))
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(isMarked ? Color.accentColor.opacity(0.28) : Color.clear)
        .contentShape(Rectangle())
        .contextMenu {
            // The lines take clicks here, so their text cannot be
            // selected. The menu copies it.
            Button("Copy Line") {
                copyToPasteboard(line.text)
            }
            Button("Copy All") {
                copyToPasteboard(PseudocodeLink.text(of: store.pseudocodeForSplit?.lines ?? []))
            }
        }

        let traits: AccessibilityTraits = isMarked ? [.isButton, .isSelected] : [.isButton]

        if let address = PseudocodeLink.firstSourceAddress(of: line) {
            row
                .onTapGesture {
                    clickedAddress = address
                    Task { _ = await store.selectPseudocodeLine(line) }
                }
                .help("Click to select the instruction of this line")
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(traits)
                .accessibilityAction {
                    Task { _ = await store.selectPseudocodeLine(line) }
                }
        } else {
            row
        }
    }
}

/// The graph surface (plan feature 20c): the control-flow canvas —
/// blocks laid out by longest-path layering, edges drawn as arrows
/// (taken solid, fallthrough dashed, loop-closing orange). The outline
/// lists the same blocks as text, for VoiceOver and the keyboard.
/// A click selects a block, the arrow keys move the selection and Return
/// or a double click goes to it (MAC-F09).
struct CFGCanvasView: View {
    @ObservedObject var store: WorkbenchStore
    @State private var showsOutline = false
    /// True while the canvas has the keyboard: the arrow keys and Return
    /// go to the blocks.
    @FocusState private var canvasHasFocus: Bool

    var body: some View {
        VStack(spacing: 0) {
            surfaceHeader
            Divider()
            content
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            // The graph follows the selection while it shows (MAC-F08).
            store.scheduleFollowSelection()
        }
    }

    private var surfaceHeader: some View {
        HStack(spacing: 10) {
            Button {
                Task { await store.loadCfg() }
            } label: {
                Label("Build Graph", systemImage: "point.3.connected.trianglepath.dotted")
            }
            .disabled(store.loadedImage == nil)

            if let cfg = store.cfg {
                Text(cfg.function)
                    .font(.system(.headline, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Text("\(cfg.blocks.count) blocks · \(cfg.edges.count) edges")
                    .foregroundStyle(.secondary)
                Picker("Graph form", selection: $showsOutline) {
                    Text("Canvas").tag(false)
                    Text("Outline").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .help("Show the graph as a drawing or as a list of blocks")
            } else {
                Spacer()
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private var content: some View {
        if let cfg = store.cfg, showsOutline {
            outline(cfg)
        } else if let cfg = store.cfg {
            let placements = CfgLayout.placements(for: cfg)
            let size = CfgLayout.canvasSize(for: placements)
            let backEdgeIDs = CfgLayout.backEdgeIDs(for: cfg)
            // The first placement wins if the server repeats an address.
            let placementByAddress = Dictionary(
                placements.map { ($0.blockAddress, $0) },
                uniquingKeysWith: { first, _ in first }
            )
            let selectedAddress = store.selectedGraphBlock?.address
            let markedAddress = store.markedGraphBlockAddress
            ScrollViewReader { proxy in
                ScrollView([.horizontal, .vertical]) {
                    ZStack {
                        Canvas { context, _ in
                            // Edges under blocks.
                            for edge in cfg.edges {
                                guard
                                    let from = placementByAddress[edge.from],
                                    let to = placementByAddress[edge.to]
                                else { continue }
                                drawEdge(
                                    &context,
                                    from: from,
                                    to: to,
                                    kind: backEdgeIDs.contains(edge.id) ? "loop" : edge.kind
                                )
                            }
                        }
                        .frame(width: size.width, height: size.height)
                        // The blocks carry the spoken summaries.
                        .accessibilityHidden(true)

                        ForEach(placements, id: \.blockAddress) { placement in
                            if let block = cfg.blocks.first(where: { $0.address == placement.blockAddress }) {
                                blockView(
                                    block,
                                    isSelected: block.address == selectedAddress,
                                    isMarked: block.address == markedAddress
                                )
                                    .id(block.address)
                                    .onTapGesture(count: 2) { open(block) }
                                    .onTapGesture { select(block) }
                                    .accessibilityElement(children: .ignore)
                                    .accessibilityLabel(
                                        CfgAccessibility.label(for: block, edges: cfg.edges, backEdgeIDs: backEdgeIDs)
                                    )
                                    .accessibilityAddTraits(blockTraits(isSelected: block.address == selectedAddress))
                                    .accessibilityAction { open(block) }
                                    .help("Click to select this block, double-click to open it in the disassembly")
                                    .position(
                                        x: CfgLayout.origin(for: placement).x + CfgLayout.blockWidth / 2,
                                        y: CfgLayout.origin(for: placement).y + CfgLayout.blockHeight / 2
                                    )
                            }
                        }
                    }
                    .frame(width: size.width, height: size.height)
                    .padding(8)
                }
                .focusable()
                .focused($canvasHasFocus)
                // The columns go from left to right, so Right and Left
                // follow the edges.
                .onKeyPress(.rightArrow) { step(.successor) }
                .onKeyPress(.leftArrow) { step(.predecessor) }
                .onKeyPress(.downArrow) { step(.nextInLayer) }
                .onKeyPress(.upArrow) { step(.previousInLayer) }
                .onKeyPress(.return) { goToSelectedBlock() }
                .onChange(of: store.selectedGraphBlockAddress) { _, address in
                    if let address {
                        proxy.scrollTo(address)
                    }
                }
            }
        } else {
            SurfaceEmptyState(
                systemImage: "point.3.connected.trianglepath.dotted",
                title: "No graph loaded",
                message: "Set a symbol or address target and press Build Graph."
            )
        }
    }

    /// The graph as a list: one row per block with the summary that
    /// VoiceOver speaks on the canvas (MAC-D18).
    private func outline(_ cfg: CfgResponse) -> some View {
        let backEdgeIDs = CfgLayout.backEdgeIDs(for: cfg)
        return List(cfg.blocks) { block in
            Button {
                open(block)
            } label: {
                Text(CfgAccessibility.label(for: block, edges: cfg.edges, backEdgeIDs: backEdgeIDs))
                    .font(.system(size: 12, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Open this block in the disassembly")
        }
    }

    /// Shows the block's first instruction in the disassembly, on the
    /// jump path, so Back returns.
    private func open(_ block: CfgBlock) {
        Task { _ = await store.openGraphBlock(block) }
    }

    /// Selects the block, and its first instruction in the listing, and
    /// gives the canvas the keyboard.
    private func select(_ block: CfgBlock) {
        canvasHasFocus = true
        store.selectGraphBlock(block)
    }

    /// An arrow key: moves the selected block, or beeps at the end.
    private func step(_ move: CfgMove) -> KeyPress.Result {
        if !store.moveGraphSelection(move) {
            NSSound.beep()
        }
        return .handled
    }

    /// Return: goes to the selected block.
    private func goToSelectedBlock() -> KeyPress.Result {
        guard store.commandAvailability(for: .goToGraphBlock).isEnabled else {
            return .ignored
        }
        Task { _ = await store.openSelectedGraphBlock() }
        return .handled
    }

    private func blockTraits(isSelected: Bool) -> AccessibilityTraits {
        isSelected ? [.isButton, .isSelected] : [.isButton]
    }

    /// A block. The selected block has a thick accent border, and the
    /// block of the selected instruction an accent background.
    private func blockView(_ block: CfgBlock, isSelected: Bool, isMarked: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(block.address)
                .font(.system(size: 10, design: .monospaced).weight(.semibold))
            Text("\(block.statements) stmts")
                .font(.system(size: 10, design: .monospaced))
                .foregroundStyle(.secondary)
            Text(block.terminator)
                .font(.system(size: 9, design: .monospaced))
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(terminatorColor(block.terminator).opacity(0.2), in: Capsule())
        }
        .frame(width: CfgLayout.blockWidth, height: CfgLayout.blockHeight, alignment: .topLeading)
        .padding(8)
        .background(isMarked ? Color.accentColor.opacity(0.22) : Color(nsColor: .controlBackgroundColor))
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .strokeBorder(
                    isSelected ? Color.accentColor : terminatorColor(block.terminator),
                    lineWidth: isSelected ? 3 : 1.2
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: 6))
    }

    private func terminatorColor(_ kind: String) -> Color {
        switch kind {
        case "return": .green
        case "cond_branch": .purple
        case "branch": .blue
        case "trap": .red
        default: .gray
        }
    }

    private func drawEdge(
        _ context: inout GraphicsContext,
        from: CfgLayout.Placement,
        to: CfgLayout.Placement,
        kind: String
    ) {
        let fromPoint = CGPoint(
            x: CfgLayout.origin(for: from).x + CfgLayout.blockWidth / 2,
            y: CfgLayout.origin(for: from).y + CfgLayout.blockHeight
        )
        let toPoint = CGPoint(
            x: CfgLayout.origin(for: to).x + CfgLayout.blockWidth / 2,
            y: CfgLayout.origin(for: to).y
        )
        var path = Path()
        let mid = (fromPoint.y + toPoint.y) / 2
        path.move(to: fromPoint)
        path.addCurve(
            to: toPoint,
            control1: CGPoint(x: fromPoint.x, y: mid),
            control2: CGPoint(x: toPoint.x, y: mid)
        )
        let color: Color
        let dash: [CGFloat]
        switch kind {
        case "loop":
            color = .orange
            dash = [2, 3]
        case "taken":
            color = .purple
            dash = []
        case "fallthrough":
            color = .blue
            dash = [4, 3]
        default:
            color = .gray
            dash = []
        }
        let style = StrokeStyle(lineWidth: 1.4, dash: dash)
        context.stroke(path, with: .color(color.opacity(0.7)), style: style)
        // Arrowhead.
        var arrow = Path()
        arrow.addLines([
            CGPoint(x: toPoint.x - 4, y: toPoint.y + 6),
            CGPoint(x: toPoint.x, y: toPoint.y),
            CGPoint(x: toPoint.x + 4, y: toPoint.y + 6),
        ])
        context.stroke(arrow, with: .color(color.opacity(0.7)), lineWidth: 1.4)
    }
}

/// The hex surface (plan feature 20b): address + length controls over
/// 16-byte rows (address, hex pairs, ascii).
struct HexView: View {
    @ObservedObject var store: WorkbenchStore

    var body: some View {
        VStack(spacing: 0) {
            surfaceHeader
            Divider()
            content
        }
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private var surfaceHeader: some View {
        HStack(spacing: 10) {
            TextField("Address (0x…)", text: $store.hexAddressText)
                .font(.system(size: 12, design: .monospaced))
                .frame(width: 160)
                .onSubmit { Task { await store.loadHex() } }
            TextField("Length", text: $store.hexLengthText)
                .font(.system(size: 12, design: .monospaced))
                .frame(width: 70)
                .onSubmit { Task { await store.loadHex() } }
            Button {
                Task { await store.loadHex() }
            } label: {
                Label("Read", systemImage: "arrow.down.doc")
            }
            .disabled(store.loadedImage == nil)
            if let hexData = store.hexData {
                Spacer()
                Text("\(hexData.section) · \(hexData.length) bytes")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(.secondary)
            } else {
                Spacer()
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private var content: some View {
        if let hexData = store.hexData {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1) {
                    ForEach(hexData.rows) { row in
                        HStack(alignment: .top, spacing: 14) {
                            Text(row.address)
                                .foregroundStyle(.secondary)
                                .frame(width: 90, alignment: .trailing)
                            Text(hexText(for: row))
                                .frame(width: 330, alignment: .leading)
                            Text(row.ascii)
                                .foregroundStyle(.secondary)
                        }
                        .font(.system(size: 11, design: .monospaced))
                        .textSelection(.enabled)
                        .padding(.vertical, 1)
                    }
                }
                .padding(14)
            }
        } else {
            SurfaceEmptyState(
                systemImage: "square.grid.3x3.middle.left",
                title: "No bytes loaded",
                message: "Enter an address (or leave blank for the text section) and press Read."
            )
        }
    }
}

extension HexView {
    /// The row's hex pairs, with the bytes Show in Hex marked (MAC-F28)
    /// on a tinted background.
    fileprivate func hexText(for row: HexRow) -> AttributedString {
        guard let marked = store.hexHighlightIndexes(in: row) else {
            return AttributedString(row.hexText)
        }
        var text = AttributedString()
        for (index, pair) in row.hex.enumerated() {
            if index > 0 {
                text.append(AttributedString(" "))
            }
            var piece = AttributedString(pair)
            if marked.contains(index) {
                piece.swiftUI.backgroundColor = Color.accentColor.opacity(0.4)
            }
            text.append(piece)
        }
        return text
    }
}

/// Shared empty state for the surfaces.
struct SurfaceEmptyState: View {
    let systemImage: String
    let title: String
    let message: String

    var body: some View {
        VStack(spacing: 10) {
            Image(systemName: systemImage)
                .font(.system(size: 34, weight: .light))
                .foregroundStyle(.secondary)
            Text(title)
                .font(.headline)
            Text(message)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
