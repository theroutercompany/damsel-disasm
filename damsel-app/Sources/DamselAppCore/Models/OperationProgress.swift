import Foundation

/// What a running operation has done so far: when it started and, for an
/// upload, how many bytes have left the app (MAC-F23).
public struct OperationProgress: Equatable, Sendable {
    public var title: String
    public var startedAt: Date
    public var bytesSent: Int64?
    public var totalBytes: Int64?

    public init(title: String, startedAt: Date, bytesSent: Int64? = nil, totalBytes: Int64? = nil) {
        self.title = title
        self.startedAt = startedAt
        self.bytesSent = bytesSent
        self.totalBytes = totalBytes
    }

    /// Elapsed time as `m:ss`, or `h:mm:ss` from one hour on.
    public func elapsedText(now: Date) -> String {
        let seconds = max(0, Int(now.timeIntervalSince(startedAt)))
        let minutes = seconds / 60
        let rest = Self.twoDigits(seconds % 60)
        if minutes >= 60 {
            return "\(minutes / 60):\(Self.twoDigits(minutes % 60)):\(rest)"
        }
        return "\(minutes):\(rest)"
    }

    private static func twoDigits(_ value: Int) -> String {
        value < 10 ? "0\(value)" : String(value)
    }

    /// `12.3 of 80.0 MB`, or nil when no byte counts are known.
    public var bytesText: String? {
        bytesText(separator: " of ")
    }

    private func bytesText(separator: String) -> String? {
        guard let bytesSent, let totalBytes, totalBytes > 0 else {
            return nil
        }
        let unit = Self.unit(for: totalBytes)
        let sent = Self.scaled(min(bytesSent, totalBytes), by: unit.divisor)
        let total = Self.scaled(totalBytes, by: unit.divisor)
        return "\(sent)\(separator)\(total) \(unit.name)"
    }

    /// The short text for the narrow status item: `12.3/80.0 MB 0:07`,
    /// or the elapsed time alone when no byte counts are known.
    public func compactText(now: Date) -> String {
        [bytesText(separator: "/"), elapsedText(now: now)].compactMap { $0 }.joined(separator: " ")
    }

    /// The full text for the tooltip.
    public func detailText(now: Date) -> String {
        [title, bytesText, elapsedText(now: now)].compactMap { $0 }.joined(separator: " · ")
    }

    private static func unit(for bytes: Int64) -> (name: String, divisor: Double) {
        switch bytes {
        case ..<1_000:
            return ("bytes", 1)
        case ..<1_000_000:
            return ("kB", 1_000)
        case ..<1_000_000_000:
            return ("MB", 1_000_000)
        default:
            return ("GB", 1_000_000_000)
        }
    }

    private static func scaled(_ bytes: Int64, by divisor: Double) -> String {
        divisor == 1
            ? String(bytes)
            : String(format: "%.1f", locale: Locale(identifier: "en_US_POSIX"), Double(bytes) / divisor)
    }
}
