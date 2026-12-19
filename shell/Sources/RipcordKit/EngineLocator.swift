import Foundation

/// Finds the `ripcord` engine binary.
public enum EngineLocator {
    /// Where to look, in order: an explicit override, next to the app's own executable (how a
    /// release ships), then the places `cargo install` and Homebrew put it.
    ///
    /// A release names the engine beside the app `ripcord-engine`. Most Macs use a disk that
    /// ignores case, where `ripcord` beside `Ripcord` is the app itself.
    public static func candidates(environment: [String: String], appExecutable: URL?, home: URL) -> [URL] {
        var places: [URL] = []
        if let override = environment["RIPCORD_ENGINE"], !override.isEmpty {
            places.append(URL(fileURLWithPath: override))
        }
        if let appExecutable {
            let folder = appExecutable.deletingLastPathComponent()
            places.append(folder.appendingPathComponent("ripcord-engine"))
            places.append(folder.appendingPathComponent("ripcord"))
        }
        places.append(home.appendingPathComponent(".cargo/bin/ripcord"))
        places.append(URL(fileURLWithPath: "/opt/homebrew/bin/ripcord"))
        places.append(URL(fileURLWithPath: "/usr/local/bin/ripcord"))
        return places
    }

    public static func find(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        appExecutable: URL? = Bundle.main.executableURL,
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        isSameFile: (URL, URL) -> Bool = EngineLocator.sameFile,
        isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }
    ) -> URL? {
        candidates(environment: environment, appExecutable: appExecutable, home: home)
            .first { place in
                // On a case-insensitive disk "ripcord" next to the app IS the app ("Ripcord").
                // Starting it as the engine makes the app start copies of itself without end.
                if let appExecutable, isSameFile(place, appExecutable) { return false }
                return isExecutable(place.path)
            }
    }

    /// True when both paths name the same file on disk, whatever their spelling.
    public static func sameFile(_ a: URL, _ b: URL) -> Bool {
        func identity(_ url: URL) -> (Int, Int)? {
            let path = url.resolvingSymlinksInPath().path
            guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
                  let device = attributes[.systemNumber] as? Int,
                  let file = attributes[.systemFileNumber] as? Int
            else { return nil }
            return (device, file)
        }
        guard let left = identity(a), let right = identity(b) else { return false }
        return left == right
    }
}
