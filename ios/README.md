# Forkyard for iOS

A native SwiftUI companion for Forkyard, targeting iOS 17 and later. The desktop
runtime and shared pairing cryptography stay in Rust. No JavaScript, WebView, hosted relay, or cloud database is
needed. See the [App Store checklist and listing draft](AppStore.md) for distribution.

## Features

- Uses the desktop artwork and agent figures. Settings → Appearance follows
  the system by default, with Night shift and Day shift overrides.
- Groups the Dashboard by Waiting for you, Working, Lounging and Other sessions.
  The desktop supplies working and read state. With older hosts a ready session
  counts as waiting until it changes status. Terminals remain in Projects.
- Remembers the chosen view and collapsed projects across launches.
- Defaults to active projects, matching desktop, with a saved Active/Inactive/All
  selector in Projects. Dashboard and app badge counts exclude inactive projects;
  pending questions remain available across projects. Requires an updated desktop
  to receive project activity; older desktops treat all projects as active.
- Filters by All, Waiting, Working, or a specific status. Waiting matches the app
  badge. Search matches words across session titles, projects, providers, status,
  and details; it temporarily expands matching projects without changing saved
  collapse preferences.
- Displays the latest 200 chat messages and queues follow-ups for connected agents.
- Saves queued messages on the desktop and sends them in order after the active turn;
  pending approvals/questions still require an explicit response.
- Answers saved Forkyard questions and native Codex multiple-choice/free-text questions.
- Captures Codex asynchronous question messages, including suggested choices, in
  the saved inbox. Replies include the original question and are delivered when
  the agent is ready; reconnecting does not duplicate or reopen saved questions.
- Collects pending questions and approvals in a Questions tab with a count across
  projects. Opening a pending session shows its reply form; Chat and Terminal keep
  a visible question shortcut. Drafts survive switching session views, and sending
  requires an explicit answer to every question.
- Allows or declines native Codex command/file/permission requests, one request or
  turn at a time. Other providers' interactive prompts can be answered in Terminal.
- Mirrors the desktop's current terminal screen and sends pasted text or individual
  navigation/control keys to either the agent terminal or its separate shell.
- Stores the pairing token in the iOS Keychain, connects over authenticated WSS,
  and reconnects with backoff while foregrounded.
- Finds running Forkyard computers on the local network using Bonjour. The desktop
  advertises an encrypted listener only after you enable discovery in Settings.

The companion controls existing sessions on one paired computer. The
terminal mirrors the desktop viewport as monospaced text, refreshing
every two seconds. It does not resize the shared terminal or create a new shell.

## Build and run

Open `ForkyardCompanion/ForkyardCompanion.xcodeproj` in Xcode. Select the
`ForkyardCompanion` scheme and an iPhone Simulator, then Run. The committed project
is generated from `ForkyardCompanion/project.yml`; regenerate it with XcodeGen after
changing targets or source directories:

Install Rust's iOS targets once. Xcode builds the small shared SPAKE2 library
through `ios/build-pairing.sh` (no hand-written Swift elliptic-curve code):

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
# On Intel Macs, also install x86_64-apple-ios.
xcodegen generate --spec ios/ForkyardCompanion/project.yml
xcodebuild -project ios/ForkyardCompanion/ForkyardCompanion.xcodeproj \
  -scheme ForkyardCompanion -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath target/ios-derived CODE_SIGNING_ALLOWED=NO build
```

For a physical phone, select your Apple development team under Signing &
Capabilities. Use Debug for direct installs. The Forkyard App ID is
`ai.forkyard.companion` with Push Notifications enabled. A build using a different
ID has its own Keychain and needs fresh pairing. For a fork, use an ID your team
owns and update the desktop APNs topic to match before testing push.
There are no external Swift package dependencies.

## Find a computer on your local network

1. In the Forkyard desktop app, open **Settings → iPhone** and enable **Local
   discovery**. The listener starts immediately; no restart is needed. For
   development, use Forkyard Preview, which has a separate workspace and pairing.
2. Open **Connect your computer** on iOS. Allow Local Network access if prompted.
   Computers running Forkyard with discovery enabled appear under **Nearby
   computers**. Choose your computer.
3. On the desktop, choose **Settings → iPhone → Pair iPhone**. Enter the six digits on the
   phone and tap **Connect**. Leading zeros are significant. The code expires in
   five minutes, permits at most five exchanges across all clients, and is consumed
   after one successful pairing. **New code** invalidates the old code immediately;
   **Cancel pairing** closes the window. Restarting Forkyard also closes it.
4. The phone saves a strong, persistent credential and certificate pin in Keychain,
   never the six-digit code. Existing paired phones do not need to pair again.

Discovery works on the same local IPv4 network, including Wi-Fi and Ethernet when
the router permits multicast between them. Guest/client-isolated networks may
block discovery or connections. Forkyard must remain open and the computer awake.
Nearby computers are added and removed as Bonjour services appear and disappear;
**Scan again** restarts browsing after a network or permission change. Computers
on other networks can still be entered manually using Tailscale below.
After eight seconds without a result, iOS shows an empty state and continues
listening for computers that appear later. On macOS, Forkyard registers with the
system Bonjour responder, which maintains the Mac's `.local` hostname and
addresses across network changes. Other desktop platforms use the Rust mDNS
responder.

The desktop advertises `_forkyard._tcp` on port `47322` by default. It publishes
only a name, address, protocol version, and public instance ID. Six-digit pairing
uses RustCrypto SPAKE2 (Ed25519) on both devices, with the observed TLS leaf's
SHA-256 fingerprint bound into the exchange. Neither the code nor a reusable hash
of it is sent. Client HMAC confirmation precedes the AES-GCM encrypted credential
response, with separate HKDF keys. A different TLS certificate or code produces a
different key. Subsequent connections verify the saved exact certificate before
sending the long-lived token; discovery alone never establishes trust.

Pairing is closed by default. Only the desktop UI can open a window. Short codes
exist only in memory. `/v1/pair` is TLS-only, accepts no browser Origin, URL token,
or session RPCs, and has bounded frames, connection slots, and read timeouts.
Starting an exchange consumes an attempt, including abandoning it before proof.
The protocol has focused regression and cross-language integration tests; this is
not a claim of an independent cryptographic audit. See the
[RustCrypto SPAKE2 documentation](https://docs.rs/spake2/0.4.0/spake2/).

`companion-identity.json` stores the persistent certificate and private key alongside `companion.json`, with private
file permissions. Neither file belongs in source control.

For command-line setup, `forkyard companion enable --lan` enables discovery for the
selected workspace, and `forkyard companion pairing-code` prints the legacy long
credential for advanced/manual setup. Use desktop Settings for expiring codes.
CLI configuration takes effect after restarting that desktop instance. The
Settings button applies it immediately. Avoid printing or sharing pairing codes
in logs. If running multiple desktop instances on one computer, configure unique
`port` and `lan_port` values in each workspace's `companion.json` before launch.

## Connect over Tailscale

1. Install Tailscale on the computer and phone and sign in to the same tailnet.
2. Build the updated desktop binary. Enable its optional listener for the desktop
   workspace you intend to control:

   ```sh
   cargo build --locked -p forkyard-desktop --bin forkyard
   target/debug/forkyard companion enable
   ```

   The command creates `companion.json` in Forkyard's data directory, with a random
   64-character token and port `47321`. On Unix it creates the file with mode
   `0600` and refuses to overwrite an existing pairing. Do not commit or share it.
   The token grants user access to that workspace's sessions and terminals.

3. Restart that desktop instance with the updated binary after its ongoing work
   has finished. An older installed `/Applications/Forkyard.app` does not gain the
   bridge until that app is updated; use the rebuilt preview for development.
   The service only listens on `127.0.0.1`. For the isolated development preview, configure its separate data
   directory and relaunch the preview after its ongoing work has finished:

   ```sh
   FORKYARD_DATA_DIR="PREVIEW_DATA" target/debug/forkyard companion enable
   ./scripts/dev-preview.sh
   ```

   `dev-preview.sh` prints the `PREVIEW_DATA` path. Do not enable the production workspace and preview on the same port. Set a
   different `port` in the preview's `companion.json` if both need remote access.

4. Expose that local listener privately using Tailscale Serve:

   ```sh
   tailscale serve --bg --https=8443 http://127.0.0.1:47321
   ```

   Use an unused Serve port. Serve may ask you to enable tailnet HTTPS. Use **Serve**,
   not Funnel; apply tailnet ACLs so only your devices can reach this port.

5. In the iOS app's Settings sheet, choose **Enter an address manually** and enter:

   ```text
   wss://<computer>.<tailnet>.ts.net:8443/v1/companion
   ```

   Paste the `token` value from that workspace's `companion.json` into the pairing
   field after enabling **Use a legacy or Tailscale Serve token**. Never put the token in a URL. Forkyard must remain open and the computer
   must be awake. The iPhone must be on the tailnet when fetching state or replying.

A Debug build in the Simulator can use
`ws://127.0.0.1:47321/v1/companion` with the original token. Release builds require
WSS. Use the original token for a Tailscale Serve URL, since Serve supplies its own
trusted certificate. Use six-digit pairing for the direct local connection.
The legacy full credential remains accepted through the advanced token option.
The unencrypted listener remains restricted to loopback.

To revoke pairing, run `forkyard companion disable` for the same workspace and
restart that desktop instance. Existing connections remain valid until restart.
Enable again to create a fresh token and pair again. Forgetting the computer on
the phone unregisters that iPhone's push subscription before deleting its local
pairing token; it does not revoke other clients. When push is enabled, reconnect
to the old computer before forgetting or replacing it.
Disable the corresponding Tailscale Serve endpoint if it is no longer needed.

## Protocol and approval behavior

The Rust bridge is independent of the agent MCP capability server. It accepts
native WebSocket clients at `/v1/companion`, authenticating the handshake with
`Authorization: Bearer <token>`. Requests and responses are JSON **text** frames:

```json
{"id":"<UUID>","method":"snapshot","params":{"session_id":"<UUID>"}}
```

Replies echo `id` and contain either `result` or `error`. Snapshot protocol version
is `1`. Supported actions are `send_message`, `cancel_message`, `answer_question`, `dismiss_question`,
`respond`, `terminal_input`, `register_push`, `unregister_push`, and `test_push`. They run on the desktop controller thread. There are no file,
process-launch, or arbitrary MCP passthrough endpoints; terminal input still has
the authority of the user's already-running terminal.

Saved questions have a **Dismiss** button on iPhone and desktop. Dismissal clears
the inbox and question badge without sending an answer or starting an agent turn.
It is saved on the computer and survives reconnects, restarts, and provider history
replay. Dismissed questions remain in the desktop's **Dismissed** history tab.
Live native requests and approvals still require a response; dismissing a saved
question does not resolve or hide those requests.

Native approval keys include the runtime connection generation and complete
request identity. Reused provider request IDs after reconnect cannot authorize an
old request. Both desktop and phone can answer; the second submission is rejected.
Chat submissions carry a stable `message_id`. The desktop saves them before
acknowledging, and snapshots include `queued_messages` so the phone can show and
remove pending messages. A working Codex agent gets the next message only when it
is ready; the queue does not interrupt a turn or answer approvals. The queue
survives phone disconnection and desktop restarts. A stopped/disconnected agent
waits for an explicit reconnect. Deleting a session also removes its queue.

The composer clears synchronously when Send is tapped and displays “Sending…”.
An acknowledgement releases the send button without waiting for a history refresh.
Typing the next draft while sending is safe: the acknowledgement never clears it.
If confirmation fails, the submitted text stays in a separate retry card. Retry
uses the original message ID; the desktop retains the last 512 completed receipts
and all pending entries to deduplicate recent retries. Distinct messages with the
same text are allowed. There are at most 64 pending messages, 16 KB per message.

A handoff to an agent is marked before dispatch. If the desktop crashes during
that handoff or cannot confirm it, the message remains “Check delivery” and is
never automatically replayed. Later messages for that session wait until the user
checks the conversation and dismisses the notice. This does not claim exactly-once
provider execution across crashes. Other mutations are not automatically retried
after uncertain network failure; inspect state before manually retrying. Server-side pending
calls expire before execution if the desktop has not handled them in time.

## App icon badge

In the iPhone app’s Settings, enable **App icon badge** and allow
badges when iOS asks. The number matches the desktop's waiting-agent count:
unread results, requests for input that stopped work, errors and disconnected
agents. Each agent counts once. Terminal sessions, agents still working and
paused or lounging agents are excluded.
Opening a session alone does not dismiss this count: it reflects current work
state rather than unread messages.

The badge refreshes from authenticated desktop snapshots while the app is open.
It retains the last known count when disconnected, backgrounded, or relaunched.
Resuming work or receiving an empty snapshot clears resolved counts. Turning off
the toggle or forgetting/replacing the paired computer clears the icon badge.
If badges are denied or disabled in iOS Settings, the app provides a settings link
and checks permission again on returning to the foreground.

If Focus hides notification badges, disable **Hide Notification Badges** in that
Focus's Options or allow Forkyard. App Library also has a separate **Show in App
Library** badge setting.

## Push notifications

The desktop sends directly to Apple's APNs over HTTP/2; no Node process, hosted
relay, or background polling on iOS is needed. New completion alerts use the
session title and “Your agent finished.” New requests use “Your agent needs your
input.” Errors use “Your agent needs your attention.” Notification payloads do
not include conversation text, commands, or question contents. Tapping an alert
opens that session and fetches its current state, including on cold launch.

### One-time Apple setup

1. In Apple Developer, register the explicit App ID `ai.forkyard.companion` and
   enable **Push Notifications**. Broadcast Capability is not needed.
2. Create an APNs signing key for the **Sandbox** environment, preferably Topic
   Specific to this App ID. Download its `.p8` file and note the Key ID and Team ID.
3. Build the desktop and import the key for the intended workspace:

   ```sh
   forkyard companion push configure --team-id TEAMID1234 --key-id KEYID12345 \
     --key-file /path/to/AuthKey.p8 --environment sandbox
   ```

   The PEM key goes into macOS Keychain, not a repository, config JSON, argument,
   or the iPhone bundle. `push.json` contains public configuration only.
   `push-devices.json` stores subscription tokens with private file permissions,
   bound to the current companion pairing credential. Do not commit either file.
4. Restart the updated desktop safely, then install the updated iPhone app.
   Xcode's provisioning profile must include `aps-environment`.
5. On iPhone, open Forkyard Settings and enable **Push notifications**. Enable
   alerts/sounds in iPhone Settings if previously only badges were allowed. Wait
   for **Ready for agent updates**, then use **Send test notification**. The
   **Open notification settings** button opens the relevant iOS settings page.

   If you already had push configured, your Mac may need one approval for the
   signed Forkyard Backend. Tap **Send test notification** while at your Mac and
   choose **Always Allow** for the Forkyard push key. You can also run
   `forkyard companion push test` from the installed app's CLI. Background
   notifications use Keychain access that macOS can grant silently.

Debug requests `FORKYARD_PUSH_ENVIRONMENT=development`. Release requests
`production` for TestFlight and App Store distribution. Xcode can re-sign an
archive during export. Check the final signed entitlement against the value in
Info.plist. A development-signed Release build needs the development override.
Use a matching APNs key on the desktop. Development and production tokens
cannot be mixed.

### Delivery behavior and testing

The app requests its current APNs token on launch/foreground while enabled, and
registers it over the existing authenticated companion connection. Reconnects and
token rotations replace the same installation's subscription. Disabling push
waits for the desktop to acknowledge unsubscribe; queued deliveries recheck the
current subscription before sending. Invalid device tokens are removed without
removing a later replacement. Replacing/disabling companion pairing revokes old
subscriptions. Turning push off does not disable the local foreground badge.

The sender runs off the desktop UI thread. It reuses HTTP/2 connections and an
ES256 provider token, refreshing that token after 50 minutes. Transient network,
429, and server failures get bounded retries. The queue is bounded and drops
notifications waiting longer than five minutes. Queued alerts are in memory;
a desktop exit or prolonged outage can lose them. Restarting does not replay
historical completions or all already-pending questions. A completion requires
an observed live turn start, so reconnecting an idle agent does not announce it
as freshly finished. APNs delivery is best effort, not an exactly-once guarantee.

While push is enabled, alerts and changed desktop badge counts can update the
phone when Forkyard is closed. Badge values respect the iPhone app's badge toggle.
Push can arrive on cellular or Wi-Fi without a live connection to the Mac;
opening a session still needs LAN or Tailscale access. The Mac must stay awake,
online, and running Forkyard. Focus and notification permissions control display.

Use the iPhone's test button, or `forkyard companion push test` after registration.
The CLI reports acceptance by Apple, which is not proof of presentation on the
phone. Verify an alert with the app backgrounded/phone locked, tap it to open the
session, and check a real agent completion. Automated tests cover JWT signing,
payloads, token validation/rotation, unsubscribe, duplicate suppression, request
changes, permission handling, and existing badge/pairing behavior.

References: [Apple APNs provider setup](https://developer.apple.com/documentation/usernotifications/setting-up-a-remote-notification-server),
[APNs registration](https://developer.apple.com/documentation/usernotifications/registering-your-app-with-apns),
[Sending requests](https://developer.apple.com/documentation/usernotifications/sending-notification-requests-to-apns).

## Pairing integration tests

`cargo test --locked -p forkyard-pairing --features ffi` checks the shared exchange,
certificate binding, encrypted credentials, and single-use FFI handles.
`cargo test --locked -p forkyard-backend companion` checks expiry, global attempt
limits, one-time consumption, cancellation/rotation, and transport authentication.

For the iOS live test, run the ignored `live_pairing_fixture` integration test in
`crates/forkyard-backend/tests/companion_pairing.rs`, setting `FORKYARD_PAIRING_FIXTURE`
to a private temporary JSON path. It creates disposable credentials and writes
only a temporary endpoint/code there. In a private `.xctestrun`, supply those as
`FORKYARD_TEST_SHORT_ENDPOINT` and `FORKYARD_TEST_SHORT_CODE`; run
`testLiveSixDigitPairingAndPinnedReconnect`. Never put real credentials in schemes
or committed fixtures. Stop the fixture by creating the same path with extension
`.stop`. The fixture also exits after ten minutes.
