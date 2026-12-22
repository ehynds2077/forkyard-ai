import XCTest
@testable import ForkyardCompanion

@MainActor
final class SessionNameEditorTests: XCTestCase {
    func testNamesAreValidatedAndWhitespaceIsTrimmedBeforeSaving() async {
        let editor = SessionNameEditor(title: "Original")
        for title in ["Original", " Original ", "  \n", "Two\nlines", "Tab\there", "Bad\u{0000}name"] {
            editor.title = title
            XCTAssertFalse(editor.canSave, title)
            let saved = await editor.save { _ in XCTFail("Invalid or unchanged names must not send") }
            XCTAssertFalse(saved)
        }
        editor.title = "  Mobile rename 📱  "
        let saved = await editor.save { XCTAssertEqual($0, "Mobile rename 📱") }
        XCTAssertTrue(saved)
        XCTAssertFalse(editor.saving)
    }

    func testFailedRenameKeepsDraftForRetryAndDoesNotReportSuccess() async {
        let editor = SessionNameEditor(title: "Original")
        editor.title = "My new name"
        let failed = await editor.save { _ in throw CompanionError(message: "Computer disconnected") }
        XCTAssertFalse(failed)
        XCTAssertEqual(editor.title, "My new name")
        XCTAssertEqual(editor.error, "Computer disconnected")
        XCTAssertTrue(editor.canSave)
        let retried = await editor.save { XCTAssertEqual($0, "My new name") }
        XCTAssertTrue(retried)
        XCTAssertNil(editor.error)
    }

    func testSavingWaitsForAcknowledgementAndBlocksDuplicateSubmission() async {
        let editor = SessionNameEditor(title: "Original")
        editor.title = "New name"
        let started = expectation(description: "Rename sent")
        var acknowledgement: CheckedContinuation<Void, Never>?
        let first = Task {
            await editor.save { _ in
                await withCheckedContinuation { acknowledgement = $0; started.fulfill() }
            }
        }
        await fulfillment(of: [started], timeout: 2)
        XCTAssertTrue(editor.saving)
        XCTAssertFalse(editor.canSave)
        let duplicate = await editor.save { _ in XCTFail("Duplicate rename") }
        XCTAssertFalse(duplicate)
        acknowledgement?.resume()
        let saved = await first.value
        XCTAssertTrue(saved)
        XCTAssertFalse(editor.saving)
    }
}
