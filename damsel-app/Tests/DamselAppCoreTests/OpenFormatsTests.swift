import Foundation
import XCTest
@testable import DamselAppCore

/// The formats the app opens (MAC-F24): a Mach-O, a universal binary and
/// an ELF64. A 32-bit ELF, any other file and a folder are refused before
/// anything is uploaded.
final class OpenFormatsTests: XCTestCase {
    // MARK: - The magic of a file

    func testMachOMagicsAreMachO() {
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCF, 0xFA, 0xED, 0xFE]), .machO)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xFE, 0xED, 0xFA, 0xCF]), .machO)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCE, 0xFA, 0xED, 0xFE]), .machO)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xFE, 0xED, 0xFA, 0xCE]), .machO)
        // The magic decides; the bytes after it do not.
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCF, 0xFA, 0xED, 0xFE, 0x0C, 0x00, 0x00, 0x01]), .machO)
    }

    func testFatMagicsAreUniversal() {
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCA, 0xFE, 0xBA, 0xBE]), .universal)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xBE, 0xBA, 0xFE, 0xCA]), .universal)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCA, 0xFE, 0xBA, 0xBF]), .universal)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xBF, 0xBA, 0xFE, 0xCA]), .universal)
    }

    func testElfClassDecidesBetweenElf64AndElf32() {
        XCTAssertEqual(BinaryHeaderKind.sniff(Self.elfHeader(elfClass: 2)), .elf64)
        XCTAssertEqual(BinaryHeaderKind.sniff([0x7F, 0x45, 0x4C, 0x46, 0x02]), .elf64)
        XCTAssertEqual(BinaryHeaderKind.sniff(Self.elfHeader(elfClass: 1)), .elf32)
        XCTAssertEqual(BinaryHeaderKind.sniff([0x7F, 0x45, 0x4C, 0x46, 0x01]), .elf32)
        // No class byte, or a class that is neither: not a file to open.
        XCTAssertEqual(BinaryHeaderKind.sniff([0x7F, 0x45, 0x4C, 0x46]), .unsupported)
        XCTAssertEqual(BinaryHeaderKind.sniff([0x7F, 0x45, 0x4C, 0x46, 0x00]), .unsupported)
        XCTAssertEqual(BinaryHeaderKind.sniff([0x7F, 0x45, 0x4C, 0x46, 0x03]), .unsupported)
    }

    func testOtherBytesAreUnsupported() {
        XCTAssertEqual(BinaryHeaderKind.sniff([]), .unsupported)
        XCTAssertEqual(BinaryHeaderKind.sniff([0xCF, 0xFA, 0xED]), .unsupported)
        XCTAssertEqual(BinaryHeaderKind.sniff(Array("not a binary".utf8)), .unsupported)
        // A PE file starts with `MZ`.
        XCTAssertEqual(BinaryHeaderKind.sniff([0x4D, 0x5A, 0x90, 0x00, 0x03]), .unsupported)
        // `ELF` without the 0x7F in front.
        XCTAssertEqual(BinaryHeaderKind.sniff(Array("ELF\u{02}\u{01}".utf8)), .unsupported)
    }

    // MARK: - The checks on a chosen file

    func testValidatorAcceptsElf64AndUniversalAndMachO() throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let elf = directory.appendingPathComponent("libfake.so")
        try Data(Self.elfHeader(elfClass: 2)).write(to: elf)
        XCTAssertNil(LocalFileValidator.message(for: elf))

        let fat = directory.appendingPathComponent("universal")
        try Data([0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00, 0x00, 0x02]).write(to: fat)
        XCTAssertNil(LocalFileValidator.message(for: fat))

        let thin = directory.appendingPathComponent("thin")
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: thin)
        XCTAssertNil(LocalFileValidator.message(for: thin))
    }

    func testValidatorRefusesElf32WithItsReason() throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let elf32 = directory.appendingPathComponent("lib32.so")
        try Data(Self.elfHeader(elfClass: 1)).write(to: elf32)
        XCTAssertEqual(
            LocalFileValidator.message(for: elf32),
            "Selected file is a 32-bit ELF; Damsel opens ELF64 only: lib32.so"
        )
    }

    func testValidatorRefusesOtherFilesAndFolders() throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let text = directory.appendingPathComponent("notes.txt")
        try Data("not a binary".utf8).write(to: text)
        XCTAssertEqual(
            LocalFileValidator.message(for: text),
            "Selected file is not a Mach-O, universal or ELF64 binary: notes.txt"
        )

        let truncatedElf = directory.appendingPathComponent("cut.so")
        try Data([0x7F, 0x45, 0x4C, 0x46]).write(to: truncatedElf)
        XCTAssertEqual(
            LocalFileValidator.message(for: truncatedElf),
            "Selected file is not a Mach-O, universal or ELF64 binary: cut.so"
        )

        XCTAssertEqual(
            LocalFileValidator.message(for: directory),
            "Choose a Mach-O or ELF file, not a folder: \(directory.lastPathComponent)"
        )
    }

    // MARK: - Loading an ELF in the store

    /// An ELF64 is uploaded, its summary is shown and `.text`, the
    /// section the server names first, is listed.
    @MainActor
    func testElf64FileLoadsAndListsText() async throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let fileURL = directory.appendingPathComponent("true")
        try Data(Self.elfHeader(elfClass: 2)).write(to: fileURL)
        let client = try ElfClient()
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        XCTAssertNil(store.bannerMessage)
        let uploadedFilePath = await client.uploadedFilePath
        XCTAssertEqual(uploadedFilePath, fileURL.path)
        let image = try XCTUnwrap(store.loadedImage)
        XCTAssertEqual(image.architecture, "x86_64")
        XCTAssertEqual(image.entryPoint, 0x19F0)
        XCTAssertEqual(image.defaultSection, ".text")
        let text = try XCTUnwrap(image.sections.first { $0.name == ".text" })
        XCTAssertEqual(text.segmentName, "")
        XCTAssertEqual(text.shortName, ".text")
        XCTAssertEqual(text.address, 0x1480)
        XCTAssertTrue(text.executable)
        XCTAssertEqual(store.selectedSection, ".text")

        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.map(\.target.kind), [.section])
        XCTAssertEqual(requests.map(\.target.value), [".text"])
        XCTAssertEqual(store.disassembly?.target, ".text")
        XCTAssertEqual(store.disassembly?.instructions.map(\.rendered), ["call 0x1260", "nop [rax, rax]"])
        XCTAssertEqual(store.disassembly?.instructions.map(\.address), [0x1480, 0x1485])
    }

    /// An ELF without an entry point (`e_entry` 0) has a null
    /// `entryPoint`, and still loads.
    @MainActor
    func testElf64WithoutEntryPointLoads() async throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let fileURL = directory.appendingPathComponent("libfake.so")
        try Data(Self.elfHeader(elfClass: 2)).write(to: fileURL)
        let client = try ElfClient(entryPoint: "null")
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.loadedImage?.architecture, "x86_64")
        XCTAssertNil(store.loadedImage?.entryPoint)
        XCTAssertEqual(store.disassembly?.target, ".text")
    }

    @MainActor
    func testElf32FileFailsBeforeUpload() async throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let fileURL = directory.appendingPathComponent("lib32.so")
        try Data(Self.elfHeader(elfClass: 1)).write(to: fileURL)
        let client = try ElfClient()
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        XCTAssertEqual(store.statusText, "Load failed")
        XCTAssertEqual(store.bannerMessage, "Selected file is a 32-bit ELF; Damsel opens ELF64 only: lib32.so")
        XCTAssertNil(store.loadedImage)
        let uploadedFilePath = await client.uploadedFilePath
        XCTAssertNil(uploadedFilePath)
    }

    // MARK: - Instruction bytes

    /// An x86_64 row has no instruction word: its `opcode` is 0. The
    /// listing, the Inspector, Copy Row and the filter show the bytes
    /// that the server sends with the row instead, and Copy As has them.
    func testX86RowShowsItsBytes() throws {
        let rows = try ElfClient.listing().instructions

        XCTAssertEqual(rows.map(\.size), [5, 10])
        XCTAssertEqual(rows.first?.bytes, [0xe8, 0xdb, 0xfd, 0xff, 0xff])
        XCTAssertEqual(rows.map(\.opcodeText), ["e8 db fd ff ff", "66 2e 0f 1f 84 00 00 00 00 00"])
        XCTAssertEqual(DamselFormat.instructionRow(rows[0]), "0x1480  e8 db fd ff ff  call 0x1260")
        XCTAssertTrue(InstructionFilter.matches(rows[0], query: "db fd"))
        XCTAssertEqual(
            CopyFormatter.text(.hexBytes, rows: rows, architecture: "x86_64"),
            "e8 db fd ff ff\n66 2e 0f 1f 84 00 00 00 00 00"
        )
        XCTAssertEqual(
            CopyFormatter.text(.pythonBytes, rows: [rows[0]], architecture: "x86_64"),
            "b\"\\xe8\\xdb\\xfd\\xff\\xff\""
        )
    }

    /// A row without `bytes` (a server from before them) keeps the word,
    /// and `bytes` that are not hex pairs are ignored.
    func testRowWithoutUsableBytesShowsItsWord() throws {
        let json = """
        [{"address": "0x1480", "size": 5, "opcode": 0, "mnemonic": "call", "rendered": "call 0x1260"},
         {"address": "0x1485", "opcode": 0, "bytes": "e8d", "mnemonic": "nop", "rendered": "nop"}]
        """
        let rows = try JSONDecoder().decode([InstructionRow].self, from: Data(json.utf8))

        XCTAssertEqual(rows.map(\.size), [5, nil])
        XCTAssertEqual(rows.map(\.bytes), [nil, nil])
        XCTAssertEqual(rows.map(\.opcodeText), ["0x0", "0x0"])
        XCTAssertNil(CopyFormatter.text(.hexBytes, rows: rows, architecture: "x86_64"))
    }

    /// Show in Hex marks the whole last row of an x86_64 listing: its
    /// `size`, where there is no next row to measure against.
    @MainActor
    func testShowInHexMarksTheSizeOfTheLastX86Row() async throws {
        let directory = try Self.makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        let fileURL = directory.appendingPathComponent("true")
        try Data(Self.elfHeader(elfClass: 2)).write(to: fileURL)
        let store = WorkbenchStore(client: try ElfClient(), validatesLocalFiles: true)
        await store.loadFile(fileURL)
        let rows = try XCTUnwrap(store.disassembly?.instructions)
        XCTAssertEqual(rows.count, 2)

        await store.showInHex(rows[1])
        XCTAssertEqual(store.hexHighlight, 0x1485..<0x148F)
        await store.showInHex(rows[0])
        XCTAssertEqual(store.hexHighlight, 0x1480..<0x1485)
    }

    // MARK: - Wording

    /// An ELF section has no segment: the palette says "Section", not a
    /// segment name that is empty.
    func testPaletteSubtitleOfElfSectionHasNoEmptySegment() throws {
        let image = try ElfClient.image(entryPoint: "\"0x19f0\"")
        let text = try XCTUnwrap(image.sections.first { $0.name == ".text" })
        XCTAssertEqual(DamselSectionPaletteResult(section: text).subtitle, "Section · 0x1480 · 754 bytes")
    }

    @MainActor
    func testUnloadedHintsNameMachOAndElf() {
        let store = WorkbenchStore(client: nil)
        XCTAssertEqual(store.disassemblyActionHelp, "Load a Mach-O or ELF binary before disassembling.")
        XCTAssertEqual(
            store.commandAvailability(for: .runDisassembly),
            .disabled("Load a Mach-O or ELF binary before disassembling.")
        )
        XCTAssertEqual(store.resultSubtitle, "Load a Mach-O, ELF or dyld-cache projected image to begin.")
    }

    // MARK: - Fixtures

    /// The 64-byte header of a little-endian x86_64 shared object of the
    /// given class (1 is 32-bit, 2 is 64-bit).
    static func elfHeader(elfClass: UInt8) -> [UInt8] {
        var header = [UInt8](repeating: 0, count: 64)
        header[0] = 0x7F
        header[1] = 0x45 // E
        header[2] = 0x4C // L
        header[3] = 0x46 // F
        header[4] = elfClass
        header[5] = 1 // little-endian
        header[6] = 1 // EV_CURRENT
        header[0x10] = 3 // ET_DYN
        header[0x12] = 62 // EM_X86_64
        header[0x14] = 1 // e_version
        return header
    }

    static func makeDirectory() throws -> URL {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }
}

/// Answers an upload and a listing with the JSON the server sends for an
/// x86_64 ELF executable (`image_payload` of an ELF and the disasm route
/// in damsel-cli `ui`): sections with an empty `segmentName`, `.text` as
/// the default section, and rows of different sizes.
private actor ElfClient: WorkbenchAPIClient {
    private let image: ImageUploadResponse
    private(set) var uploadedFilePath: String?
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []

    init(entryPoint: String = "\"0x19f0\"") throws {
        image = try Self.image(entryPoint: entryPoint)
    }

    static func image(entryPoint: String) throws -> ImageUploadResponse {
        let json = """
        {
          "architecture": "x86_64",
          "defaultSection": ".text",
          "entryPoint": \(entryPoint),
          "fileName": "true",
          "imageId": "1",
          "sections": [
            {"address": "0x318", "executable": false, "name": ".interp",
             "segmentName": "", "shortName": ".interp", "size": "0x1c"},
            {"address": "0x1480", "executable": true, "name": ".text",
             "segmentName": "", "shortName": ".text", "size": "0x2f2"},
            {"address": "0x2000", "executable": false, "name": ".rodata",
             "segmentName": "", "shortName": ".rodata", "size": "0x80"}
          ]
        }
        """
        return try JSONDecoder().decode(ImageUploadResponse.self, from: Data(json.utf8))
    }

    static func listing() throws -> DisassemblyResponse {
        let json = """
        {"target": ".text", "start_address": "0x1480", "end_address": "0x148f",
         "window_end": null, "bytes_len": 15, "decoded_bytes": 15,
         "instruction_count": 2, "stop_reason": "InstructionLimitReached",
         "instructions": [
          {"address": "0x1480", "size": 5, "opcode": 0, "bytes": "e8dbfdffff", "mnemonic": "call",
           "operands": ["0x1260"],
           "structured_operands": [{"type": "label", "display": "0x1260",
                                    "target": "0x1260", "target_hex": "0x1260"}],
           "rendered": "call 0x1260",
           "references": [{"type": "call", "target": "0x1260"}],
           "annotations": [{"type": "note", "value": "range start"}],
           "recovered_values": [], "labels": []},
          {"address": "0x1485", "size": 10, "opcode": 0, "bytes": "662e0f1f840000000000", "mnemonic": "nop",
           "operands": ["[rax, rax]"],
           "structured_operands": [{"type": "memory", "display": "[rax, rax]",
                                    "base": "rax", "index": "rax", "index_modifier": null,
                                    "displacement": "0", "displacement_hex": "0x0",
                                    "writeback": false, "writeback_suffix": null}],
           "rendered": "nop [rax, rax]", "references": [], "annotations": [],
           "recovered_values": [], "labels": []}
         ]}
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploadedFilePath = fileURL.path
        return image
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        return try Self.listing()
    }
}
