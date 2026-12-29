import XCTest
@testable import ForkyardCompanion

final class SessionPauseTests: XCTestCase {
    func testDesktopPauseAcknowledgementReorganizesTheSessionAndWaitingCount() throws {
        let data = Data(#"{"id":"session","title":"Session","project":"Forkyard","provider":"codex","kind":"agent","status":"Paused","detail":"Set aside","needs_attention":false,"pending_count":1,"running":true,"paused":true,"can_pause":true}"#.utf8)
        let session = try JSONDecoder.companion.decode(SessionSummary.self, from: data)
        XCTAssertTrue(session.isPaused)
        XCTAssertEqual(session.canPause, true)
        let organization = SessionOrganization(sessions: [session], mode: .dashboard)
        XCTAssertEqual(organization.statusSections.map(\.group), [.other])
        XCTAssertEqual(organization.count(.paused), 1)
        XCTAssertEqual(organization.count(.waiting), 0)
        XCTAssertTrue(session.running)
    }

    func testOlderDesktopSnapshotsStillLoadWithoutPauseCapability() throws {
        let data = Data(#"{"id":"session","title":"Session","project":"Forkyard","provider":"codex","kind":"agent","status":"Paused","detail":"","needs_attention":false,"pending_count":0,"running":true}"#.utf8)
        let session = try JSONDecoder.companion.decode(SessionSummary.self, from: data)
        XCTAssertTrue(session.isPaused)
        XCTAssertNil(session.canPause)
    }
}
