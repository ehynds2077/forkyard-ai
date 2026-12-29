import XCTest
import UIKit
@testable import ForkyardCompanion

final class SessionOrganizationTests: XCTestCase {
    func testBothShiftsBundleTheSharedArtworkAndFonts() {
        let artwork = ["mark-day", "mark-night", "background-day", "background-night"] + AgentArt.allCases.map(\.rawValue)
        for name in artwork { XCTAssertNotNil(UIImage(named: name), name) }
        for name in ["Geist-Regular", "IBMPlexMono-Medium"] { XCTAssertNotNil(UIFont(name: name, size: 16), name) }
    }

    func testAgentArtworkMatchesDesktopUUIDModuloThree() {
        XCTAssertEqual(AgentArt(sessionID: "ffffffff-ffff-ffff-ffff-ffffffffffff"), .sunglasses)
        XCTAssertEqual(AgentArt(sessionID: "10000000-0000-0000-0000-000000000000"), .headphones)
        XCTAssertEqual(AgentArt(sessionID: "10000000-0000-0000-0000-000000000001"), .beanie)
    }

    private func session(_ id: String, title: String? = nil, project: String = "Forkyard", status: String = "Ready",
                         kind: String = "agent", attention: Bool = false, running: Bool = true,
                         detail: String = "") -> SessionSummary {
        SessionSummary(id: id, title: title ?? id, project: project, provider: "codex", kind: kind,
                       status: status, detail: detail, needsAttention: attention, pendingCount: 0, running: running)
    }

    func testDesktopActivityLabelsAndPausedPrecedence() {
        let groups: [(SessionActivityGroup, [String])] = [
            (.attention, ["Question for you", "Needs input", "Needs attention"]),
            (.ready, ["Ready", "Ready to review"]),
            (.working, ["Queued", "Setting up", "Integrating", "Reconnecting", "Starting", "Working", "Shell running"]),
            (.disconnected, ["Disconnected", "Shell stopped"]),
            (.paused, ["Paused"]), (.archived, ["Archived"])
        ]
        for (group, labels) in groups {
            for label in labels { XCTAssertEqual(session(label, status: label).activityGroup, group, label) }
        }
        XCTAssertEqual(session("paused", status: "Paused", attention: true).activityGroup, .paused)
        XCTAssertEqual(session("archived", status: "Archived", attention: true).activityGroup, .archived)
        XCTAssertEqual(session("question", status: "Working", attention: true).activityGroup, .attention)
        // An idle agent process can be running: it still belongs in Ready.
        XCTAssertEqual(session("ready", running: true).activityGroup, .ready)
    }

    func testReadySessionsStayTogetherAndPausedSessionsMoveToEnd() {
        let received = [session("ready-b", title: "Beta"), session("paused-a", title: "Alpha", status: "Paused"),
                        session("paused-b", title: "Beta", status: "Paused"), session("ready-a", title: "Alpha")]
        let expected = ["ready-a", "ready-b", "paused-a", "paused-b"]
        let projects = SessionOrganization(sessions: received, mode: .projects).projectSections
        XCTAssertEqual(projects.count, 1)
        XCTAssertEqual(projects[0].sessions.map(\.id), expected)
        XCTAssertEqual(SessionOrganization(sessions: received.reversed(), mode: .projects).visible.map(\.id), expected)
    }

    func testDashboardGroupsAcrossProjectsAndExcludesTerminalsAndArchives() {
        let sessions = [session("paused", status: "Paused"), session("work", status: "Working"),
                        session("ready-z", project: "Zulu"), session("question", status: "Needs input"),
                        session("offline", status: "Disconnected"), session("ready-a", project: "Alpha"),
                        session("terminal", status: "Shell running", kind: "terminal"),
                        session("archived", status: "Archived")]
        let dashboard = SessionOrganization(sessions: sessions, mode: .dashboard)
        XCTAssertEqual(dashboard.statusSections.map(\.group), [.waiting, .working, .other])
        XCTAssertEqual(dashboard.statusSections[0].sessions.map(\.id), ["question", "ready-a", "ready-z", "offline"])
        XCTAssertEqual(dashboard.visible.map(\.id), ["question", "ready-a", "ready-z", "work", "offline", "paused"])
        let projects = SessionOrganization(sessions: sessions, mode: .projects)
        XCTAssertEqual(projects.projectSections.map(\.name), ["Alpha", "Forkyard", "Zulu"])
        XCTAssertTrue(projects.visible.contains { $0.id == "terminal" })
        XCTAssertFalse(projects.visible.contains { $0.id == "archived" })
    }

    func testDesktopReadStateAndAsyncQuestionsMatchDashboardAndBadge() throws {
        let wire = #"{"id":"1","title":"Search","project":"Mobile","provider":"opencode","kind":"agent","status":"Ready","detail":"","needs_attention":false,"pending_count":0,"running":true,"working":false,"seen":true}"#
        let read = try JSONDecoder.companion.decode(SessionSummary.self, from: Data(wire.utf8))
        XCTAssertEqual(read.providerName, "OpenCode")
        var question = session("async", status: "Working · Needs input", attention: true)
        XCTAssertEqual(question.dashboardGroup, .working)
        question.working = true
        let dashboard = SessionOrganization(sessions: [read, question, session("new")], mode: .dashboard)
        XCTAssertEqual(dashboard.statusSections.map(\.group), [.waiting, .working, .lounging])
        XCTAssertEqual(dashboard.count(.waiting), 1)
        XCTAssertEqual(dashboard.count(.working), 1)
        XCTAssertEqual(dashboard.count(.attention), 1)
    }

    func testWaitingCountsAgentsOnceAndStatusFilterCountsRemainAvailable() {
        let sessions = [session("ready"), session("ready"), session("question", attention: true),
                        session("offline", status: "Disconnected"), session("work", status: "Working"),
                        session("paused", status: "Paused", attention: true),
                        session("terminal", status: "Shell stopped", kind: "terminal")]
        let organization = SessionOrganization(sessions: sessions, mode: .projects, filter: .waiting)
        XCTAssertEqual(organization.visible.map(\.id), ["question", "ready", "offline"])
        XCTAssertEqual(organization.count(.waiting), 3)
        XCTAssertEqual(organization.count(.all), 6)
        XCTAssertEqual(organization.count(.working), 1)
        XCTAssertEqual(organization.count(.paused), 1)
        XCTAssertEqual(organization.projectSections[0].waitingCount, 3)
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .projects).projectSections[0].workingCount, 1)
    }

    func testSearchMatchesWordsAcrossFieldsAndKeepsStatusFiltering() {
        let sessions = [session("match", title: "Polish dashboard", project: "Forkyard Mobile", status: "Needs input", detail: "Choose an icon"),
                        session("other", title: "Polish dashboard", project: "Website"),
                        session("paused", title: "Polish dashboard", project: "Forkyard Mobile", status: "Paused")]
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .dashboard, search: "  MOBILE   polish\nCODEX  ").visible.map(\.id), ["match", "paused"])
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .dashboard, search: "icon input", filter: .attention).visible.map(\.id), ["match"])
        XCTAssertTrue(SessionOrganization(sessions: sessions, mode: .dashboard, search: "missing").visible.isEmpty)
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .dashboard, search: "  ").count(.all), 3)
    }

    func testInactiveProjectsAreHiddenByDefaultAndCanBeSelectedExplicitly() {
        let active = session("active", project: "Active project")
        var inactive = session("inactive", project: "Inactive project")
        inactive.projectInactive = true
        var terminal = session("terminal", project: "Inactive project", status: "Shell stopped", kind: "terminal")
        terminal.projectInactive = true
        let sessions = [active, inactive, terminal]

        for mode in [SessionListMode.dashboard, .projects] {
            let organization = SessionOrganization(sessions: sessions, mode: mode)
            XCTAssertEqual(organization.visible.map(\.id), ["active"])
            XCTAssertEqual(organization.count(.waiting), 1)
            XCTAssertEqual(organization.projectSections.map(\.name), ["Active project"])
            XCTAssertTrue(SessionOrganization(sessions: sessions, mode: mode, search: "Inactive").visible.isEmpty)
        }
        let inactiveOnly = SessionOrganization(sessions: sessions, mode: .projects, projectFilter: .inactive)
        XCTAssertEqual(inactiveOnly.visible.map(\.id), ["inactive", "terminal"])
        XCTAssertEqual(inactiveOnly.count(.waiting), 1)
        XCTAssertEqual(inactiveOnly.projectSections[0].waitingCount, 1)
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .projects, filter: .waiting,
                                           projectFilter: .all).visible.map(\.id), ["active", "inactive"])
        // Selecting All in Projects must never add inactive agents to Dashboard.
        XCTAssertEqual(SessionOrganization(sessions: sessions, mode: .dashboard,
                                           projectFilter: .all).visible.map(\.id), ["active"])
        inactive.projectInactive = false
        XCTAssertEqual(SessionOrganization(sessions: [active, inactive], mode: .projects).count(.waiting), 2)
    }

    func testProjectActivityDecodesWithOlderDesktopCompatibilityAndKeepsQuestionsAvailable() throws {
        let legacy = #"{"id":"agent","title":"Agent","project":"Project","provider":"codex","kind":"agent","status":"Needs input","detail":"Choose","needs_attention":true,"pending_count":1,"running":true}"#
        var value = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(legacy.utf8)) as? [String: Any])
        for inactive in [nil, false, true] as [Bool?] {
            value["project_inactive"] = inactive
            let session = try JSONDecoder.companion.decode(SessionSummary.self, from: JSONSerialization.data(withJSONObject: value))
            XCTAssertEqual(session.projectInactive, inactive)
            XCTAssertEqual(SessionOrganization(sessions: [session], mode: .dashboard).visible.count, inactive == true ? 0 : 1)
            XCTAssertEqual(SessionOrganization(sessions: [session], mode: .questions).visible.map(\.id), ["agent"])
        }
    }

    func testProjectCollapseStateSurvivesRefreshAndRelaunch() {
        var expansion = ProjectExpansion(saved: "not json")
        XCTAssertTrue(expansion.isExpanded("Forkyard"))
        expansion.setExpanded(false, project: "Forkyard")
        expansion.setExpanded(false, project: "Quotes \" / Unicode 🎵")
        var restored = ProjectExpansion(saved: expansion.saved)
        XCTAssertFalse(restored.isExpanded("Forkyard"))
        XCTAssertFalse(restored.isExpanded("Quotes \" / Unicode 🎵"))
        XCTAssertTrue(restored.isExpanded("New project"))
        restored.setExpanded(true, project: "Forkyard")
        XCTAssertTrue(ProjectExpansion(saved: restored.saved).isExpanded("Forkyard"))
        XCTAssertFalse(ProjectExpansion(saved: restored.saved).isExpanded("Quotes \" / Unicode 🎵"))
    }
}
