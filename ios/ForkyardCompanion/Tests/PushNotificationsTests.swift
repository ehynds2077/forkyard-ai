import XCTest
@testable import ForkyardCompanion

@MainActor
final class PushNotificationsTests: XCTestCase {
    private func preferences() -> UserDefaults {
        let name = "PushTests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }
    func testEnableRegistersCurrentTokenAndDisableClearsIt() async throws {
        let client = FakePushClient()
        let defaults = preferences()
        let push = PushNotifications(client: client, defaults: defaults)
        XCTAssertNil(push.registration(badge: true))
        try await push.enable()
        XCTAssertEqual(client.requests, 1)
        XCTAssertEqual(client.registrations, 1)
        XCTAssertNil(push.registration(badge: true))
        push.receivedToken(Data([0, 15, 255]))
        XCTAssertEqual(push.registration(badge: false)?["token"], .string("000fff"))
        XCTAssertEqual(push.registration(badge: false)?["badge"], .bool(false))
        push.registered()
        XCTAssertTrue(push.registeredWithDesktop)
        push.receivedToken(Data([1, 2]))
        XCTAssertFalse(push.registeredWithDesktop)
        let relaunched = PushNotifications(client: client, defaults: defaults)
        XCTAssertEqual(relaunched.installationID, push.installationID)
        XCTAssertTrue(relaunched.isEnabled)
        XCTAssertNil(relaunched.token)
        push.disable()
        XCTAssertNil(push.registration(badge: true))
        XCTAssertEqual(client.unregistrations, 1)
        XCTAssertFalse(PushNotifications(client: client, defaults: defaults).isEnabled)
    }
    func testDeniedAlertsDoNotEnablePushOrRegister() async {
        let client = FakePushClient(); client.allowed = false
        let push = PushNotifications(client: client, defaults: preferences())
        do { try await push.enable(); XCTFail("Expected disabled alert permission") } catch {}
        XCTAssertFalse(push.isEnabled)
        XCTAssertEqual(client.registrations, 0)
    }
    func testForegroundRefreshGetsFreshAPNsTokenAndReconnectNeedsAcknowledgement() async throws {
        let client = FakePushClient()
        let push = PushNotifications(client: client, defaults: preferences(), environment: "production")
        try await push.enable(); push.receivedToken(Data([10, 20])); push.registered()
        push.disconnected(); XCTAssertFalse(push.registeredWithDesktop)
        await push.refreshPermission()
        XCTAssertEqual(client.registrations, 2)
        XCTAssertEqual(push.registration(badge: true)?["environment"], .string("production"))
        push.registrationFailed(); XCTAssertNotNil(push.error)
    }
}
@MainActor
private final class FakePushClient: PushClient {
    var allowed = true
    var requests = 0
    var registrations = 0
    var unregistrations = 0
    func alertPermission() async -> Bool { allowed }
    func requestPermission() async throws { requests += 1 }
    func register() { registrations += 1 }
    func unregister() { unregistrations += 1 }
}
