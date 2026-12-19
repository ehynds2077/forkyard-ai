import Foundation
import SwiftUI

struct MessageSubmission: Equatable {
    let id: UUID
    let text: String
}

/// Clears and locks the submitted draft synchronously, before a Task can yield.
/// A later acknowledgement never clears text the user has started typing next.
@MainActor
final class MessageComposer: ObservableObject {
    @Published private(set) var editorID = UUID()
    @Published var draft = "" {
        didSet { if !draft.isEmpty { confirmation = nil } }
    }
    @Published private(set) var sending: MessageSubmission?
    @Published private(set) var failed: MessageSubmission?
    @Published private(set) var failure: String?
    @Published private(set) var confirmation: String?

    var canSend: Bool {
        sending == nil && failed == nil && !draft.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty
    }

    // Dictation/autocorrection can deliver text after Send has cleared the
    // draft. Bind each native editor to one draft so old callbacks cannot
    // restore submitted text or overwrite the next message.
    var editorBinding: Binding<String> {
        let id = editorID
        return Binding(
            get: { self.editorID == id ? self.draft : "" },
            set: { text in
                guard self.editorID == id else { return }
                self.draft = text
            }
        )
    }

    @discardableResult
    func send(using operation: @escaping (MessageSubmission) async throws -> String) -> Task<Void, Never>? {
        guard canSend else { return nil }
        let message = MessageSubmission(id:UUID(),text:draft.trimmingCharacters(in:.whitespacesAndNewlines))
        editorID = UUID()
        draft = ""
        return submit(message, using:operation)
    }

    @discardableResult
    func retry(using operation: @escaping (MessageSubmission) async throws -> String) -> Task<Void, Never>? {
        guard sending == nil, let failed else { return nil }
        return submit(failed, using:operation)
    }

    func dismissFailure() { failed = nil; failure = nil }

    private func submit(_ message: MessageSubmission, using operation: @escaping (MessageSubmission) async throws -> String) -> Task<Void, Never> {
        sending = message; failed = nil; failure = nil; confirmation = nil
        return Task {
            defer { sending = nil }
            do {
                let status = try await operation(message)
                switch status {
                case "queued": confirmation = "Queued on your computer"
                case "uncertain": confirmation = "Check message delivery in the queue below"
                case "cancelled": confirmation = "Message was removed from the queue"
                default: confirmation = "Message sent"
                }
            } catch {
                failed = message
                failure = error.localizedDescription
            }
        }
    }
}

struct MessageComposerInput: View {
    @ObservedObject var composer: MessageComposer
    let enabled: Bool
    let submit: (MessageSubmission) async throws -> String

    var body: some View {
        HStack(alignment: .bottom) {
            TextField("Message this agent", text: composer.editorBinding, axis: .vertical)
                .lineLimit(1...6).padding(10)
                .background(Color(.tertiarySystemFill), in: RoundedRectangle(cornerRadius: 12))
                .accessibilityIdentifier("message-draft")
                // Recreate the native input too: clearing the model alone does
                // not clear a text view while dictation owns its marked text.
                .id(composer.editorID)
            Button(action: send) {
                Image(systemName: "arrow.up.circle.fill").font(.largeTitle)
            }
            .accessibilityLabel("Send message")
            .accessibilityIdentifier("send-message")
            .disabled(!enabled || !composer.canSend)
        }.padding().background(.bar)
    }

    func send() {
        guard enabled, composer.canSend else { return }
        // Finish the active keyboard/dictation session before taking the draft.
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        composer.send(using: submit)
    }
}
