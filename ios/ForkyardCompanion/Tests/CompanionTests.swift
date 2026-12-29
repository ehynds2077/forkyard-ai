import XCTest
import CryptoKit
@testable import ForkyardCompanion

final class CompanionTests: XCTestCase {
    func testSixDigitPairingValidatesCodeAndNeverUsesCleartextOrURLCredentials() throws {
        XCTAssertTrue(SixDigitPairing.isValidCode("012345"))
        for code in ["", "12345", "1234567", "12345a", "１２３４５６", " 12345"] {
            XCTAssertFalse(SixDigitPairing.isValidCode(code))
        }
        XCTAssertEqual(try SixDigitPairing.pairingURL("wss://host.local:47322/v1/companion").absoluteString,"wss://host.local:47322/v1/pair")
        for endpoint in ["ws://127.0.0.1/v1/companion", "https://host/v1/companion", "wss://user:secret@host/v1/companion", "wss://host/v1/companion?code=123456", "wss://host/v1/companion#secret", "wss://host/wrong"] {
            XCTAssertThrowsError(try SixDigitPairing.pairingURL(endpoint))
        }
    }
    func testLiveSixDigitPairingAndPinnedReconnect() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let endpoint = environment["FORKYARD_TEST_SHORT_ENDPOINT"], let code = environment["FORKYARD_TEST_SHORT_CODE"] else {
            throw XCTSkip("Run the Rust live_pairing_fixture and provide its temporary endpoint/code")
        }
        let wrong = String(format:"%06d",(Int(code)! + 1) % 1_000_000)
        do {
            _ = try await SixDigitPairing.pair(endpoint:endpoint,code:wrong)
            XCTFail("Wrong code must not release credentials")
        } catch { XCTAssertTrue(error.localizedDescription.contains("Pairing failed"),error.localizedDescription) }
        let settings = try await SixDigitPairing.pair(endpoint:endpoint,code:code)
        let identity = try PairingIdentity.parse(settings.token)
        XCTAssertNotNil(identity.certificateSHA256)
        XCTAssertEqual(identity.token.count,64)
        let snapshot = try await liveSnapshot(url:settings.validatedURL(),identity:identity)
        XCTAssertEqual(snapshot.protocolVersion,1)
        let wrongPin = PairingIdentity(token:identity.token,certificateSHA256:String(repeating:"0",count:64))
        do {
            _ = try await liveSnapshot(url:settings.validatedURL(),identity:wrongPin)
            XCTFail("Reconnect must reject a substituted certificate")
        } catch { }
        do {
            _ = try await SixDigitPairing.pair(endpoint:endpoint,code:code)
            XCTFail("Consumed code must not pair a second device")
        } catch { XCTAssertTrue(error.localizedDescription.contains("unavailable"),error.localizedDescription) }
    }
    // Optional integration check against a running desktop. Supply these through
    // a private .xctestrun configuration, never a committed scheme or fixture.
    func testLiveTLSConnectionRequiresThePairedCertificate() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let endpoint = environment["FORKYARD_TEST_ENDPOINT"],
              let code = environment["FORKYARD_TEST_PAIRING_CODE"] else {
            throw XCTSkip("Set FORKYARD_TEST_ENDPOINT and FORKYARD_TEST_PAIRING_CODE for the live TLS check")
        }
        let url = try ConnectionSettings(endpoint:endpoint,token:code).validatedURL()
        let identity = try PairingIdentity.parse(code)
        XCTAssertNotNil(identity.certificateSHA256)
        let wrong = PairingIdentity(token:identity.token,certificateSHA256:String(repeating:"0",count:64))
        do {
            _ = try await liveSnapshot(url:url,identity:wrong)
            XCTFail("A mismatched desktop certificate must be rejected")
        } catch { /* Expected: reject before the authenticated request. */ }
        let snapshot = try await liveSnapshot(url:url,identity:identity)
        XCTAssertEqual(snapshot.protocolVersion,1)
    }
    private func liveSnapshot(url: URL, identity: PairingIdentity) async throws -> Snapshot {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 12
        configuration.timeoutIntervalForResource = 12
        let transport = URLSession(configuration:configuration,
                                   delegate:CompanionTransportDelegate(identity:identity,host:url.host!),delegateQueue:nil)
        defer { transport.invalidateAndCancel() }
        var request = URLRequest(url:url)
        request.setValue("Bearer \(identity.token)",forHTTPHeaderField:"Authorization")
        let socket = transport.webSocketTask(with:request)
        socket.resume()
        defer { socket.cancel(with:.normalClosure,reason:nil) }
        // On iOS 17 a send queued before a rejected TLS challenge can stay
        // suspended after URLSession has already completed the socket.
        let deadline = ContinuousClock.now + .seconds(12)
        while socket.response == nil && socket.state == .running {
            guard ContinuousClock.now < deadline else {
                XCTFail("WebSocket handshake timed out")
                throw URLError(.timedOut)
            }
            try await Task.sleep(for: .milliseconds(20))
        }
        if let error = socket.error { throw error }
        XCTAssertEqual(socket.state, .running)
        let id = UUID().uuidString.lowercased()
        try await socket.send(.string("{\"id\":\"\(id)\",\"method\":\"snapshot\",\"params\":{}}"))
        guard case .string(let text) = try await socket.receive() else { throw CompanionError(message:"Expected a JSON text frame") }
        struct Reply: Decodable { let id: String; let result: Snapshot }
        let reply = try JSONDecoder.companion.decode(Reply.self,from:Data(text.utf8))
        XCTAssertEqual(reply.id,id)
        return reply.result
    }
    func testDiscoveryRequiresLocalTLSMetadataAndNeverAcceptsAnAdvertisedURL() {
        let txt = ["v":Data("1".utf8),"tls":Data("1".utf8),"url":Data("ws://evil.example/steal".utf8)]
        let host = DiscoveredHost.resolved(name:"My Mac",domain:"local.",hostname:"forkyard-test.local.",port:47322,txt:txt)
        XCTAssertEqual(host?.endpoint,"wss://forkyard-test.local:47322/v1/companion")
        for hostname in ["evil.example", "x.local/steal", "x.local@evil.example", "-x.local", "x..local"] {
            XCTAssertNil(DiscoveredHost.resolved(name:"Host",domain:"local.",hostname:hostname,port:47322,txt:txt))
        }
        XCTAssertNil(DiscoveredHost.resolved(name:"Host",domain:"local.",hostname:"x.local",port:0,txt:txt))
        XCTAssertNil(DiscoveredHost.resolved(name:"Host",domain:"local.",hostname:"x.local",port:47322,txt:["v":Data("1".utf8)]))
    }
    func testPairingCodePinsExactCertificateAndLocalHostsRequireIt() throws {
        let token = String(repeating:"a",count:64)
        // Standard SHA-256 test vector for "abc".
        let pin = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        let code = "forkyard1:\(token):\(pin)"
        let identity = try PairingIdentity.parse(code)
        XCTAssertEqual(identity.token,token)
        XCTAssertTrue(identity.matches(certificate:Data("abc".utf8)))
        XCTAssertFalse(identity.matches(certificate:Data("different host".utf8)))
        XCTAssertFalse(try PairingIdentity.parse(token).matches(certificate:Data("abc".utf8)))
        XCTAssertThrowsError(try PairingIdentity.parse("forkyard1:\(token):invalid"))
        XCTAssertThrowsError(try ConnectionSettings(endpoint:"wss://host.local:47322/v1/companion",token:token).validatedURL())
        XCTAssertNoThrow(try ConnectionSettings(endpoint:"wss://host.local:47322/v1/companion",token:code).validatedURL())
        XCTAssertThrowsError(try ConnectionSettings(endpoint:"ws://127.0.0.1:47322/v1/companion",token:code).validatedURL())
    }
    func testPairingRejectsCredentialLeaksAndInsecureHosts() throws {
        let token = String(repeating:"a",count:64)
        for endpoint in ["http://computer/v1/companion", "ws://192.168.1.4/v1/companion", "wss://user:password@computer/v1/companion", "wss://computer/v1/companion?token=secret", "wss://computer/v1/companion#token", "wss://computer/wrong-path"] {
            XCTAssertThrowsError(try ConnectionSettings(endpoint:endpoint,token:token).validatedURL(),endpoint)
        }
        XCTAssertEqual(try ConnectionSettings(endpoint:"wss://computer.tailnet.ts.net:8443/v1/companion",token:token).validatedURL().port,8443)
        XCTAssertThrowsError(try ConnectionSettings(endpoint:"wss://computer/v1/companion",token:"short").validatedURL())
    }
    func testSnapshotDecodesWireNamesAndPreservesPermissionScope() throws {
        let wire = #"""
        {"protocol_version":1,"push_available":false,"sessions":[{"id":"session","title":"Build iOS","project":"Forkyard","provider":"codex","kind":"agent","status":"Question for you","detail":"Choose a direction","needs_attention":true,"pending_count":1,"running":true}],"detail":{"id":"session","messages":[{"id":"m","role":"assistant","text":"Ready"}],"requests":[{"key":"opaque-generation-key","method":"item/permissions/requestApproval","params":{"permissions":{"file_system":{"write":["/tmp/project"]}},"threadId":"thread"},"responding":false}],"questions":[],"history_loading":false,"agent_terminal":{"text":"hello","running":true,"title":"zsh"},"shell_terminal":null}}
        """#
        let snapshot = try JSONDecoder.companion.decode(Snapshot.self,from:Data(wire.utf8))
        XCTAssertEqual(snapshot.protocolVersion,1)
        XCTAssertTrue(snapshot.sessions[0].needsAttention)
        XCTAssertEqual(snapshot.detail?.agentTerminal?.text,"hello")
        let request = try XCTUnwrap(snapshot.detail?.requests.first)
        XCTAssertEqual(request.params["permissions"]["file_system"]["write"].array,[.string("/tmp/project")])
        XCTAssertEqual(request.params["threadId"].string,"thread")
    }
    func testApprovalChoicesAreNeverExpanded() throws {
        let request = AgentRequest(key:"key",method:"item/commandExecution/requestApproval",params:.object(["availableDecisions":.array([.string("decline")])]),responding:false)
        XCTAssertFalse(request.allows("accept"))
        XCTAssertTrue(request.allows("decline"))
        XCTAssertTrue(request.isApproval)
    }
    func testQuestionResponseKeepsProviderQuestionIDs() throws {
        let answer = JSONValue.object(["answers":.object(["preferred_language":.object(["answers":.array([.string("SwiftUI")])])])])
        let decoded = try JSONDecoder().decode(JSONValue.self,from:JSONEncoder().encode(answer))
        XCTAssertEqual(decoded["answers"]["preferred_language"]["answers"].array,[.string("SwiftUI")])
    }
}
