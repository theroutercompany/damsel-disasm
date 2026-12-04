import AppKit
import SwiftUI

struct VirtualizedInstructionTable: NSViewRepresentable {
    var instructions: [InstructionRow]
    var selectedAddress: UInt64?
    /// Changes when the selected row must come into view again.
    var revealRequest: Int
    /// The image's architecture, which decides if rows can be copied as
    /// bytes.
    var architecture: String?
    /// The rows Find marks (MAC-F19). Empty when Find is off.
    var findMatches: FindMatches
    /// The name of each bookmark by its address (MAC-F11). A row with a
    /// bookmark has a bar at its leading edge.
    var bookmarkNames: [UInt64: String]
    /// Shows a label line above each instruction at the address of a
    /// symbol (MAC-F13).
    var showsLabels: Bool
    /// The font size, the row height and the case of the addresses, from
    /// the preferences (MAC-F21).
    var style: ListingStyle
    var onSelect: (InstructionRow) -> Void
    var routeForInstruction: (InstructionRow) -> WorkbenchRoute
    var onFollow: (InstructionRow) -> Void
    var onShowInHex: (InstructionRow) -> Void
    var onShowTargetInHex: (InstructionRow) -> Void
    var onToggleBookmark: (InstructionRow) -> Void
    var onRenameBookmark: (InstructionRow) -> Void
    /// Lists the references to an instruction when its second argument
    /// is true (MAC-F10). Returns false when they cannot be listed.
    var onShowReferences: (InstructionRow, Bool) -> Bool

    func makeCoordinator() -> Coordinator {
        let coordinator = Coordinator(
            onSelect: onSelect,
            routeForInstruction: routeForInstruction,
            onFollow: onFollow,
            onShowInHex: onShowInHex,
            onShowTargetInHex: onShowTargetInHex,
            onToggleBookmark: onToggleBookmark,
            onRenameBookmark: onRenameBookmark
        )
        coordinator.onShowReferences = onShowReferences
        return coordinator
    }

    func makeNSView(context: Context) -> NSScrollView {
        let tableView = InstructionNSTableView()
        tableView.delegate = context.coordinator
        tableView.dataSource = context.coordinator
        tableView.headerView = NSTableHeaderView()
        tableView.rowHeight = CGFloat(style.rowHeight)
        tableView.intercellSpacing = NSSize(width: 0, height: 0)
        tableView.usesAlternatingRowBackgroundColors = false
        tableView.allowsColumnResizing = true
        tableView.allowsColumnReordering = false
        // Several rows can be selected and copied together (MAC-F16).
        tableView.allowsMultipleSelection = true
        tableView.selectionHighlightStyle = .regular
        tableView.gridStyleMask = [.solidHorizontalGridLineMask]
        tableView.gridColor = NSColor.separatorColor.withAlphaComponent(0.28)
        tableView.backgroundColor = .textBackgroundColor
        tableView.setAccessibilityLabel("Instructions")
        tableView.copySelection = {
            context.coordinator.copySelectedRow()
        }
        // Return and a double-click follow the row's target (MAC-F04).
        tableView.followSelection = {
            context.coordinator.followSelectedRow()
        }
        // X lists the references to the selected row (MAC-F10).
        tableView.showReferencesOfSelection = { asks in
            context.coordinator.showReferencesOfSelectedRow(asks: asks)
        }
        // The arrow keys step over the label lines, and a label line has
        // no menu (MAC-F13).
        tableView.moveSelection = { step in
            context.coordinator.moveSelection(step)
        }
        tableView.isLabelRow = { row in
            context.coordinator.layout.isLabelRow(row)
        }
        tableView.target = context.coordinator
        tableView.doubleAction = #selector(Coordinator.followClickedRow(_:))

        addColumn("address", title: "Address", width: 138, minWidth: 112, to: tableView)
        addColumn("opcode", title: "Opcode", width: CGFloat(OpcodeColumnWidth.baseWidth), minWidth: 104, to: tableView)
        addColumn("instruction", title: "Instruction", width: 520, minWidth: 260, to: tableView)
        addColumn("comment", title: "Comment", width: 280, minWidth: 80, to: tableView)
        // Only the Instruction column has the autoresizing mask, so it
        // keeps following the window width with Comment after it.
        tableView.columnAutoresizingStyle = .uniformColumnAutoresizingStyle

        let menu = NSMenu()
        menu.delegate = context.coordinator
        let followTarget = NSMenuItem(
            title: "Follow Target",
            action: #selector(Coordinator.followTarget(_:)),
            keyEquivalent: ""
        )
        followTarget.target = context.coordinator
        menu.addItem(followTarget)

        let showInHex = NSMenuItem(
            title: "Show in Hex",
            action: #selector(Coordinator.showInHex(_:)),
            keyEquivalent: ""
        )
        showInHex.target = context.coordinator
        menu.addItem(showInHex)

        let showTargetInHex = NSMenuItem(
            title: "Show Target in Hex",
            action: #selector(Coordinator.showTargetInHex(_:)),
            keyEquivalent: ""
        )
        showTargetInHex.target = context.coordinator
        menu.addItem(showTargetInHex)
        menu.addItem(.separator())

        let toggleBookmark = NSMenuItem(
            title: "Toggle Bookmark",
            action: #selector(Coordinator.toggleBookmark(_:)),
            keyEquivalent: ""
        )
        toggleBookmark.target = context.coordinator
        menu.addItem(toggleBookmark)

        let renameBookmark = NSMenuItem(
            title: "Rename Bookmark...",
            action: #selector(Coordinator.renameBookmark(_:)),
            keyEquivalent: ""
        )
        renameBookmark.target = context.coordinator
        menu.addItem(renameBookmark)
        menu.addItem(.separator())

        let copyAddress = NSMenuItem(
            title: "Copy Address",
            action: #selector(Coordinator.copyAddress(_:)),
            keyEquivalent: ""
        )
        copyAddress.target = context.coordinator
        menu.addItem(copyAddress)

        let copyInstruction = NSMenuItem(
            title: "Copy Instruction",
            action: #selector(Coordinator.copyInstruction(_:)),
            keyEquivalent: ""
        )
        copyInstruction.target = context.coordinator
        menu.addItem(copyInstruction)

        let copyRow = NSMenuItem(
            title: "Copy Row",
            action: #selector(Coordinator.copyRow(_:)),
            keyEquivalent: ""
        )
        copyRow.target = context.coordinator
        menu.addItem(copyRow)

        let copyRoute = NSMenuItem(
            title: "Copy Route",
            action: #selector(Coordinator.copyRoute(_:)),
            keyEquivalent: ""
        )
        copyRoute.target = context.coordinator
        menu.addItem(copyRoute)

        // The selected rows in a form for notes, scripts and tests.
        let copyAsMenu = NSMenu(title: "Copy As")
        for format in InstructionCopyFormat.allCases {
            let item = NSMenuItem(
                title: format.title,
                action: #selector(Coordinator.copyAs(_:)),
                keyEquivalent: ""
            )
            item.target = context.coordinator
            item.representedObject = format.rawValue
            copyAsMenu.addItem(item)
        }
        let copyAs = NSMenuItem(title: "Copy As", action: nil, keyEquivalent: "")
        copyAs.submenu = copyAsMenu
        menu.addItem(copyAs)
        tableView.menu = menu

        let scrollView = NSScrollView()
        scrollView.documentView = tableView
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = true
        scrollView.backgroundColor = .textBackgroundColor

        context.coordinator.tableView = tableView
        context.coordinator.setStyle(style)
        context.coordinator.setListing(instructions, showsLabels: showsLabels)
        context.coordinator.fitOpcodeColumn()
        context.coordinator.selectedAddress = selectedAddress
        context.coordinator.revealRequest = revealRequest
        context.coordinator.architecture = architecture
        context.coordinator.findMatches = findMatches
        context.coordinator.bookmarkNames = bookmarkNames
        tableView.reloadData()
        context.coordinator.syncSelection(animated: false)

        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        guard let tableView = scrollView.documentView as? NSTableView else {
            return
        }

        // The rows of the table change with the instructions and when
        // label lines come or go (MAC-F13).
        let rowsChanged = context.coordinator.setListing(instructions, showsLabels: showsLabels)
        // The fonts, the row height and the case of the addresses follow
        // the preferences (MAC-F21).
        let styleChanged = context.coordinator.setStyle(style)
        // A table that was just created shows its selection once: the
        // surface is rebuilt each time the user returns to it.
        let scrollsToSelection = context.coordinator.needsInitialScroll
            || InstructionTableScroll.shouldScrollToSelection(
                previousSelection: context.coordinator.selectedAddress,
                selection: selectedAddress,
                rowsChanged: rowsChanged,
                revealRequested: context.coordinator.revealRequest != revealRequest
            )
        context.coordinator.needsInitialScroll = false
        context.coordinator.revealRequest = revealRequest
        context.coordinator.selectedAddress = selectedAddress
        context.coordinator.architecture = architecture
        let findMatchesChanged = context.coordinator.findMatches != findMatches
        context.coordinator.findMatches = findMatches
        let bookmarksChanged = context.coordinator.bookmarkNames != bookmarkNames
        context.coordinator.bookmarkNames = bookmarkNames
        context.coordinator.onSelect = onSelect
        context.coordinator.routeForInstruction = routeForInstruction
        context.coordinator.onFollow = onFollow
        context.coordinator.onShowInHex = onShowInHex
        context.coordinator.onShowTargetInHex = onShowTargetInHex
        context.coordinator.onToggleBookmark = onToggleBookmark
        context.coordinator.onRenameBookmark = onRenameBookmark
        context.coordinator.onShowReferences = onShowReferences

        if rowsChanged || styleChanged {
            // The Opcode column follows the longest opcode text.
            context.coordinator.fitOpcodeColumn()
        }

        if rowsChanged {
            // Every row has the height of the style (MAC-F21).
            tableView.rowHeight = CGFloat(style.rowHeight)
            tableView.reloadData()
            // The old row numbers mean other instructions now.
            tableView.deselectAll(nil)
        } else if styleChanged {
            // The same rows in another style. The selection stays.
            context.coordinator.restyleRows()
        } else if findMatchesChanged || bookmarksChanged {
            // The rows on screen take or lose their Find mark and their
            // bookmark bar.
            context.coordinator.reloadVisibleRows()
        }

        context.coordinator.syncSelection(animated: scrollsToSelection)
    }

    private func addColumn(
        _ identifier: String,
        title: String,
        width: CGFloat,
        minWidth: CGFloat,
        to tableView: NSTableView
    ) {
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(identifier))
        column.title = title
        column.width = width
        column.minWidth = minWidth
        column.resizingMask = identifier == "instruction" ? .autoresizingMask : .userResizingMask
        tableView.addTableColumn(column)
    }

    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate, NSMenuItemValidation {
        /// The instructions the table shows. `setListing` changes them
        /// together with `layout`.
        private(set) var instructions: [InstructionRow] = []
        private(set) var showsLabels = true
        /// The rows of the table: the instructions and their label lines
        /// (MAC-F13). A row number of the table is a row of this layout.
        /// It is an index into `instructions` only after `layout` has
        /// converted it.
        private(set) var layout = ListingLayout.empty
        var selectedAddress: UInt64?
        var onSelect: (InstructionRow) -> Void
        var routeForInstruction: (InstructionRow) -> WorkbenchRoute
        var onFollow: (InstructionRow) -> Void
        var onShowInHex: (InstructionRow) -> Void
        var onShowTargetInHex: (InstructionRow) -> Void
        var onToggleBookmark: (InstructionRow) -> Void
        var onRenameBookmark: (InstructionRow) -> Void
        var onShowReferences: (InstructionRow, Bool) -> Bool = { _, _ in false }
        weak var tableView: NSTableView?
        /// True until the first update after the table was created.
        var needsInitialScroll = true
        var revealRequest = 0
        var architecture: String?
        var findMatches = FindMatches.empty
        var bookmarkNames: [UInt64: String] = [:]
        /// What the selected instruction uses. Rows that share one of
        /// these are tinted (MAC-F18).
        private var selectedOperandKeys: Set<String> = []
        private var operandKeysAddress: UInt64?

        private var suppressSelectionCallback = false
        /// The style of the rows (MAC-F21). `setStyle` changes it
        /// together with the fonts.
        private(set) var style = ListingStyle.standard
        private var rowFont = Coordinator.rowFont(for: .standard)
        private var headerFont = Coordinator.headerFont(for: .standard)
        private var labelFont = Coordinator.labelFont(for: .standard)
        private let labelRowIdentifier = NSUserInterfaceItemIdentifier("label-line")

        init(
            onSelect: @escaping (InstructionRow) -> Void,
            routeForInstruction: @escaping (InstructionRow) -> WorkbenchRoute,
            onFollow: @escaping (InstructionRow) -> Void,
            onShowInHex: @escaping (InstructionRow) -> Void,
            onShowTargetInHex: @escaping (InstructionRow) -> Void,
            onToggleBookmark: @escaping (InstructionRow) -> Void,
            onRenameBookmark: @escaping (InstructionRow) -> Void
        ) {
            self.onSelect = onSelect
            self.routeForInstruction = routeForInstruction
            self.onFollow = onFollow
            self.onShowInHex = onShowInHex
            self.onShowTargetInHex = onShowTargetInHex
            self.onToggleBookmark = onToggleBookmark
            self.onRenameBookmark = onRenameBookmark
        }

        private static func rowFont(for style: ListingStyle) -> NSFont {
            NSFont.monospacedSystemFont(ofSize: CGFloat(style.fontSize), weight: .regular)
        }

        /// The font of the Address and the Opcode columns.
        private static func headerFont(for style: ListingStyle) -> NSFont {
            NSFont.monospacedSystemFont(ofSize: CGFloat(style.secondaryFontSize), weight: .semibold)
        }

        private static func labelFont(for style: ListingStyle) -> NSFont {
            NSFont.monospacedSystemFont(ofSize: CGFloat(style.fontSize), weight: .semibold)
        }

        /// Takes the style of the rows. Returns true when it changed.
        @discardableResult
        func setStyle(_ style: ListingStyle) -> Bool {
            guard self.style != style else {
                return false
            }
            self.style = style
            rowFont = Self.rowFont(for: style)
            headerFont = Self.headerFont(for: style)
            labelFont = Self.labelFont(for: style)
            return true
        }

        /// Shows the rows of the table in the current style. The rows
        /// and the selection stay as they are.
        func restyleRows() {
            guard let tableView else {
                return
            }
            let height = CGFloat(style.rowHeight)
            if tableView.rowHeight != height {
                setRowHeight(height, of: tableView)
            }
            // A label line has no cells, so it takes its font here.
            tableView.enumerateAvailableRowViews { rowView, _ in
                (rowView as? ListingLabelRowView)?.setFont(self.labelFont)
            }
            reloadVisibleRows()
        }

        /// The width that `fitOpcodeColumn` last gave the Opcode column.
        /// The column is set again only when this changes, so a width that
        /// the user dragged stays until the listing needs another one.
        private var opcodeColumnWidth = OpcodeColumnWidth.baseWidth

        /// Gives the Opcode column the width for the opcode texts of the
        /// instructions and the font of the column (issue 413).
        func fitOpcodeColumn() {
            guard let column = tableView?.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("opcode")) else {
                return
            }
            let characterWidth = Double(("0" as NSString).size(withAttributes: [.font: headerFont]).width)
            let width = OpcodeColumnWidth.width(
                forTexts: instructions.map { $0.opcodeText },
                characterWidth: characterWidth
            )
            guard width != opcodeColumnWidth else {
                return
            }
            opcodeColumnWidth = width
            column.width = CGFloat(width)
        }

        /// Takes the instructions to show and builds their layout.
        /// Returns true when the rows of the table changed: other
        /// instructions, or label lines that came or went.
        @discardableResult
        func setListing(_ instructions: [InstructionRow], showsLabels: Bool) -> Bool {
            let dataChanged = self.instructions != instructions
            guard dataChanged || self.showsLabels != showsLabels else {
                return false
            }
            let layout = ListingLayout(instructions: instructions, showsLabels: showsLabels)
            // Without a label in the listing the choice changes no row.
            let rowsChanged = dataChanged || layout != self.layout
            self.instructions = instructions
            self.showsLabels = showsLabels
            self.layout = layout
            return rowsChanged
        }

        /// The instruction in a row of the table. Nil for a label line
        /// and for a row outside the table.
        private func instructionShown(atRow row: Int) -> InstructionRow? {
            guard let index = layout.instructionIndex(atRow: row), instructions.indices.contains(index) else {
                return nil
            }
            return instructions[index]
        }

        /// The instructions in rows of the table, in listing order. Label
        /// lines are left out.
        private func instructionsShown(inRows rows: IndexSet) -> [InstructionRow] {
            layout.instructionIndexes(inRows: rows)
                .filter { instructions.indices.contains($0) }
                .map { instructions[$0] }
        }

        func numberOfRows(in tableView: NSTableView) -> Int {
            layout.rowCount
        }

        /// Gives every row of the table a new height and keeps the row
        /// at the top of the view in its place, so the same rows show
        /// (MAC-F21). A label line is as high as an instruction row:
        /// the table has one height for all its rows.
        private func setRowHeight(_ height: CGFloat, of tableView: NSTableView) {
            guard let scrollView = tableView.enclosingScrollView else {
                tableView.rowHeight = height
                return
            }
            let clipView = scrollView.contentView
            // The first point of the table under the header.
            let inset = clipView.contentInsets.top
            let top = clipView.bounds.minY + inset
            let topRow = tableView.row(at: NSPoint(x: tableView.bounds.minX, y: top))
            guard topRow >= 0, tableView.rowHeight > 0 else {
                tableView.rowHeight = height
                return
            }
            // How far the top row is scrolled out, as a part of a row.
            let hiddenPart = (top - tableView.rect(ofRow: topRow).minY) / tableView.rowHeight

            tableView.rowHeight = height
            // The table takes its new size before the view scrolls in it.
            tableView.tile()
            let newTop = tableView.rect(ofRow: topRow).minY + hiddenPart * height
            clipView.scroll(to: NSPoint(x: clipView.bounds.minX, y: newTop - inset))
            scrollView.reflectScrolledClipView(clipView)
        }

        func tableView(
            _ tableView: NSTableView,
            viewFor tableColumn: NSTableColumn?,
            row: Int
        ) -> NSView? {
            // A label line has no cells: its row view draws the text.
            guard let index = layout.instructionIndex(atRow: row),
                  instructions.indices.contains(index),
                  let tableColumn
            else {
                return nil
            }

            let identifier = tableColumn.identifier
            let cell = tableView.makeView(withIdentifier: identifier, owner: self) as? InstructionCellView
                ?? makeCell(identifier: identifier)
            configure(
                cell: cell,
                for: instructions[index],
                columnIdentifier: identifier,
                // Find counts instructions, so it marks by index.
                isFindMatch: findMatches.contains(index),
                bookmarkName: bookmarkNames[instructions[index].address]
            )
            return cell
        }

        /// A label line has its own row view, across all columns. An
        /// instruction row keeps the row view of the table.
        func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
            guard let shown = layout.row(at: row),
                  case .label(let index) = shown,
                  instructions.indices.contains(index)
            else {
                return nil
            }
            let view = tableView.makeView(withIdentifier: labelRowIdentifier, owner: self) as? ListingLabelRowView
                ?? ListingLabelRowView()
            view.identifier = labelRowIdentifier
            // The first row of the table stands under the header, which
            // has a line of its own.
            view.configure(
                text: ListingLayout.labelText(for: instructions[index].labels),
                showsSeparator: row > 0,
                font: labelFont
            )
            return view
        }

        /// A label line is not an instruction, so it cannot be selected.
        func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
            layout.instructionIndex(atRow: row) != nil
        }

        func tableViewSelectionDidChange(_ notification: Notification) {
            guard !suppressSelectionCallback,
                  let tableView,
                  let instruction = instructionShown(atRow: tableView.selectedRow)
            else {
                return
            }
            updateOperandKeys(for: instruction)
            onSelect(instruction)
        }

        /// Moves the selection one instruction up or down for an arrow
        /// key, over a label line (MAC-F13). Returns false when the
        /// table has no label line: then the table moves the selection.
        func moveSelection(_ step: ListingLayout.Step) -> Bool {
            guard let tableView, layout.hasLabelLines else {
                return false
            }
            // Down goes on from the last selected row, Up from the first.
            let selected = tableView.selectedRowIndexes
            let from = step == .down ? selected.last : selected.first
            if let target = layout.instructionRow(from: from, step) {
                tableView.selectRowIndexes(IndexSet(integer: target), byExtendingSelection: false)
                scrollToInstructionRow(target)
            }
            return true
        }

        /// Brings an instruction row into view, with its label line when
        /// it has one. A row that is already in view stays where it is,
        /// so a click on it does not move the listing under the pointer.
        private func scrollToInstructionRow(_ row: Int) {
            guard let tableView else {
                return
            }
            if tableView.visibleRect.contains(tableView.rect(ofRow: row)) {
                return
            }
            if layout.isLabelRow(row - 1) {
                tableView.scrollRowToVisible(row - 1)
            }
            tableView.scrollRowToVisible(row)
        }

        /// Remembers what the selected instruction uses and redraws the
        /// rows on screen, so their tint follows the selection.
        private func updateOperandKeys(for instruction: InstructionRow?) {
            guard operandKeysAddress != instruction?.address else {
                return
            }
            operandKeysAddress = instruction?.address
            // The selected row itself is never tinted, so a new selection
            // needs a redraw even when it uses the same operands.
            selectedOperandKeys = instruction.map(OperandHighlight.keys(for:)) ?? []
            reloadVisibleRows()
        }

        /// Draws the rows on screen again. The selection stays.
        func reloadVisibleRows() {
            guard let tableView, tableView.numberOfColumns > 0 else {
                return
            }
            // The table also keeps rows ready just outside the visible part.
            // These are rows of the table, label lines included. A label
            // line has no cells, so the reload leaves it as it is.
            let visible = tableView.rows(in: tableView.visibleRect.union(tableView.preparedContentRect))
            guard visible.length > 0 else {
                return
            }
            tableView.reloadData(
                forRowIndexes: IndexSet(integersIn: visible.location..<(visible.location + visible.length)),
                columnIndexes: IndexSet(integersIn: 0..<tableView.numberOfColumns)
            )
        }

        func syncSelection(animated: Bool) {
            guard let tableView else {
                return
            }

            let selectedIndex = selectedAddress.flatMap { address in
                instructions.firstIndex(where: { $0.address == address })
            }
            // The row of the table that shows the selected instruction.
            let selectedRow = selectedIndex.flatMap { layout.row(ofInstruction: $0) }

            suppressSelectionCallback = true
            defer { suppressSelectionCallback = false }
            updateOperandKeys(for: selectedIndex.map { instructions[$0] })

            if let selectedRow {
                let indexSet = IndexSet(integer: selectedRow)
                if tableView.selectedRow != selectedRow {
                    tableView.selectRowIndexes(indexSet, byExtendingSelection: false)
                }
                if animated {
                    scrollToInstructionRow(selectedRow)
                }
            } else if tableView.selectedRow != -1 {
                tableView.deselectAll(nil)
            }
        }

        @objc func copyAddress(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            writePasteboard(DamselFormat.address(instruction.address))
        }

        @objc func copyInstruction(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            writePasteboard(instruction.rendered)
        }

        @objc func copyRow(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            writePasteboard(rowText(for: instruction))
        }

        @objc func copyRoute(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            writePasteboard(routeText(for: instruction))
        }

        /// A double-click on a label line follows nothing.
        @objc func followClickedRow(_ sender: Any?) {
            guard let tableView,
                  let instruction = instructionShown(atRow: tableView.clickedRow)
            else {
                return
            }
            onFollow(instruction)
        }

        func followSelectedRow() {
            guard let tableView,
                  let instruction = instructionShown(atRow: tableView.selectedRow)
            else {
                return
            }
            onFollow(instruction)
        }

        /// False when the selected row is no instruction or its
        /// references cannot be listed. They are asked for when `asks`
        /// is true.
        func showReferencesOfSelectedRow(asks: Bool) -> Bool {
            guard let tableView,
                  let instruction = instructionShown(atRow: tableView.selectedRow)
            else {
                return false
            }
            return onShowReferences(instruction, asks)
        }

        @objc func followTarget(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            onFollow(instruction)
        }

        @objc func showInHex(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            onShowInHex(instruction)
        }

        @objc func showTargetInHex(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            onShowTargetInHex(instruction)
        }

        @objc func toggleBookmark(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            onToggleBookmark(instruction)
        }

        @objc func renameBookmark(_ sender: Any?) {
            guard let instruction = clickedInstruction else {
                return
            }
            onRenameBookmark(instruction)
        }

        func menuNeedsUpdate(_ menu: NSMenu) {
            menu.items.forEach { $0.isEnabled = isEnabled($0) }
        }

        func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
            isEnabled(menuItem)
        }

        private func isEnabled(_ menuItem: NSMenuItem) -> Bool {
            if menuItem.action == #selector(copyAs(_:)) {
                guard let format = copyFormat(of: menuItem) else {
                    return false
                }
                return CopyFormatter.text(format, rows: menuInstructions, architecture: architecture) != nil
            }
            guard let instruction = clickedInstruction else {
                return false
            }
            if menuItem.action == #selector(followTarget(_:))
                || menuItem.action == #selector(showTargetInHex(_:)) {
                return instruction.followTargetAddress != nil
            }
            if menuItem.action == #selector(renameBookmark(_:)) {
                return bookmarkNames[instruction.address] != nil
            }
            return true
        }

        /// Copy puts every selected row on the pasteboard as listing text.
        func copySelectedRow() {
            guard let tableView else {
                return
            }
            let rows = instructionsShown(inRows: tableView.selectedRowIndexes)
            guard let text = CopyFormatter.text(.listing, rows: rows, architecture: architecture) else {
                return
            }
            writePasteboard(text)
        }

        @objc func copyAs(_ sender: Any?) {
            guard let format = copyFormat(of: sender),
                  let text = CopyFormatter.text(format, rows: menuInstructions, architecture: architecture)
            else {
                return
            }
            writePasteboard(text)
        }

        private func copyFormat(of sender: Any?) -> InstructionCopyFormat? {
            ((sender as? NSMenuItem)?.representedObject as? String).flatMap(InstructionCopyFormat.init(rawValue:))
        }

        /// The rows a menu command applies to: the whole selection when
        /// the clicked row is part of it, else the clicked row.
        private var menuInstructions: [InstructionRow] {
            guard let tableView else {
                return []
            }
            let selected = tableView.selectedRowIndexes
            let clicked = tableView.clickedRow
            let rows = clicked >= 0 && !selected.contains(clicked) ? IndexSet(integer: clicked) : selected
            return instructionsShown(inRows: rows)
        }

        private var clickedInstruction: InstructionRow? {
            guard let tableView else {
                return nil
            }
            let row = tableView.clickedRow >= 0 ? tableView.clickedRow : tableView.selectedRow
            return instructionShown(atRow: row)
        }

        private func writePasteboard(_ value: String) {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(value, forType: .string)
        }

        private func rowText(for instruction: InstructionRow) -> String {
            DamselFormat.instructionRow(instruction)
        }

        private func routeText(for instruction: InstructionRow) -> String {
            routeForInstruction(instruction).rawValue
        }

        private func makeCell(identifier: NSUserInterfaceItemIdentifier) -> InstructionCellView {
            let cell = InstructionCellView()
            cell.identifier = identifier

            let textField = NSTextField(labelWithString: "")
            textField.translatesAutoresizingMaskIntoConstraints = false
            textField.font = rowFont
            textField.lineBreakMode = .byTruncatingMiddle
            textField.maximumNumberOfLines = 1
            textField.allowsDefaultTighteningForTruncation = false
            textField.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

            cell.addSubview(textField)
            cell.textField = textField

            // The bar stands before the text, so it does not cover it.
            let bookmarkBar = cell.bookmarkBar
            bookmarkBar.translatesAutoresizingMaskIntoConstraints = false
            bookmarkBar.wantsLayer = true
            bookmarkBar.isHidden = true
            cell.addSubview(bookmarkBar)

            NSLayoutConstraint.activate([
                textField.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 10),
                textField.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -10),
                textField.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                bookmarkBar.leadingAnchor.constraint(equalTo: cell.leadingAnchor),
                bookmarkBar.widthAnchor.constraint(equalToConstant: 4),
                bookmarkBar.topAnchor.constraint(equalTo: cell.topAnchor, constant: 3),
                bookmarkBar.bottomAnchor.constraint(equalTo: cell.bottomAnchor, constant: -3),
            ])
            return cell
        }

        private func configure(
            cell: InstructionCellView,
            for instruction: InstructionRow,
            columnIdentifier: NSUserInterfaceItemIdentifier,
            isFindMatch: Bool,
            bookmarkName: String?
        ) {
            // A Find match has a tint over the whole row. The selection
            // and the operand tint of the Instruction column stay as
            // they are.
            cell.wantsLayer = true
            cell.layer?.backgroundColor = isFindMatch
                ? NSColor.systemGreen.withAlphaComponent(0.16).cgColor
                : nil

            // A bookmark has an orange bar before the address. The bar
            // is a view of its own, so it shows over the Find tint and
            // over the selection.
            let marksBookmark = bookmarkName != nil && columnIdentifier.rawValue == "address"
            cell.bookmarkBar.isHidden = !marksBookmark
            cell.bookmarkBar.layer?.backgroundColor = NSColor.systemOrange.cgColor

            guard let textField = cell.textField else {
                return
            }

            switch columnIdentifier.rawValue {
            case "address":
                // The shown address has the chosen case. Copy Address
                // and Copy As keep small digits (MAC-F21).
                textField.stringValue = style.addressCase.address(instruction.address)
                textField.textColor = .secondaryLabelColor
                textField.lineBreakMode = .byTruncatingMiddle
            case "opcode":
                // A text longer than the column keeps its start and ends
                // with an ellipsis. The tooltip below has all the bytes.
                textField.stringValue = instruction.opcodeText
                textField.textColor = .tertiaryLabelColor
                textField.lineBreakMode = .byTruncatingTail
            case "comment":
                textField.stringValue = InstructionComment.text(for: instruction)
                textField.textColor = .tertiaryLabelColor
                textField.lineBreakMode = .byTruncatingTail
            default:
                textField.stringValue = instruction.rendered
                textField.textColor = .labelColor
                textField.lineBreakMode = .byTruncatingTail
            }
            // A row that uses what the selected instruction uses.
            let sharesOperand = columnIdentifier.rawValue == "instruction"
                && instruction.address != operandKeysAddress
                && OperandHighlight.matches(instruction, selectedKeys: selectedOperandKeys)
            textField.drawsBackground = sharesOperand
            textField.backgroundColor = sharesOperand
                ? NSColor.systemYellow.withAlphaComponent(0.22)
                : .clear
            let usesRowFont = columnIdentifier.rawValue == "instruction" || columnIdentifier.rawValue == "comment"
            textField.font = usesRowFont ? rowFont : headerFont
            var toolTip = textField.stringValue
            var spokenLabel: String?
            if marksBookmark, let bookmarkName {
                toolTip = "\(toolTip) · Bookmark: \(bookmarkName)"
                spokenLabel = "\(textField.stringValue), bookmark \(bookmarkName)"
            }
            textField.setAccessibilityLabel(spokenLabel)
            textField.toolTip = toolTip
            cell.toolTip = toolTip
        }
    }
}

/// When an update of the table scrolls to the selected row (MAC-D11).
/// The store publishes for many reasons; only a new selection or new rows
/// may move the view, or the table would pull the user back each time.
enum InstructionTableScroll {
    static func shouldScrollToSelection(
        previousSelection: UInt64?,
        selection: UInt64?,
        rowsChanged: Bool,
        revealRequested: Bool = false
    ) -> Bool {
        guard selection != nil else {
            return false
        }
        return rowsChanged || revealRequested || previousSelection != selection
    }
}

/// A cell of the listing. The bar marks a row with a bookmark and shows
/// in the Address column only.
final class InstructionCellView: NSTableCellView {
    let bookmarkBar = NSView()
}

/// The row of a label line (MAC-F13): the names of the symbols at the
/// address of the instruction below it, across all columns, under a
/// thin line that marks where the symbol starts. The row draws its text
/// and has no cells.
final class ListingLabelRowView: NSTableRowView {
    private var labelFont = NSFont.monospacedSystemFont(ofSize: 13, weight: .semibold)
    private var text = ""
    private var showsSeparator = true

    func configure(text: String, showsSeparator: Bool, font: NSFont) {
        self.text = text
        self.showsSeparator = showsSeparator
        labelFont = font
        toolTip = text
        setAccessibilityLabel(text)
        needsDisplay = true
    }

    /// The font follows the font size of the preferences (MAC-F21).
    func setFont(_ font: NSFont) {
        labelFont = font
        needsDisplay = true
    }

    /// The text is drawn in `draw`, so the row is not a layer that only
    /// updates.
    override var wantsUpdateLayer: Bool {
        false
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)

        if showsSeparator {
            // The top edge has the lowest y in a flipped view.
            let top = isFlipped ? bounds.minY : bounds.maxY - 1
            NSColor.tertiaryLabelColor.setFill()
            NSRect(x: bounds.minX, y: top, width: bounds.width, height: 1).fill(using: .sourceOver)
        }

        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        let attributes: [NSAttributedString.Key: Any] = [
            .font: labelFont,
            .foregroundColor: NSColor.labelColor,
            .paragraphStyle: paragraph,
        ]
        let label = text as NSString
        let height = ceil(label.size(withAttributes: attributes).height)
        // The same inset as the text of a cell.
        label.draw(
            in: NSRect(
                x: bounds.minX + 10,
                y: bounds.midY - height / 2,
                width: max(bounds.width - 20, 0),
                height: height
            ),
            withAttributes: attributes
        )
    }

    /// A label line never shows as selected.
    override func drawSelection(in dirtyRect: NSRect) {}

    /// No grid line between a label line and its instruction.
    override func drawSeparator(in dirtyRect: NSRect) {}
}

private final class InstructionNSTableView: NSTableView {
    var copySelection: (() -> Void)?
    var followSelection: (() -> Void)?
    /// Lists the references to the selected row when its argument is
    /// true. False leaves the key to the table.
    var showReferencesOfSelection: ((Bool) -> Bool)?
    /// Moves the selection for an arrow key. False leaves the key to the
    /// table.
    var moveSelection: ((ListingLayout.Step) -> Bool)?
    /// True for a row that shows a label line.
    var isLabelRow: ((Int) -> Bool)?

    override func keyDown(with event: NSEvent) {
        // Return and Enter without a modifier follow the selected row.
        let modifiers = event.modifierFlags.intersection([.command, .option, .control, .shift])
        let isReturn = event.keyCode == 36 || event.keyCode == 76
        if isReturn, modifiers.isEmpty {
            followSelection?()
            return
        }
        // X without a modifier lists the references to the selected row.
        // A key that is held down asks once. When nothing can be listed
        // the key goes on to the table.
        if modifiers.isEmpty,
           ProjectReferenceList.isListingKey(event.charactersIgnoringModifiers),
           showReferencesOfSelection?(!event.isARepeat) == true {
            return
        }
        // Up and Down without a modifier step over the label lines.
        if modifiers.isEmpty,
           let step = ListingLayout.Step(keyCode: event.keyCode),
           moveSelection?(step) == true {
            return
        }
        super.keyDown(with: event)
    }

    @objc func copy(_ sender: Any?) {
        copySelection?()
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let point = convert(event.locationInWindow, from: nil)
        let row = row(at: point)
        if row >= 0 {
            // A label line is not an instruction and has no menu.
            if isLabelRow?(row) == true {
                return nil
            }
            // A click inside the selection keeps it, so the menu can act
            // on every selected row.
            if !selectedRowIndexes.contains(row) {
                selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            }
        } else if selectedRow == -1 {
            return nil
        }
        return super.menu(for: event)
    }
}
