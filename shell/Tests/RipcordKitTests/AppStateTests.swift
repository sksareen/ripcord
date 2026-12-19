import Foundation
import XCTest
@testable import RipcordKit

final class AppStateTests: XCTestCase {
    /// The state after each engine message of the recorded conversation, with the message.
    private func replay() throws -> [(message: ServerMsg, state: AppState)] {
        var state = AppState()
        return try Golden.engineMessages().map { message in
            state.apply(message)
            return (message, state)
        }
    }

    /// The state when request `utterance` finished.
    private func finished(_ utterance: UInt64, in frames: [(message: ServerMsg, state: AppState)]) throws -> AppState {
        try XCTUnwrap(frames.first { frame in
            if case .finished(utterance, _, _) = frame.message { return true }
            return false
        }).state
    }

    func testAnInstantCommandIsOneStep() throws {
        let frames = try replay()
        XCTAssertEqual(frames[0].state.error, "say hello first")
        XCTAssertEqual(frames[1].state.connection, .ready(engine: "ripcord 0.0.1"))

        let done = try finished(1, in: frames)
        XCTAssertEqual(done.request, "scroll down")
        XCTAssertEqual(done.steps.map(\.text), ["Scroll down"])
        XCTAssertEqual(done.steps.map(\.status), [.done])
        XCTAssertEqual(done.outcome, AppState.Outcome(ok: true, summary: ""))
        XCTAssertEqual(done.firstActionMs, 0)
        XCTAssertNil(done.error, "a new request clears the last complaint")
        XCTAssertTrue(done.highlights.isEmpty)
    }

    func testStepsSayWhatTheyAreAimedAtAndTheScreenShowsWhere() throws {
        let frames = try replay()
        let firstClick = try XCTUnwrap(frames.first { $0.state.utterance == 2 && !$0.state.steps.isEmpty }).state
        XCTAssertEqual(firstClick.steps.map(\.text), ["Click “Alice: Lunch tomorrow?” row"])
        XCTAssertEqual(firstClick.steps.map(\.status), [.running])
        XCTAssertEqual(
            firstClick.highlights,
            [AppState.Highlight(id: 2, bounds: ScreenRect(x: 0, y: 40, w: 300, h: 24), kind: .acting, note: nil)]
        )

        let done = try finished(2, in: frames)
        XCTAssertEqual(done.steps.map(\.text), ["Click “Alice: Lunch tomorrow?” row", "Click “Archive” button"])
        XCTAssertEqual(done.steps.map(\.status), [.done, .done])
        XCTAssertEqual(done.outcome?.summary, "Archived the first message")
        XCTAssertTrue(done.highlights.isEmpty, "nothing stays circled once the work is done")
    }

    func testASendWaitsOnACardAndAYesClearsIt() throws {
        let frames = try replay()
        let asking = try XCTUnwrap(frames.first { $0.state.utterance == 3 && $0.state.phase == .awaitingConfirm }).state
        XCTAssertEqual(
            asking.confirmation,
            AppState.Confirmation(
                id: 11,
                question: "Send this?",
                text: "Click “Send” button",
                reason: "review before this send action",
                unrequested: false,
                riskClass: .send
            )
        )
        XCTAssertEqual(
            asking.highlights,
            [AppState.Highlight(id: 11, bounds: ScreenRect(x: 0, y: 330, w: 80, h: 24), kind: .question, note: nil)]
        )
        XCTAssertEqual(asking.steps.last?.text, "Type “Noon works.”")
        XCTAssertEqual(asking.steps.last?.status, .done, "nothing is running while the card is up")

        let allowed = try XCTUnwrap(frames.first { $0.state.utterance == 3 && $0.state.steps.last?.id == 11 }).state
        XCTAssertNil(allowed.confirmation)
        XCTAssertEqual(allowed.highlights.map(\.kind), [.acting])

        let done = try finished(3, in: frames)
        XCTAssertEqual(done.steps.count, 7)
        XCTAssertEqual(done.outcome, AppState.Outcome(ok: true, summary: "Sent the email to Bob"))
    }

    func testANoAndARefusalAreShownAsSuch() throws {
        let frames = try replay()
        let declined = try finished(4, in: frames)
        XCTAssertNil(declined.confirmation)
        XCTAssertEqual(declined.steps.map(\.text), ["Click “Bob: Invoice 1042” row", "Click “Delete” button"])
        XCTAssertEqual(declined.steps.map(\.status), [.done, .refused("declined")])
        XCTAssertEqual(declined.outcome, AppState.Outcome(ok: false, summary: "declined"))
        XCTAssertTrue(declined.highlights.isEmpty)

        let password = try finished(5, in: frames)
        XCTAssertEqual(password.steps.last?.status, .refused("password actions are not allowed"))
        XCTAssertEqual(password.steps.last?.text, "Type “hunter2”")
        XCTAssertEqual(password.outcome?.ok, false)

        let flight = try finished(6, in: frames)
        XCTAssertTrue(flight.steps.isEmpty)
        XCTAssertEqual(flight.outcome?.ok, false)
    }

    func testGuideModeLeavesItsNotesOnTheScreen() throws {
        let frames = try replay()
        let shown = try finished(7, in: frames)
        XCTAssertEqual(shown.mode, .guide)
        XCTAssertEqual(shown.highlights.map(\.kind), [.note, .note])
        XCTAssertEqual(shown.highlights.map(\.note), ["Select the message first", "Then click Archive"])
        XCTAssertEqual(shown.highlights.last?.bounds, ScreenRect(x: 320, y: 40, w: 80, h: 24))
        XCTAssertEqual(shown.outcome, AppState.Outcome(ok: true, summary: "Shown"))

        var dismissed = shown
        dismissed.clearNotes()
        XCTAssertTrue(dismissed.highlights.isEmpty)

        let last = try XCTUnwrap(frames.last).state
        XCTAssertEqual(last.mode, .drive)
        XCTAssertEqual(last.phase, .idle)
        XCTAssertFalse(last.isBusy)
        XCTAssertEqual(last.error?.hasPrefix("could not read that message"), true)
        XCTAssertFalse(last.listening)
    }

    func testSpokenWordsShowAsTheyAreHeard() throws {
        let frames = try replay()
        let drafts = frames.filter { $0.state.utterance == 8 && $0.state.requestIsDraft }.map(\.state)
        XCTAssertEqual(
            Set(drafts.map(\.request)),
            ["archive", "archive the", "archive the first", "archive the first message"]
        )
        XCTAssertTrue(drafts.allSatisfy { $0.listening && $0.steps.isEmpty })
        XCTAssertEqual(drafts.last?.phase, .listening)

        let done = try finished(8, in: frames)
        XCTAssertEqual(done.request, "archive the first message")
        XCTAssertFalse(done.requestIsDraft)
        XCTAssertTrue(done.listening, "the microphone stays open until the app closes it")
        XCTAssertEqual(done.steps.map(\.text), ["Click “Bob: Invoice 1042” row", "Click “Archive” button"])
        XCTAssertEqual(done.outcome?.ok, true)

        var lost = done
        lost.engineLost("gone")
        XCTAssertFalse(lost.listening)
    }

    func testTakingOverAndLosingTheEngine() {
        var state = AppState()
        let click = PlannedAction(id: 1, utterance: 1, action: .click(target: .point(x: 10.4, y: 20.6), button: .right, count: 1))
        state.apply(.transcript(utterance: 1, text: "open the menu", isFinal: true))
        state.apply(.acting(action: click, seen: nil))
        state.apply(.phase(.acting))
        XCTAssertEqual(state.steps.map(\.text), ["Right-click the point 10, 21"])
        state.apply(.phase(.frozen))
        XCTAssertTrue(state.isBusy)
        XCTAssertEqual(state.steps.map(\.status), [.done])

        let risky = PlannedAction(id: 2, utterance: 1, action: .key(chord: "cmd+shift+backspace"))
        state.apply(.confirmRequest(action: risky, seen: nil, riskClass: .delete, unrequested: true, reason: "you did not ask for this"))
        XCTAssertEqual(state.confirmation?.text, "Press ⇧⌘⌫")
        XCTAssertEqual(state.confirmation?.unrequested, true)

        state.engineLost("the engine stopped")
        XCTAssertEqual(state.connection, .failed("the engine stopped"))
        XCTAssertNil(state.confirmation)
        XCTAssertFalse(state.isBusy)
    }

    func testWording() {
        XCTAssertEqual(Wording.keys("cmd+t"), "⌘T")
        XCTAssertEqual(Wording.keys("shift+ctrl+alt+cmd+f5"), "⌃⌥⇧⌘F5")
        XCTAssertEqual(Wording.keys("enter"), "↩")
        XCTAssertEqual(Wording.role(.other("AXPopUpButton")), "popupbutton")
        let field = Seen(label: "", role: .secureTextField, bounds: ScreenRect(x: 0, y: 0, w: 1, h: 1))
        XCTAssertEqual(
            Wording.action(.click(target: .element(id: 1, fingerprint: 2), button: .left, count: 2), seen: field),
            "Double-click an unlabeled password field"
        )
        XCTAssertEqual(Wording.action(.scroll(target: nil, dx: 0, dy: 300)), "Scroll up")
        XCTAssertEqual(Wording.action(.done(summary: "")), "Done")
    }

    func testRectanglesLandOnTheRightScreen() {
        // A 1440x900 main display with a 1920x1080 display to its right, tops aligned.
        let main = ScreenFrame(x: 0, y: 0, width: 1440, height: 900)
        let side = ScreenFrame(x: 1440, y: -180, width: 1920, height: 1080)
        let onMain = ScreenRect(x: 100, y: 50, w: 80, h: 24)
        XCTAssertEqual(ScreenGeometry.local(onMain, on: main, mainHeight: 900), onMain)
        XCTAssertNil(ScreenGeometry.local(onMain, on: side, mainHeight: 900))

        let onSide = ScreenRect(x: 1500, y: 1000, w: 80, h: 24)
        XCTAssertNil(ScreenGeometry.local(onSide, on: main, mainHeight: 900))
        XCTAssertEqual(ScreenGeometry.local(onSide, on: side, mainHeight: 900), ScreenRect(x: 60, y: 1000, w: 80, h: 24))

        // A display above the main one has negative y in the engine's coordinates.
        let above = ScreenFrame(x: 0, y: 900, width: 1440, height: 900)
        XCTAssertEqual(
            ScreenGeometry.local(ScreenRect(x: 10, y: -890, w: 5, h: 5), on: above, mainHeight: 900),
            ScreenRect(x: 10, y: 10, w: 5, h: 5)
        )
    }

    func testTheEngineIsLookedForWhereItIsInstalled() {
        let home = URL(fileURLWithPath: "/Users/someone")
        let app = URL(fileURLWithPath: "/Applications/Ripcord.app/Contents/MacOS/Ripcord")
        let places = EngineLocator.candidates(environment: ["RIPCORD_ENGINE": "/tmp/dev/ripcord"], appExecutable: app, home: home)
        XCTAssertEqual(
            places.map(\.path),
            [
                "/tmp/dev/ripcord", "/Applications/Ripcord.app/Contents/MacOS/ripcord-engine",
                "/Applications/Ripcord.app/Contents/MacOS/ripcord", "/Users/someone/.cargo/bin/ripcord",
                "/opt/homebrew/bin/ripcord", "/usr/local/bin/ripcord",
            ]
        )
        let found = EngineLocator.find(environment: [:], appExecutable: app, home: home) { $0.hasPrefix("/opt/") }
        XCTAssertEqual(found?.path, "/opt/homebrew/bin/ripcord")
        XCTAssertNil(EngineLocator.find(environment: [:], appExecutable: nil, home: home) { _ in false })
    }

    func testTheAppNeverPicksItselfAsTheEngine() throws {
        // Most Macs use a disk that ignores case, so "ripcord" beside the app is the app itself.
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let app = folder.appendingPathComponent("Ripcord")
        try Data("#!/bin/sh\n".utf8).write(to: app)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: app.path)
        let home = URL(fileURLWithPath: "/Users/someone")

        XCTAssertTrue(EngineLocator.sameFile(app, app))
        XCTAssertFalse(EngineLocator.sameFile(app, folder.appendingPathComponent("missing")))

        // The test runs on disks of both kinds, so it brings its own that ignores case.
        let ignoringCase: (URL, URL) -> Bool = { $0.path.lowercased() == $1.path.lowercased() }
        let found = EngineLocator.find(
            environment: [:],
            appExecutable: app,
            home: home,
            isSameFile: ignoringCase
        ) {
            $0 == folder.appendingPathComponent("ripcord").path || $0.hasPrefix("/opt/")
        }
        XCTAssertEqual(found?.path, "/opt/homebrew/bin/ripcord")

        // An engine shipped beside the app under its own name is found on any disk.
        let shipped = EngineLocator.find(
            environment: [:],
            appExecutable: app,
            home: home,
            isSameFile: ignoringCase
        ) { $0.hasSuffix("/ripcord-engine") || $0.hasSuffix("/ripcord") }
        XCTAssertEqual(shipped?.lastPathComponent, "ripcord-engine")
    }

    func testHowTheEngineIsStartedAndWhatIsSaidWhenItStops() {
        XCTAssertEqual(EngineLaunch.arguments(mode: .dryRun, model: nil), ["serve", "--mode", "dry_run"])
        XCTAssertEqual(EngineLaunch.arguments(mode: .guide, model: "  "), ["serve", "--mode", "guide"])
        XCTAssertEqual(
            EngineLaunch.arguments(mode: .drive, model: "ollama:qwen3"),
            ["serve", "--mode", "drive", "--model", "ollama:qwen3"]
        )
        XCTAssertEqual(
            EngineLaunch.explain(status: 1, stderr: "warming up\nripcord: this needs the Accessibility permission\n"),
            "This needs the Accessibility permission"
        )
        XCTAssertEqual(EngineLaunch.explain(status: 0, stderr: ""), "The engine stopped.")
        XCTAssertEqual(EngineLaunch.explain(status: 9, stderr: " \n"), "The engine stopped unexpectedly (status 9).")
    }
}
