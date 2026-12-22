import XCTest
import SwiftUI
@testable import ForkyardCompanion

final class QuestionResponsesTests: XCTestCase {
    private func request() throws -> AgentRequest {
        let wire = #"""
        {"key":"generation:request-7","method":"item/tool/requestUserInput","responding":false,"params":{"isBlocking":false,"questions":[{"id":"preferred_language","header":"Language","question":"Which language?","options":[{"label":"Swift (Recommended)","description":"Native iOS"},{"label":"Rust","description":"Shared core"}]},{"id":"private_answer","header":"Secret","question":"Enter the value","isSecret":true,"options":null}]}}
        """#
        return try JSONDecoder.companion.decode(AgentRequest.self, from: Data(wire.utf8))
    }

    func testNativeQuestionsRequireExplicitAnswersAndPreserveProviderIDs() throws {
        let request = try request()
        XCTAssertEqual(request.inputQuestions.map(\.id), ["preferred_language", "private_answer"])
        XCTAssertTrue(request.inputQuestions[1].isSecret)
        XCTAssertNil(request.answerPayload([:])) // Recommended is not consent.
        XCTAssertNil(request.answerPayload(["preferred_language": "Swift (Recommended)", "private_answer": " \n "]))
        let answers = try XCTUnwrap(request.answerPayload(["preferred_language": "A custom answer", "private_answer": "  value  ", "obsolete": "ignored"]))
        XCTAssertEqual(answers["preferred_language"]["answers"].array, [.string("A custom answer")])
        XCTAssertEqual(answers["private_answer"]["answers"].array, [.string("  value  ")])
        XCTAssertEqual(answers["obsolete"], .null)
    }

    func testMalformedQuestionsCannotSubmitPartialAnswers() {
        let request = AgentRequest(key: "key", method: "item/tool/requestUserInput", params: .object([
            "questions": .array([.object(["id": .string("valid"), "question": .string("Answer?")]), .object(["question": .string("Missing ID")])])
        ]), responding: false)
        XCTAssertNil(request.answerPayload(["valid": "Yes"]))
    }

    func testSavedAsyncQuestionsDecodeChoicesAndFreeTextAlongsideOlderQuestions() throws {
        let wire = #"[{"id":"choice","text":"Which device?","options":["iPhone","Desktop"]},{"id":"text","text":"Project name?","options":[]},{"id":"old","text":"Older desktop question"}]"#
        let questions = try JSONDecoder.companion.decode([SavedQuestion].self, from: Data(wire.utf8))
        XCTAssertEqual(questions[0].options, ["iPhone", "Desktop"])
        XCTAssertEqual(questions[1].options, [])
        XCTAssertNil(questions[2].options)
    }

    @MainActor
    func testFailedSendRetainsDraftAndSuccessfulSendCannotBeRepeated() async throws {
        let responses = QuestionResponses()
        let key = try request().responseKey
        responses.drafts[key] = ["preferred_language": "Swift"]
        await responses.submit(key: key) { false }
        XCTAssertEqual(responses.drafts[key]?["preferred_language"], "Swift")
        XCTAssertFalse(responses.sent.contains(key))
        await responses.submit(key: key) {
            XCTAssertTrue(responses.sending.contains(key))
            await responses.submit(key: key) { XCTFail("Duplicate in-flight send"); return true }
            return true
        }
        XCTAssertNil(responses.drafts[key])
        XCTAssertTrue(responses.sent.contains(key))
        XCTAssertTrue(responses.sending.isEmpty)
        await responses.submit(key: key) { XCTFail("Repeated accepted send"); return true }
        responses.reconcile(keys: [])
        XCTAssertTrue(responses.sent.isEmpty)
    }

    @MainActor
    func testDismissalRetainsDraftOnFailureAndPreventsLaterAnswerOnSuccess() async {
        let responses = QuestionResponses()
        let key = "saved:stale-question"
        responses.drafts[key] = ["answer": "Unsent draft"]
        await responses.submit(key: key, dismiss: true) { false }
        XCTAssertEqual(responses.drafts[key]?["answer"], "Unsent draft")
        XCTAssertTrue(responses.dismissed.isEmpty)
        await responses.submit(key: key, dismiss: true) {
            await responses.submit(key: key) { XCTFail("Answer during dismissal"); return true }
            return true
        }
        XCTAssertTrue(responses.dismissed.contains(key))
        XCTAssertTrue(responses.sent.isEmpty)
        XCTAssertNil(responses.drafts[key])
        await responses.submit(key: key) { XCTFail("Answer after dismissal"); return true }
        await responses.submit(key: key, dismiss: true) { XCTFail("Duplicate dismissal"); return true }
        responses.reconcile(keys: [])
        XCTAssertTrue(responses.dismissed.isEmpty)
    }

    @MainActor
    func testRefreshRetainsLiveDraftsAndClearsResolvedOrReplacedRequests() {
        let responses = QuestionResponses()
        responses.drafts = ["native:old-generation": ["q": "Old"], "saved:question": ["answer": "Draft"]]
        responses.reconcile(keys: ["native:new-generation", "saved:question"])
        XCTAssertNil(responses.drafts["native:old-generation"])
        XCTAssertNil(responses.drafts["native:new-generation"])
        XCTAssertEqual(responses.drafts["saved:question"]?["answer"], "Draft")
    }

    func testInboxShowsPendingQuestionsIncludingPausedSessionsWithoutFinishedAgents() {
        func session(_ id: String, pending: Int, status: String = "Working", kind: String = "agent") -> SessionSummary {
            SessionSummary(id: id, title: id, project: "Forkyard", provider: "codex", kind: kind, status: status, detail: "", needsAttention: pending > 0, pendingCount: pending, running: true)
        }
        let sessions = [session("question", pending: 2), session("ready", pending: 0, status: "Ready"),
                        session("paused", pending: 1, status: "Paused"), session("terminal", pending: 1, kind: "terminal"),
                        session("archived", pending: 1, status: "Archived"), session("question", pending: 2)]
        let inbox = SessionOrganization(sessions: sessions, mode: .questions)
        XCTAssertEqual(inbox.visible.map(\.id), ["question", "paused"])
        XCTAssertEqual(inbox.visible.reduce(0) { $0 + $1.pendingCount }, 3)
    }

    @MainActor
    func testPendingSessionOpensQuestionFormInLightAndDarkAppearance() async throws {
        let connection = CompanionConnection()
        connection.online = true
        connection.sessions = [SessionSummary(id: "session", title: "Build the iOS companion", project: "Forkyard", provider: "codex", kind: "agent", status: "Question for you", detail: "Which language?", needsAttention: true, pendingCount: 1, running: true)]
        connection.detail = SessionDetail(id: "session", messages: [], requests: [try request()], questions: [], agentTerminal: nil, shellTerminal: nil, historyLoading: false, queuedMessages: [])
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.first as? UIWindowScene)
        let previous = scene.windows.first { $0.isKeyWindow }
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 393, height: 852)
        defer { window.isHidden = true; previous?.makeKeyAndVisible() }
        for appearance in [UIUserInterfaceStyle.light, .dark] {
            window.overrideUserInterfaceStyle = appearance
            window.rootViewController = UIHostingController(rootView:
                NavigationStack { SessionView(sessionID: "session").environmentObject(connection) }.tint(.blue))
            window.makeKeyAndVisible()
            try await Task.sleep(for: .milliseconds(400))
            let picker = try XCTUnwrap(find(UISegmentedControl.self, in: window))
            XCTAssertEqual(picker.titleForSegment(at: picker.selectedSegmentIndex), "Questions (1)")
            let scroll = try XCTUnwrap(find(UIScrollView.self, in: window))
            XCTAssertLessThanOrEqual(scroll.contentSize.width, scroll.bounds.width + 1)
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            let attachment = XCTAttachment(image: image)
            attachment.name = appearance == .dark ? "Questions-dark" : "Questions-light"
            attachment.lifetime = .keepAlways
            add(attachment)
        }
    }

    @MainActor
    private func find<T: UIView>(_ type: T.Type, in view: UIView) -> T? {
        if let match = view as? T { return match }
        return view.subviews.lazy.compactMap { self.find(type, in: $0) }.first
    }
}
