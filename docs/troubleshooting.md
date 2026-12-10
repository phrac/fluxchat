# Troubleshooting

## A room or thread looks empty

fluxchat keeps loading older history until the view is full. A room whose recent activity is all edits, reactions or thread replies (an agent's sessions, say) may take a moment: there can be hundreds of those between two messages the room shows. If it stops short, scroll up over the messages to load more, in the focused pane or any other. If it stays empty, `/refresh` rebuilds the room's timeline.

## A bot's answer isn't in the room

Many bots reply **in a thread** on your message. Look for the "N replies" summary under your message, the thread under the room in the room list, or the Threads sidebar.

## Someone shows as offline but isn't

Presence comes from their homeserver. If their server doesn't share presence, or a bot never sets it, nothing (or "Offline") is shown.

## "Unable to decrypt" messages

The explanation under the message says why: unknown device, changed keys, key never shared, sent before you joined, or no key backup.
- Verify this session, and recover from your key backup (Settings → Security).
- Messages encrypted to keys you never received can't be recovered.
- **An agent's messages stop decrypting until its gateway is restarted**: the agent's client rotated its room key and this session wasn't given the new one, so it says "The key for this message was never shared with this session". fluxchat can only ask its own devices for keys, not the agent's, so the fix is on the sender's side: restarting the gateway makes it share a new key. If it keeps happening, the gateway's log around the time of the first locked message says which devices it shared the key with — and fluxchat's own [log file](#logs) says why a key message that *was* sent couldn't be opened: look for `Failed to decrypt a non-pre-key message with all available sessions` (it lists the error for each secure channel it tried) and `Marking session to be unwedged`. One known cause, with Hermes Agent: a second Hermes process (a scheduled job or a command-line send) that sends to Matrix on its own, with the gateway's device and key store, instead of through the running gateway. The gateway doesn't see that its secure channel moved on, and the next room key it shares can't be opened by anyone. The log then shows `MissingMessageKey` among the errors. Make such sends go through the running gateway.

## "key backup not connected"

A backup exists on the server but this device isn't using it. Settings → Security → *Recover from backup* with your recovery key.

## "reconnecting…" in the status bar

The connection to your homeserver dropped; fluxchat reconnects automatically, retrying less often the longer it stays offline (up to once a minute). The message clears once syncing has actually resumed. If your server rejects the session (for example after signing out elsewhere), you're returned to the sign-in screen.

## Couldn't restore the session

The error is shown on the sign-in screen. fluxchat never deletes your saved session or encryption keys on its own. A common cause is another fluxchat instance still running and holding the database; quit it and try again.

If it says the saved session couldn't be read from the system keyring, the keyring is locked or FluxChat was denied access: unlock it (or choose **Always Allow** when macOS asks) and restart. Signing in again also works, but creates a new session that needs verifying. A sign-in that doesn't go through (wrong password, cancelled SSO, no network) leaves the saved session and its keys as they were, so you can still fix the cause and restart.

Launching with no connection no longer ends at the sign-in screen: the saved session opens and fluxchat keeps trying to reconnect. (The first launch after updating from an older version still needs the network once, to record the server's address.)

## GIF search says it needs a key

Set a Giphy API key with `/giphykey <key>` or the `GIPHY_API_KEY` environment variable.

## The microphone test, voice messages or calls are silent

macOS only lets apps use the microphone after you allow it. Rebuild the app with `./build-macos.sh` (older builds never asked), open FluxChat, start the mic test and allow access when asked, or turn FluxChat on in System Settings → Privacy & Security → Microphone. Rebuilding may make macOS ask again.

## Video won't play

Install GStreamer (`brew install gstreamer` on macOS, your distribution's packages on Linux).

## Calls aren't available

Your homeserver needs a LiveKit (MatrixRTC) server configured in its `.well-known`. Without one the call button is hidden.

## Logs

fluxchat keeps its warnings and errors in a log file, `logs/fluxchat.log` in the [data folder](#where-things-are-stored). **`/logs`** shows the path and opens the folder (so does **Settings → Help & About**). When the file reaches 2 MB it becomes `fluxchat.log.1` and a new one starts, so there are never more than two. It names user, room and device IDs but not what messages say, only you can read it, and signing out empties it.

Run from a terminal, fluxchat prints the same lines there. `RUST_LOG` changes the detail level (in the file too), for example:

```bash
RUST_LOG=fluxchat=debug cargo run -p fluxchat
```

## FluxChat feels slow

Run it from a terminal with `FLUXCHAT_TIMING=1` set. Every update slower than 4 ms and every screen build slower than 8 ms is logged with what caused it, for example `update SyncEvent::MessagesUpdated: 12.3 ms`. Include those lines when you report the problem.

```bash
FLUXCHAT_TIMING=1 cargo run -p fluxchat --release
```

## Can't drop files in on Wayland

Dragging a file from your file manager into fluxchat works on macOS, Windows and X11, but not yet on a native Wayland session (GNOME, KDE, Sway, Hyprland, niri…). The windowing library fluxchat uses only gained Wayland drag and drop in a version it can't use yet. Until then, copy the file in your file manager (**Ctrl+C**) and paste it into the message box (**Ctrl+V**), or use the **+** button.

## Where things are stored

| OS | Data folder |
|----|-------------|
| macOS | `~/Library/Application Support/fluxchat/` |
| Linux | `~/.local/share/fluxchat/` |
| Windows | `%APPDATA%\fluxchat\` |

It contains `fluxchat.db` (settings, encrypted media cache), `matrix_store/` (encryption keys, sync state, message cache; encrypted), `logs/` (see [Logs](#logs)) and `themes/`. The key to the encrypted parts and your sign-in are in the system credential store (service `fluxchat`), or in `secrets.json` in this folder when there is none (see [Encryption](encryption.md#data-on-this-computer)).
