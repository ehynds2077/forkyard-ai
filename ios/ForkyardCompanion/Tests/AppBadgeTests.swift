import XCTest
@testable import ForkyardCompanion

@MainActor
final class AppBadgeTests: XCTestCase {
    private func session(_ id: String, status: String = "Working", kind: String = "agent",
                         attention: Bool = false, pending: Int = 0) -> SessionSummary {
        SessionSummary(id: id, title: id, project: "Forkyard", provider: "codex", kind: kind,
                       status: status, detail: "", needsAttention: attention, pendingCount: pending, running: true)
    }

    private func preferences() -> UserDefaults {
        let name = "AppBadgeTests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }

    func testCountsWaitingAgentsOnceAndExcludesWorkingPausedAndTerminalSessions() {
        let sessions = [
            session("finished", status: "Ready"),
            session("review", status: "Ready to review"),
            session("offline", status: "Disconnected"),
            session("approval", attention: true, pending: 3),
            session("approval", attention: true, pending: 3),
            session("working"),
            session("paused", status: "Paused", pending: 2),
            session("shell", status: "Disconnected", kind: "terminal"),
            session("setting-up", status: "Setting up")
        ]
        XCTAssertEqual(AppBadge.waitingCount(sessions), 4)
        XCTAssertEqual(AppBadge.waitingCount([]), 0)
    }

    func testPermissionIsRequestedOnlyWhenEnablingAndDisabledBadgeClears() async {
        let client = FakeBadgeClient()
        let badge = AppBadge(client: client, defaults: preferences())
        await badge.refreshPermission()
        await badge.update(sessions: [session("done", status: "Ready")])?.value
        XCTAssertEqual(client.permissionRequests, 0)
        XCTAssertEqual(client.writes.last, 0)
        await badge.setEnabled(true)
        XCTAssertEqual(client.permissionRequests, 1)
        XCTAssertEqual(client.writes.last, 1)
        await badge.setEnabled(false)
        XCTAssertEqual(client.writes.last, 0)
        XCTAssertEqual(badge.count, 1)
        await badge.setEnabled(true)
        XCTAssertEqual(client.permissionRequests, 1)
        XCTAssertEqual(client.writes.last, 1)
    }

    func testProjectActivityChangesClearAndRestoreBadgeOnRefresh() async {
        let client = FakeBadgeClient()
        let badge = AppBadge(client: client, defaults: preferences())
        await badge.setEnabled(true)
        var agent = session("done", status: "Ready")
        await badge.update(sessions: [agent])?.value
        XCTAssertEqual(client.writes.last, 1)
        agent.projectInactive = true
        await badge.update(sessions: [agent])?.value
        XCTAssertEqual(client.writes.last, 0)
        agent.projectInactive = false
        await badge.update(sessions: [agent])?.value
        XCTAssertEqual(client.writes.last, 1)
    }

    func testDeniedPermissionDoesNotRePromptAndRechecksSettingsOnReturn() async {
        let client = FakeBadgeClient()
        client.currentPermission = .denied
        let badge = AppBadge(client: client, defaults: preferences())
        await badge.update(sessions: [session("question", attention: true)])?.value
        await badge.setEnabled(true)
        XCTAssertEqual(badge.permission, .denied)
        XCTAssertEqual(client.permissionRequests, 0)
        XCTAssertEqual(client.writes.last, 0)
        client.currentPermission = .enabled
        await badge.refreshPermission()
        XCTAssertEqual(client.writes.last, 1)
        client.currentPermission = .disabled
        await badge.refreshPermission()
        XCTAssertEqual(client.writes.last, 0)
    }

    func testLastSnapshotSurvivesRestartAndForgetClearsIt() async {
        let defaults = preferences()
        let client = FakeBadgeClient()
        let badge = AppBadge(client: client, defaults: defaults)
        await badge.setEnabled(true)
        await badge.update(sessions: [session("one", status: "Ready"), session("two", attention: true)])?.value
        let relaunched = AppBadge(client: client, defaults: defaults)
        XCTAssertTrue(relaunched.isEnabled)
        await relaunched.refreshPermission()
        XCTAssertEqual(client.writes.last, 2)
        await relaunched.reset()?.value
        XCTAssertEqual(client.writes.last, 0)
        XCTAssertEqual(AppBadge(client: client, defaults: defaults).count, 0)
    }

    func testSlowOldWriteCannotRestoreBadgeAfterForget() async throws {
        let client = FakeBadgeClient()
        let badge = AppBadge(client: client, defaults: preferences())
        await badge.setEnabled(true)
        let started = expectation(description: "Old badge write started")
        var finishWrite: CheckedContinuation<Void, Never>?
        client.beforeWrite = { count in
            if count == 1 {
                await withCheckedContinuation { finishWrite = $0; started.fulfill() }
            }
        }
        let task = try XCTUnwrap(badge.update(sessions: [session("old", status: "Ready")]))
        await fulfillment(of: [started], timeout: 2)
        badge.reset()
        finishWrite?.resume()
        await task.value
        XCTAssertEqual(Array(client.writes.suffix(2)), [1, 0])
        XCTAssertEqual(badge.count, 0)
    }

    func testFailedWriteRetriesAndSuccessfulRefreshRemovesBadge() async {
        let client = FakeBadgeClient()
        let badge = AppBadge(client: client, defaults: preferences())
        await badge.setEnabled(true)
        client.failNextWrite = true
        await badge.update(sessions: [session("done", status: "Ready")])?.value
        XCTAssertNotNil(badge.error)
        await badge.update(sessions: [session("done", status: "Ready")])?.value
        XCTAssertNil(badge.error)
        XCTAssertEqual(client.writes.last, 1)
        await badge.update(sessions: [session("resumed")])?.value
        XCTAssertEqual(client.writes.last, 0)
    }
}

@MainActor
private final class FakeBadgeClient: BadgeClient {
    var currentPermission = BadgePermission.notDetermined
    var permissionRequests = 0
    var writes: [Int] = []
    var failNextWrite = false
    var beforeWrite: ((Int) async -> Void)?

    func permission() async -> BadgePermission { currentPermission }
    func requestPermission() async throws {
        permissionRequests += 1
        currentPermission = .enabled
    }
    func setCount(_ count: Int) async throws {
        await beforeWrite?(count)
        if failNextWrite {
            failNextWrite = false
            throw CompanionError(message: "Test failure")
        }
        writes.append(count)
    }
}
