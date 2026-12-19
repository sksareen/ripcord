import Foundation

/// How the app starts the engine.
public enum EngineLaunch {
    /// Arguments for `ripcord`. With no model the engine understands only instant commands such
    /// as "scroll down" or "new tab".
    public static func arguments(mode: Mode, model: String?) -> [String] {
        var arguments = ["serve", "--mode", mode.rawValue]
        if let model = model?.trimmingCharacters(in: .whitespaces), !model.isEmpty {
            arguments += ["--model", model]
        }
        return arguments
    }

    /// What to tell the user when the engine went away, from what it wrote before it did.
    public static func explain(status: Int32, stderr: String) -> String {
        let lines = stderr.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        if let last = lines.last {
            // The command line tool prefixes what it says with its name.
            let text = last.hasPrefix("ripcord: ") ? String(last.dropFirst("ripcord: ".count)) : last
            return text.prefix(1).uppercased() + text.dropFirst()
        }
        return status == 0 ? "The engine stopped." : "The engine stopped unexpectedly (status \(status))."
    }
}
