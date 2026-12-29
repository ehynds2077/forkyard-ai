# Forkyard for iOS release checklist

## App Store Connect draft

| Field | Value |
| --- | --- |
| Name | Forkyard |
| Subtitle | Check in on your coding agents |
| Category | Developer Tools |
| Bundle ID | `ai.forkyard.companion` |
| Support | https://forkyard.ai/ios/ |
| Privacy | https://forkyard.ai/ios/#privacy |
| Keywords | developer,code,git,worktree,projects,terminal,automation,approvals,programming |

**Description**

Keep an eye on the coding agents running on your computer. Pair Forkyard for iPhone or iPad with the Forkyard desktop app using a six-digit code.

- See who’s working and who needs your input.
- Read a conversation, answer a question or review an approval request.
- Queue another message while an agent is busy.
- Check terminal output and send input to an open terminal.

Your computer runs the sessions. Keep it awake with Forkyard open and reachable on your local network or through a private network you configure. You’ll need Git and a supported coding agent set up on the computer.

## Screenshots

Use the original PNGs below. The landing page adds its own frames. Check
[Apple’s current size requirements](https://developer.apple.com/help/app-store-connect/reference/app-information/screenshot-specifications)
before uploading.

- iPhone, 1290 × 2796 — [Dashboard](../site/src/images/ios/dashboard.png), [Answer a question](../site/src/images/ios/question.png), [Follow up](../site/src/images/ios/chat.png).
- iPad, 2048 × 2732 — [Dashboard](screenshots/ipad-dashboard.png).

To refresh, run a Debug build on a dedicated iPhone 15 Pro Max or iPad Pro
(12.9-inch, 6th generation) simulator. Use the simulator UDID in place of
`$DEVICE`. The sample workspace is compiled only into Debug simulator builds.
Choose `dashboard`, `question` or `chat` and use Day shift for the question.
Export the opaque captures as RGB PNGs at their native resolution.

```sh
SIMCTL_CHILD_FORKYARD_SCREENSHOT=dashboard xcrun simctl launch --terminate-running-process \
  "$DEVICE" ai.forkyard.companion -sessionListMode dashboard -shift 'Night shift'
# Check the screen after navigation settles, before saving the capture.
xcrun simctl io "$DEVICE" screenshot target/dashboard.png
```

## Before TestFlight

- Confirm the listing name and create the iOS record on the team that owns the explicit App ID. Keep the version in `ForkyardCompanion/project.yml` in sync with App Store Connect. Increment the build number for each upload and regenerate with XcodeGen.
- Check the [SDK requirements](https://developer.apple.com/app-store/submitting/). Run the tests, then archive the shared ForkyardCompanion scheme for a generic iOS device with Release. In Organizer validate the archive and use App Store Connect distribution signing. Confirm the exported build has the production push entitlement and production `ForkyardPushEnvironment`.
- Use [Apple’s encryption questionnaire](https://developer.apple.com/help/app-store-connect/manage-app-information/overview-of-export-compliance/) before uploading. Pairing includes the Rust SPAKE2 library in addition to Apple system APIs. The project leaves the exemption decision open.
- Verify the support and privacy URLs after publishing the site. Review the [privacy manifest](ForkyardCompanion/PrivacyInfo.xcprivacy) and [App Privacy answers](https://developer.apple.com/app-store/app-privacy-details/) against the final binary. The app uses preferences for its own data and has no analytics SDK. Review optional push tokens, installation IDs and session titles with the desktop notification flow.
- Test a fresh install, pairing, reconnect, an agent question, a follow-up, an approval and forgetting the computer on physical hardware. Test the distributed build with a separate production APNs sender. Never include a provider signing key in the companion or distribute the team's key to users.

## Before review

Complete the age rating, availability, pricing, rights and review contact fields.
Provide [review access](https://developer.apple.com/help/app-review/before-submitting-for-review/complete-review/)
to an isolated working setup, including the desktop download, setup instructions
and a recording of pairing and interaction on a physical device. The simulator
screenshots alone do not provide reviewer access. Keep personal workspaces,
tokens and expiring pairing codes out of review notes.

**Review notes draft**

Forkyard controls sessions on a paired computer. On the computer, open Forkyard
and start a session in the sample project. Open Settings → iPhone, enable
Local discovery and choose Pair iPhone. On the same network, tap Connect your
computer on iOS, allow local network access, select the computer and enter
the displayed code. Open a session in Dashboard to view Chat or Terminal.
Open Questions to answer a pending request. Push notifications are optional.
