import Foundation

// Keep this order aligned with desktop session_activity::Group::ALL. The v1
// snapshot already resolves live activity on the desktop and sends its label.
enum SessionActivityGroup: Int, CaseIterable, Identifiable {
    case attention, ready, working, disconnected, paused, archived

    var id: Self { self }
    var title: String {
        switch self {
        case .attention: return "Needs attention"
        case .ready: return "Ready for you"
        case .working: return "Working"
        case .disconnected: return "Disconnected"
        case .paused: return "Paused"
        case .archived: return "Archived"
        }
    }
    var waitingForUser: Bool { [.attention, .ready, .disconnected].contains(self) }
}

enum DashboardGroup: String, CaseIterable, Identifiable {
    case waiting = "Waiting for you"
    case working = "Working"
    case lounging = "Lounging"
    case other = "Other sessions"
    var id: Self { self }
}

extension SessionSummary {
    // A running process can be idle. Older desktops supply only the label.
    var dashboardGroup: DashboardGroup {
        if working ?? (activityGroup == .working || status == "Working · Needs input") { return .working }
        if seen == true && activityGroup == .ready { return .lounging }
        return activityGroup.waitingForUser ? .waiting : .other
    }

    var activityGroup: SessionActivityGroup {
        // Pausing takes precedence over any saved question or approval.
        if status == "Archived" { return .archived }
        if status == "Paused" { return .paused }
        if needsAttention { return .attention }
        switch status {
        case "Question for you", "Needs input", "Needs attention": return .attention
        case "Ready", "Ready to review": return .ready
        case "Queued", "Setting up", "Integrating", "Reconnecting", "Starting", "Working", "Shell running": return .working
        case "Disconnected", "Shell stopped": return .disconnected
        default: return running ? .working : .disconnected
        }
    }

    func matches(search: String) -> Bool {
        let text = "\(title) \(project) \(providerName) \(status) \(dashboardGroup.rawValue) \(detail)"
        return search.split(whereSeparator: \.isWhitespace).allSatisfy {
            text.localizedCaseInsensitiveContains(String($0))
        }
    }
}

enum SessionListMode: String, CaseIterable, Identifiable {
    case dashboard, projects, questions
    var id: Self { self }
    var title: String {
        switch self {
        case .dashboard: return "Dashboard"
        case .projects: return "Projects"
        case .questions: return "Questions"
        }
    }
}

enum SessionFilter: String, CaseIterable, Identifiable {
    case all, waiting, attention, ready, working, disconnected, paused
    var id: Self { self }
    var title: String {
        switch self {
        case .all: return "All"
        case .waiting: return "Waiting for you"
        case .attention: return "Needs attention"
        case .ready: return "Ready for you"
        case .working: return "Working"
        case .disconnected: return "Disconnected"
        case .paused: return "Paused"
        }
    }
    func matches(_ session: SessionSummary) -> Bool {
        switch self {
        case .all: return true
        // Waiting means agents waiting for the user, matching the icon badge.
        case .waiting: return session.kind == "agent" && session.dashboardGroup == .waiting
        case .attention: return session.activityGroup == .attention
        case .ready: return session.activityGroup == .ready
        case .working: return session.dashboardGroup == .working
        case .disconnected: return session.activityGroup == .disconnected
        case .paused: return session.activityGroup == .paused
        }
    }
}

struct SessionStatusSection: Identifiable {
    let group: DashboardGroup
    let sessions: [SessionSummary]
    var id: DashboardGroup { group }
}

enum ProjectFilter: String, CaseIterable, Identifiable {
    case active, inactive, all
    var id: Self { self }
    var title: String {
        switch self {
        case .active: return "Active"
        case .inactive: return "Inactive"
        case .all: return "All"
        }
    }
    func matches(_ session: SessionSummary) -> Bool {
        switch self {
        case .active: return session.projectInactive != true
        case .inactive: return session.projectInactive == true
        case .all: return true
        }
    }
}

struct SessionProjectSection: Identifiable {
    // Protocol v1 supplies a project name, so use the same identity as the
    // existing mobile project list until project IDs are part of the protocol.
    let name: String
    let sessions: [SessionSummary]
    var id: String { name }
    var waitingCount: Int { sessions.filter { SessionFilter.waiting.matches($0) }.count }
    var workingCount: Int { sessions.filter { $0.kind == "agent" && $0.dashboardGroup == .working }.count }
}

struct SessionOrganization {
    let matching: [SessionSummary]
    let filter: SessionFilter

    init(sessions: [SessionSummary], mode: SessionListMode, search: String = "", filter: SessionFilter = .all,
         projectFilter: ProjectFilter = .active) {
        var seen = Set<String>()
        matching = sessions.filter {
            $0.activityGroup != .archived && (mode == .projects || $0.kind == "agent") &&
                // The dashboard and badge always use active projects. Questions
                // remain accessible across projects, like the desktop inbox.
                (mode == .questions || (mode == .dashboard ? ProjectFilter.active : projectFilter).matches($0)) &&
                (mode != .questions || $0.pendingCount > 0) &&
                $0.matches(search: search) && seen.insert($0.id).inserted
        }.sorted {
            // Stable ties prevent rows jumping on each two-second snapshot.
            ($0.activityGroup.rawValue, $0.project.lowercased(), $0.title.lowercased(), $0.id) <
                ($1.activityGroup.rawValue, $1.project.lowercased(), $1.title.lowercased(), $1.id)
        }
        self.filter = filter
    }

    func count(_ filter: SessionFilter) -> Int { matching.filter { filter.matches($0) }.count }
    var visible: [SessionSummary] { matching.filter { filter.matches($0) } }
    var statusSections: [SessionStatusSection] {
        let grouped = Dictionary(grouping: visible, by: \.dashboardGroup)
        return DashboardGroup.allCases.compactMap { group in
            grouped[group].map { SessionStatusSection(group: group, sessions: $0) }
        }
    }
    var projectSections: [SessionProjectSection] {
        let grouped = Dictionary(grouping: visible, by: \.project)
        return grouped.keys.sorted { ($0.lowercased(), $0) < ($1.lowercased(), $1) }.map {
            SessionProjectSection(name: $0, sessions: grouped[$0] ?? [])
        }
    }
}

struct ProjectExpansion {
    private(set) var collapsed: Set<String>

    init(saved: String) {
        collapsed = Set((try? JSONDecoder().decode([String].self, from: Data(saved.utf8))) ?? [])
    }
    var saved: String {
        String(data: (try? JSONEncoder().encode(collapsed.sorted())) ?? Data(), encoding: .utf8) ?? "[]"
    }
    func isExpanded(_ project: String) -> Bool { !collapsed.contains(project) }
    mutating func setExpanded(_ expanded: Bool, project: String) {
        if expanded { collapsed.remove(project) } else { collapsed.insert(project) }
    }
}
