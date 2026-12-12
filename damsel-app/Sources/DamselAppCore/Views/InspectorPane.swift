import AppKit
import SwiftUI

struct InspectorPane: View {
    @ObservedObject var store: WorkbenchStore

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            ScrollView {
                if let instruction = store.selectedInstruction {
                    VStack(alignment: .leading, spacing: 18) {
                        routeSection()
                        instructionSection(instruction)
                        referenceSection(instruction)
                        linkageSection(instruction, analysis: store.disassembly?.analysis)
                        objcReferenceSection(instruction, analysis: store.disassembly?.analysis)
                        analysisTargetUseSection(instruction, analysis: store.disassembly?.analysis)
                        incomingXrefSection(instruction, analysis: store.disassembly?.analysis)
                        jumpTableSection(instruction, analysis: store.disassembly?.analysis)
                        payloadSection(
                            "Operands",
                            values: instruction.structuredOperands ?? [],
                            describe: OperandText.description(of:)
                        )
                        numberFormsSection(instruction)
                        dataSection()
                        payloadSection("Annotations", values: instruction.annotations)
                        recoveredValueSection(
                            instruction,
                            values: instruction.recoveredValues,
                            analysis: store.disassembly?.analysis
                        )
                        functionSection()
                        analysisSection(store.disassembly?.analysis)
                        basicBlockSection(store.disassembly?.analysis)
                    }
                    .padding(18)
                } else {
                    InspectorEmptyState(message: emptyStateMessage)
                        .padding(18)
                }
            }
            if let references = store.references {
                // The references to an address of the open project
                // (MAC-F10). They stay while the selection moves. The
                // panel is lower while it has a status line only.
                Divider()
                ProjectReferencesPane(store: store)
                    .frame(height: CGFloat(ProjectReferenceList.panelHeight(for: references)))
            }
            if store.showsCallsPanel {
                // The callers and the callees of the function that holds
                // the selected instruction (issue 402).
                Divider()
                ProjectCallsPane(store: store)
                    .frame(height: CGFloat(ProjectCallsPane.panelHeight))
            }
        }
        .background(Color(nsColor: .underPageBackgroundColor))
        // The jump buttons read the store for their target previews.
        .environmentObject(store)
        // The rows show their addresses in the chosen case (MAC-F21).
        .environment(\.addressCase, addressCase)
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 5) {
            Text("Inspector")
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .textCase(.uppercase)
                .foregroundStyle(.secondary)
            Text(store.selectedInstruction.map { "\($0.mnemonic) · \(addressCase.address($0.address))" } ?? "No selection")
                .font(.system(.headline, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 18)
        .padding(.vertical, 14)
    }

    private var emptyStateMessage: String {
        guard let disassembly = store.disassembly else {
            return "Load a binary to inspect decoded instructions."
        }
        if disassembly.instructions.isEmpty {
            return "Decoded target has no instructions to inspect."
        }
        if !store.instructionFilterText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
           store.visibleInstructions.isEmpty {
            return "No instruction matches the current filter."
        }
        return "Select an instruction to inspect references and recovered values."
    }

    @ViewBuilder
    private func routeSection() -> some View {
        if let routeLabel = store.selectedRouteLabel,
           let routeText = store.selectedRouteClipboardText {
            InspectorSection(title: "Route") {
                DetailRow("Selected", routeLabel)
                DetailRow("Clipboard", routeText)
            }
        }
    }

    private func instructionSection(_ instruction: InstructionRow) -> some View {
        InspectorSection(title: "Instruction") {
            DetailRow("Address", addressCase.address(instruction.address))
            DetailRow("Opcode", instruction.opcodeText)
            DetailRow("Rendered", instruction.rendered)
        }
    }

    /// What the analysis found in the function that holds the selected
    /// instruction (issue 518): its range, how it was found, its call
    /// sites by kind, and the imports and strings it uses. The callers
    /// and callees are in the Calls panel.
    @ViewBuilder
    private func functionSection() -> some View {
        if store.project != nil {
            // A name filter can hide the function from the selection, and
            // the summary then stays for the same instruction.
            let function = store.selectionFunction?.start ?? store.functionSummary.function
            let load = FunctionSummaryList.load(of: store.functionSummary, selection: function)
            InspectorSection(title: "Function") {
                if load == .loaded, let summary = store.functionSummary.summary {
                    functionRows(summary, start: function)
                }
                if let status = FunctionSummaryList.statusText(hasFunction: function != nil, load: load) {
                    EmptyDetail(status)
                }
                if case .failed = load {
                    Button("Try Again") {
                        Task { await store.retryFunctionSummary() }
                    }
                    .buttonStyle(.link)
                    .font(.system(.caption, design: .monospaced))
                }
            }
        }
    }

    @ViewBuilder
    private func functionRows(_ summary: ProjectFunctionSummary, start: UInt64?) -> some View {
        DetailRow("Name", summary.name ?? start.map { addressCase.address($0) } ?? summary.function)
        if let range = FunctionSummaryList.range(of: summary.bound) {
            DetailRow(
                "Range",
                "\(addressCase.address(range.lowerBound)) to \(addressCase.address(range.upperBound))"
            )
            let size = FunctionSummaryList.sizeText(range.upperBound - range.lowerBound)
            DetailRow(
                "Size",
                FunctionSummaryList.stopReason(of: summary.bound).map { "\(size), stops at \($0)" } ?? size
            )
        } else {
            DetailRow("Range", "No bound recovered")
        }
        if !summary.seeds.isEmpty {
            DetailRow("Found by", summary.seeds.joined(separator: ", "))
        }
        if let totals = FunctionSummaryList.callTotalsText(summary.calls) {
            DetailRow("References Out", totals)
        }
        if let unresolved = FunctionSummaryList.unresolvedText(FunctionSummaryList.unresolvedCount(summary.calls)) {
            EmptyDetail(unresolved)
        }
        functionValues("Imports", summary.imports) { name in
            Text(name)
                .font(.system(.caption, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        functionValues("Strings", summary.strings) { id in
            if let address = FunctionSummaryList.stringAddress(of: id) {
                Button(addressCase.address(address)) {
                    Task { await store.jump(to: address) }
                }
                .font(.system(.caption, design: .monospaced))
                .buttonStyle(.borderless)
                .help("Jump to \(addressCase.address(address))")
                .targetPreview(address)
            } else {
                Text(id)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
            }
        }
        functionValues("Problems", summary.problems) { problem in
            Text(problem)
                .font(.system(.caption, design: .monospaced))
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }
    }

    /// A titled list of at most `FunctionSummaryList.rowLimit` rows, and
    /// how many more there are.
    @ViewBuilder
    private func functionValues<Row: View>(
        _ title: String,
        _ values: [String],
        @ViewBuilder row: @escaping (String) -> Row
    ) -> some View {
        if !values.isEmpty {
            let limited = FunctionSummaryList.limited(values)
            VStack(alignment: .leading, spacing: 3) {
                Text("\(title) (\(values.count))")
                    .font(.system(.caption2, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)
                    .textCase(.uppercase)
                ForEach(Array(limited.shown.enumerated()), id: \.offset) { _, value in
                    row(value)
                }
                if let more = FunctionSummaryList.moreText(hidden: limited.hidden) {
                    EmptyDetail(more)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func referenceSection(_ instruction: InstructionRow) -> some View {
        InspectorSection(title: "References") {
            if instruction.references.isEmpty {
                EmptyDetail("No references")
            } else {
                ForEach(Array(instruction.references.enumerated()), id: \.offset) { _, reference in
                    ReferenceRow(reference: reference) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func linkageSection(_ instruction: InstructionRow, analysis: AnalysisPayload?) -> some View {
        let importRows = importUses(for: instruction, analysis: analysis)
        let cacheLinkRows = cacheLinks(for: instruction, analysis: analysis)
        if !importRows.isEmpty || !cacheLinkRows.isEmpty {
            InspectorSection(title: "Linkage") {
                ForEach(importRows) { use in
                    ImportUseRow(use: use) { address in
                        Task { await store.jump(to: address) }
                    }
                }
                ForEach(cacheLinkRows) { use in
                    CacheLinkUseRow(use: use)
                }
            }
        }
    }

    private func importUses(for instruction: InstructionRow, analysis: AnalysisPayload?) -> [AnalysisImportUse] {
        analysis?.imports.filter { $0.instructionAddress == instruction.address } ?? []
    }

    private func cacheLinks(for instruction: InstructionRow, analysis: AnalysisPayload?) -> [AnalysisCacheLinkUse] {
        analysis?.cacheLinks.filter { $0.instructionAddress == instruction.address } ?? []
    }

    @ViewBuilder
    private func objcReferenceSection(_ instruction: InstructionRow, analysis: AnalysisPayload?) -> some View {
        let objcRows = objcReferences(for: instruction, analysis: analysis)
        if !objcRows.isEmpty {
            InspectorSection(title: "Objective-C") {
                ForEach(objcRows) { use in
                    ObjCReferenceRow(use: use) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    private func objcReferences(for instruction: InstructionRow, analysis: AnalysisPayload?) -> [AnalysisObjCReferenceUse] {
        analysis?.objcReferences.filter { $0.instructionAddress == instruction.address } ?? []
    }

    @ViewBuilder
    private func analysisTargetUseSection(_ instruction: InstructionRow, analysis: AnalysisPayload?) -> some View {
        let targetRows = analysisTargetUses(for: instruction, analysis: analysis)
        let indirectRows = analysisIndirectControls(for: instruction, analysis: analysis)
        if !targetRows.isEmpty || !indirectRows.isEmpty {
            InspectorSection(title: "Analysis Targets") {
                ForEach(targetRows) { row in
                    TargetUseRow(row: row) { address in
                        Task { await store.jump(to: address) }
                    }
                }
                ForEach(indirectRows) { row in
                    IndirectControlRow(row: row) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    private func analysisTargetUses(
        for instruction: InstructionRow,
        analysis: AnalysisPayload?
    ) -> [LabeledTargetUse] {
        guard let analysis else {
            return []
        }

        return labeledTargetUses("call", uses: analysis.directCalls, instructionAddress: instruction.address) +
            labeledTargetUses("branch", uses: analysis.branchTargets, instructionAddress: instruction.address) +
            labeledTargetUses("data", uses: analysis.dataReferences, instructionAddress: instruction.address)
    }

    private func labeledTargetUses(
        _ label: String,
        uses: [AnalysisTargetUse],
        instructionAddress: UInt64
    ) -> [LabeledTargetUse] {
        uses
            .filter { $0.instructionAddress == instructionAddress }
            .map { LabeledTargetUse(label: label, use: $0) }
    }

    private func analysisIndirectControls(
        for instruction: InstructionRow,
        analysis: AnalysisPayload?
    ) -> [LabeledIndirectControlUse] {
        analysis?.indirectControls
            .filter { $0.instructionAddress == instruction.address }
            .map { LabeledIndirectControlUse(use: $0) } ?? []
    }

    @ViewBuilder
    private func incomingXrefSection(_ instruction: InstructionRow, analysis: AnalysisPayload?) -> some View {
        let rows = AnalysisXrefs.incomingTargetUses(to: instruction.address, analysis: analysis)
        if !rows.isEmpty {
            InspectorSection(title: "Incoming Xrefs") {
                ForEach(rows) { row in
                    IncomingXrefRow(row: row) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func jumpTableSection(_ instruction: InstructionRow, analysis: AnalysisPayload?) -> some View {
        let jumpTables = jumpTables(for: instruction, analysis: analysis)
        if !jumpTables.isEmpty {
            InspectorSection(title: "Jump Tables") {
                ForEach(jumpTables) { table in
                    JumpTableRow(table: table) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    private func jumpTables(for instruction: InstructionRow, analysis: AnalysisPayload?) -> [AnalysisJumpTableUse] {
        analysis?.jumpTables.filter { $0.instructionAddress == instruction.address } ?? []
    }

    private func recoveredValueSection(
        _ instruction: InstructionRow,
        values: [JSONValue],
        analysis: AnalysisPayload?
    ) -> some View {
        let typedValues = recoveredValues(for: instruction, analysis: analysis)
        return InspectorSection(title: "Recovered Values") {
            if typedValues.isEmpty && values.isEmpty {
                EmptyDetail("None")
            } else {
                ForEach(typedValues) { value in
                    RecoveredValueRow(value: value)
                }
                ForEach(Array(values.enumerated()), id: \.offset) { _, value in
                    Text(value.compactDescription)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.primary)
                        .textSelection(.enabled)
                        .lineLimit(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private func recoveredValues(
        for instruction: InstructionRow,
        analysis: AnalysisPayload?
    ) -> [AnalysisRecoveredValueUse] {
        analysis?.recoveredValues.filter { $0.instructionAddress == instruction.address } ?? []
    }

    private func payloadSection(
        _ title: String,
        values: [JSONValue],
        describe: @escaping (JSONValue) -> String = { $0.compactDescription }
    ) -> some View {
        InspectorSection(title: title) {
            if values.isEmpty {
                EmptyDetail("None")
            } else {
                ForEach(Array(values.enumerated()), id: \.offset) { _, value in
                    Text(describe(value))
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.primary)
                        .textSelection(.enabled)
                        .lineLimit(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    /// MAC-F29: each immediate and target in its other forms.
    @ViewBuilder
    private func numberFormsSection(_ instruction: InstructionRow) -> some View {
        let subjects = NumberFormats.subjects(for: instruction)
        if !subjects.isEmpty {
            InspectorSection(title: "Number Forms") {
                ForEach(Array(subjects.enumerated()), id: \.offset) { _, subject in
                    NumberFormsRow(subject: subject)
                }
            }
        }
    }

    /// The bytes at the selected address read as typed values (issue 543).
    /// The section tells the store while it shows, and the store asks for
    /// the bytes only then.
    @ViewBuilder
    private func dataSection() -> some View {
        let selection = store.selectedInstructionAddress
        let load = DataInspector.load(of: store.dataInspector, selection: selection)
        InspectorSection(title: "Data") {
            Picker("Byte order", selection: $store.dataEndianness) {
                ForEach(DataEndianness.allCases) { order in
                    Text(order.title).tag(order)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            if load == .loaded {
                ForEach(DataInspector.rows(of: store.dataInspector.bytes, endianness: store.dataEndianness)) { row in
                    DataValueRow(row: row)
                }
                DataPointerRow(pointer: store.dataPointer) {
                    Task { await store.jumpToDataPointer() }
                }
                if let text = DataInspector.cString(store.dataInspector.bytes) {
                    DataValueRow(row: DataInspectorRow(label: "string", value: text, hex: nil))
                }
            }
            if let status = DataInspector.statusText(hasSelection: selection != nil, load: load) {
                EmptyDetail(status)
            }
            if case .failed = load {
                Button("Try Again") {
                    Task { await store.retryDataInspector() }
                }
                .buttonStyle(.link)
                .font(.system(.caption, design: .monospaced))
            }
        }
        .onAppear {
            store.setDataInspectorVisible(true)
        }
        .onDisappear {
            store.setDataInspectorVisible(false)
        }
    }

    @ViewBuilder
    private func analysisSection(_ analysis: AnalysisPayload?) -> some View {
        if let analysis {
            InspectorSection(title: "Summary Graph") {
                DetailRow("Blocks", DamselFormat.shortCount(analysis.summary.basicBlockCount))
                DetailRow("Entry / Exit", "\(analysis.summary.entryBlockCount ?? 0) / \(analysis.summary.exitBlockCount ?? 0)")
                DetailRow("Edges", DamselFormat.shortCount(analysis.summary.edgeCount))
                DetailRow("Calls", DamselFormat.shortCount(analysis.summary.directCallCount))
                DetailRow("Branches", DamselFormat.shortCount(analysis.summary.branchCount))
                DetailRow("Data Refs", DamselFormat.shortCount(analysis.summary.dataReferenceCount))
                DetailRow("Imports", DamselFormat.shortCount(analysis.summary.importCount))
                DetailRow("Cache Links", DamselFormat.shortCount(analysis.summary.cacheLinkCount))
                DetailRow("Recovered Values", DamselFormat.shortCount(analysis.summary.recoveredValueCount))
                DetailRow("Jump Tables", DamselFormat.shortCount(analysis.summary.jumpTableCount))
                DetailRow("Loops", "\(analysis.summary.loopHeaderCount ?? 0) headers · \(analysis.summary.backEdgeCount ?? 0) back edges")
                if let metrics = analysis.metrics {
                    DetailRow("Decoded Bytes", DamselFormat.shortCount(metrics.decodedByteCount))
                    DetailRow("References", DamselFormat.shortCount(metrics.referenceCount))
                    DetailRow("Annotations", DamselFormat.shortCount(metrics.annotationCount))
                }
            }
        }
    }

    @ViewBuilder
    private func basicBlockSection(_ analysis: AnalysisPayload?) -> some View {
        if let analysis, !analysis.basicBlocks.isEmpty {
            InspectorSection(title: "Basic Blocks") {
                DetailRow("Showing", "\(min(analysis.basicBlocks.count, Self.maxVisibleBasicBlocks)) of \(analysis.basicBlocks.count)")
                ForEach(Array(analysis.basicBlocks.prefix(Self.maxVisibleBasicBlocks))) { block in
                    BasicBlockRow(
                        block: block,
                        outgoingEdges: outgoingEdges(for: block, in: analysis),
                        incomingEdges: incomingEdges(for: block, in: analysis)
                    ) { address in
                        Task { await store.jump(to: address) }
                    }
                }
            }
        }
    }

    private static let maxVisibleBasicBlocks = 12

    private func outgoingEdges(for block: BasicBlockSummary, in analysis: AnalysisPayload) -> [ControlFlowEdgeSummary] {
        guard let blockID = block.blockID else {
            return []
        }
        return analysis.edges.filter { $0.fromBlock == blockID }
    }

    private func incomingEdges(for block: BasicBlockSummary, in analysis: AnalysisPayload) -> [ControlFlowEdgeSummary] {
        guard let blockID = block.blockID else {
            return []
        }
        return analysis.edges.filter { $0.toBlock == blockID }
    }
}

private struct InspectorSection<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .textCase(.uppercase)
                .foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 9) {
                content
            }
        }
    }
}

private struct DetailRow: View {
    let key: String
    let value: String

    init(_ key: String, _ value: String) {
        self.key = key
        self.value = value
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(key)
                .font(.system(.caption2, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)
                .textCase(.uppercase)
            Text(value)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
                .lineLimit(8)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct EmptyDetail: View {
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .font(.system(.caption, design: .monospaced))
            .foregroundStyle(.secondary)
    }
}

private struct InspectorEmptyState: View {
    let message: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Image(systemName: "sidebar.trailing")
                .font(.system(size: 24))
                .foregroundStyle(.secondary)
            Text(message)
                .font(.system(.callout, design: .monospaced))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct ReferenceRow: View {
    @Environment(\.addressCase) private var addressCase
    let reference: InstructionReference
    let jump: (UInt64) -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(reference.type ?? reference.kind ?? "ref")
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)

            if let target = reference.target {
                Button(addressCase.address(target)) {
                    jump(target)
                }
                .font(.system(.caption, design: .monospaced))
                .buttonStyle(.borderless)
                .targetPreview(target)
            }

            if let symbol = reference.symbol ?? reference.label {
                Text(symbol)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
    }
}

private struct LabeledTargetUse: Identifiable {
    let label: String
    let use: AnalysisTargetUse

    var id: String {
        "\(label):\(use.id)"
    }
}

private struct TargetUseRow: View {
    @Environment(\.addressCase) private var addressCase
    let row: LabeledTargetUse
    let jump: (UInt64) -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(row.label)
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)

            Button(addressCase.address(row.use.targetAddress)) {
                jump(row.use.targetAddress)
            }
            .font(.system(.caption, design: .monospaced))
            .buttonStyle(.borderless)
            .help("Jump to \(addressCase.address(row.use.targetAddress))")
            .targetPreview(row.use.targetAddress)

            Text("from \(addressCase.address(row.use.instructionAddress))")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }
}

private struct LabeledIndirectControlUse: Identifiable {
    let use: AnalysisIndirectControlUse

    var id: String {
        "indirect:\(use.id)"
    }
}

private struct IndirectControlRow: View {
    @Environment(\.addressCase) private var addressCase
    let row: LabeledIndirectControlUse
    let jump: (UInt64) -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text("indirect \(row.use.kind)")
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)

            if let resolvedTarget = row.use.resolvedTarget {
                Button(addressCase.address(resolvedTarget)) {
                    jump(resolvedTarget)
                }
                .font(.system(.caption, design: .monospaced))
                .buttonStyle(.borderless)
                .help("Jump to \(addressCase.address(resolvedTarget))")
                .targetPreview(resolvedTarget)
            } else {
                Text("unresolved")
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
            }

            Text("via \(row.use.via)")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }
}

private struct IncomingXrefRow: View {
    @Environment(\.addressCase) private var addressCase
    let row: AnalysisXrefUse
    let jump: (UInt64) -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(row.label)
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)

            Button(addressCase.address(row.sourceAddress)) {
                jump(row.sourceAddress)
            }
            .font(.system(.caption, design: .monospaced))
            .buttonStyle(.borderless)
            .help("Jump to source \(addressCase.address(row.sourceAddress))")
            .targetPreview(row.sourceAddress)

            Text("targets \(addressCase.address(row.targetAddress))")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }
}

private struct ImportUseRow: View {
    @Environment(\.addressCase) private var addressCase
    let use: AnalysisImportUse
    let jump: (UInt64) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("import")
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)

                if let address = use.address {
                    Button(addressCase.address(address)) {
                        jump(address)
                    }
                    .font(.system(.caption, design: .monospaced))
                    .buttonStyle(.borderless)
                    .help("Jump to \(addressCase.address(address))")
                    .targetPreview(address)
                } else {
                    Text("unresolved")
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.secondary)
                }

                Text(use.name)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            Text(use.dylib)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct CacheLinkUseRow: View {
    let use: AnalysisCacheLinkUse

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("cache")
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)

                Text(use.symbolName)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            Text(providerText)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)

            Text("dylib \(use.dylib)")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)

            if let targetText {
                Text(targetText)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            if let resolvedText {
                Text(resolvedText)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var providerText: String {
        "provider \(use.providerMemberName) · \(use.providerKind) · \(use.providerInstallName)"
    }

    private var targetText: String? {
        let values = [use.targetDylib, use.targetSymbol]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !values.isEmpty else {
            return nil
        }
        return "target " + values.joined(separator: " ")
    }

    private var resolvedText: String? {
        let values = [
            use.resolvedTargetMemberName,
            use.resolvedTargetInstallName,
            use.resolvedTargetImageID,
        ]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !values.isEmpty else {
            return nil
        }
        return "resolved " + values.joined(separator: " ")
    }
}

private struct ObjCReferenceRow: View {
    @Environment(\.addressCase) private var addressCase
    let use: AnalysisObjCReferenceUse
    let jump: (UInt64) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(use.kind)
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)

                Text(displayName)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Button("target \(addressCase.address(use.targetAddress))") {
                    jump(use.targetAddress)
                }
                .font(.system(.caption2, design: .monospaced))
                .buttonStyle(.borderless)
                .help("Jump to \(addressCase.address(use.targetAddress))")
                .targetPreview(use.targetAddress)

                if let resolvedAddress = use.resolvedAddress, resolvedAddress != use.targetAddress {
                    Button("resolved \(addressCase.address(resolvedAddress))") {
                        jump(resolvedAddress)
                    }
                    .font(.system(.caption2, design: .monospaced))
                    .buttonStyle(.borderless)
                    .help("Jump to \(addressCase.address(resolvedAddress))")
                    .targetPreview(resolvedAddress)
                }
            }

            if let importText {
                Text(importText)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var displayName: String {
        guard let name = use.name?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else {
            return "unnamed reference"
        }
        return name
    }

    private var importText: String? {
        let values = [use.importDylib, use.importSymbol]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !values.isEmpty else {
            return nil
        }
        return "import " + values.joined(separator: " ")
    }
}

private struct JumpTableRow: View {
    @Environment(\.addressCase) private var addressCase
    let table: AnalysisJumpTableUse
    let jump: (UInt64) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("table")
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)

                Button(addressCase.address(table.tableBase)) {
                    jump(table.tableBase)
                }
                .font(.system(.caption, design: .monospaced))
                .buttonStyle(.borderless)
                .help("Jump to \(addressCase.address(table.tableBase))")
                .targetPreview(table.tableBase)
            }

            Text("index \(table.indexRegister) · element \(table.elementSize) bytes")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct RecoveredValueRow: View {
    @Environment(\.addressCase) private var addressCase
    let value: AnalysisRecoveredValueUse

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(value.register)
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)

                Text(addressCase.address(value.value))
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
            }

            Text("\(value.kind) · \(value.source)")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct BasicBlockRow: View {
    @Environment(\.addressCase) private var addressCase
    let block: BasicBlockSummary
    let outgoingEdges: [ControlFlowEdgeSummary]
    let incomingEdges: [ControlFlowEdgeSummary]
    let jump: (UInt64) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("Block \(block.id)")
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.primary)

                Spacer(minLength: 8)

                if let startAddress = block.startAddress {
                    Button(addressCase.address(startAddress)) {
                        jump(startAddress)
                    }
                    .font(.system(.caption, design: .monospaced))
                    .buttonStyle(.borderless)
                    .help("Jump to \(addressCase.address(startAddress))")
                    .targetPreview(startAddress)
                }
            }

            Text(blockRangeText)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)

            if let routeText {
                Text(routeText)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            if !badges.isEmpty {
                HStack(spacing: 5) {
                    ForEach(badges, id: \.self) { badge in
                        Text(badge)
                            .font(.system(.caption2, design: .monospaced).weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(Color.secondary.opacity(0.10))
                            .clipShape(RoundedRectangle(cornerRadius: 4))
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            }

            if !block.symbolNames.isEmpty {
                Text(block.symbolNames.joined(separator: ", "))
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            edgeGroup("out", edges: outgoingEdges)
            edgeGroup("in", edges: incomingEdges)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func edgeGroup(_ title: String, edges: [ControlFlowEdgeSummary]) -> some View {
        if !edges.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Text("\(title): \(edges.count)")
                    .font(.system(.caption2, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)
                    .textCase(.uppercase)
                ForEach(Array(edges.prefix(Self.maxVisibleEdges))) { edge in
                    EdgeRow(edge: edge, jump: jump)
                }
            }
        }
    }

    private var blockRangeText: String {
        let range = "\(addressCase.address(block.startAddress))..\(addressCase.address(block.endAddress))"
        let instructionText = "\(block.instructionCount ?? 0) ins"
        let terminatorText = [block.terminatorMnemonic, block.terminatorKind]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        guard !terminatorText.isEmpty else {
            return "\(range) · \(instructionText)"
        }
        return "\(range) · \(instructionText) · \(terminatorText)"
    }

    private var routeText: String? {
        guard let startAddress = block.startAddress else {
            return nil
        }
        return WorkbenchRoute(basicBlockID: block.id, address: startAddress).rawValue
    }

    private var badges: [String] {
        var values: [String] = []
        if block.entry == true {
            values.append("entry")
        }
        if block.exit == true {
            values.append("exit")
        }
        if block.functionStart == true {
            values.append("function")
        }
        if block.loopHeader == true {
            values.append("loop")
        }
        if block.terminal == true {
            values.append("terminal")
        }
        if block.primaryEntryReachable == false {
            values.append("disconnected")
        }
        if !block.backEdgePredecessors.isEmpty {
            values.append("back-edge")
        }
        if !block.predecessors.isEmpty || !block.successors.isEmpty {
            values.append("\(block.predecessors.count)->\(block.successors.count)")
        }
        return values
    }

    private static let maxVisibleEdges = 4
}

private struct EdgeRow: View {
    @Environment(\.addressCase) private var addressCase
    let edge: ControlFlowEdgeSummary
    let jump: (UInt64) -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Text(edgeLabel)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)

            if let targetAddress = edge.targetAddress {
                Button(addressCase.address(targetAddress)) {
                    jump(targetAddress)
                }
                .font(.system(.caption2, design: .monospaced))
                .buttonStyle(.borderless)
                .help("Jump to \(addressCase.address(targetAddress))")
                .targetPreview(targetAddress)
            } else {
                Text("external")
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var edgeLabel: String {
        var values = [
            edge.kind,
            "\(edge.fromBlock)->\(edge.toBlock.map(String.init) ?? "external")",
            "@\(addressCase.address(edge.sourceAddress))",
        ]
        if let via = edge.via, !via.isEmpty {
            values.append("via \(via)")
        }
        if edge.backEdge {
            values.append("back")
        }
        return values.joined(separator: " ")
    }
}

/// One immediate or target with its forms (MAC-F29). Each form has a copy
/// button and a Copy item in its context menu.
private struct NumberFormsRow: View {
    let subject: NumberSubject

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(subject.title)
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)

            ForEach(Array(NumberFormats.forms(of: subject.value).enumerated()), id: \.offset) { _, form in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(form.label)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .frame(width: 92, alignment: .leading)

                    Text(form.text)
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)

                    Spacer(minLength: 4)

                    Button {
                        copyToPasteboard(form.text)
                    } label: {
                        Image(systemName: "doc.on.doc")
                    }
                    .font(.system(.caption2))
                    .buttonStyle(.borderless)
                    .help("Copy \(form.label)")
                    .accessibilityLabel("Copy \(form.label)")
                }
                .contextMenu {
                    Button("Copy \(form.label)") {
                        copyToPasteboard(form.text)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func copyToPasteboard(_ text: String) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        if !pasteboard.setString(text, forType: .string) {
            NSSound.beep()
        }
    }
}

private func copyDataText(_ text: String) {
    let pasteboard = NSPasteboard.general
    pasteboard.clearContents()
    if !pasteboard.setString(text, forType: .string) {
        NSSound.beep()
    }
}

/// One value of the Data section: its type, the value, and the bits in hex.
/// Each text can be copied from the context menu.
private struct DataValueRow: View {
    let row: DataInspectorRow

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(row.label)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .frame(width: 64, alignment: .leading)

            Text(row.value)
                .font(.system(.caption, design: .monospaced))
                .lineLimit(2)
                .truncationMode(.middle)
                .textSelection(.enabled)

            if let hex = row.hex {
                Spacer(minLength: 4)
                Text(hex)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contextMenu {
            Button("Copy \(row.label)") {
                copyDataText(row.value)
            }
            if let hex = row.hex {
                Button("Copy \(row.label) as Hex") {
                    copyDataText(hex)
                }
            }
        }
    }
}

/// The pointer row of the Data section: a link that jumps when a section
/// of the image holds the address, plain text when none does.
private struct DataPointerRow: View {
    @Environment(\.addressCase) private var addressCase
    let pointer: DataPointer?
    let jump: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text("pointer")
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(.secondary)
                .frame(width: 64, alignment: .leading)

            if let pointer {
                if let section = pointer.section {
                    Button(addressCase.address(pointer.value)) {
                        jump()
                    }
                    .font(.system(.caption, design: .monospaced))
                    .buttonStyle(.borderless)
                    .help("Jump to \(addressCase.address(pointer.value))")
                    .targetPreview(pointer.value)

                    Text(section.name)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                } else {
                    Text(addressCase.address(pointer.value))
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                }
            } else {
                Text(DataInspector.needsText(8))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contextMenu {
            if let pointer {
                Button("Copy pointer") {
                    copyDataText(addressCase.address(pointer.value))
                }
            }
        }
    }
}

private extension View {
    /// Shows the preview of `address` while the pointer rests on the view
    /// (MAC-F17).
    func targetPreview(_ address: UInt64) -> some View {
        // The identity follows the address, so a row reused for another
        // target starts without the old target's pending preview.
        modifier(TargetPreviewHover(address: address)).id(address)
    }
}

/// Requests the preview of a jump target after the pointer has rested on
/// the button for a short time, and shows it in a popover until the
/// pointer leaves. It selects nothing and records no navigation.
private struct TargetPreviewHover: ViewModifier {
    @EnvironmentObject private var store: WorkbenchStore
    @Environment(\.addressCase) private var addressCase
    let address: UInt64

    @State private var hoverTask: Task<Void, Never>?
    @State private var isPresented = false
    @State private var preview: TargetPreview?
    @State private var symbol: String?

    func body(content: Content) -> some View {
        content
            .onHover { hovering in
                hoverTask?.cancel()
                hoverTask = nil
                if hovering {
                    hoverTask = Task { @MainActor in
                        await showPreviewAfterDelay()
                    }
                } else {
                    isPresented = false
                }
            }
            .onDisappear {
                hoverTask?.cancel()
                hoverTask = nil
            }
            .popover(isPresented: $isPresented, arrowEdge: .leading) {
                TargetPreviewPopover(address: address, symbol: symbol, preview: preview)
                    .environment(\.addressCase, addressCase)
            }
    }

    @MainActor
    private func showPreviewAfterDelay() async {
        try? await Task.sleep(nanoseconds: TargetPreviews.hoverDelayNanoseconds)
        guard !Task.isCancelled else {
            return
        }
        // Nothing is shown when the preview could not be loaded.
        guard let loaded = await store.targetPreview(for: address), !Task.isCancelled else {
            return
        }
        preview = loaded
        symbol = TargetPreviews.symbol(for: address, in: store.disassembly)
        isPresented = true
    }
}

private struct TargetPreviewPopover: View {
    @Environment(\.addressCase) private var addressCase
    let address: UInt64
    let symbol: String?
    let preview: TargetPreview?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(symbol ?? addressCase.address(address))
                .font(.system(.caption, design: .monospaced).weight(.semibold))
                .lineLimit(1)
                .truncationMode(.middle)

            if symbol != nil {
                Text(addressCase.address(address))
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
            }

            Divider()

            if let preview, !preview.instructions.isEmpty {
                ForEach(preview.instructions) { row in
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text(addressCase.address(row.address))
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(.secondary)
                        Text(row.rendered)
                            .font(.system(.caption, design: .monospaced))
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
            } else {
                Text("No instructions to preview at this address.")
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
            }
        }
        .padding(12)
        .frame(minWidth: 280, maxWidth: 520, alignment: .leading)
    }
}
