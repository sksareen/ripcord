import XCTest
@testable import RipcordKitTests

fileprivate extension AppStateTests {
    @available(*, deprecated, message: "Not actually deprecated. Marked as deprecated to allow inclusion of deprecated tests (which test deprecated functionality) without warnings")
    static nonisolated(unsafe) let __allTests__AppStateTests = [
        ("testANoAndARefusalAreShownAsSuch", testANoAndARefusalAreShownAsSuch),
        ("testASendWaitsOnACardAndAYesClearsIt", testASendWaitsOnACardAndAYesClearsIt),
        ("testAnInstantCommandIsOneStep", testAnInstantCommandIsOneStep),
        ("testGuideModeLeavesItsNotesOnTheScreen", testGuideModeLeavesItsNotesOnTheScreen),
        ("testHowTheEngineIsStartedAndWhatIsSaidWhenItStops", testHowTheEngineIsStartedAndWhatIsSaidWhenItStops),
        ("testRectanglesLandOnTheRightScreen", testRectanglesLandOnTheRightScreen),
        ("testSpokenWordsShowAsTheyAreHeard", testSpokenWordsShowAsTheyAreHeard),
        ("testStepsSayWhatTheyAreAimedAtAndTheScreenShowsWhere", testStepsSayWhatTheyAreAimedAtAndTheScreenShowsWhere),
        ("testTakingOverAndLosingTheEngine", testTakingOverAndLosingTheEngine),
        ("testTheAppNeverPicksItselfAsTheEngine", testTheAppNeverPicksItselfAsTheEngine),
        ("testTheEngineIsLookedForWhereItIsInstalled", testTheEngineIsLookedForWhereItIsInstalled),
        ("testWording", testWording)
    ]
}

fileprivate extension EngineClientTests {
    @available(*, deprecated, message: "Not actually deprecated. Marked as deprecated to allow inclusion of deprecated tests (which test deprecated functionality) without warnings")
    static nonisolated(unsafe) let __allTests__EngineClientTests = [
        ("testAMissingEngineIsAnErrorNotACrash", testAMissingEngineIsAnErrorNotACrash),
        ("testAWholeConversationWithARealEngine", testAWholeConversationWithARealEngine),
        ("testAnEngineThatCannotStartSaysWhy", testAnEngineThatCannotStartSaysWhy)
    ]
}

fileprivate extension ProtocolTests {
    @available(*, deprecated, message: "Not actually deprecated. Marked as deprecated to allow inclusion of deprecated tests (which test deprecated functionality) without warnings")
    static nonisolated(unsafe) let __allTests__ProtocolTests = [
        ("testAClientMessageIsOneLine", testAClientMessageIsOneLine),
        ("testANewerEngineDoesNotBreakAnOlderApp", testANewerEngineDoesNotBreakAnOlderApp),
        ("testAnotherProtocolVersionIsRefused", testAnotherProtocolVersionIsRefused),
        ("testEveryLineTheEngineWroteIsUnderstood", testEveryLineTheEngineWroteIsUnderstood),
        ("testLargeNumbersKeepEveryDigit", testLargeNumbersKeepEveryDigit),
        ("testLinesAreCutWhereverThePipeBreaksThem", testLinesAreCutWhereverThePipeBreaksThem),
        ("testMessagesSurviveBeingWrittenAndReadAgain", testMessagesSurviveBeingWrittenAndReadAgain),
        ("testTheAppWritesWhatTheRecordedClientWrote", testTheAppWritesWhatTheRecordedClientWrote),
        ("testTheConversationCoversEveryKindOfMessage", testTheConversationCoversEveryKindOfMessage)
    ]
}
@available(*, deprecated, message: "Not actually deprecated. Marked as deprecated to allow inclusion of deprecated tests (which test deprecated functionality) without warnings")
func __RipcordKitTests__allTests() -> [XCTestCaseEntry] {
    return [
        testCase(AppStateTests.__allTests__AppStateTests),
        testCase(EngineClientTests.__allTests__EngineClientTests),
        testCase(ProtocolTests.__allTests__ProtocolTests)
    ]
}