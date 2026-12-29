import Foundation
import Security
import SwiftUI

struct CompanionError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}
struct ConnectionSettings {
    var endpoint: String
    var token: String
    func validatedURL() throws -> URL {
        guard let url = URL(string: endpoint.trimmingCharacters(in: .whitespacesAndNewlines)),
              let host = url.host, !host.isEmpty, url.user == nil, url.password == nil,
              url.query == nil, url.fragment == nil, url.path == "/v1/companion" else {
            throw CompanionError(message: "Enter the full companion URL ending in /v1/companion.")
        }
        var permitted = url.scheme == "wss"
        #if DEBUG
        permitted = permitted || (url.scheme == "ws" && ["127.0.0.1", "localhost", "::1"].contains(host))
        #endif
        guard permitted else { throw CompanionError(message: "Use a secure wss:// connection to your computer.") }
        let identity = try PairingIdentity.parse(token)
        if host.lowercased().hasSuffix(".local") && identity.certificateSHA256 == nil {
            throw CompanionError(message:"For a nearby computer, use six-digit pairing to verify its identity.")
        }
        if identity.certificateSHA256 != nil && url.scheme != "wss" {
            throw CompanionError(message:"Local pairing requires an encrypted wss:// connection.")
        }
        return url
    }
}
enum PairingStore {
    static let service = "ai.forkyard.companion.pairing"
    static let account = "desktop"
    static var query: [String: Any] { [kSecClass as String:kSecClassGenericPassword, kSecAttrService as String:service, kSecAttrAccount as String:account] }
    static func load() -> String {
        var query = query; query[kSecReturnData as String] = true
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess, let data = result as? Data else { return "" }
        return String(data:data, encoding:.utf8) ?? ""
    }
    static func save(_ token: String) throws {
        let attributes: [String:Any] = [kSecValueData as String:Data(token.utf8), kSecAttrAccessible as String:kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(attributes) { _, new in new } as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw CompanionError(message: "Could not save the pairing token in Keychain (\(status)).") }
    }
    static func delete() { SecItemDelete(query as CFDictionary) }
}
@MainActor
final class CompanionConnection: ObservableObject {
    let badge = AppBadge()
    let push = PushNotifications()
    @Published private(set) var pushAvailable = false
    @Published private(set) var pushError: String?
    private var pushRegistration: [String: JSONValue]?
    private var pushRegistrationInFlight = false
    private var stoppingPush = false
    @Published var sessions: [SessionSummary] = []
    @Published var detail: SessionDetail?
    @Published var selectedSession: String?
    @Published var online = false
    @Published var busy = false
    @Published var error: String?
    @Published var status = "Connect your computer"
    @Published var configured = false
    private var settings: ConnectionSettings?
    private var socket: URLSessionWebSocketTask?
    private var receiveTask: Task<Void, Never>?
    private var generation = UUID()
    private var pending: [String: CheckedContinuation<JSONValue, Error>] = [:]
    private var timeouts: [String: Task<Void, Never>] = [:]
    private var retryAt = Date.distantPast
    private var retryDelay: Double = 1
    private var transport: URLSession?
    init() {
        #if DEBUG && targetEnvironment(simulator)
        if ScreenshotWorkspace.enabled {
            sessions = ScreenshotWorkspace.sessions
            configured = true
            online = true
            status = "Connected"
            return
        }
        #endif
        let saved = ConnectionSettings(endpoint: UserDefaults.standard.string(forKey: "endpoint") ?? "", token: PairingStore.load())
        if (try? saved.validatedURL()) != nil { settings = saved; configured = true; status = "Connecting…" }
    }
    func pair(_ settings: ConnectionSettings) async throws {
        _ = try settings.validatedURL()
        if push.isEnabled { try await setPushEnabled(false) }
        try PairingStore.save(settings.token)
        UserDefaults.standard.set(settings.endpoint, forKey:"endpoint")
        disconnect()
        self.settings = settings; configured = true; sessions = []; detail = nil; selectedSession = nil
        badge.reset()
        retryAt = .distantPast; retryDelay = 1; error = nil; status = "Connecting…"
    }
    func forget() async throws {
        if push.isEnabled { try await setPushEnabled(false) }
        disconnect(); PairingStore.delete(); UserDefaults.standard.removeObject(forKey:"endpoint")
        settings = nil; configured = false; sessions = []; detail = nil; selectedSession = nil; error = nil; status = "Connect your computer"
        badge.reset()
    }
    func disconnect() {
        generation = UUID(); receiveTask?.cancel(); receiveTask = nil
        pushRegistration = nil; push.disconnected()
        socket?.cancel(with:.goingAway, reason:nil); socket = nil; online = false
        transport?.invalidateAndCancel(); transport = nil
        let waiting = pending; pending.removeAll()
        for task in timeouts.values { task.cancel() }; timeouts.removeAll()
        for continuation in waiting.values { continuation.resume(throwing: CompanionError(message:"Connection closed. Refresh before retrying an action.")) }
    }
    func tick() async {
        #if DEBUG && targetEnvironment(simulator)
        if ScreenshotWorkspace.enabled {
            detail = ScreenshotWorkspace.detail(for: selectedSession)
            return
        }
        #endif
        guard configured, Date() >= retryAt else { return }
        let current = generation
        let wasOnline = online
        do {
            if socket == nil { try open() }
            try await refresh()
            guard current == generation, !Task.isCancelled else { return }
            online = true; status = "Connected"; retryDelay = 1
            if !wasOnline { error = nil }
        } catch {
            guard current == generation, !Task.isCancelled else { return }
            connectionFailed(error)
        }
    }
    private func connectionFailed(_ error: Error) {
        disconnect(); status = "Reconnecting…"; self.error = error.localizedDescription
        retryAt = Date().addingTimeInterval(retryDelay); retryDelay = min(30, retryDelay * 2)
    }
    private func open() throws {
        guard let settings else { return }
        let url = try settings.validatedURL()
        let identity = try PairingIdentity.parse(settings.token)
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false; config.urlCache = nil; config.timeoutIntervalForRequest = 15
        let transport = URLSession(configuration:config,delegate:CompanionTransportDelegate(identity:identity,host:url.host!),delegateQueue:nil)
        self.transport = transport
        var request = URLRequest(url:url)
        request.setValue("Bearer \(identity.token)", forHTTPHeaderField:"Authorization")
        let ws = transport.webSocketTask(with:request); ws.maximumMessageSize = 16 * 1024 * 1024
        socket = ws; ws.resume()
        let current = generation
        receiveTask = Task { [weak self] in
            do {
                while !Task.isCancelled {
                    let message = try await ws.receive()
                    guard let self, self.generation == current else { return }
                    let data: Data
                    switch message {
                    case .string(let text): data = Data(text.utf8)
                    case .data(let bytes): data = bytes
                    @unknown default: throw CompanionError(message:"Unsupported response")
                    }
                    let value = try JSONDecoder().decode(JSONValue.self, from:data)
                    guard let id = value["id"].string?.lowercased(), let continuation = self.pending.removeValue(forKey:id) else { continue }
                    self.timeouts.removeValue(forKey:id)?.cancel()
                    if let error = value["error"].string { continuation.resume(throwing:CompanionError(message:error)) }
                    else { continuation.resume(returning:value["result"]) }
                }
            } catch {
                guard let self, self.generation == current else { return }
                self.connectionFailed(error)
            }
        }
    }
    private func rpc(_ method: String, _ params: [String:JSONValue]) async throws -> JSONValue {
        guard let socket else { throw CompanionError(message:"Your computer is disconnected.") }
        let id = UUID().uuidString.lowercased()
        let value = JSONValue.object(["id":.string(id), "method":.string(method), "params":.object(params)])
        let data = try JSONEncoder().encode(value)
        return try await withCheckedThrowingContinuation { continuation in
            pending[id] = continuation
            timeouts[id] = Task { [weak self] in
                do { try await Task.sleep(for:.seconds(15)) } catch { return }
                self?.fail(id, CompanionError(message:"Desktop did not respond. Refresh before retrying an action."))
            }
            Task { [weak self] in
                do { try await socket.send(.string(String(decoding: data, as: UTF8.self))) }
                catch { self?.fail(id, error) }
            }
        }
    }
    private func fail(_ id: String, _ error: Error) {
        timeouts.removeValue(forKey:id)?.cancel()
        pending.removeValue(forKey:id)?.resume(throwing:error)
    }
    func refresh() async throws {
        let requested = selectedSession
        let current = generation
        let value = try await rpc("snapshot", requested.map { ["session_id":.string($0)] } ?? [:])
        guard current == generation else { throw CancellationError() }
        let snapshot = try JSONDecoder.companion.decode(Snapshot.self, from:JSONEncoder().encode(value))
        guard snapshot.protocolVersion == 1 else { throw CompanionError(message:"Update Forkyard on this device to connect to this desktop.") }
        pushAvailable = snapshot.pushAvailable
        pushError = snapshot.pushError
        if let environment = snapshot.pushEnvironment, environment != push.environment {
            pushAvailable = false
            pushError = "This iPhone build and your computer need the same push notification environment."
        }
        sessions = snapshot.sessions
        badge.update(sessions: snapshot.sessions)
        if let selectedSession, !sessions.contains(where: { $0.id == selectedSession }) { self.selectedSession = nil }
        if requested == selectedSession { detail = snapshot.detail }
        await synchronizePush()
    }
    func setPushEnabled(_ enabled: Bool) async throws {
        guard online else { throw CompanionError(message: "Reconnect to your computer to change push notifications.") }
        if enabled {
            guard !stoppingPush else { throw CompanionError(message: "Notification settings are already updating.") }
            guard pushAvailable else { throw CompanionError(message: "Finish push setup on your computer first.") }
            try await push.enable()
            await badge.refreshPermission()
            await synchronizePush()
        } else {
            guard !stoppingPush else { throw CompanionError(message: "Notification settings are already updating.") }
            stoppingPush = true
            defer { stoppingPush = false }
            // Finish an older registration before sending unsubscribe, and block
            // fresh snapshots from registering again during this change.
            while pushRegistrationInFlight { try await Task.sleep(for: .milliseconds(20)) }
            // Do not show an off switch until the sender acknowledges it. This
            // also makes forgetting/replacing a computer revoke its subscription.
            let current = generation
            _ = try await rpc("unregister_push", ["installation_id": .string(push.installationID)])
            guard current == generation else { throw CancellationError() }
            push.disable()
            pushRegistration = nil
        }
    }

    private func synchronizePush() async {
        guard pushAvailable, !stoppingPush, !pushRegistrationInFlight,
              let registration = push.registration(badge: badge.isEnabled && badge.permission == .enabled),
              registration != pushRegistration else { return }
        pushRegistrationInFlight = true
        let current = generation
        defer { pushRegistrationInFlight = false }
        do {
            _ = try await rpc("register_push", registration)
            guard current == generation else { return }
            pushRegistration = registration
            push.registered()
        } catch {
            guard current == generation else { return }
            push.error = "Could not register notifications with your computer. Forkyard will retry when connected."
        }
    }

    func testPush() async throws {
        guard online, push.isEnabled, push.registeredWithDesktop else {
            throw CompanionError(message: "Wait for this iPhone to finish registering with your computer.")
        }
        _ = try await rpc("test_push", ["installation_id": .string(push.installationID)])
    }

    func perform(_ method: String, session: String, params: [String:JSONValue]) async -> Bool {
        do {
            _ = try await performResult(method,session:session,params:params)
            return true
        } catch { self.error = error.localizedDescription; return false }
    }

    func renameSession(_ session: String, title: String) async throws {
        let result: JSONValue
        do {
            result = try await performResult("rename_session", session: session, params: ["title": .string(title)])
        } catch {
            if error.localizedDescription == "Unsupported companion method" {
                throw CompanionError(message: "Update and reopen Forkyard on your computer to rename sessions from your iPhone.")
            }
            throw error
        }
        if let title = result["title"].string, let index = sessions.firstIndex(where: { $0.id == session }) {
            sessions[index].title = title
        }
    }

    func setSessionPaused(_ session: String, paused: Bool) async {
        do {
            let result = try await performResult("set_session_paused", session: session, params: ["paused": .bool(paused)])
            let updated = try JSONDecoder.companion.decode(SessionSummary.self, from: JSONEncoder().encode(result["session"]))
            if updated.id == session, let index = sessions.firstIndex(where: { $0.id == session }) {
                sessions[index] = updated
                badge.update(sessions: sessions)
            }
        } catch {
            self.error = error.localizedDescription == "Unsupported companion method"
                ? "Update and reopen Forkyard on your computer to pause sessions from your iPhone."
                : error.localizedDescription
        }
    }

    func sendMessage(_ message: MessageSubmission, session: String) async throws -> String {
        let result = try await performResult("send_message",session:session,params:[
            "message_id":.string(message.id.uuidString.lowercased()), "text":.string(message.text)
        ])
        return result["status"].string ?? "sent"
    }

    private func performResult(_ method: String, session: String, params: [String:JSONValue]) async throws -> JSONValue {
        guard online else { throw CompanionError(message:"Your computer is disconnected. Reconnect, then retry.") }
        guard !busy else { throw CompanionError(message:"Another action is being sent. Try again in a moment.") }
        busy = true; defer { busy = false }
        let result = try await rpc(method, params.merging(["session_id":.string(session)]) { _,new in new })
        error = nil
        // Return the authoritative acknowledgement immediately. A slow refresh
        // must not keep the composer locked or make an accepted send look failed.
        let current = generation
        Task { [weak self] in
            guard let self, current == self.generation else { return }
            do { try await self.refresh() }
            catch {
                if current == self.generation { self.error = "Action accepted. Waiting for the latest state." }
            }
        }
        return result
    }
}
