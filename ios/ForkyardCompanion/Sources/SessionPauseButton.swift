import SwiftUI

struct SessionPauseButton: View {
    let session: SessionSummary
    let enabled: Bool
    var compact = false
    let action: (Bool) -> Void

    var body: some View {
        if session.kind == "agent" && session.status != "Archived" {
            Button(session.isPaused ? "Mark active" : compact ? "Pause" : "Pause session",
                   systemImage: session.isPaused ? "play.circle" : "pause.circle") {
                action(!session.isPaused)
            }
            .disabled(!enabled || session.canPause == nil || (!session.isPaused && session.canPause != true))
            .accessibilityHint(session.isPaused ? "Return this session to your active agents." :
                session.canPause == nil ? "Update Forkyard on your computer to pause sessions." :
                session.canPause == false ? "Wait for the agent to finish working before pausing." :
                "Set this session aside and remove it from the badge count. New activity brings it back.")
        }
    }
}
