# Settings

Open Settings with the ⚙ in the status bar, by clicking your own name, from the palette, or `/settings`. Tabs are listed on the left.

## Account

- **Banner**: change or remove. For tall images, use the position slider to pick the crop, then **Save banner**.
- **Avatar**: change or remove.
- **Display name**: Save is enabled once you change it. Also `/nick <name>`.
- **User ID** with a copy button.
- **Password**: current, new, confirm. *Change password* enables when the new passwords match.
- **Deactivate account**: permanently disables the account (asks for your password first). This can't be undone.
- **Log out** is at the bottom of the tab list.

## Preferences

**Timestamps**
- Hidden / short (14:05) / with seconds (14:05:09).
- 12-hour clock.

**Timeline**
- **Compact layout**: tighter rows, no avatars.
- **Group consecutive messages**: fade the name and hide the avatar on follow-ups.
- **Big emoji** for emoji-only messages.
- **Link previews**.
- **Autoplay GIFs**: off shows a still frame.
- **Expand code blocks** by default.

**Media**
- Show images and videos **Always**, **In private rooms** (not in rooms anyone can join), or **Never**. Hidden media shows as "Image hidden": click to show it. It isn't downloaded until you do. Your own media always shows. To hide one room's images whatever this says, use the [picture button in its header](messaging.md#hiding-a-rooms-images).
- **Invite avatars**: show the icons of rooms you're invited to.

These are saved to your account, so Element and your other devices use them too.

**Show in the timeline**
- Joins and leaves.
- Name and avatar changes.
- Room changes (name, topic, icon, permissions).
- Deleted messages: a "Message deleted" placeholder.
- Read receipts.
- Typing indicators.

**Composer**
- **Send with Ctrl+Enter**: Enter then adds a new line.
- **Markdown** formatting.
- **Emoji suggestions** for `:shortcodes:`.
- **Replace emoticons** with emoji.

**Privacy**
- **Send read receipts**: off sends private receipts, so your unread state still syncs but others can't see what you've read.
- **Send typing notifications**.
- **Share presence**.

## Appearance

- **Theme**: 9 built-ins plus your own (see [Themes](themes.md)).
- **Message font** and **sidebar font** (any installed font).
- **Message text size** (10–24px).
- A live preview.

## Notifications

Desktop alerts for this device and account-wide rules. See [Notifications](notifications.md).

## Voice & Video

Microphone, speaker, mic test, and audio processing. See [Voice and video](calls.md).

## Sessions

Every device signed in to your account:
- verified state;
- device ID;
- last activity and IP.

**Verify** an unverified session, or **Sign out** one (your password is required).

## Security

- **Session verification** status.
- **Key backup**: whether a server backup exists and whether this device uses it. **Enable backup** creates one and shows a **recovery key**: save it somewhere safe.
- **Recover from backup**: enter your recovery key or passphrase to unlock old encrypted messages.
- **Ignored users**: everyone you've ignored, with **Unignore**.
- **Reset identity**: for when the recovery key is lost (password required). This replaces your backup; old messages not on this device stay unreadable, and other devices must verify again.

See [Encryption](encryption.md).

## Shortcuts

Every keyboard shortcut in one list, spelled for your system (⌘ on a Mac, Ctrl elsewhere). `/keys` opens it; so does **Keyboard shortcuts** in the command palette. The manual's copy is [Keyboard shortcuts](keyboard-shortcuts.md).

## Help & About

- The **version** you're running, and a button to the release page when a newer one is out.
- **This session**: who you're signed in as, your server and this session's ID.
- **User manual**, **Keyboard shortcuts** and **Report a problem**.
- **Open the log folder** and **Open the data folder**: where the [log file](troubleshooting.md#logs) and everything else fluxchat [stores](troubleshooting.md#where-things-are-stored) are.
- **Clear the media cache**: deletes the images, thumbnails and previews kept on this computer and gives the space back. Nothing is lost: they download again when you next look at them. Your messages, keys and settings aren't touched.

`/about` opens this tab.
