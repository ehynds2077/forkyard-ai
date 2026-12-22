import XCTest
import SwiftUI
@testable import ForkyardCompanion

/// Exercise the actual SwiftUI scroll view: message-array tests cannot catch
/// incorrect height estimates when a long history arrives after navigation.
@MainActor
final class ChatScrollTests: XCTestCase {
    private var fixture: [ChatMessage] {
        (0..<200).map { index in
            ChatMessage(id: String(index), role: index.isMultiple(of: 3) ? "user" : "assistant",
                        text: index == 199 ? "The latest reply is visible above the composer." :
                            "Message \(index)\n" + String(repeating: "A paragraph of conversation wrapping over multiple lines on an iPhone.\n", count: index % 9 + 1))
        }
    }

    func testDelayedHistoryHasTheSameMeasuredHeightAndBottomAsPreloadedHistory() async throws {
        let messages = fixture
        var heights: [CGFloat] = []
        for delayed in [false, true] {
            let connection = makeConnection()
            connection.detail = detail(messages: delayed ? [] : messages, loading: delayed)
            let presentation = try present(connection)
            defer { presentation.dismiss() }
            await settleLayout()
            if delayed {
                connection.detail = detail(messages: messages)
                await settleLayout()
            }
            let scroll = try XCTUnwrap(chatScroll(in: presentation.window))
            XCTAssertGreaterThan(scroll.contentSize.height, scroll.bounds.height * 3)
            assertAtBottom(scroll)
            heights.append(scroll.contentSize.height)
        }
        // The previous lazy layout produced different estimates for exactly the
        // same messages, depending on when they arrived (tens of thousands of
        // points apart with this fixture).
        XCTAssertEqual(heights[0], heights[1], accuracy: 1)
    }

    func testStreamingAndQueueUpdatesKeepLatestMessagesAboveComposer() async throws {
        let connection = makeConnection()
        var messages = Array(fixture.suffix(30))
        connection.detail = detail(messages: messages)
        let presentation = try present(connection)
        defer { presentation.dismiss() }
        await settleLayout()
        let scroll = try XCTUnwrap(chatScroll(in: presentation.window))
        assertAtBottom(scroll)
        let previousHeight = scroll.contentSize.height

        let last = try XCTUnwrap(messages.popLast())
        messages.append(ChatMessage(id: last.id, role: last.role,
                                    text: last.text + String(repeating: "\nMore streamed reply text.", count: 12)))
        connection.detail = detail(messages: messages, queued: [QueuedMessage(id: "queued", text: "A follow-up message", status: "queued")])
        await settleLayout()
        XCTAssertGreaterThan(scroll.contentSize.height, previousHeight)
        assertAtBottom(scroll)

        // Reading older messages must survive an ordinary two-second refresh.
        scroll.setContentOffset(CGPoint(x: 0, y: scroll.contentOffset.y - 400), animated: false)
        await settleLayout()
        let readingOffset = scroll.contentOffset.y
        connection.detail = detail(messages: messages, queued: [QueuedMessage(id: "queued", text: "A follow-up message", status: "queued")])
        await settleLayout()
        XCTAssertEqual(scroll.contentOffset.y, readingOffset, accuracy: 1)
    }

    private func makeConnection() -> CompanionConnection {
        let connection = CompanionConnection()
        connection.online = true
        connection.sessions = [SessionSummary(id: "chat-test", title: "Conversation", project: "Forkyard", provider: "codex", kind: "agent",
                                              status: "Ready", detail: "", needsAttention: false, pendingCount: 0, running: true)]
        return connection
    }

    private func detail(messages: [ChatMessage], loading: Bool = false, queued: [QueuedMessage] = []) -> SessionDetail {
        SessionDetail(id: "chat-test", messages: messages, requests: [], questions: [], agentTerminal: nil,
                      shellTerminal: nil, historyLoading: loading, queuedMessages: queued)
    }

    @MainActor
    private struct Presentation {
        let window: UIWindow
        let previous: UIWindow?
        func dismiss() { window.isHidden = true; previous?.makeKeyAndVisible() }
    }

    private func present(_ connection: CompanionConnection) throws -> Presentation {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.first as? UIWindowScene)
        let previous = scene.windows.first { $0.isKeyWindow }
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 393, height: 852)
        window.rootViewController = UIHostingController(rootView:
            NavigationStack { SessionView(sessionID: "chat-test").environmentObject(connection) }
                .environment(\.dynamicTypeSize, .large))
        window.makeKeyAndVisible()
        return Presentation(window: window, previous: previous)
    }

    private func settleLayout() async { try? await Task.sleep(for: .milliseconds(400)) }

    private func chatScroll(in view: UIView) -> UIScrollView? {
        if let scroll = view as? UIScrollView, scroll.bounds.height > 200 { return scroll }
        return view.subviews.lazy.compactMap { self.chatScroll(in: $0) }.first
    }

    private func assertAtBottom(_ scroll: UIScrollView, file: StaticString = #filePath, line: UInt = #line) {
        let bottom = max(-scroll.adjustedContentInset.top,
                         scroll.contentSize.height - scroll.bounds.height + scroll.adjustedContentInset.bottom)
        XCTAssertEqual(scroll.contentOffset.y, bottom, accuracy: 1, "Chat should open at its measured end, without an empty overscroll area", file: file, line: line)
    }
}
