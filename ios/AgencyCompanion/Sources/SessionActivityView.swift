import SwiftUI

struct SessionActivityView: View {
    let session: SessionSummary
    let activity: SessionActivity?
    let online: Bool
    @State private var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { withAnimation(.easeInOut(duration: 0.2)) { expanded.toggle() } } label: {
                HStack(spacing: 8) {
                    if online { ProgressView().controlSize(.small).tint(.blue) }
                    else { Image(systemName: "wifi.slash").foregroundStyle(.secondary) }
                    Text(online ? activity?.summary ?? session.status : "Reconnecting…")
                        .font(.caption.weight(.semibold)).lineLimit(1)
                    if online, let detail = activity?.detail, !detail.isEmpty {
                        Text(detail).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 0)
                    Image(systemName: expanded ? "chevron.up" : "chevron.down")
                        .font(.caption2.weight(.semibold)).foregroundStyle(.secondary)
                }
                .frame(minHeight: 44).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(online ? activity?.summary ?? session.status : "Reconnecting")
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            .accessibilityHint("Double tap to \(expanded ? "hide" : "show") activity details")
            if expanded {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if let message = activity?.message, !message.isEmpty {
                            Text(ChatMessageFormatting.attributed(message)).font(.caption)
                                .textSelection(.enabled).tint(.blue)
                        }
                        if let activity, !activity.steps.isEmpty {
                            ForEach(activity.steps) { step in
                                VStack(alignment: .leading, spacing: 5) {
                                    HStack(spacing: 6) {
                                        Image(systemName: step.status == "running" ? "clock" : step.status == "failed" ? "exclamationmark.circle" : "checkmark.circle")
                                            .foregroundStyle(step.status == "failed" ? .orange : .secondary)
                                        Text(step.title).fontWeight(.medium)
                                        Spacer()
                                        Text(step.status == "running" ? "Running" : step.status == "failed" ? "Failed" : "Done")
                                            .foregroundStyle(.secondary)
                                    }.font(.caption)
                                    if !step.detail.isEmpty {
                                        Text(step.detail).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                                    }
                                    if !step.output.isEmpty {
                                        Text(step.output).font(.system(.caption2, design: .monospaced))
                                            .foregroundStyle(.secondary).textSelection(.enabled)
                                    }
                                }.frame(maxWidth: .infinity, alignment: .leading)
                            }
                        } else {
                            Text(session.detail.isEmpty ? "Waiting for the next update from your agent." : session.detail)
                                .font(.caption).foregroundStyle(.secondary)
                        }
                        if !online { Text("Showing the last update from your computer.").font(.caption).foregroundStyle(.secondary) }
                    }.padding(.bottom, 12)
                }.frame(maxHeight: 200)
            }
        }
        .padding(.horizontal, 16)
        .background(Color(.secondarySystemBackground))
    }
}
