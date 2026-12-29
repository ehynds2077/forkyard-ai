import SwiftUI

struct QuestionInbox: View {
    let sessions: [SessionSummary]
    let online: Bool
    private var organization: SessionOrganization { SessionOrganization(sessions: sessions, mode: .questions) }

    var body: some View {
        List {
            if !online {
                Label("Computer disconnected. Reconnect to see the latest questions and send answers.", systemImage: "wifi.slash")
                    .font(.subheadline).foregroundStyle(.secondary)
            }
            if organization.visible.isEmpty {
                ContentUnavailableView(online ? "No pending questions" : "Waiting for your computer",
                                       systemImage: online ? "checkmark.bubble" : "questionmark.bubble",
                                       description: Text("Questions and approval requests from your agents appear here."))
                    .listRowBackground(Color.clear)
            }
            ForEach(organization.projectSections) { section in
                Section {
                    ForEach(section.sessions) { session in
                        NavigationLink(value: session.id) {
                            HStack(alignment: .top, spacing: 12) {
                                Image(systemName: "questionmark.bubble.fill").foregroundStyle(Yard.accent)
                                VStack(alignment: .leading, spacing: 5) {
                                    Text(session.title).font(.headline)
                                    Text(session.isPaused ? "Paused · \(session.providerName)" : session.providerName)
                                        .font(.caption).foregroundStyle(.secondary)
                                    Text(session.detail).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
                                }
                                Spacer()
                                Text("\(session.pendingCount)").font(.subheadline.weight(.semibold))
                                    .padding(.horizontal, 9).padding(.vertical, 4)
                                    .foregroundStyle(Yard.ink).background(Yard.yellow, in: Capsule())
                                    .accessibilityLabel("\(session.pendingCount) pending requests")
                            }.padding(.vertical, 6)
                        }.listRowBackground(Yard.surface)
                    }
                } header: {
                    ProjectBadge(name: section.name, rgb: section.sessions.first?.projectColor)
                }
            }
        }.yardList()
    }
}

struct SessionQuestionsView: View {
    let session: String
    let detail: SessionDetail
    @ObservedObject var responses: QuestionResponses
    @EnvironmentObject private var connection: CompanionConnection

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                if !connection.online {
                    Label("Reconnect to your computer to send answers. Your draft stays here.", systemImage: "wifi.slash")
                        .font(.subheadline).foregroundStyle(.secondary)
                }
                if detail.pendingCount == 0 {
                    ContentUnavailableView("You're all caught up", systemImage: "checkmark.bubble",
                                           description: Text("Questions and approval requests will appear here."))
                }
                ForEach(detail.requests.filter(\.isQuestion)) { request in
                    NativeQuestionCard(session: session, request: request, responses: responses)
                }
                ForEach(detail.questions) { question in
                    SavedQuestionCard(session: session, question: question, responses: responses)
                }
                if detail.requests.contains(where: { !$0.isQuestion }) {
                    Text("Approvals").font(.title3.weight(.semibold)).padding(.top, 8)
                    ForEach(detail.requests.filter { !$0.isQuestion }) { request in
                        ApprovalCard(session: session, request: request, responses: responses)
                    }
                }
            }.padding()
        }.background(Yard.canvas)
    }
}

private struct NativeQuestionCard: View {
    let session: String
    let request: AgentRequest
    @ObservedObject var responses: QuestionResponses
    @EnvironmentObject private var connection: CompanionConnection
    private var answers: [String: String] { responses.drafts[request.responseKey] ?? [:] }
    private var answeredCount: Int {
        request.inputQuestions.filter { !(answers[$0.id] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }.count
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            QuestionHeading(session: session)
            if request.inputQuestions.count > 1 {
                Text("\(answeredCount) of \(request.inputQuestions.count) answered").font(.caption).foregroundStyle(.secondary)
            }
            if responses.sent.contains(request.responseKey) {
                Label("Answer sent", systemImage: "checkmark.circle.fill").foregroundStyle(Yard.live)
            } else {
                ForEach(request.inputQuestions) { question in
                    QuestionField(question: question, answer: Binding(
                        get: { answers[question.id] ?? "" },
                        set: { responses.drafts[request.responseKey, default: [:]][question.id] = $0 }
                    ))
                }
                if request.inputQuestions.isEmpty {
                    Text("This question couldn't be displayed. Open Terminal to respond.").foregroundStyle(.secondary)
                }
                if request.responding || responses.sending.contains(request.responseKey) { ProgressView("Sending answers…") }
                Button(request.inputQuestions.count > 1 ? "Send answers" : "Send answer") {
                    guard let payload = request.answerPayload(answers) else { return }
                    Task {
                        await responses.submit(key: request.responseKey) {
                            await connection.perform("respond", session: session, params: ["request_key": .string(request.key), "answers": payload])
                        }
                    }
                }.buttonStyle(PrimaryAction()).disabled(request.answerPayload(answers) == nil)
            }
        }.questionCard()
            .disabled(!connection.online || connection.busy || request.responding || responses.sending.contains(request.responseKey))
    }
}

private struct QuestionField: View {
    let question: InputQuestion
    @Binding var answer: String

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(question.header).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            Text(question.text).font(.headline).textSelection(.enabled)
            ForEach(Array(question.options.enumerated()), id: \.offset) { _, option in
                Button { answer = option.label } label: {
                    HStack(alignment: .top, spacing: 10) {
                        Image(systemName: answer == option.label ? "checkmark.circle.fill" : "circle").foregroundStyle(Yard.accent)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(option.label).font(.body.weight(.medium))
                            if !option.description.isEmpty { Text(option.description).font(.subheadline).foregroundStyle(.secondary) }
                        }
                        Spacer(minLength: 0)
                    }.padding(12).frame(maxWidth: .infinity, alignment: .leading)
                        .background(answer == option.label ? Yard.selection : Yard.raised, in: RoundedRectangle(cornerRadius: 12))
                }.buttonStyle(.plain)
                    .accessibilityAddTraits(answer == option.label ? .isSelected : [])
            }
            if question.isSecret {
                SecureField("Your answer", text: $answer).textFieldStyle(.roundedBorder)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
            } else {
                TextField(question.options.isEmpty ? "Your answer" : "Or write your own answer", text: $answer, axis: .vertical)
                    .lineLimit(2...6).textFieldStyle(.roundedBorder)
            }
        }
    }
}

private struct SavedQuestionCard: View {
    let session: String
    let question: SavedQuestion
    @ObservedObject var responses: QuestionResponses
    @EnvironmentObject private var connection: CompanionConnection
    private var answer: String { responses.drafts[question.responseKey]?["answer"] ?? "" }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            QuestionHeading(session: session)
            Text(question.text).font(Yard.geist(18).weight(.medium)).foregroundStyle(Yard.title).textSelection(.enabled)
            if responses.dismissed.contains(question.responseKey) {
                Label("Dismissed", systemImage: "checkmark.circle").foregroundStyle(.secondary)
            } else if responses.sent.contains(question.responseKey) {
                Label("Answer sent", systemImage: "checkmark.circle.fill").foregroundStyle(Yard.live)
            } else {
                ForEach(Array((question.options ?? []).enumerated()), id: \.offset) { _, option in
                    Button { responses.drafts[question.responseKey] = ["answer": option] } label: {
                        HStack(alignment: .top, spacing: 10) {
                            Image(systemName: answer == option ? "checkmark.circle.fill" : "circle").foregroundStyle(Yard.accent)
                            Text(option).frame(maxWidth: .infinity, alignment: .leading)
                        }.padding(12)
                            .background(answer == option ? Yard.selection : Yard.raised, in: RoundedRectangle(cornerRadius: 12))
                    }.buttonStyle(.plain).accessibilityAddTraits(answer == option ? .isSelected : [])
                }
                TextField("Your answer", text: Binding(get: { answer }, set: { responses.drafts[question.responseKey] = ["answer": $0] }), axis: .vertical)
                    .lineLimit(3...8).textFieldStyle(.roundedBorder)
                if responses.sending.contains(question.responseKey) { ProgressView("Updating question…") }
                HStack {
                    Button("Dismiss") {
                        Task {
                            await responses.submit(key: question.responseKey, dismiss: true) {
                                await connection.perform("dismiss_question", session: session, params: ["question_id": .string(question.id)])
                            }
                        }
                    }.buttonStyle(.bordered)
                        .accessibilityHint("Removes this question without sending an answer.")
                    Spacer()
                    Button("Send answer") {
                        let text = answer
                        Task {
                            await responses.submit(key: question.responseKey) {
                                await connection.perform("answer_question", session: session, params: ["question_id": .string(question.id), "text": .string(text)])
                            }
                        }
                    }.buttonStyle(PrimaryAction()).disabled(answer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }.questionCard().disabled(!connection.online || connection.busy || responses.sending.contains(question.responseKey))
    }
}

private struct QuestionHeading: View {
    let session: String

    var body: some View {
        HStack(spacing: 10) {
            AgentArt(sessionID: session).figure(height: 22)
                .frame(width: 34, height: 34)
                .background(Yard.tile, in: RoundedRectangle(cornerRadius: 8))
                .accessibilityHidden(true)
            Text("Question for you").font(Yard.geist(17).bold()).foregroundStyle(Yard.accent)
        }
    }
}

private struct ApprovalCard: View {
    let session: String
    let request: AgentRequest
    @ObservedObject var responses: QuestionResponses
    @EnvironmentObject private var connection: CompanionConnection
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label(request.title, systemImage: "hand.raised").font(.headline)
            if responses.sent.contains(request.responseKey) {
                Label("Response sent", systemImage: "checkmark.circle.fill").foregroundStyle(Yard.live)
            } else {
                if let reason = request.params["reason"].string { Text(reason) }
                if let command = request.params["command"].string { Text(command).font(.system(.body, design: .monospaced)).textSelection(.enabled) }
                if let cwd = request.params["cwd"].string { Text(cwd).font(.caption).foregroundStyle(.secondary) }
                DisclosureGroup("Request details") {
                    Text(request.params.pretty).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                }
                if request.responding || responses.sending.contains(request.responseKey) { ProgressView("Sending response…") }
                if request.isApproval {
                    HStack {
                        Button("Decline", role: .destructive) { respond(false) }.buttonStyle(.bordered).disabled(!request.allows("decline"))
                        Spacer()
                        Button("Allow once") { respond(true) }.buttonStyle(PrimaryAction()).disabled(!request.allows("accept"))
                    }
                } else { Text("Open the Terminal tab to respond.").foregroundStyle(.secondary) }
            }
        }.questionCard().disabled(!connection.online || connection.busy || request.responding || responses.sending.contains(request.responseKey))
    }
    private func respond(_ allow: Bool) {
        Task {
            await responses.submit(key: request.responseKey) {
                await connection.perform("respond", session: session, params: ["request_key": .string(request.key), "allow": .bool(allow)])
            }
        }
    }
}

private extension View {
    func questionCard() -> some View {
        padding().frame(maxWidth: .infinity, alignment: .leading)
            .background(Yard.surface, in: RoundedRectangle(cornerRadius: 16))
    }
}
