import Foundation

/// Finds the `ripcord` engine binary.
public enum EngineLocator {
    /// Where to look, in order: an explicit override, next to the app's own executable (how a
    /// release ships), then the places `cargo install` and Homebrew put it.
    public static func candidates(environment: [String: String], appExecutable: URL?, home: URL) -> [URL] {
        var places: [URL] = []
        if let override = environment["RIPCORD_ENGINE"], !override.isEmpty {
            places.append(URL(fileURLWithPath: override))
        }
        if let appExecutable {
            places.append(appExecutable.deletingLastPathComponent().appendingPathComponent("ripcord"))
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
        isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }
    ) -> URL? {
        candidates(environment: environment, appExecutable: appExecutable, home: home)
            .first { isExecutable($0.path) }
    }
}
