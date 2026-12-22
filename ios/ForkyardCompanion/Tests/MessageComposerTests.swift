import XCTest
import SwiftUI
@testable import ForkyardCompanion

@MainActor
final class MessageComposerTests: XCTestCase {
    func testLateDictationCannotRestoreSubmittedTextOrOverwriteNextDraft() async throws {
        let composer = MessageComposer()
        let dictationEditor = composer.editorBinding
        dictationEditor.wrappedValue = "Dictated message"
        let originalEditorID = composer.editorID
        var acknowledgement: CheckedContinuation<String, Error>?
        let started = expectation(description: "Send started")
        let task = try XCTUnwrap(composer.send { message in
            XCTAssertEqual(message.text, "Dictated message")
            return try await withCheckedThrowingContinuation {
                acknowledgement = $0; started.fulfill()
            }
        })
        XCTAssertNotEqual(composer.editorID, originalEditorID)
        dictationEditor.wrappedValue = "Dictated message with a late transcription result"
        XCTAssertEqual(composer.draft, "")
        await fulfillment(of: [started], timeout: 2)

        let nextEditor = composer.editorBinding
        nextEditor.wrappedValue = "A new message"
        dictationEditor.wrappedValue = "Dictated message, corrected again"
        XCTAssertEqual(composer.draft, "A new message")
        acknowledgement?.resume(returning: "queued")
        await task.value
        dictationEditor.wrappedValue = "Dictated message after acknowledgement"
        XCTAssertEqual(composer.draft, "A new message")
        XCTAssertEqual(nextEditor.wrappedValue, "A new message")
    }

    func testRejectedSendDoesNotResetEditorOrLoseDraft() {
        let composer = MessageComposer()
        let editor = composer.editorBinding
        editor.wrappedValue = "  "
        let id = composer.editorID
        XCTAssertNil(composer.send { _ in XCTFail("Empty draft must not send"); return "sent" })
        XCTAssertEqual(composer.editorID, id)
        editor.wrappedValue = "Keep this draft while disconnected"
        MessageComposerInput(composer: composer, enabled: false) { _ in
            XCTFail("Disabled composer must not send"); return "sent"
        }.send()
        XCTAssertEqual(composer.editorID, id)
        XCTAssertEqual(composer.draft, "Keep this draft while disconnected")
    }

    func testSendReplacesFocusedNativeEditorAndClearsVisibleText() async throws {
        let composer = MessageComposer()
        let dictationBinding = composer.editorBinding
        var acknowledgement: CheckedContinuation<String, Error>?
        let started = expectation(description: "Send started")
        let input = MessageComposerInput(composer: composer, enabled: true) { message in
            XCTAssertEqual(message.text, "Message from the keyboard")
            return try await withCheckedThrowingContinuation {
                acknowledgement = $0; started.fulfill()
            }
        }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.first as? UIWindowScene)
        let previous = scene.windows.first { $0.isKeyWindow }
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 393, height: 852)
        window.rootViewController = UIHostingController(rootView: input)
        window.makeKeyAndVisible()
        defer {
            acknowledgement?.resume(returning: "queued")
            window.endEditing(true)
            window.isHidden = true
            previous?.makeKeyAndVisible()
        }
        try await Task.sleep(for: .milliseconds(300))
        let oldEditor = try XCTUnwrap(textView(in: window))
        XCTAssertTrue(oldEditor.becomeFirstResponder())
        oldEditor.insertText("Message from the keyboard")
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(composer.draft, "Message from the keyboard")

        // Invoke the same action as the Send button while the real editor is
        // focused, then emulate a late result retained by the input system.
        input.send()
        XCTAssertEqual(composer.draft, "")
        XCTAssertFalse(oldEditor.isFirstResponder)
        dictationBinding.wrappedValue = "Message from the keyboard, late result"
        await fulfillment(of: [started], timeout: 2)
        try await Task.sleep(for: .milliseconds(300))
        let newEditor = try XCTUnwrap(textView(in: window))
        XCTAssertFalse(oldEditor === newEditor)
        XCTAssertEqual(newEditor.text, "")
        XCTAssertEqual(composer.draft, "")

        XCTAssertTrue(newEditor.becomeFirstResponder())
        newEditor.insertText("The next draft")
        try await Task.sleep(for: .milliseconds(200))
        dictationBinding.wrappedValue = "Old dictation, final result"
        XCTAssertEqual(composer.draft, "The next draft")
        XCTAssertEqual(newEditor.text, "The next draft")
        acknowledgement?.resume(returning: "queued")
        acknowledgement = nil
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertNil(composer.sending)
        XCTAssertEqual(composer.draft, "The next draft")
        XCTAssertEqual(newEditor.text, "The next draft")
    }

    private func textView(in view: UIView) -> UITextView? {
        if let text = view as? UITextView { return text }
        return view.subviews.lazy.compactMap { self.textView(in: $0) }.first
    }

    func testSendClearsImmediatelyBlocksDoubleTapAndPreservesTheNextDraft() async throws {
        let composer = MessageComposer()
        composer.draft = "First message"
        var acknowledgement: CheckedContinuation<String, Error>?
        var submissions = [MessageSubmission]()
        let started = expectation(description:"Send started")
        let task = try XCTUnwrap(composer.send { message in
            submissions.append(message)
            return try await withCheckedThrowingContinuation { continuation in
                acknowledgement = continuation; started.fulfill()
            }
        })
        // These assertions run before the async send has even started.
        XCTAssertEqual(composer.draft, "")
        XCTAssertNotNil(composer.sending)
        XCTAssertNil(composer.send { _ in XCTFail("Duplicate tap sent a second request"); return "queued" })
        await fulfillment(of:[started],timeout:2)
        composer.draft = "Next message"
        XCTAssertFalse(composer.canSend)
        acknowledgement?.resume(returning:"queued")
        await task.value
        XCTAssertEqual(submissions.map(\.text),["First message"])
        XCTAssertEqual(composer.draft,"Next message")
        XCTAssertNil(composer.sending)
        XCTAssertTrue(composer.canSend)
        XCTAssertEqual(composer.confirmation,"Queued on your computer")
    }

    func testUnconfirmedSendKeepsTextAndRetriesTheSameSubmissionID() async throws {
        let composer = MessageComposer()
        composer.draft = "Do this once"
        var original: MessageSubmission?
        let task = try XCTUnwrap(composer.send { message in
            original = message
            throw CompanionError(message:"Acknowledgement lost")
        })
        composer.draft = "Still composing the next task"
        await task.value
        XCTAssertEqual(composer.failed,original)
        XCTAssertEqual(composer.failed?.text,"Do this once")
        XCTAssertEqual(composer.draft,"Still composing the next task")
        XCTAssertNil(composer.sending)
        XCTAssertNil(composer.confirmation)
        XCTAssertFalse(composer.canSend)
        let retry = try XCTUnwrap(composer.retry { message in
            XCTAssertEqual(message,original)
            return "sent"
        })
        XCTAssertNil(composer.retry { _ in XCTFail("Duplicate retry"); return "sent" })
        await retry.value
        XCTAssertNil(composer.failed)
        XCTAssertNil(composer.failure)
        XCTAssertEqual(composer.confirmation,"Message sent")
        XCTAssertEqual(composer.draft,"Still composing the next task")
        XCTAssertTrue(composer.canSend)
    }

    func testSnapshotDecodesQueuedMessagesWithoutRequiringThemFromOlderDesktops() throws {
        let json = #"{"id":"session","messages":[],"requests":[],"questions":[],"history_loading":false,"queued_messages":[{"id":"one","text":"Next task","status":"queued"},{"id":"two","text":"Check me","status":"uncertain"}]}"#
        let detail = try JSONDecoder.companion.decode(SessionDetail.self,from:Data(json.utf8))
        XCTAssertEqual(detail.queuedMessages?.map(\.id),["one","two"])
        XCTAssertFalse(try XCTUnwrap(detail.queuedMessages?.first).uncertain)
        XCTAssertTrue(try XCTUnwrap(detail.queuedMessages?.last).uncertain)
        let old = #"{"id":"session","messages":[],"requests":[],"questions":[],"history_loading":false}"#
        XCTAssertNil(try JSONDecoder.companion.decode(SessionDetail.self,from:Data(old.utf8)).queuedMessages)
    }
}
