import Foundation

/// The format the first bytes of a file name (MAC-F24). The app opens a
/// Mach-O, a universal binary and an ELF64; the server reads the rest of
/// the file and refuses what it cannot load (another machine, big-endian,
/// an object file that is not linked), with the reason.
enum BinaryHeaderKind: Equatable, Sendable {
    /// A thin Mach-O, of either byte order and either word size.
    case machO
    /// A universal (fat) binary, with 32-bit or 64-bit slice entries.
    case universal
    /// An ELF whose class (`EI_CLASS`) is 64-bit.
    case elf64
    /// An ELF whose class is 32-bit, which damsel does not read.
    case elf32
    /// Anything else, an ELF of no known class included.
    case unsupported

    /// The bytes `sniff` needs: the 4-byte magic and, for an ELF, the
    /// class byte after it.
    static let headerLength = 5

    /// The kind that `header`, the first bytes of a file, names. Only the
    /// first `headerLength` bytes are read.
    static func sniff(_ header: [UInt8]) -> BinaryHeaderKind {
        guard header.count >= 4 else {
            return .unsupported
        }
        let magic = Array(header.prefix(4))
        if machOMagics.contains(magic) {
            return .machO
        }
        if universalMagics.contains(magic) {
            return .universal
        }
        if magic == elfMagic {
            guard header.count > elfClassIndex else {
                return .unsupported
            }
            switch header[elfClassIndex] {
            case 2:
                return .elf64
            case 1:
                return .elf32
            default:
                return .unsupported
            }
        }
        return .unsupported
    }

    private static let machOMagics: Set<[UInt8]> = [
        [0xFE, 0xED, 0xFA, 0xCE],
        [0xCE, 0xFA, 0xED, 0xFE],
        [0xFE, 0xED, 0xFA, 0xCF],
        [0xCF, 0xFA, 0xED, 0xFE],
    ]

    private static let universalMagics: Set<[UInt8]> = [
        [0xCA, 0xFE, 0xBA, 0xBE],
        [0xBE, 0xBA, 0xFE, 0xCA],
        [0xCA, 0xFE, 0xBA, 0xBF],
        [0xBF, 0xBA, 0xFE, 0xCA],
    ]

    /// `\x7fELF`.
    private static let elfMagic: [UInt8] = [0x7F, 0x45, 0x4C, 0x46]
    private static let elfClassIndex = 4
}
