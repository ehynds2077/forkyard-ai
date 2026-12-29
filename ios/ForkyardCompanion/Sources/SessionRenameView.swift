import SwiftUI

@MainActor
final class SessionNameEditor: ObservableObject {
    let originalTitle: String
    @Published var title: String
    @Published private(set) var saving = false
    @Published private(set) var error: String?

    init(title: String) { originalTitle = title; self.title = title }

    var normalizedTitle: String { title.trimmingCharacters(in: .whitespacesAndNewlines) }
    var validationMessage: String? {
        if normalizedTitle.isEmpty { return "Give the session a name." }
        if normalizedTitle.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }) {
            return "Use a single line for the session name."
        }
        return nil
    }
    var canSave: Bool { !saving && validationMessage == nil && normalizedTitle != originalTitle }

    func save(using rename: (String) async throws -> Void) async -> Bool {
        guard canSave else { return false }
        let name = normalizedTitle
        saving = true; error = nil
        defer { saving = false }
        do {
            try await rename(name)
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }
}

struct SessionRenameView: View {
    let session: SessionSummary
    @EnvironmentObject private var connection: CompanionConnection
    @Environment(\.dismiss) private var dismiss
    @StateObject private var editor: SessionNameEditor
    @FocusState private var focused: Bool

    init(session: SessionSummary) {
        self.session = session
        _editor = StateObject(wrappedValue: SessionNameEditor(title: session.title))
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Session name", text: $editor.title)
                        .accessibilityIdentifier("session-name")
                        .focused($focused).submitLabel(.done)
                        .disabled(editor.saving)
                        .onSubmit { save() }
                } header: {
                    Text("Session name")
                } footer: {
                    Text(editor.validationMessage ?? "This name also appears in Forkyard on your computer.")
                }
                if editor.saving { ProgressView("Saving name…") }
                if let error = editor.error {
                    Label(error, systemImage: "exclamationmark.circle").foregroundStyle(.red)
                }
                if !connection.online {
                    Label("Reconnect to your computer to save the new name.", systemImage: "wifi.slash")
                        .foregroundStyle(.secondary)
                }
            }
            .yardList()
            .navigationTitle("Rename session").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(editor.saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save)
                        .accessibilityIdentifier("save-session-name")
                        .disabled(!connection.online || connection.busy || !editor.canSave)
                }
            }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(editor.saving)
        .task { focused = true }
    }

    private func save() {
        guard connection.online, !connection.busy, editor.canSave else { return }
        Task {
            if await editor.save(using: { try await connection.renameSession(session.id, title: $0) }) {
                dismiss()
            }
        }
    }
}
