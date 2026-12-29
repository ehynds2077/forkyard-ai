#if DEBUG && targetEnvironment(simulator)
import Foundation

// Use the actual navigation and views without loading credentials or a live workspace.
enum ScreenshotWorkspace {
    static let screen = ProcessInfo.processInfo.environment["FORKYARD_SCREENSHOT"]
    static let enabled = screen != nil
    static var path: [String] {
        switch screen {
        case "question": ["1"]
        case "chat": ["3"]
        default: []
        }
    }

    private static let question = SavedQuestion(id: "scope",
        text: "Should the keyboard shortcut search this project or all open projects?",
        options: ["This project only", "All open projects", "Remember my last choice"])

    static let sessions: [SessionSummary] = [
        agent("1", "Keyboard shortcuts", "Forkyard", "codex", "Question for you", question.text),
        agent("2", "Search results", "Mobile", "claude", "Ready to review"),
        agent("3", "Sidebar refresh", "Forkyard", "claude", "Working"),
        agent("4", "Audio timeline", "Studio", "codex", "Working"),
        agent("5", "Landing page", "Website", "opencode", "Working"),
        agent("6", "Release notes", "Forkyard", "codex", "Ready", seen: true),
        agent("7", "Color presets", "Studio", "claude", "Ready", seen: true)
    ]

    private static func agent(_ id: String, _ title: String, _ project: String, _ provider: String,
                              _ status: String, _ detail: String = "", seen: Bool = false) -> SessionSummary {
        let colors: [String: [UInt8]] = ["Forkyard": [193, 171, 255], "Mobile": [118, 218, 196],
                                          "Studio": [255, 179, 155], "Website": [144, 191, 255]]
        return SessionSummary(id: id, title: title, project: project, provider: provider, kind: "agent",
                              status: status, detail: detail, needsAttention: !detail.isEmpty,
                              pendingCount: detail.isEmpty ? 0 : 1, running: true,
                              projectColor: colors[project], seen: seen)
    }

    static func detail(for id: String?) -> SessionDetail? {
        guard let id else { return nil }
        return SessionDetail(id: id, messages: [
            ChatMessage(id: "1", role: "user", text: "Can we make the sidebar easier to scan when several projects are open?"),
            ChatMessage(id: "2", role: "assistant", text: "I grouped sessions under each project and added a count beside the folder name. You can collapse a project to hide its sessions."),
            ChatMessage(id: "3", role: "user", text: "Keep the count visible when I collapse a project, too."),
            ChatMessage(id: "4", role: "assistant", text: "The count now stays next to the folder, even when it’s closed. I’m checking that it updates when an agent finishes.")
        ], requests: [], questions: id == "1" ? [question] : [], agentTerminal: nil, shellTerminal: nil,
           historyLoading: false, queuedMessages: [],
           activity: SessionActivity(summary: "Running tests", detail: "Sidebar", message: nil, steps: []))
    }
}
#endif
