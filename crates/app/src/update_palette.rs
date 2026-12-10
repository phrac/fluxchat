//! The command palette / room switcher (Ctrl/Cmd+K): what it lists (a
//! child module of `update`).

use super::*;

impl FluxChat {
    /// Get room IDs matching the quick switcher query (fuzzy match on room name).
    /// Rooms for the Ctrl+K switcher: ranked by match quality (name prefix,
    /// word prefix, substring, space name), unread rooms first on ties.
    /// An empty query lists unread rooms, then the rest in sidebar order.
    /// Command palette rows for the current query: rooms, then actions.
    /// A leading `>` searches actions only.
    pub(crate) fn palette_items(&self) -> Vec<crate::state::PaletteItem> {
        use crate::state::PaletteItem;
        let raw = self.quick_switcher_query.trim();
        // `<`: your prompts (history and snippets), Ctrl+R.
        if let Some(rest) = raw.strip_prefix('<') {
            return self.matching_prompts(rest.trim()).into_iter()
                .map(|(text, name)| PaletteItem::Prompt(text, name))
                .collect();
        }
        let (actions_only, query) = match raw.strip_prefix('>') {
            Some(rest) => (true, rest.trim().to_lowercase()),
            None => (false, raw.to_lowercase()),
        };
        let mut items: Vec<PaletteItem> = Vec::new();
        if !actions_only {
            items.extend(self.quick_switcher_matches().into_iter().map(PaletteItem::Room));
        }
        if actions_only || !query.is_empty() {
            let words: Vec<&str> = query.split_whitespace().collect();
            let matches = |label: &str| {
                let l = label.to_lowercase();
                words.iter().all(|w| l.contains(w))
            };
            let limit = if actions_only { 30 } else { PALETTE_ACTION_LIMIT };
            items.extend(self.palette_actions().into_iter()
                .filter(|a| matches(&a.label))
                .take(limit)
                .map(PaletteItem::Action));
        }
        items
    }

    /// Every action the palette offers right now (room actions only with a
    /// room open, pane / window actions only where they'd do something).
    pub(super) fn palette_actions(&self) -> Vec<crate::state::PaletteAction> {
        use crate::state::{Modal, PaletteAction as A};
        let settings = |tab: &str| Message::OpenModal(Modal::Settings { tab: tab.into() });
        let mut panes = Vec::new();
        if self.window().grid.len() > 1 {
            panes.push(A::new("Close pane", "Ctrl+B x", Message::PaneClose(None)));
            panes.push(if self.window().grid.maximized().is_some() {
                A::new("Restore panes", "Unzoom  Ctrl+B z", Message::PaneZoom)
            } else {
                A::new("Zoom pane", "Fill the window  Ctrl+B z", Message::PaneZoom)
            });
        }
        if self.windows.len() > 1 {
            panes.push(A::new("Next window", "Ctrl+B n", Message::WindowNext));
            panes.push(A::new("Previous window", "Ctrl+B p", Message::WindowPrev));
            panes.push(A::new("Close window", "Ctrl+B &", Message::WindowClose));
        }
        let mut v = vec![
            A::new("Settings", "Account, devices and more", settings("account")),
            A::new("Preferences", "Timeline, composer and privacy", settings("preferences")),
            A::new("Appearance", "Theme, fonts and text size", settings("appearance")),
            A::new("Notification settings", "Desktop alerts and account rules", settings("notifications")),
            A::new("Voice & video settings", "Microphone, speaker, audio processing", settings("voice")),
            A::new("Security", "Encryption, backup and recovery", settings("security")),
            A::new("Keyboard shortcuts", "Every shortcut, in one list", settings("shortcuts")),
            A::new("Help & About", "Version, manual, logs, clear the media cache", settings("about")),
            A::new(if self.room_list_collapsed { "Show room list" } else { "Hide room list" }, "More room for panes  Ctrl/\u{2318}+[", Message::ToggleRoomList),
            A::new("Create room", "Start a new room or space", Message::OpenModal(Modal::CreateRoom)),
            A::new("New direct message", "Start a conversation", Message::OpenModal(Modal::CreateDm)),
            A::new("Explore rooms", "Search the public room directory", Message::OpenModal(Modal::Directory)),
            A::new("Mentions", "Messages that mention you or match a keyword", Message::ToggleMentions),
            A::new("Agent runs", "Every AI agent run across rooms", Message::OpenModal(Modal::Runs)),
            A::new("Watch agent runs in a window", "Tile active runs; new ones join as they start", Message::WatchRunsWindow),
            A::new("Split pane side by side", "Ctrl+B %", Message::PaneSplit(iced::widget::pane_grid::Axis::Vertical)),
            A::new("Split pane stacked", "Ctrl+B \"", Message::PaneSplit(iced::widget::pane_grid::Axis::Horizontal)),
            A::new("New window", "Ctrl+B c", Message::WindowNew),
            A::new("Pane shortcuts", "Ctrl+B ?", Message::ShowTmuxHelp),
            A::new(if self.compact_mode { "Comfortable layout" } else { "Compact layout" },
                "Toggle compact message rows", Message::SetCompactMode(!self.compact_mode)),
            {
                let mut p = self.prefs.clone();
                p.twelve_hour = !p.twelve_hour;
                A::new(if self.prefs.twelve_hour { "Use 24-hour clock" } else { "Use 12-hour clock" },
                    "Timestamp format", Message::SetPrefs(Box::new(p)))
            },
        ];
        v.extend(panes);
        if let Some(room) = self.active_real_room().map(str::to_string) {
            v.extend([
                A::new("Room settings", "Name, security, roles", Message::OpenModal(Modal::RoomSettings)),
                A::new("Invite people", "Invite to this room", Message::OpenModal(Modal::Invite)),
                A::new("Search messages", "Search this room", Message::ToggleSearch),
                A::new("Gallery", "Images, videos and files  Ctrl/\u{2318}+Shift+G", Message::OpenGallery(crate::state::GalleryTab::Media)),
                A::new(if self.room_media_hidden(&room) { "Show images in this room" } else { "Hide images in this room" },
                    "Images, videos and link thumbnails  Ctrl/\u{2318}+Shift+H", Message::ToggleRoomMedia(Some(room.clone()))),
                A::new(if self.threads_open { "Hide threads" } else { "Show threads" }, "Threads sidebar", Message::ToggleThreads),
                A::new(if self.show_member_list { "Hide members" } else { "Show members" }, "Member list  Ctrl/\u{2318}+]", Message::ToggleMemberList),
                A::new("Mark as read", "Clear this room's unread count", Message::ContextMenuAction("mark_read".into(), room.clone())),
                A::new("Leave room", "Leave this room", Message::AskLeaveRoom(room)),
            ]);
        }
        for theme in &self.available_themes {
            if theme.name != self.active_theme_name {
                v.push(A::new_owned(format!("Theme: {}", theme.name), if theme.dark { "Dark theme" } else { "Light theme" },
                    Message::SetTheme(theme.name.clone())));
            }
        }
        v
    }

    pub(crate) fn quick_switcher_matches(&self) -> Vec<String> {
        let query = self.quick_switcher_query.trim().to_lowercase();
        let unread = |r: &fluxchat_core::RoomInfo| {
            !self.read_rooms.contains(&r.room_id) && r.unread_count > 0
        };
        if query.is_empty() {
            let mut rooms: Vec<&fluxchat_core::RoomInfo> = self.rooms.iter().collect();
            rooms.sort_by_key(|r| !unread(r));
            return rooms.iter().take(10).map(|r| r.room_id.clone()).collect();
        }
        let mut scored: Vec<(u8, bool, &fluxchat_core::RoomInfo)> = self.rooms.iter()
            .filter_map(|r| {
                let name = r.name.to_lowercase();
                let score = if name.starts_with(&query) {
                    0
                } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&query)) {
                    1
                } else if name.contains(&query) || r.room_id.to_lowercase().contains(&query) {
                    2
                } else if r.space_name.as_ref().is_some_and(|s| s.to_lowercase().contains(&query)) {
                    3
                } else {
                    return None;
                };
                Some((score, !unread(r), r))
            })
            .collect();
        scored.sort_by_key(|(score, read, r)| (*score, *read, r.name.to_lowercase()));
        scored.iter().take(10).map(|(_, _, r)| r.room_id.clone()).collect()
    }
}
