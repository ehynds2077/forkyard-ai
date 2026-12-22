import SwiftUI

struct SessionsView: View {
    @EnvironmentObject private var notifications: NotificationDelegate
    @EnvironmentObject private var connection: CompanionConnection
    @Environment(\.scenePhase) private var scenePhase
    @AppStorage("sessionListMode") private var mode: SessionListMode = .dashboard
    @AppStorage("collapsedSessionProjects") private var collapsedProjects = "[]"
    @State private var showingSettings = false
    @State private var renaming: SessionSummary?
    @State private var query = ""
    @State private var filter: SessionFilter = .all
    @State private var dashboardPath: [String] = []
    @State private var projectsPath: [String] = []
    @State private var questionsPath: [String] = []
    private var pendingCount: Int {
        SessionOrganization(sessions: connection.sessions, mode: .questions).visible.reduce(0) { $0 + $1.pendingCount }
    }

    var body: some View {
        TabView(selection: $mode) {
            navigation(for: .dashboard, path: $dashboardPath)
                .tabItem { Label("Dashboard", systemImage: "square.grid.2x2") }
                .tag(SessionListMode.dashboard)
            navigation(for: .projects, path: $projectsPath)
                .tabItem { Label("Projects", systemImage: "folder") }
                .tag(SessionListMode.projects)
            navigation(for: .questions, path: $questionsPath)
                .tabItem { Label("Questions", systemImage: "questionmark.bubble") }
                .badge(pendingCount)
                .tag(SessionListMode.questions)
        }
        .tint(.blue)
        .sheet(isPresented: $showingSettings) { ConnectionSettingsView() }
        .sheet(item: $renaming) { SessionRenameView(session: $0) }
        .task(id: scenePhase) {
            guard scenePhase == .active else { connection.disconnect(); return }
            await connection.badge.refreshPermission()
            await connection.push.refreshPermission()
            while !Task.isCancelled {
                await connection.tick()
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
            }
        }
        .onChange(of: dashboardPath) { _, _ in if mode == .dashboard { selectVisibleSession() } }
        .onChange(of: projectsPath) { _, _ in if mode == .projects { selectVisibleSession() } }
        .onChange(of: questionsPath) { _, _ in if mode == .questions { selectVisibleSession() } }
        .onChange(of: mode) { _, _ in selectVisibleSession() }
        .onChange(of: notifications.sessionToOpen, initial: true) { _, id in
            if let id {
                switch mode {
                case .dashboard: dashboardPath = [id]
                case .projects: projectsPath = [id]
                case .questions: questionsPath = [id]
                }
                selectVisibleSession()
                notifications.sessionToOpen = nil
            }
        }
    }

    private func selectVisibleSession() {
        let id: String?
        switch mode {
        case .dashboard: id = dashboardPath.last
        case .projects: id = projectsPath.last
        case .questions: id = questionsPath.last
        }
        guard connection.selectedSession != id else { return }
        connection.selectedSession = id
        connection.detail = nil
        Task { await connection.tick() }
    }

    private func navigation(for tab: SessionListMode, path: Binding<[String]>) -> some View {
        NavigationStack(path: path) {
            Group {
                if !connection.configured {
                    ContentUnavailableView {
                        Label("Forkyard, wherever you are", systemImage: "laptopcomputer.and.iphone")
                    } description: {
                        Text("Check on your agents, answer questions, and keep work moving from your iPhone.")
                    } actions: {
                        Button("Connect your computer") { showingSettings = true }.buttonStyle(.borderedProminent)
                    }
                } else if tab == .questions {
                    QuestionInbox(sessions: connection.sessions, online: connection.online)
                        .refreshable { await connection.tick() }
                } else {
                    SessionBrowser(sessions: connection.sessions, online: connection.online, status: connection.status,
                                   mode: tab, filter: $filter, query: $query, collapsedProjects: $collapsedProjects,
                                   actionsEnabled: connection.online && !connection.busy,
                                   onRename: { renaming = $0 },
                                   onPause: { session, paused in
                                       Task { await connection.setSessionPaused(session.id, paused: paused) }
                                   }, onShowProjects: { mode = .projects })
                        .searchable(text: $query, prompt: "Sessions, projects, and status")
                        .refreshable { await connection.tick() }
                }
            }
            .navigationTitle(tab == .questions ? "Questions" : "Forkyard")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button { showingSettings = true } label: {
                        Image(systemName: connection.online ? "desktopcomputer" : "wifi.slash")
                            .foregroundStyle(connection.online ? Color.secondary : .orange)
                    }
                    .accessibilityLabel("Connection settings, \(connection.status)")
                }
            }
            .navigationDestination(for: String.self) { id in SessionView(sessionID: id, opensQuestions: tab == .questions) }
            .safeAreaInset(edge: .bottom) { ConnectionErrorView() }
        }
    }

}

// Separate presentation from the live connection so every layout uses the
// same ordering and can be previewed with an ordinary desktop snapshot.
struct SessionBrowser: View {
    @AppStorage("sessionProjectFilter") private var projectFilter: ProjectFilter = .active
    let sessions: [SessionSummary]
    let online: Bool
    let status: String
    let mode: SessionListMode
    @Binding var filter: SessionFilter
    @Binding var query: String
    @Binding var collapsedProjects: String
    var actionsEnabled = true
    var onRename: ((SessionSummary) -> Void)? = nil
    var onPause: ((SessionSummary, Bool) -> Void)? = nil
    var onShowProjects: (() -> Void)? = nil
    private var organization: SessionOrganization {
        SessionOrganization(sessions: sessions, mode: mode, search: query, filter: filter, projectFilter: projectFilter)
    }
    private var searching: Bool { !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        VStack(spacing: 0) {
            controls
            List {
                if !online {
                    Label(sessions.isEmpty ? status : "\(status) · Showing last update", systemImage: "wifi.slash")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if organization.visible.isEmpty {
                    emptyState.listRowBackground(Color.clear)
                } else if mode == .dashboard {
                    ForEach(organization.statusSections) { section in
                        Section {
                            ForEach(section.sessions) { session in
                                sessionLink(session, showProject: true)
                            }
                        } header: {
                            HStack(spacing: 7) {
                                Image(systemName: section.group.symbol).foregroundStyle(section.group.color)
                                Text(section.group.title)
                                Spacer()
                                Text(section.sessions.count, format: .number).monospacedDigit()
                            }.textCase(nil)
                        }
                    }
                } else {
                    ForEach(organization.projectSections) { project in
                        Section {
                            if expanded(project.name) {
                                ForEach(project.sessions) { session in
                                    sessionLink(session, showProject: false)
                                }
                            }
                        } header: {
                            Button {
                                var expansion = ProjectExpansion(saved: collapsedProjects)
                                expansion.setExpanded(!expanded(project.name), project: project.name)
                                collapsedProjects = expansion.saved
                            } label: {
                                ProjectHeader(project: project, expanded: expanded(project.name))
                            }
                            .buttonStyle(.plain).textCase(nil)
                            .disabled(searching)
                            .accessibilityLabel("\(project.name), \(project.sessions.count) sessions, \(project.waitingCount) waiting, \(project.workingCount) working")
                            .accessibilityValue(expanded(project.name) ? "Expanded" : "Collapsed")
                            .accessibilityHint(searching ? "Search results are expanded" : "Double tap to \(expanded(project.name) ? "collapse" : "expand") project")
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .listSectionSpacing(mode == .projects ? 4 : 12)
            .contentMargins(.top, 8, for: .scrollContent)
        }
        .background(Color(uiColor: .systemGroupedBackground))
    }

    private func sessionLink(_ session: SessionSummary, showProject: Bool) -> some View {
        NavigationLink(value: session.id) { SessionRow(session: session, showProject: showProject, online: online) }
            .contextMenu {
                if let onRename {
                    Button("Rename session", systemImage: "pencil") { onRename(session) }
                }
                if let onPause {
                    SessionPauseButton(session: session, enabled: actionsEnabled) { onPause(session, $0) }
                }
            }
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                if let onRename {
                    Button("Rename", systemImage: "pencil") { onRename(session) }.tint(.blue)
                }
                if let onPause {
                    SessionPauseButton(session: session, enabled: actionsEnabled, compact: true) { onPause(session, $0) }
                        .tint(session.isPaused ? .green : .orange)
                }
            }
    }

    private func expanded(_ project: String) -> Bool {
        // Reveal matches without overwriting the user's saved tree state.
        searching || ProjectExpansion(saved: collapsedProjects).isExpanded(project)
    }

    private var controls: some View {
        VStack(spacing: 8) {
            if mode == .projects {
                Picker("Projects", selection: $projectFilter) {
                    ForEach(ProjectFilter.allCases) { item in
                        Text(item.title).tag(item)
                    }
                }
                .pickerStyle(.segmented)
                .accessibilityLabel("Filter projects")
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    filterButton(.all, title: "All")
                    filterButton(.waiting, title: "Waiting")
                    filterButton(.working, title: "Working")
                    Menu {
                        Picker("Session status", selection: $filter) {
                            ForEach(SessionFilter.allCases) { item in
                                Text("\(item.title) (\(organization.count(item)))").tag(item)
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Text([.all, .waiting, .working].contains(filter) ? "More" : filter.title)
                            Image(systemName: "chevron.down").font(.caption2)
                        }
                        .font(.subheadline.weight(.medium)).padding(.horizontal, 12).frame(minHeight: 44)
                        .background([.all, .waiting, .working].contains(filter) ? Color.clear : .blue.opacity(0.12), in: Capsule())
                    }.accessibilityLabel("Filter sessions, \(filter.title)")
                }
            }
        }
        .padding(.horizontal, 16).padding(.top, 8)
    }

    private func filterButton(_ item: SessionFilter, title: String) -> some View {
        Button { filter = item } label: {
            HStack(spacing: 6) {
                Text(title)
                Text(organization.count(item), format: .number).monospacedDigit()
            }
            .font(.subheadline.weight(filter == item ? .semibold : .regular))
            .foregroundStyle(filter == item ? Color.blue : .secondary)
            .padding(.horizontal, 12).frame(minHeight: 44)
            .background(filter == item ? Color.blue.opacity(0.12) : .clear, in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(item.title), \(organization.count(item)) sessions")
        .accessibilityAddTraits(filter == item ? .isSelected : [])
    }

    private var emptyState: some View {
        ContentUnavailableView {
            Label(searching ? "No matching sessions" : filter == .waiting || filter == .attention ? "You're all caught up" : "No sessions in this view",
                  systemImage: searching ? "magnifyingglass" : filter == .waiting || filter == .attention ? "checkmark.circle" : "square.stack")
        } description: {
            Text(searching ? "Try a different session, project, or status." :
                 filter == .waiting || filter == .attention ? "Agents waiting for you will appear here." :
                 sessions.isEmpty ? "Sessions from your desktop appear when connected." :
                 mode == .projects ? "Choose another project filter or status to see more sessions." : "Choose another status to see more sessions.")
        } actions: {
            if searching || filter != .all {
                Button("Clear filters") { query = ""; filter = .all }
            } else if mode == .dashboard && !sessions.isEmpty, let onShowProjects {
                Button("Show projects", action: onShowProjects)
            }
        }
    }
}

private struct ProjectHeader: View {
    let project: SessionProjectSection
    let expanded: Bool
    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.caption.bold()).frame(width: 12)
            VStack(alignment: .leading, spacing: 3) {
                ProjectBadge(name: project.name, rgb: project.sessions.first?.projectColor)
                if project.waitingCount > 0 || project.workingCount > 0 {
                    Text("\(project.waitingCount) waiting · \(project.workingCount) working")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 4)
            Text(project.sessions.count, format: .number).font(.subheadline).monospacedDigit()
        }.frame(minHeight: 44).contentShape(Rectangle())
    }
}

private struct SessionRow: View {
    let session: SessionSummary
    let showProject: Bool
    let online: Bool
    @ScaledMetric(relativeTo: .body) private var iconWidth = 20.0
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            if online && session.kind == "agent" && session.activityGroup == .working {
                ProgressView().controlSize(.small).tint(.green)
                    .frame(width: iconWidth, height: iconWidth + 2)
                    .accessibilityLabel("Agent is working")
            } else { Image(systemName: session.kind == "terminal" ? "terminal" : session.activityGroup.symbol)
                .foregroundStyle(session.activityGroup.color).frame(width: iconWidth, height: iconWidth + 2)
                .accessibilityHidden(true) }
            VStack(alignment: .leading, spacing: 5) {
                if showProject {
                    ProjectBadge(name: session.project, rgb: session.projectColor)
                }
                Text(session.title).font(.subheadline.weight(.semibold)).foregroundStyle(.primary).lineLimit(2)
                if session.activityGroup == .attention && !session.detail.isEmpty {
                    Text(session.detail).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
                }
                Text("\(session.status) · \(session.provider.capitalized)")
                    .font(.caption).foregroundStyle(session.activityGroup.color)
            }
            Spacer(minLength: 0)
            if session.activityGroup == .attention && session.pendingCount > 0 {
                Text(session.pendingCount, format: .number).font(.caption.bold()).foregroundStyle(.orange)
                    .padding(7).background(.orange.opacity(0.12), in: Circle())
                    .accessibilityLabel("\(session.pendingCount) pending requests")
            }
        }.padding(.vertical, 4)
    }
}

private extension SessionActivityGroup {
    var color: Color {
        switch self {
        case .attention: return .orange
        case .ready: return .blue
        case .working: return .green
        case .disconnected, .paused, .archived: return .secondary
        }
    }
    var symbol: String {
        switch self {
        case .attention: return "exclamationmark.bubble"
        case .ready: return "checkmark.circle"
        case .working: return "arrow.triangle.2.circlepath"
        case .disconnected: return "bolt.slash"
        case .paused: return "pause.circle"
        case .archived: return "archivebox"
        }
    }
}
