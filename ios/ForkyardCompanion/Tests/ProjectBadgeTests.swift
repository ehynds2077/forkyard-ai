import XCTest
@testable import ForkyardCompanion

final class ProjectBadgeTests: XCTestCase {
    func testDesktopColorsDecodeAndSurviveFilteringWithOlderDesktopCompatibility() throws {
        let legacy = #"{"id":"agent","title":"Agent","project":"Project","provider":"codex","kind":"agent","status":"Ready","detail":"","needs_attention":false,"pending_count":0,"running":true}"#
        var value = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(legacy.utf8)) as? [String: Any])
        for color in [nil, [144, 191, 255], [118, 218, 196]] as [[UInt8]?] {
            value["project_color"] = color
            let session = try JSONDecoder.companion.decode(SessionSummary.self, from: JSONSerialization.data(withJSONObject: value))
            XCTAssertEqual(session.projectColor, color)
            for mode in [SessionListMode.dashboard, .projects] {
                let organized = SessionOrganization(sessions: [session], mode: mode, search: "Project", filter: .waiting)
                XCTAssertEqual(organized.visible.first?.projectColor, color)
            }
        }
    }
}
