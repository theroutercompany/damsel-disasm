import Foundation
import XCTest
@testable import DamselAppCore

/// The Data section of the Inspector (issue 543): the decoding of the
/// bytes at the selection, and the store flow against a stand-in server.
final class DataInspectorTests: XCTestCase {
    private static let first: UInt64 = 0x1000004b0
    private static let second: UInt64 = 0x1000004b4
    private static let third: UInt64 = 0x1000004b8

    private static let refused = "bad_address: no bytes are mapped at this address"

    // MARK: - Integers

    private func values(_ rows: [DataInspectorRow]) -> [String: String] {
        Dictionary(uniqueKeysWithValues: rows.map { ($0.label, $0.value) })
    }

    /// The hex texts by label, `none` for a value that has no hex.
    private func hexes(_ rows: [DataInspectorRow]) -> [String: String] {
        Dictionary(uniqueKeysWithValues: rows.map { ($0.label, $0.hex ?? "none") })
    }

    func testRowOrder() {
        let rows = DataInspector.rows(of: [], endianness: .little)
        XCTAssertEqual(
            rows.map(\.label),
            ["int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "float64"]
        )
    }

    func testLittleEndianWidths() {
        let bytes: [UInt8] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        let rows = DataInspector.rows(of: bytes, endianness: .little)

        XCTAssertEqual(values(rows)["int8"], "1")
        XCTAssertEqual(values(rows)["uint8"], "1")
        XCTAssertEqual(values(rows)["int16"], "513")
        XCTAssertEqual(values(rows)["uint16"], "513")
        XCTAssertEqual(values(rows)["int32"], "67305985")
        XCTAssertEqual(values(rows)["uint32"], "67305985")
        XCTAssertEqual(values(rows)["int64"], "578437695752307201")
        XCTAssertEqual(values(rows)["uint64"], "578437695752307201")

        // The hex text has two digits for each byte.
        XCTAssertEqual(hexes(rows)["int8"], "0x01")
        XCTAssertEqual(hexes(rows)["uint16"], "0x0201")
        XCTAssertEqual(hexes(rows)["uint32"], "0x04030201")
        XCTAssertEqual(hexes(rows)["uint64"], "0x0807060504030201")
    }

    func testBigEndianWidths() {
        let bytes: [UInt8] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        let rows = DataInspector.rows(of: bytes, endianness: .big)

        XCTAssertEqual(values(rows)["int8"], "1")
        XCTAssertEqual(values(rows)["uint8"], "1")
        XCTAssertEqual(values(rows)["int16"], "258")
        XCTAssertEqual(values(rows)["uint16"], "258")
        XCTAssertEqual(values(rows)["int32"], "16909060")
        XCTAssertEqual(values(rows)["uint32"], "16909060")
        XCTAssertEqual(values(rows)["int64"], "72623859790382856")
        XCTAssertEqual(values(rows)["uint64"], "72623859790382856")

        XCTAssertEqual(hexes(rows)["uint16"], "0x0102")
        XCTAssertEqual(hexes(rows)["uint32"], "0x01020304")
        XCTAssertEqual(hexes(rows)["uint64"], "0x0102030405060708")
    }

    func testNegativeValuesInBothByteOrders() {
        // 0xff 0xfe 0xff 0xff 0xff 0xff 0xff 0xff
        let bytes: [UInt8] = [0xff, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]

        let little = DataInspector.rows(of: bytes, endianness: .little)
        XCTAssertEqual(values(little)["int8"], "-1")
        XCTAssertEqual(values(little)["uint8"], "255")
        XCTAssertEqual(values(little)["int16"], "-257")
        XCTAssertEqual(values(little)["uint16"], "65279")
        XCTAssertEqual(values(little)["int32"], "-257")
        XCTAssertEqual(values(little)["uint32"], "4294967039")
        XCTAssertEqual(values(little)["int64"], "-257")
        XCTAssertEqual(values(little)["uint64"], "18446744073709551359")
        XCTAssertEqual(hexes(little)["int8"], "0xff")
        XCTAssertEqual(hexes(little)["int16"], "0xfeff")

        // Read the other way round, the second byte is the low one.
        let big = DataInspector.rows(of: bytes, endianness: .big)
        XCTAssertEqual(values(big)["int16"], "-2")
        XCTAssertEqual(values(big)["uint16"], "65534")
        XCTAssertEqual(values(big)["int32"], "-65537")
        XCTAssertEqual(values(big)["int64"], "-281474976710657")
    }

    func testSixtyFourBitValuesStayExact() {
        // 0x0123456789abcdef is above 2^53 and is not a Double.
        let exact: [UInt8] = [0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01]
        let rows = DataInspector.rows(of: exact, endianness: .little)
        XCTAssertEqual(values(rows)["uint64"], "81985529216486895")
        XCTAssertEqual(values(rows)["int64"], "81985529216486895")
        XCTAssertEqual(hexes(rows)["uint64"], "0x0123456789abcdef")

        // The sign bit and the lowest bit set: 2^63 + 1.
        let edge: [UInt8] = [1, 0, 0, 0, 0, 0, 0, 0x80]
        let edgeRows = DataInspector.rows(of: edge, endianness: .little)
        XCTAssertEqual(values(edgeRows)["uint64"], "9223372036854775809")
        XCTAssertEqual(values(edgeRows)["int64"], "-9223372036854775807")

        let ones = DataInspector.rows(of: Array(repeating: 0xff, count: 8), endianness: .big)
        XCTAssertEqual(values(ones)["uint64"], "18446744073709551615")
        XCTAssertEqual(values(ones)["int64"], "-1")
    }

    // MARK: - Floats

    func testFloatValues() {
        // 1.5 as float32 is 0x3fc00000, -2.5 is 0xc0200000.
        let one = DataInspector.rows(of: [0x00, 0x00, 0xc0, 0x3f], endianness: .little)
        XCTAssertEqual(values(one)["float32"], "1.5")
        XCTAssertEqual(hexes(one)["float32"], "0x3fc00000")
        let two = DataInspector.rows(of: [0xc0, 0x20, 0x00, 0x00], endianness: .big)
        XCTAssertEqual(values(two)["float32"], "-2.5")

        // 1.5 as float64 is 0x3ff8000000000000.
        let wide = DataInspector.rows(of: [0, 0, 0, 0, 0, 0, 0xf8, 0x3f], endianness: .little)
        XCTAssertEqual(values(wide)["float64"], "1.5")
        XCTAssertEqual(hexes(wide)["float64"], "0x3ff8000000000000")
        let wideBig = DataInspector.rows(of: [0xc0, 0x04, 0, 0, 0, 0, 0, 0], endianness: .big)
        XCTAssertEqual(values(wideBig)["float64"], "-2.5")

        let zero = DataInspector.rows(of: Array(repeating: 0, count: 8), endianness: .little)
        XCTAssertEqual(values(zero)["float32"], "0.0")
        XCTAssertEqual(values(zero)["float64"], "0.0")
    }

    func testFloatInfinitiesAndNaN() {
        let inf32 = DataInspector.rows(of: [0x00, 0x00, 0x80, 0x7f], endianness: .little)
        XCTAssertEqual(values(inf32)["float32"], "inf")
        let negInf32 = DataInspector.rows(of: [0x00, 0x00, 0x80, 0xff], endianness: .little)
        XCTAssertEqual(values(negInf32)["float32"], "-inf")
        let nan32 = DataInspector.rows(of: [0x00, 0x00, 0xc0, 0x7f], endianness: .little)
        XCTAssertEqual(values(nan32)["float32"], "nan")
        // The sign of a NaN is not shown.
        let negNan32 = DataInspector.rows(of: [0x00, 0x00, 0xc0, 0xff], endianness: .little)
        XCTAssertEqual(values(negNan32)["float32"], "nan")
        XCTAssertEqual(hexes(negNan32)["float32"], "0xffc00000")

        let inf64 = DataInspector.rows(of: [0, 0, 0, 0, 0, 0, 0xf0, 0x7f], endianness: .little)
        XCTAssertEqual(values(inf64)["float64"], "inf")
        let negInf64 = DataInspector.rows(of: [0, 0, 0, 0, 0, 0, 0xf0, 0xff], endianness: .little)
        XCTAssertEqual(values(negInf64)["float64"], "-inf")
        let nan64 = DataInspector.rows(of: [0, 0, 0, 0, 0, 0, 0xf8, 0x7f], endianness: .little)
        XCTAssertEqual(values(nan64)["float64"], "nan")
        // Big endian: the first byte is the high one.
        let nan64Big = DataInspector.rows(of: [0x7f, 0xf8, 0, 0, 0, 0, 0, 0], endianness: .big)
        XCTAssertEqual(values(nan64Big)["float64"], "nan")
    }

    // MARK: - Short input

    func testValuesThatNeedMoreBytesSayIt() {
        let rows = DataInspector.rows(of: [1, 2, 3], endianness: .little)
        XCTAssertEqual(values(rows)["int8"], "1")
        XCTAssertEqual(values(rows)["uint16"], "513")
        XCTAssertEqual(values(rows)["int32"], "needs 4 bytes")
        XCTAssertEqual(values(rows)["uint32"], "needs 4 bytes")
        XCTAssertEqual(values(rows)["int64"], "needs 8 bytes")
        XCTAssertEqual(values(rows)["float32"], "needs 4 bytes")
        XCTAssertEqual(values(rows)["float64"], "needs 8 bytes")
        XCTAssertEqual(hexes(rows)["int32"], "none")
        XCTAssertEqual(hexes(rows)["uint16"], "0x0201")

        let none = DataInspector.rows(of: [], endianness: .big)
        XCTAssertEqual(values(none)["int8"], "needs 1 byte")
        XCTAssertEqual(values(none)["uint16"], "needs 2 bytes")
        XCTAssertEqual(hexes(none)["int8"], "none")
    }

    // MARK: - String preview

    func testStringPreview() {
        XCTAssertNil(DataInspector.cString([]))
        XCTAssertEqual(DataInspector.cString([0x00, 0x41]), "\"\"")
        XCTAssertEqual(DataInspector.cString([0x68, 0x69, 0x00, 0x41]), #""hi""#)
        // No NUL, fewer bytes than the limit: the bytes end the string.
        XCTAssertEqual(DataInspector.cString([0x68, 0x69]), #""hi""#)
        // A space is printable, a DEL and a vertical tab are not.
        XCTAssertEqual(DataInspector.cString([0x61, 0x20, 0x62, 0x7f, 0x0b, 0x00]), #""a b\x7f\x0b""#)
    }

    func testStringEscapes() {
        let bytes: [UInt8] = [0x68, 0x0a, 0x09, 0x0d, 0x5c, 0x22, 0x01, 0xff, 0x00, 0x41]
        XCTAssertEqual(DataInspector.cString(bytes), #""h\n\t\r\\\"\x01\xff""#)
    }

    func testStringStopsAtTheLimit() {
        let limit = DataInspector.stringLimit
        XCTAssertEqual(limit, 64)

        // 64 bytes and no NUL: the preview is cut, and says so.
        let long = Array(repeating: UInt8(0x61), count: 70)
        XCTAssertEqual(DataInspector.cString(long), "\"" + String(repeating: "a", count: 64) + "\"...")
        let exact = Array(repeating: UInt8(0x61), count: 64)
        XCTAssertEqual(DataInspector.cString(exact), "\"" + String(repeating: "a", count: 64) + "\"...")

        // A NUL inside the limit ends the string without dots.
        let ended = Array(repeating: UInt8(0x61), count: 63) + [0x00] + [0x62]
        XCTAssertEqual(DataInspector.cString(ended), "\"" + String(repeating: "a", count: 63) + "\"")
        let shorter = Array(repeating: UInt8(0x61), count: 63)
        XCTAssertEqual(DataInspector.cString(shorter), "\"" + String(repeating: "a", count: 63) + "\"")
    }

    // MARK: - Pointer

    func testPointerFindsItsSection() {
        let sections = Self.sections
        // 0x1000004b8 in memory order.
        let bytes: [UInt8] = [0xb8, 0x04, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xaa]
        let pointer = DataInspector.pointer(in: bytes, endianness: .little, sections: sections)
        XCTAssertEqual(pointer?.value, Self.third)
        XCTAssertEqual(pointer?.section?.name, "__TEXT:__text")

        // Read the other way round the value lands in no section.
        let reversed = DataInspector.pointer(in: bytes, endianness: .big, sections: sections)
        XCTAssertEqual(reversed?.value, 0xb804_0000_0100_0000)
        XCTAssertNil(reversed?.section)
        XCTAssertNotNil(reversed)

        // The data section.
        let data: [UInt8] = [0x08, 0x40, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00]
        XCTAssertEqual(
            DataInspector.pointer(in: data, endianness: .little, sections: sections)?.section?.name,
            "__DATA:__data"
        )

        // Fewer than eight bytes read no pointer.
        XCTAssertNil(DataInspector.pointer(in: Array(bytes.prefix(7)), endianness: .little, sections: sections))
        XCTAssertNil(DataInspector.pointer(in: [], endianness: .little, sections: sections))
    }

    func testSectionLookupEdges() {
        let sections = Self.sections
        // The first byte is in, the byte before is out; so are the last
        // byte and the byte after.
        XCTAssertEqual(DataInspector.section(containing: 0x1000004b0, in: sections)?.name, "__TEXT:__text")
        XCTAssertNil(DataInspector.section(containing: 0x1000004af, in: sections))
        XCTAssertEqual(DataInspector.section(containing: 0x1000005af, in: sections)?.name, "__TEXT:__text")
        XCTAssertNil(DataInspector.section(containing: 0x1000005b0, in: sections))
        XCTAssertNil(DataInspector.section(containing: 0, in: sections))
        XCTAssertNil(DataInspector.section(containing: 0x1000004b0, in: []))

        // A section that ends at the top of the address space.
        let top = SectionSummary(
            name: "top",
            shortName: "top",
            segmentName: "TOP",
            address: UInt64.max - 3,
            size: 4,
            executable: false
        )
        XCTAssertEqual(DataInspector.section(containing: UInt64.max, in: [top])?.name, "top")
        XCTAssertNil(DataInspector.section(containing: UInt64.max - 4, in: [top]))

        // An empty section holds nothing.
        let empty = SectionSummary(
            name: "empty",
            shortName: "empty",
            segmentName: "E",
            address: 0x2000,
            size: 0,
            executable: false
        )
        XCTAssertNil(DataInspector.section(containing: 0x2000, in: [empty]))
    }

    // MARK: - Status line

    func testStatusLines() {
        XCTAssertEqual(
            DataInspector.statusText(hasSelection: false, load: .idle),
            DataInspector.noSelectionText
        )
        XCTAssertEqual(DataInspector.statusText(hasSelection: true, load: .idle), DataInspector.loadingText)
        XCTAssertEqual(DataInspector.statusText(hasSelection: true, load: .loading), DataInspector.loadingText)
        XCTAssertEqual(DataInspector.statusText(hasSelection: true, load: .failed("no")), "no")
        XCTAssertNil(DataInspector.statusText(hasSelection: true, load: .loaded))

        // The state of another address is still loading.
        var state = DataInspectorState()
        state.address = Self.first
        state.load = .loaded
        XCTAssertEqual(DataInspector.load(of: state, selection: Self.first), .loaded)
        XCTAssertEqual(DataInspector.load(of: state, selection: Self.second), .loading)
        XCTAssertEqual(DataInspector.load(of: state, selection: nil), .idle)
    }

    func testBytesOfAnAnswer() throws {
        let answer = try JSONDecoder().decode(
            HexResponse.self,
            from: Data(#"{"address":"0x10","section":"s","length":3,"data":"AAH/"}"#.utf8)
        )
        XCTAssertEqual(DataInspector.bytes(of: answer), [0x00, 0x01, 0xff])
        XCTAssertEqual(DataInspector.requestLength, 64)
        XCTAssertEqual(DataInspector.syncDelayNanoseconds, 120_000_000)
        XCTAssertEqual(DataEndianness.allCases, [.little, .big])
    }

    // MARK: - Store flow

    /// The section asks nothing while it is hidden, and one request for
    /// each selection while it shows.
    @MainActor
    func testSelectionLoadsOnce() async throws {
        let client = DataClient()
        let store = try await listedStore(client)
        XCTAssertEqual(store.selectedInstructionAddress, Self.first)
        XCTAssertFalse(store.dataInspectorVisible)

        // Hidden: no request, whatever the selection does.
        try select(Self.second, in: store)
        await store.syncDataInspector()
        var requests = await client.hexRequests
        XCTAssertEqual(requests, [])
        XCTAssertEqual(store.dataInspector, DataInspectorState())

        // Shown: the section follows the selection.
        try select(Self.first, in: store)
        store.setDataInspectorVisible(true)
        var loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.first
        }
        XCTAssertTrue(loaded)
        requests = await client.hexRequests
        XCTAssertEqual(requests, [DataClient.Request(imageId: "fixture", address: "0x1000004b0", length: 64)])
        XCTAssertEqual(store.dataInspector.bytes.count, 64)
        XCTAssertEqual(Array(store.dataInspector.bytes.prefix(8)), DataClient.pointerTo(Self.third))

        // The same selection is not asked again.
        await store.syncDataInspector()
        await store.syncDataInspector()
        requests = await client.hexRequests
        XCTAssertEqual(requests.count, 1)

        // Another byte order reads the bytes again without a request.
        XCTAssertEqual(store.dataEndianness, .little)
        XCTAssertEqual(store.dataPointer?.value, Self.third)
        store.dataEndianness = .big
        XCTAssertEqual(store.dataPointer?.value, 0xb804_0000_0100_0000)
        requests = await client.hexRequests
        XCTAssertEqual(requests.count, 1)

        // Another selection is one more request, and the byte order stays.
        try select(Self.second, in: store)
        loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.second
        }
        XCTAssertTrue(loaded)
        requests = await client.hexRequests
        XCTAssertEqual(requests.map(\.address), ["0x1000004b0", "0x1000004b4"])
        XCTAssertEqual(store.dataEndianness, .big)
    }

    /// A selection that moves while the section waits for it is not asked
    /// for: only the address the selection rests at is.
    @MainActor
    func testMovingTheSelectionCancelsTheWait() async throws {
        let client = DataClient()
        let store = try await listedStore(client)
        let gate = DataDelayGate()
        store.dataInspectorSyncDelay = { await gate.wait() }

        store.setDataInspectorVisible(true)
        var waiting = await dataWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting)

        try select(Self.second, in: store)
        waiting = await dataWaitUntil { gate.waitingCount == 2 }
        XCTAssertTrue(waiting)
        var requests = await client.hexRequests
        XCTAssertEqual(requests, [], "nothing is asked while the selection moves")

        gate.releaseAll()
        let loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.second
        }
        XCTAssertTrue(loaded)
        await store.dataInspectorSyncTask?.value
        requests = await client.hexRequests
        XCTAssertEqual(requests.map(\.address), ["0x1000004b4"])
    }

    /// An answer for an address that the selection has left does not land.
    @MainActor
    func testStaleAnswerIsDropped() async throws {
        let client = DataClient(holding: ["fixture 0x1000004b0"])
        let store = try await listedStore(client)
        store.setDataInspectorVisible(true)
        var held = await dataWaitUntil { await client.isHolding("fixture 0x1000004b0") }
        XCTAssertTrue(held)
        XCTAssertEqual(store.dataInspector.load, .loading)
        XCTAssertEqual(store.dataInspector.address, Self.first)

        try select(Self.second, in: store)
        let loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.second
        }
        XCTAssertTrue(loaded)
        let answer = store.dataInspector.bytes
        XCTAssertEqual(Array(answer.prefix(8)), DataClient.pointerTo(0x2000))

        // The older request answers now.
        await client.release("fixture 0x1000004b0")
        held = await dataWaitUntil { await client.completed.contains("fixture 0x1000004b0") }
        XCTAssertTrue(held)
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(store.dataInspector.address, Self.second)
        XCTAssertEqual(store.dataInspector.load, .loaded)
        XCTAssertEqual(store.dataInspector.bytes, answer)
    }

    /// A refusal shows its message, is asked once, and Try Again asks again.
    @MainActor
    func testRefusalShowsTheMessage() async throws {
        let client = DataClient()
        await client.refuse(.httpStatus(404, DamselAPIErrorResponse(
            code: "bad_address",
            message: "no bytes are mapped at this address",
            details: nil
        )))
        let store = try await listedStore(client)
        store.setDataInspectorVisible(true)
        var failed = await dataWaitUntil { store.dataInspector.load == .failed(Self.refused) }
        XCTAssertTrue(failed)
        XCTAssertEqual(store.dataInspector.address, Self.first)
        XCTAssertEqual(store.dataInspector.bytes, [])
        XCTAssertNil(store.dataPointer)
        XCTAssertNil(store.bannerMessage, "the section says it")
        XCTAssertEqual(
            DataInspector.statusText(hasSelection: true, load: store.dataInspector.load),
            Self.refused
        )

        // The same selection is not asked again.
        await store.syncDataInspector()
        var requests = await client.hexRequests
        XCTAssertEqual(requests.count, 1)

        await client.refuse(nil)
        await store.retryDataInspector()
        XCTAssertEqual(store.dataInspector.load, .loaded)
        XCTAssertEqual(store.dataInspector.bytes.count, 64)
        requests = await client.hexRequests
        XCTAssertEqual(requests.count, 2)

        // Another selection is asked for after a refusal.
        await client.refuse(.httpStatus(404, nil))
        try select(Self.second, in: store)
        failed = await dataWaitUntil {
            store.dataInspector.address == Self.second
                && store.dataInspector.load == .failed("The Damsel server returned HTTP 404.")
        }
        XCTAssertTrue(failed)
    }

    /// Hiding the section empties it and drops an answer on its way.
    @MainActor
    func testHidingTheSectionResets() async throws {
        let client = DataClient(holding: ["fixture 0x1000004b0"])
        let store = try await listedStore(client)
        store.setDataInspectorVisible(true)
        var held = await dataWaitUntil { await client.isHolding("fixture 0x1000004b0") }
        XCTAssertTrue(held)

        store.setDataInspectorVisible(false)
        XCTAssertEqual(store.dataInspector, DataInspectorState())
        await client.release("fixture 0x1000004b0")
        held = await dataWaitUntil { await client.completed.contains("fixture 0x1000004b0") }
        XCTAssertTrue(held)
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(store.dataInspector, DataInspectorState())

        // Showing it again asks again.
        store.setDataInspectorVisible(true)
        let loaded = await dataWaitUntil { store.dataInspector.load == .loaded }
        XCTAssertTrue(loaded)
        let requests = await client.hexRequests
        XCTAssertEqual(requests.count, 2)
    }

    /// Another binary empties the section and drops an answer for the
    /// old one. The byte order stays.
    @MainActor
    func testImageChangeResets() async throws {
        let client = DataClient(holding: ["fixture 0x1000004b0"])
        let store = try await listedStore(client)
        store.dataEndianness = .big
        store.setDataInspectorVisible(true)
        var waiting = await dataWaitUntil { await client.isHolding("fixture 0x1000004b0") }
        XCTAssertTrue(waiting)

        await store.loadFile(URL(fileURLWithPath: "/damsel-tests/other-binary"))
        XCTAssertEqual(store.loadedImage?.imageId, "second")
        let loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.first
        }
        XCTAssertTrue(loaded)
        let requests = await client.hexRequests
        XCTAssertEqual(requests.map(\.imageId), ["fixture", "second"])
        let fresh = store.dataInspector.bytes
        XCTAssertEqual(fresh, Array(repeating: 0x11, count: 64))

        // The answer of the old image arrives and is dropped.
        await client.release("fixture 0x1000004b0")
        waiting = await dataWaitUntil { await client.completed.contains("fixture 0x1000004b0") }
        XCTAssertTrue(waiting)
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(store.dataInspector.bytes, fresh)
        XCTAssertEqual(store.dataEndianness, .big)
    }

    /// The pointer is a link that jumps on the jump path: Back returns.
    @MainActor
    func testPointerJumpAndBack() async throws {
        let client = DataClient()
        let store = try await listedStore(client)
        store.setDataInspectorVisible(true)
        var loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.first
        }
        XCTAssertTrue(loaded)
        let pointer = try XCTUnwrap(store.dataPointer)
        XCTAssertEqual(pointer.value, Self.third)
        XCTAssertEqual(pointer.section?.name, "__TEXT:__text")

        await store.jumpToDataPointer()
        XCTAssertEqual(store.selectedInstructionAddress, Self.third)
        XCTAssertEqual(store.backAddressRoutes, [Self.first])
        loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.third
        }
        XCTAssertTrue(loaded)

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstructionAddress, Self.first)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [Self.third])
        loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.first
        }
        XCTAssertTrue(loaded)
    }

    /// A pointer that no section holds is text. Nothing jumps.
    @MainActor
    func testPointerOutsideTheSectionsDoesNotJump() async throws {
        let client = DataClient()
        let store = try await listedStore(client)
        XCTAssertNil(store.dataPointer, "no bytes yet")
        store.setDataInspectorVisible(true)
        try select(Self.second, in: store)
        let loaded = await dataWaitUntil {
            store.dataInspector.load == .loaded && store.dataInspector.address == Self.second
        }
        XCTAssertTrue(loaded)
        XCTAssertEqual(store.dataPointer?.value, 0x2000)
        XCTAssertNil(store.dataPointer?.section)

        let backBefore = store.backAddressRoutes
        let asked = await client.hexRequests.count
        await store.jumpToDataPointer()
        XCTAssertEqual(store.selectedInstructionAddress, Self.second)
        XCTAssertEqual(store.backAddressRoutes, backBefore)
        let requests = await client.hexRequests
        XCTAssertEqual(requests.count, asked, "the selection did not move, so nothing was asked")
    }

    // MARK: - Fixtures

    private static var sections: [SectionSummary] {
        dataSampleImage(id: "fixture").sections
    }

    @MainActor
    private func listedStore(_ client: DataClient) async throws -> WorkbenchStore {
        let store = WorkbenchStore(client: client, loadedImage: dataSampleImage(id: "fixture"))
        // No real wait. A test that needs the wait sets its own.
        store.dataInspectorSyncDelay = {}
        try await store.runDisassembly()
        return store
    }

    @MainActor
    private func select(_ address: UInt64, in store: WorkbenchStore) throws {
        let instruction = try row(address, in: store)
        XCTAssertTrue(store.selectInstruction(instruction))
    }

    @MainActor
    private func row(_ address: UInt64, in store: WorkbenchStore) throws -> InstructionRow {
        try XCTUnwrap(store.disassembly?.instructions.first { $0.address == address })
    }
}

// MARK: - Stand-ins

private func dataSampleImage(id: String) -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: id,
        fileName: "sample",
        architecture: "arm64",
        entryPoint: 0x1000004b0,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1000004b0,
                size: 0x100,
                executable: true
            ),
            SectionSummary(
                name: "__DATA:__data",
                shortName: "__data",
                segmentName: "__DATA",
                address: 0x100004000,
                size: 0x10,
                executable: false
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// A wait that a test ends itself.
@MainActor
private final class DataDelayGate {
    private var waiters: [CheckedContinuation<Void, Never>] = []

    var waitingCount: Int {
        waiters.count
    }

    func wait() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            waiters.append(continuation)
        }
    }

    func releaseAll() {
        let released = waiters
        waiters = []
        for continuation in released {
            continuation.resume()
        }
    }
}

/// Waits until `condition` holds, for about two seconds at most.
private func dataWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// Answers the hex route with bytes that name their address: the bytes at
/// the first listed row hold a pointer to the third, those at the second
/// a pointer to an address in no section, any other address 0x11.
private actor DataClient: WorkbenchAPIClient {
    struct Request: Equatable, Sendable {
        let imageId: String
        let address: String?
        let length: Int
    }

    private(set) var hexRequests: [Request] = []
    private(set) var completed: [String] = []
    /// The requests, as `image address`, that wait until `release`.
    private var held: Set<String>
    private var waiting: Set<String> = []
    private var refusal: DamselClientError?

    init(holding requests: Set<String> = []) {
        held = requests
    }

    /// The eight bytes of a little endian pointer to `address`.
    static func pointerTo(_ address: UInt64) -> [UInt8] {
        (0..<8).map { UInt8(truncatingIfNeeded: address >> UInt64($0 * 8)) }
    }

    func isHolding(_ request: String) -> Bool {
        waiting.contains(request)
    }

    func release(_ request: String) {
        held.remove(request)
    }

    /// Refuses the hex requests with `error`, or answers them again for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        dataSampleImage(id: "second")
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
        } else {
            rows = [0x1000004b0, 0x1000004b4, 0x1000004b8]
        }
        let instructions = rows
            .map { address in
                "{\"address\": \(address), \"opcode\": 3573751839, \"mnemonic\": \"nop\", "
                    + "\"rendered\": \"nop\", \"references\": []}"
            }
            .joined(separator: ",")
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": \(rows[0]),
          "end_address": \(rows[rows.count - 1] + 4),
          "instruction_count": \(rows.count),
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        hexRequests.append(Request(imageId: imageId, address: address, length: length))
        let key = "\(imageId) \(address ?? "none")"
        if held.contains(key) {
            waiting.insert(key)
            var turns = 0
            while held.contains(key), turns < 5000 {
                try await Task.sleep(nanoseconds: 1_000_000)
                turns += 1
            }
            waiting.remove(key)
        }
        completed.append(key)
        if let refusal {
            throw refusal
        }
        var bytes = [UInt8](repeating: 0x11, count: length)
        if imageId == "fixture", address == "0x1000004b0" || address == "0x1000004b4" {
            let target: UInt64 = address == "0x1000004b0" ? 0x1000004b8 : 0x2000
            bytes = Self.pointerTo(target) + [UInt8](repeating: 0, count: length - 8)
        }
        let json = """
        {
          "address": "\(address ?? "0x0")",
          "section": "__TEXT:__text",
          "length": \(bytes.count),
          "data": "\(Data(bytes).base64EncodedString())"
        }
        """
        return try JSONDecoder().decode(HexResponse.self, from: Data(json.utf8))
    }
}
