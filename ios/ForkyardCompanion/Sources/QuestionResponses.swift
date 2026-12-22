import Foundation
import Combine

struct InputQuestion: Identifiable {
    let id: String
    let header: String
    let text: String
    let options: [Option]
    let isSecret: Bool

    struct Option {
        let label: String
        let description: String
    }

    init?(_ value: JSONValue) {
        guard let id = value["id"].string, !id.isEmpty,
              let text = value["question"].string else { return nil }
        self.id = id
        self.text = text
        header = value["header"].string ?? "Question"
        isSecret = value["isSecret"].bool ?? false
        options = value["options"].array.compactMap {
            guard let label = $0["label"].string else { return nil }
            return Option(label: label, description: $0["description"].string ?? "")
        }
    }
}

extension AgentRequest {
    var responseKey: String { "native:" + key }
    var inputQuestions: [InputQuestion] { params["questions"].array.compactMap(InputQuestion.init) }
    func answerPayload(_ drafts: [String: String]) -> JSONValue? {
        let questions = inputQuestions
        guard isQuestion, !questions.isEmpty, questions.count == params["questions"].array.count,
              Set(questions.map(\.id)).count == questions.count else { return nil }
        var answers: [String: JSONValue] = [:]
        for question in questions {
            guard let answer = drafts[question.id], !answer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
            answers[question.id] = .object(["answers": .array([.string(answer)])])
        }
        return .object(answers)
    }
}

extension SavedQuestion {
    var responseKey: String { "saved:" + id }
}

extension SessionDetail {
    var pendingCount: Int { questions.count + requests.count }
    var responseKeys: [String] { questions.map(\.responseKey) + requests.map(\.responseKey) }
    var questionPreview: String {
        requests.first(where: \.isQuestion)?.inputQuestions.first?.text
            ?? questions.first?.text ?? requests.first?.title ?? "Your agent needs input."
    }
}

// Owned by the session so switching Chat / Questions / Terminal preserves drafts.
// Native keys include the desktop connection generation and complete request identity.
@MainActor
final class QuestionResponses: ObservableObject {
    @Published var drafts: [String: [String: String]] = [:]
    @Published private(set) var sending: Set<String> = []
    @Published private(set) var sent: Set<String> = []
    @Published private(set) var dismissed: Set<String> = []

    func reconcile(keys: Set<String>) {
        drafts = drafts.filter { keys.contains($0.key) }
        sent.formIntersection(keys)
        dismissed.formIntersection(keys)
    }

    func submit(key: String, dismiss: Bool = false, operation: () async -> Bool) async {
        guard !sending.contains(key), !sent.contains(key), !dismissed.contains(key) else { return }
        sending.insert(key)
        defer { sending.remove(key) }
        if await operation() {
            if dismiss { dismissed.insert(key) } else { sent.insert(key) }
            drafts.removeValue(forKey: key)
        }
    }
}
