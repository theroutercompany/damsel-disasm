import XCTest
@testable import DamselAppCore

/// Every typed 64-bit field of the server models accepts the exact strings of
/// the address wire format ("0x..." hex, or decimal) as well as a JSON number.
/// The value used here, 0xfffffff007004000, has no exact Double.
final class WireIntegerTests: XCTestCase {
    private let high: UInt64 = 0xffff_fff0_0700_4000
    private let highHex = "\"0xfffffff007004000\""

    func testImageUploadResponseAcceptsHexStrings() throws {
        let payload = try decode(ImageUploadResponse.self, from: """
        {
          "imageId": "image-1",
          "fileName": "kernel",
          "architecture": "arm64e",
          "entryPoint": \(highHex),
          "sections": [
            {
              "name": "__TEXT:__text",
              "shortName": "__text",
              "segmentName": "__TEXT",
              "address": \(highHex),
              "size": "0x4000",
              "executable": true
            }
          ],
          "defaultSection": "__TEXT:__text"
        }
        """)
        XCTAssertEqual(payload.entryPoint, high)
        XCTAssertEqual(payload.sections.first?.address, high)
        XCTAssertEqual(payload.sections.first?.size, 0x4000)
    }

    func testImageUploadResponseKeepsNumbersAndMissingEntryPoint() throws {
        let payload = try decode(ImageUploadResponse.self, from: """
        {
          "imageId": "image-1",
          "fileName": "sample",
          "architecture": "arm64",
          "entryPoint": null,
          "sections": [
            {
              "name": "__TEXT:__text",
              "shortName": "__text",
              "segmentName": "__TEXT",
              "address": 4294967296,
              "size": 16,
              "executable": true
            }
          ]
        }
        """)
        XCTAssertNil(payload.entryPoint)
        XCTAssertEqual(payload.sections.first?.address, 4_294_967_296)
        XCTAssertEqual(payload.sections.first?.size, 16)
    }

    func testDisassemblyResponseAcceptsHexStrings() throws {
        let payload = try decode(DisassemblyResponse.self, from: """
        {
          "target": "__TEXT:__text",
          "start_address": \(highHex),
          "end_address": "0xfffffff007004008",
          "window_end": "0xfffffff007008000",
          "instruction_count": 1,
          "stop_reason": "limit",
          "instructions": [
            {
              "address": \(highHex),
              "opcode": "0xd65f03c0",
              "mnemonic": "ret",
              "rendered": "ret",
              "references": [{"type": "data", "target": "0xfffffff007004010"}]
            }
          ]
        }
        """)
        XCTAssertEqual(payload.startAddress, high)
        XCTAssertEqual(payload.endAddress, high + 8)
        XCTAssertEqual(payload.windowEnd, high + 0x4000)
        XCTAssertEqual(payload.instructions.first?.address, high)
        XCTAssertEqual(payload.instructions.first?.id, high)
        XCTAssertEqual(payload.instructions.first?.opcode, 0xd65f_03c0)
        XCTAssertEqual(payload.instructions.first?.references.first?.target, high + 0x10)
    }

    func testAnalysisTargetUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisTargetUse.self, from: """
        {"instruction_address": \(highHex), "target_address": "0xfffffff007004010"}
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.targetAddress, high + 0x10)
    }

    func testAnalysisIndirectControlUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisIndirectControlUse.self, from: """
        {
          "instruction_address": \(highHex),
          "kind": "indirect-branch",
          "via": "x16",
          "resolved_target": "0xfffffff007004010"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.resolvedTarget, high + 0x10)
    }

    func testAnalysisImportUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisImportUse.self, from: """
        {
          "instruction_address": \(highHex),
          "dylib": "/usr/lib/libSystem.B.dylib",
          "name": "_printf",
          "address": "0xfffffff007004010"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.address, high + 0x10)
    }

    func testAnalysisCacheLinkUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisCacheLinkUse.self, from: """
        {
          "instruction_address": \(highHex),
          "symbol_name": "_objc_msgSend",
          "dylib": "/usr/lib/libobjc.A.dylib",
          "provider_image_id": "dyld-shared-cache:libobjc",
          "provider_install_name": "/usr/lib/libobjc.A.dylib",
          "provider_member_name": "libobjc.A.dylib",
          "provider_kind": "dylib"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
    }

    func testAnalysisObjCReferenceUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisObjCReferenceUse.self, from: """
        {
          "instruction_address": \(highHex),
          "target_address": "0xfffffff007004010",
          "resolved_address": "0xfffffff007004020",
          "kind": "message-send"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.targetAddress, high + 0x10)
        XCTAssertEqual(use.resolvedAddress, high + 0x20)
    }

    func testAnalysisJumpTableUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisJumpTableUse.self, from: """
        {
          "instruction_address": \(highHex),
          "table_base": "0xfffffff007004010",
          "index_register": "x9",
          "element_size": "0x4"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.tableBase, high + 0x10)
        XCTAssertEqual(use.elementSize, 4)
    }

    func testAnalysisRecoveredValueUseAcceptsHexStrings() throws {
        let use = try decode(AnalysisRecoveredValueUse.self, from: """
        {
          "instruction_address": \(highHex),
          "register": "x8",
          "value": "0xfffffffffffffff0",
          "kind": "Literal",
          "source": "MoveWide"
        }
        """)
        XCTAssertEqual(use.instructionAddress, high)
        XCTAssertEqual(use.value, 0xffff_ffff_ffff_fff0)
    }

    func testControlFlowEdgeSummaryAcceptsHexStrings() throws {
        let edge = try decode(ControlFlowEdgeSummary.self, from: """
        {
          "from_block": 0,
          "to_block": 1,
          "source_address": \(highHex),
          "target_address": "0xfffffff007004010",
          "kind": "branch",
          "back_edge": false
        }
        """)
        XCTAssertEqual(edge.sourceAddress, high)
        XCTAssertEqual(edge.targetAddress, high + 0x10)
    }

    func testBasicBlockSummaryAcceptsHexStrings() throws {
        let block = try decode(BasicBlockSummary.self, from: """
        {
          "id": 0,
          "start_address": \(highHex),
          "end_address": "0xfffffff007004010",
          "terminator_address": "0xfffffff00700400c"
        }
        """)
        XCTAssertEqual(block.startAddress, high)
        XCTAssertEqual(block.endAddress, high + 0x10)
        XCTAssertEqual(block.terminatorAddress, high + 0xc)
    }

    func testWireIntegerFormsAndRejections() throws {
        func value(_ json: String) throws -> UInt64 {
            try decode(AnalysisTargetUse.self, from: """
            {"instruction_address": \(json), "target_address": 0}
            """).instructionAddress
        }

        XCTAssertEqual(try value("18446744073709551615"), UInt64.max)
        XCTAssertEqual(try value("\"18446744073709551615\""), UInt64.max)
        XCTAssertEqual(try value("\"0xffffffffffffffff\""), UInt64.max)
        XCTAssertEqual(try value("\"0xFFFFFFFFFFFFFFFF\""), UInt64.max)
        XCTAssertEqual(try value("\"0x0\""), 0)
        XCTAssertEqual(try value("\"0\""), 0)

        for rejected in [
            "\"\"", "\"0x\"", "\"-1\"", "\"+1\"", "\" 16\"", "\"12abc\"", "\"0x1_0\"",
            "\"0x10000000000000000\"", "\"18446744073709551616\"", "\"main\"",
            "-1", "1.5", "true", "null", "[1]",
        ] {
            XCTAssertThrowsError(try value(rejected), rejected)
        }
    }

    private func decode<T: Decodable>(_ type: T.Type, from json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }
}
