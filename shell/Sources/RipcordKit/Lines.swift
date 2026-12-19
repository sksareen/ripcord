import Foundation

/// Cuts a stream of bytes into lines. Bytes arrive in whatever pieces the pipe delivers, so a
/// line can span several reads and one read can hold several lines.
public struct LineSplitter: Sendable {
    private var pending = Data()

    public init() {}

    /// Add bytes and take every line they complete, without the line endings. Empty lines are
    /// dropped.
    public mutating func push(_ bytes: Data) -> [Data] {
        pending.append(bytes)
        var lines: [Data] = []
        while let end = pending.firstIndex(of: 0x0A) {
            var line = pending[pending.startIndex..<end]
            if line.last == 0x0D {
                line = line.dropLast()
            }
            if !line.isEmpty {
                lines.append(Data(line))
            }
            pending = Data(pending[pending.index(after: end)...])
        }
        return lines
    }
}
