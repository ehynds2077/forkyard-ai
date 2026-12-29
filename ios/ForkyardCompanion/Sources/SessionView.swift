import SwiftUI

struct SessionView: View {
    let sessionID: String
    var opensQuestions = false
    @EnvironmentObject private var connection: CompanionConnection
    @State private var tab = "Chat"
    @State private var renaming: SessionSummary?
    @StateObject private var composer = MessageComposer()
    @StateObject private var responses = QuestionResponses()
    private var session: SessionSummary? { connection.sessions.first { $0.id == sessionID } }
    private var detail: SessionDetail? { connection.detail.flatMap { $0.id == sessionID ? $0 : nil } }
    var body: some View {
        VStack(spacing:0) {
            if let session {
                if session.kind == "agent" && session.dashboardGroup == .working {
                    if tab != "Chat" {
                        SessionActivityView(session: session, activity: detail?.activity, online: connection.online)
                    }
                } else { HStack {
                    ProjectBadge(name: session.project, rgb: session.projectColor)
                    if tab != "Questions" || session.pendingCount == 0 {
                        Text(session.status).foregroundStyle(session.dashboardGroup.color)
                    }
                    Spacer()
                    Text(session.providerName).foregroundStyle(Yard.subtle)
                }.font(.caption).padding(.horizontal).padding(.top,8) }
            }
            Picker("View", selection:$tab) {
                Text("Chat").tag("Chat")
                Text(detail.map { $0.pendingCount > 0 ? "Questions (\($0.pendingCount))" : "Questions" } ?? "Questions").tag("Questions")
                Text("Terminal").tag("Terminal")
            }.pickerStyle(.segmented).padding()
            if let detail {
                if detail.pendingCount > 0 && tab != "Questions" {
                    Button { tab = "Questions" } label: {
                        HStack(alignment: .top) {
                            Image(systemName: "questionmark.bubble.fill")
                            VStack(alignment: .leading, spacing: 4) {
                                Text("\(detail.pendingCount) pending · Respond").font(.subheadline.weight(.semibold))
                                Text(detail.questionPreview).font(.caption).lineLimit(2)
                            }
                            Spacer()
                            Image(systemName: "chevron.right")
                        }.padding().frame(maxWidth: .infinity, alignment: .leading)
                            .background(Yard.selection, in: RoundedRectangle(cornerRadius: 14))
                    }.buttonStyle(.plain).padding(.horizontal).padding(.bottom, 8)
                }
                switch tab {
                case "Questions": SessionQuestionsView(session:sessionID,detail:detail,responses:responses)
                case "Terminal": TerminalView(session:sessionID,detail:detail)
                default: chat(detail)
                }
            } else {
                ContentUnavailableView(connection.online ? "Loading session" : "Computer disconnected",
                                       systemImage:connection.online ? "ellipsis" : "wifi.slash",
                                       description:Text("Session details will update when your computer is available."))
            }
        }
        .background(Yard.canvas)
        .navigationTitle(session?.title ?? "Session").navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("Rename session", systemImage: "pencil") { renaming = session }
                        .disabled(session == nil)
                    if let session {
                        SessionPauseButton(session: session, enabled: connection.online && !connection.busy) { paused in
                            Task { await connection.setSessionPaused(sessionID, paused: paused) }
                        }
                    }
                } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel("Session actions")
            }
        }
        .sheet(item: $renaming) { SessionRenameView(session: $0) }
        .onAppear {
            if session?.kind == "terminal" { tab = "Terminal" }
            else if opensQuestions || (session?.pendingCount ?? 0) > 0 { tab = "Questions" }
        }
        .onChange(of: detail?.responseKeys, initial: true) { _, keys in
            if let keys { responses.reconcile(keys: Set(keys)) }
            #if DEBUG && targetEnvironment(simulator)
            if ScreenshotWorkspace.enabled, let question = detail?.questions.first,
               let answer = question.options?.last {
                responses.drafts[question.responseKey] = ["answer": answer]
            }
            #endif
        }
    }
    private func chat(_ detail: SessionDetail) -> some View {
        VStack(spacing:0) {
            ScrollView {
                // The snapshot is capped at 200 messages. Measure this bounded
                // history eagerly: lazy height estimates can put the bottom
                // anchor past the rendered messages until the user scrolls.
                VStack(alignment:.leading,spacing:20) {
                    if detail.historyLoading { ProgressView("Loading conversation…") }
                    if detail.messages.isEmpty && !detail.historyLoading {
                        ContentUnavailableView("No messages yet",systemImage:"bubble.left.and.bubble.right",
                                               description:Text("The conversation from your desktop will appear here."))
                    }
                    ForEach(detail.messages) { message in
                        VStack(alignment:.leading,spacing:8) {
                            HStack(spacing: 7) {
                                if message.role == "assistant" {
                                    AgentArt(sessionID: sessionID).figure(height: 17).accessibilityHidden(true)
                                }
                                Text(message.role == "user" ? "YOU" : message.role == "assistant" ? session?.providerName ?? "AGENT" : "ACTIVITY")
                                    .font(Yard.label)
                                    .foregroundStyle(message.role == "user" ? Yard.accent : Yard.live)
                            }
                            Text(ChatMessageFormatting.attributed(message.text)).textSelection(.enabled).frame(maxWidth:.infinity,alignment:.leading)
                                .font(Yard.geist(16)).foregroundStyle(Yard.body)
                                .tint(Yard.accent)
                        }.padding(14).background(message.role == "user" ? Yard.chat : Yard.surface,
                                                 in:RoundedRectangle(cornerRadius:16))
                    }
                    ForEach(detail.queuedMessages ?? []) { message in
                        VStack(alignment:.leading,spacing:8) {
                            Label(message.uncertain ? "Check delivery" : message.sending ? "Sending" : "Queued",systemImage:message.uncertain ? "exclamationmark.circle" : "clock")
                                .font(.caption.weight(.semibold)).foregroundStyle(message.uncertain ? .orange : .secondary)
                            Text(message.text).textSelection(.enabled)
                            Text(message.uncertain ? "Delivery couldn't be confirmed. Check the conversation before sending this again. Later messages wait until you dismiss this notice." : message.sending ? "Waiting for the agent to accept your follow-up." : "Waiting for the agent to accept this message.")
                                .font(.caption).foregroundStyle(.secondary)
                            Button(message.uncertain ? "Dismiss notice" : "Remove from queue",role:.destructive) {
                                Task { _ = await connection.perform("cancel_message",session:sessionID,params:["message_id":.string(message.id)]) }
                            }.font(.caption).disabled(!connection.online || connection.busy || message.sending)
                        }.padding(14).frame(maxWidth:.infinity,alignment:.leading)
                            .background(Yard.raised,in:RoundedRectangle(cornerRadius:16))
                    }
                }.padding()
            }.defaultScrollAnchor(.bottom)
            if let message = composer.sending {
                HStack {
                    ProgressView()
                    Text("Sending: \(message.text)").font(.caption).lineLimit(2)
                    Spacer()
                }.padding(.horizontal).padding(.top,8)
            } else if let message = composer.failed {
                VStack(alignment:.leading,spacing:6) {
                    Text("Send not confirmed").font(.caption.weight(.semibold))
                    Text(message.text).font(.caption).lineLimit(3)
                    Text(composer.failure ?? "Reconnect, then retry.").font(.caption).foregroundStyle(.secondary)
                    HStack {
                        Button("Retry") { composer.retry { try await connection.sendMessage($0,session:sessionID) } }
                            .disabled(!connection.online || connection.busy)
                        Button("Dismiss",role:.destructive) { composer.dismissFailure() }
                    }.font(.caption)
                }.padding().frame(maxWidth:.infinity,alignment:.leading).background(.orange.opacity(0.1))
            } else if let confirmation = composer.confirmation {
                Label(confirmation,systemImage:"checkmark.circle").font(.caption).foregroundStyle(.secondary)
                    .frame(maxWidth:.infinity,alignment:.leading).padding(.horizontal).padding(.top,8)
            }
            // Keep live activity beneath the conversation and directly above
            // the composer, including while the keyboard is visible.
            if let session, session.kind == "agent" && session.dashboardGroup == .working {
                SessionActivityView(session: session, activity: detail.activity, online: connection.online)
            }
            MessageComposerInput(composer: composer, enabled: connection.online && !connection.busy) { message in
                try await connection.sendMessage(message, session: sessionID)
            }
        }
    }
}
struct TerminalView: View {
    let session: String
    let detail: SessionDetail
    @EnvironmentObject private var connection: CompanionConnection
    @State private var target = "agent"
    @State private var input = ""
    private var terminal: TerminalSnapshot? { target == "agent" ? detail.agentTerminal : detail.shellTerminal }
    var body: some View {
        VStack(spacing:0) {
            Picker("Terminal",selection:$target) { Text("Agent").tag("agent"); Text("Shell").tag("shell") }
                .pickerStyle(.segmented).padding(.horizontal).padding(.bottom,10)
            if let terminal {
                ScrollView([.horizontal,.vertical]) {
                    Text(terminal.text.isEmpty ? " " : terminal.text)
                        .font(.system(size:12,design:.monospaced)).foregroundStyle(Yard.body)
                        .textSelection(.enabled).fixedSize(horizontal:true,vertical:true)
                        .frame(maxWidth:.infinity,maxHeight:.infinity,alignment:.topLeading).padding(12)
                }.background(Yard.inset)
                Text(terminal.running ? "Live screen · updates every 2 seconds" : "Terminal stopped")
                    .font(.caption2).foregroundStyle(.secondary).padding(6)
                ScrollView(.horizontal,showsIndicators:false) {
                    HStack {
                        ForEach([("Esc","escape"),("Tab","tab"),("↑","up"),("↓","down"),("←","left"),("→","right"),("⌫","backspace"),("Ctrl-C","interrupt"),("Return","enter")],id:\.1) { label,key in
                            Button(label) { keypress(key) }.buttonStyle(.bordered).accessibilityLabel(key)
                        }
                    }.padding(.horizontal)
                }.disabled(!connection.online || connection.busy || !terminal.running)
                HStack {
                    TextField("Terminal input",text:$input).textInputAutocapitalization(.never).autocorrectionDisabled().textFieldStyle(.roundedBorder)
                    Button("Send") {
                        let text = input
                        Task { if await connection.perform("terminal_input",session:session,params:["target":.string(target),"mode":.string("paste"),"text":.string(text),"submit":.bool(true)]) { input = "" } }
                    }.disabled(input.isEmpty)
                }.padding().disabled(!connection.online || connection.busy || !terminal.running)
            } else {
                ContentUnavailableView("Terminal isn't open",systemImage:"terminal",description:Text("Open this terminal in Forkyard on your computer to use it here."))
            }
        }
    }
    private func keypress(_ key: String) {
        Task { _ = await connection.perform("terminal_input",session:session,params:["target":.string(target),"mode":.string("key"),"text":.string(key)]) }
    }
}
