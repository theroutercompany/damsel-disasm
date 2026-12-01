import Foundation

/// The first instructions at a jump target, as the Inspector shows them
/// while the pointer rests on a jump button (MAC-F17).
public struct TargetPreview: Equatable, Sendable {
    public let address: UInt64
    public let instructions: [InstructionRow]

    public init(address: UInt64, instructions: [InstructionRow]) {
        self.address = address
        self.instructions = instructions
    }
}

public enum TargetPreviews {
    /// How many instructions a preview shows.
    public static let instructionLimit = 8

    /// How long the pointer rests on a jump button before its preview is
    /// requested, so that a sweep across the buttons sends no request.
    public static let hoverDelayNanoseconds: UInt64 = 400_000_000

    /// The decode of a preview: a few instructions from `address`, with
    /// no annotations and no analysis.
    public static func request(for address: UInt64) -> DisasmAPIRequest {
        DisasmAPIRequest(
            target: DisasmTarget(kind: .address, value: AddressValue(address).requestString),
            window: DisasmWindow(limit: AddressValue(UInt64(instructionLimit)).requestString),
            options: DisasmOptions(includeAnnotations: false, includeValueFlow: false, includeAnalysis: false)
        )
    }

    /// The name the current listing knows for `address`, nil when it
    /// knows none: the symbol of a reference to it, of a basic block
    /// that starts at it, or of an import at it.
    public static func symbol(for address: UInt64, in disassembly: DisassemblyResponse?) -> String? {
        guard let disassembly else {
            return nil
        }
        for row in disassembly.instructions {
            for reference in row.references where reference.target == address {
                if let name = nonEmpty(reference.symbol) ?? nonEmpty(reference.label) {
                    return name
                }
            }
        }
        guard let analysis = disassembly.analysis else {
            return nil
        }
        for block in analysis.basicBlocks where block.startAddress == address {
            if let name = block.symbolNames.first(where: { !$0.isEmpty }) {
                return name
            }
        }
        for use in analysis.imports where use.address == address {
            if let name = nonEmpty(use.name) {
                return name
            }
        }
        return nil
    }

    private static func nonEmpty(_ text: String?) -> String? {
        guard let text, !text.isEmpty else {
            return nil
        }
        return text
    }
}

/// The previews of one binary, by target address. A target is requested
/// once: later hovers get the stored preview, and hovers that arrive
/// while the request runs wait for that request.
@MainActor
final class TargetPreviewCache {
    /// The cache is emptied when it holds this many previews.
    static let maxEntries = 256

    private var previews: [UInt64: TargetPreview] = [:]
    private var running: [UInt64: Task<TargetPreview?, Never>] = [:]
    /// Counts the resets, so a request from before a reset stores nothing.
    private var generation = 0

    nonisolated init() {}

    func cachedPreview(for address: UInt64) -> TargetPreview? {
        previews[address]
    }

    /// Forgets every preview, for a newly loaded binary.
    func reset() {
        generation += 1
        previews.removeAll()
        for task in running.values {
            task.cancel()
        }
        running.removeAll()
    }

    /// The preview of `address`: the stored one, or the result of
    /// `fetch`. Nil when `fetch` fails or the cache was reset meanwhile;
    /// a failure is not stored, so a later hover asks again.
    func preview(
        for address: UInt64,
        fetch: @escaping @MainActor () async throws -> DisassemblyResponse
    ) async -> TargetPreview? {
        if let cached = previews[address] {
            return cached
        }
        let startGeneration = generation
        if let task = running[address] {
            let shared = await task.value
            return generation == startGeneration ? shared : nil
        }

        let limit = TargetPreviews.instructionLimit
        let task: Task<TargetPreview?, Never> = Task { @MainActor in
            guard let response = try? await fetch() else {
                return nil
            }
            return TargetPreview(address: address, instructions: Array(response.instructions.prefix(limit)))
        }
        running[address] = task
        let preview = await task.value
        guard generation == startGeneration else {
            return nil
        }
        running[address] = nil
        if let preview {
            if previews.count >= Self.maxEntries {
                previews.removeAll()
            }
            previews[address] = preview
        }
        return preview
    }
}

extension WorkbenchStore {
    /// The preview of a jump target (MAC-F17). It changes no selection,
    /// no control and no navigation history, and it does not mark the
    /// store busy. Nil when no binary is loaded or the request fails.
    func targetPreview(for address: UInt64) async -> TargetPreview? {
        guard let client = targetPreviewClient, let imageId = loadedImage?.imageId else {
            return nil
        }
        let request = TargetPreviews.request(for: address)
        return await targetPreviews.preview(for: address) {
            try await client.disassemble(imageId: imageId, request: request)
        }
    }
}
