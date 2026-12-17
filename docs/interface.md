# The interface

![fluxchat](../assets/screenshots/layout.png)

## Spaces bar

The narrow column on the far left.

- **Home** shows all your rooms.
- Each **space** you've joined has an icon (its image, or its initials on a coloured tile). Click a space to show only its rooms; the selected space has an accent ring.
- **Right-click** a space for: Manage Space, Invite to Space, Leave Space.

## Room list

- **Header**: the current space's name. When a space is selected, click its name or the ⚙ button to [manage the space](rooms-and-spaces.md#spaces). The **+** button creates a room, space or DM.
- **Sections**: Favourites, rooms grouped by space, Direct Messages, invites. Click a section header to collapse it (remembered).
- **Unread**: a dot plus a count. Red means you were mentioned; accent colour means new messages.
- **Threads under rooms**: each room lists its three most recently active threads, indented. Click one to open it beside the room. The caret and count on the room row collapse or expand them. Hover a thread to preview it.
- **Right-click a room** for:
  - its three most recent threads, plus **All threads**;
  - Mark as Read, Favourite, Copy Link, Open in split view, Invite, Room Settings, Leave.
- **Resize** the room list by dragging its right edge.
- **Hide** it for more room: the panel button in its header, or **Ctrl/⌘+[**. Bring it back with the panel button at the top of the spaces bar, or **Ctrl/⌘+[** again.

## Room header

Across the top of the timeline: room avatar and name (agent rooms add the [agent chip](agents.md#the-agent-chip)), then buttons in groups: call · find · split · panels · the room. Panels that are open show as pressed. In a split, the focused pane's title bar is the header (see [Panes](panes-and-windows.md)).

| Button | Does |
|--------|------|
| Phone | Start or join a voice call (only where calls work) |
| Search | Search the room's messages |
| Pin | Pinned messages sidebar (red when the room has pins) |
| Grid | [Gallery](messaging.md#gallery): every image, video and file in the room or thread |
| Picture | [Hide or show this room's images](messaging.md#hiding-a-rooms-images) (crossed out and pressed while hidden) |
| Split | Split the timeline side by side (see [Panes](panes-and-windows.md)) |
| Spool | Threads sidebar |
| @ | Mentions inbox |
| People | Member list |
| Info | Room settings |
| Star | Favourite |

Below the header, a slim bar shows the room topic.

## Timeline

While a room's messages load, faint placeholder rows stand in for them. Images that haven't loaded yet take their real size straight away, so the timeline doesn't jump when they arrive.

Messages appear in IRC-style columns: **time | name | message**.

- Consecutive messages from the same person within five minutes are grouped: the name is faded and the avatar is left out. You can turn this off in [Preferences](settings.md#preferences).
- A **NEW** line marks where you stopped reading. Rooms open at that spot when there's something unread.
- **Day dividers** separate days ("Today", "Yesterday", or the date).
- Three or more **joins and leaves in a row** are one line: "alice, bob and carol joined · dave left". Someone who came and went in that stretch is told once ("joined and left"), and a long list ends "and N more". `/joinpart` hides them altogether.
- Under a thread's first message, a summary shows the reply count and the latest reply. Click it to open the thread.
- Small avatars under a message show **who has read up to there**. Hover them for names.
- Messages that mention you, @room, or one of your keywords have a soft red background.
- **Hover a message** for actions: react, copy, reply, reply in thread, forward, pin, edit/delete (yours) or report (others').
- **Right-click a message** for: copy link, copy event ID, view source.
- Scroll up to load older history. A room that shows fewer messages than fit on screen loads older ones by itself until it fills (or reaches its start); scrolling up over it asks for more. **PageUp/PageDown** scroll from the message box; **Ctrl+End** jumps to the bottom.
- Click an image to view it large; scroll to zoom in, drag to move it, and click it again (or press Esc) to close.

## Sidebars

Four optional panels on the right. Open any combination; each one is resizable and stays open across restarts.

- **Pinned**: the room's pinned messages with who sent them and when. Click one to jump to it; the pin button on a row unpins it.

- **Threads**: every thread in the room, most recently active first. See [Threads](threads.md).
- **Mentions** (**Ctrl/⌘+I**): every message that mentioned you, across all rooms. See [Notifications](notifications.md#mentions-inbox).
- **Users**: the member list with roles, presence dots and a filter box. Hide it with its panel button, the people button in the room header, or **Ctrl/⌘+]**; while hidden, a slim rail on the right edge shows everyone as small avatars with presence dots (hover for the name, click for the profile) and has the button to bring the list back.

## Status bar

Along the bottom:

- **⚙**: opens Settings.
- **Your account and the room** (in a thread, `#room › thread title`), with your role as a badge: **@ op** (admin) or **+ mod** (moderator).
- The member count, and whether the room is encrypted.
- **Windows**: shown when you have more than one, as `0:general* 1:dev`. Click one to switch. `[prefix]` appears after Ctrl+B. See [Panes](panes-and-windows.md).
- Connection: `synced`, the server lag in ms, or `reconnecting…` in red.
- **verified / unverified**: click to open Security settings. "key backup not connected" means old keys are available but not being used; click it.

## Window title

The title shows unread count, room, thread, space, your account and member count, e.g. `(3) #general · MySpace — @me:example.org · 12 members — FluxChat`.

## Command palette

**Ctrl/⌘+K** opens a palette:

- Type a room name to jump to it.
- Matching actions are listed under the rooms: settings tabs, create room, themes, split pane and more.
- Start with `>` to search actions only.
- Use **↑ ↓** to choose, **Enter** to run, **Esc** to close.
