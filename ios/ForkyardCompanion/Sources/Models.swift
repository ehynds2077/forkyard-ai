import Foundation

// Keep arbitrary approval scope data intact so the user can inspect it before
// granting access. The server builds and validates the actual provider reply.
enum JSONValue: Codable, Equatable {
    case object([String: JSONValue]), array([JSONValue]), string(String), number(Double), bool(Bool), null
    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() { self = .null }
        else if let v = try? container.decode(Bool.self) { self = .bool(v) }
        else if let v = try? container.decode(String.self) { self = .string(v) }
        else if let v = try? container.decode(Double.self) { self = .number(v) }
        else if let v = try? container.decode([String: JSONValue].self) { self = .object(v) }
        else { self = .array(try container.decode([JSONValue].self)) }
    }
    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .object(let v): try container.encode(v)
        case .array(let v): try container.encode(v)
        case .string(let v): try container.encode(v)
        case .number(let v): try container.encode(v)
        case .bool(let v): try container.encode(v)
        case .null: try container.encodeNil()
        }
    }
    subscript(key: String) -> JSONValue {
        if case .object(let value) = self { return value[key] ?? .null }
        return .null
    }
    var string: String? { if case .string(let v) = self { return v }; return nil }
    var bool: Bool? { if case .bool(let v) = self { return v }; return nil }
    var array: [JSONValue] { if case .array(let v) = self { return v }; return [] }
    var pretty: String {
        let encoder = JSONEncoder(); encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return (try? encoder.encode(self)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
    }
}
struct Snapshot: Decodable {
    let protocolVersion: Int
    let sessions: [SessionSummary]
    let detail: SessionDetail?
    let pushAvailable: Bool
    let pushEnvironment: String?
    let pushError: String?
}
struct SessionSummary: Decodable, Identifiable {
    let id: String
    var title: String
    let project: String
    let provider: String
    let kind: String
    let status: String
    let detail: String
    let needsAttention: Bool
    let pendingCount: Int
    let running: Bool
    // Optional so older desktop snapshots still decode during an update.
    var paused: Bool? = nil
    var canPause: Bool? = nil
    var projectInactive: Bool? = nil
    var projectColor: [UInt8]? = nil
    var working: Bool? = nil
    var seen: Bool? = nil
    var isPaused: Bool { paused ?? (status == "Paused") }
    var providerName: String {
        switch provider {
        case "claude": return "Claude Code"
        case "opencode", "open_code": return "OpenCode"
        default: return provider.capitalized
        }
    }
}
struct SessionDetail: Decodable, Identifiable {
    let id: String
    let messages: [ChatMessage]
    let requests: [AgentRequest]
    let questions: [SavedQuestion]
    let agentTerminal: TerminalSnapshot?
    let shellTerminal: TerminalSnapshot?
    let historyLoading: Bool
    let queuedMessages: [QueuedMessage]?
    var activity: SessionActivity? = nil
}
struct SessionActivity: Decodable {
    let summary: String
    let detail: String
    let message: String?
    let steps: [SessionActivityStep]
}
struct SessionActivityStep: Decodable, Identifiable {
    let id: String
    let title: String
    let detail: String
    let output: String
    let status: String
}
struct QueuedMessage: Decodable, Identifiable {
    let id: String
    let text: String
    let status: String
    var uncertain: Bool { status == "uncertain" }
    var sending: Bool { status == "sending" }
}
struct ChatMessage: Decodable, Identifiable {
    let id: String
    let role: String
    let text: String
}
struct SavedQuestion: Decodable, Identifiable {
    let id: String
    let text: String
    var options: [String]? = nil
}
struct TerminalSnapshot: Decodable {
    let text: String
    let running: Bool
    let title: String
}
struct AgentRequest: Decodable, Identifiable {
    let key: String
    let method: String
    let params: JSONValue
    let responding: Bool
    var id: String { key }
    var isQuestion: Bool { method == "item/tool/requestUserInput" }
    var isApproval: Bool {
        ["item/commandExecution/requestApproval", "item/fileChange/requestApproval", "item/permissions/requestApproval"].contains(method)
    }
    var title: String {
        switch method {
        case "item/tool/requestUserInput": return "Question for you"
        case "item/commandExecution/requestApproval": return "Allow this command?"
        case "item/fileChange/requestApproval": return "Allow these file changes?"
        case "item/permissions/requestApproval": return "Allow additional access?"
        default: return "Needs attention in the terminal"
        }
    }
    func allows(_ decision: String) -> Bool {
        if case .array(let choices) = params["availableDecisions"] { return choices.contains(.string(decision)) }
        return true
    }
}
extension JSONDecoder {
    static var companion: JSONDecoder {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase; return decoder
    }
}
