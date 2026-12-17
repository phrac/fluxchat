//! Settings → Shortcuts and Settings → Help & About.
//!
//! `shortcut_groups` is the one list of keyboard shortcuts the app shows
//! (this tab, `/keys`): add a row here with every new binding.

use iced::widget::{column, container, row, text, Space};
use iced::{Element, Fill, Length};

use crate::message::Message;
use crate::state::FluxChat;
use crate::theme;
use crate::ui::{self, Tone};
use crate::view::MONO;

/// Where the manual and the issue tracker live.
const MANUAL_URL: &str = "https://github.com/phrac/fluxchat/tree/main/docs";
const ISSUES_URL: &str = "https://github.com/phrac/fluxchat/issues";

/// Width of the keys column in the shortcut list.
const KEYS_WIDTH: f32 = 230.0;

/// The platform's command key as shortcuts are written here: both it and
/// Ctrl work on macOS, so the Mac spelling shows the one people reach for.
pub(crate) fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") { "\u{2318}" } else { "Ctrl" }
}

/// The keys that close the pane / window / side panel in front. Ctrl+W is
/// "delete the word before the cursor" to anyone who lives in a terminal,
/// so off the Mac it takes Shift.
pub(crate) fn close_view_keys() -> &'static str {
    if cfg!(target_os = "macos") { "\u{2318}+W" } else { "Ctrl+Shift+W" }
}

pub(crate) struct ShortcutGroup {
    pub title: &'static str,
    /// (keys, what they do)
    pub rows: Vec<(String, &'static str)>,
}

/// Every keyboard shortcut, grouped as the Shortcuts tab shows them.
pub(crate) fn shortcut_groups() -> Vec<ShortcutGroup> {
    let m = mod_key();
    let k = |keys: &str| keys.replace("Mod", m);
    vec![
        ShortcutGroup {
            title: "Anywhere",
            rows: vec![
                (k("Mod+K"), "Jump to a room, or run an action (> actions only, < what you've sent)"),
                (k("Mod+F"), "Search this room"),
                (k("Mod+I"), "Mentions"),
                (k("Mod+["), "Show or hide the room list"),
                (k("Mod+]"), "Show or hide the member list"),
                (k("Mod+Shift+G"), "Gallery of this room's media and files"),
                (k("Mod+Shift+H"), "Hide or show images in this room"),
                ("Ctrl+R".into(), "Search what you've sent (prompt history)"),
                ("Esc".into(), "Close whatever is in front"),
            ],
        },
        ShortcutGroup {
            title: "Rooms",
            rows: vec![
                ("Ctrl+Tab".into(), "Back to the room you were in before; keep Ctrl held and press Tab again to go further back"),
                ("Ctrl+Shift+Tab".into(), "The other way through recent rooms"),
                ("Alt+1 \u{2026} 9".into(), "The first nine rooms in the room list"),
                ("Alt+\u{2191} / \u{2193}".into(), "Previous / next room"),
                ("Alt+Shift+\u{2191} / \u{2193}".into(), "Previous / next unread room"),
                (close_view_keys().into(), "Close the pane in front; with one pane, the window or the open side panel"),
                (k("Mod+click"), "Open a room or thread from a list to the right (so does a middle click)"),
            ],
        },
        ShortcutGroup {
            title: "Writing",
            rows: vec![
                ("Enter".into(), "Send (Shift+Enter for a new line; Preferences can swap them)"),
                ("\u{2191}".into(), "Edit your last message, when the box is empty"),
                ("Tab".into(), "Complete a /command, @name or :emoji: (again for the next match)"),
                ("PageUp / PageDown".into(), "Scroll the messages"),
                ("Ctrl+End".into(), "Jump to the newest message"),
                ("Ctrl+U".into(), "Clear the box"),
                (k("Mod+V"), "Paste text, or an image or files from the clipboard"),
                ("Shift+Insert".into(), "Paste (Ctrl+Insert copies, Shift+Delete cuts)"),
            ],
        },
        ShortcutGroup {
            title: "Reading",
            rows: vec![
                (k("Mod+C"), "Copy the selected text"),
                (k("Mod+A"), "Select all the text of the message under the pointer"),
                ("\u{2190} / \u{2192}".into(), "Previous / next image, in the gallery's viewer"),
                ("+ / - / 0".into(), "Zoom an open image in, out, or back to fitted (or scroll over it)"),
            ],
        },
        ShortcutGroup {
            title: "Panes and windows (Ctrl+B, then)",
            rows: vec![
                ("%".into(), "Split side by side"),
                ("\"".into(), "Split stacked"),
                ("x".into(), "Close the pane"),
                ("z".into(), "Zoom the pane to the whole window, and back"),
                ("o".into(), "Next pane"),
                ("Arrows or h j k l".into(), "Move to the pane in that direction"),
                ("c".into(), "New window"),
                ("n / p".into(), "Next / previous window"),
                ("0 \u{2026} 9".into(), "Window by number"),
                ("&".into(), "Close the window"),
                ("?".into(), "This list, in short"),
            ],
        },
    ]
}

impl FluxChat {
    pub(crate) fn view_settings_shortcuts(&self) -> Element<'_, Message> {
        let c = theme::colors();
        let mut col = column![].spacing(6);
        for (i, group) in shortcut_groups().into_iter().enumerate() {
            if i > 0 {
                col = col.push(Space::new().height(8));
            }
            col = col.push(ui::section_label(group.title));
            for (keys, what) in group.rows {
                col = col.push(
                    row![
                        text(keys).font(MONO).size(12).color(c.text_bright).width(Length::Fixed(KEYS_WIDTH)),
                        text(what).font(MONO).size(12).color(c.text_muted)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                            .width(Fill),
                    ]
                    .spacing(12),
                );
            }
        }
        col.into()
    }

    pub(crate) fn view_settings_about(&self) -> Element<'_, Message> {
        let c = theme::colors();
        let line = |label: &'static str, value: String| -> Element<'_, Message> {
            row![
                text(label).font(MONO).size(12).color(c.text_dim).width(Length::Fixed(110.0)),
                text(value).font(MONO).size(12).color(c.text_normal)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                    .width(Fill),
            ]
            .spacing(12)
            .into()
        };

        // Version, and the newer release if the daily check found one.
        let mut version = column![
            row![
                text("fluxchat").font(MONO).size(15).color(c.text_bright),
                text(format!("v{}", env!("CARGO_PKG_VERSION"))).font(MONO).size(13).color(c.text_muted),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center),
        ]
        .spacing(8);
        if let Some(newer) = &self.update_available {
            let page = format!("{}/tag/v{newer}", fluxchat_core::release::RELEASES_PAGE);
            version = version.push(
                row![
                    text(format!("v{newer} is available")).font(MONO).size(12).color(c.yellow).width(Fill),
                    ui::btn("Open the release page", Tone::Primary, Some(Message::OpenUrl(page))),
                ]
                .spacing(12)
                .align_y(iced::Alignment::Center),
            );
        }

        let mut session = column![line("Signed in as", self.user_id.clone())].spacing(6);
        if let Some(server) = self.user_id.split_once(':').map(|(_, server)| server) {
            session = session.push(line("Server", server.to_string()));
        }
        if let Some(device) = &self.device_id {
            session = session.push(line("Session ID", device.clone()));
        }

        let help = row![
            ui::btn("User manual", Tone::Secondary, Some(Message::OpenUrl(MANUAL_URL.into()))),
            ui::btn("Keyboard shortcuts", Tone::Secondary,
                Some(Message::OpenModal(crate::state::Modal::Settings { tab: "shortcuts".into() }))),
            ui::btn("Report a problem", Tone::Secondary, Some(Message::OpenUrl(ISSUES_URL.into()))),
        ]
        .spacing(8);

        let files = row![
            ui::btn("Open the log folder", Tone::Secondary, Some(Message::OpenLogs)),
            ui::btn("Open the data folder", Tone::Secondary, Some(Message::OpenDataDir)),
        ]
        .spacing(8);

        let cache_note = match self.media_cache_cleared {
            Some(bytes) => format!("Cleared: {} freed.", megabytes(bytes)),
            None => "Images, thumbnails and previews kept on this computer so they open at once. \
                     Clearing frees the space; they download again when you next look at them."
                .to_string(),
        };
        let cache = column![
            ui::hint(cache_note),
            ui::btn("Clear the media cache", Tone::Secondary, Some(Message::ClearMediaCache)),
        ]
        .spacing(8);

        column![
            ui::card(version).width(Fill),
            ui::section_label("This session"),
            ui::card(session).width(Fill),
            ui::section_label("Help"),
            help,
            ui::hint("When something goes wrong, the log file is the first thing to attach to a report."),
            files,
            ui::section_label("Storage"),
            container(cache).width(Fill),
        ]
        .spacing(ui::GAP)
        .into()
    }
}

/// "12.3 MB" (or "0.4 MB": never bytes, nobody counts a cache in those).
pub(crate) fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pane_key_is_in_the_shortcut_list() {
        let groups = shortcut_groups();
        let panes = groups.iter().find(|g| g.title.starts_with("Panes")).expect("the panes group");
        let listed: String = panes.rows.iter().map(|(keys, _)| keys.as_str()).collect::<Vec<_>>().join(" ");
        for key in ["%", "\"", "x", "z", "o", "h", "j", "k", "l", "c", "n", "p", "&", "?"] {
            assert!(crate::panes::tmux_command(key).is_some(), "{key} is not a pane command any more");
            assert!(listed.contains(key), "Ctrl+B {key} is missing from the shortcut list");
        }
    }

    /// The Settings dialog's content column: 800 wide less the tab list and padding.
    const TAB_WIDTH: f32 = 800.0 - 176.0 - 22.0 - 14.0 - 12.0;

    #[tokio::test]
    async fn the_help_tabs_fit_the_settings_dialog() {
        let mut app = crate::panes::flow_tests::app();
        app.user_id = "@someone-with-a-long-name:matrix.example.org".into();
        app.device_id = Some("ABCDEFGHIJ".into());
        app.update_available = Some("9.9.9".into());
        app.media_cache_cleared = Some(42 * 1024 * 1024);
        for (name, body) in [("shortcuts", app.view_settings_shortcuts()), ("about", app.view_settings_about())] {
            let bench = crate::view::bench::Bench::new(body, (TAB_WIDTH, 4000.0)).await;
            let leaves = bench.leaves();
            assert!(leaves.len() > 8, "{name}: {} leaves", leaves.len());
            for leaf in leaves {
                assert!(leaf.x >= 0.0 && leaf.x + leaf.width <= TAB_WIDTH + 0.5, "{name}: runs past the dialog: {leaf:?}");
            }
        }
    }

    #[test]
    fn shortcuts_are_spelled_for_this_platform() {
        let groups = shortcut_groups();
        let all: Vec<&str> = groups.iter().flat_map(|g| g.rows.iter().map(|(keys, _)| keys.as_str())).collect();
        assert!(all.iter().all(|keys| !keys.contains("Mod")), "a placeholder was left in: {all:?}");
        assert!(all.contains(&close_view_keys()));
        assert!(all.iter().any(|keys| *keys == format!("{}+K", mod_key())));
        // No shortcut is listed twice.
        let mut seen = std::collections::HashSet::new();
        for keys in &all {
            assert!(seen.insert(*keys), "{keys} is listed twice");
        }
        assert_eq!(megabytes(0), "0.0 MB");
        assert_eq!(megabytes(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
    }
}
