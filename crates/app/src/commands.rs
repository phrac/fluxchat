//! Slash command system for the Iced app.
//!
//! Each command produces a `CommandResult` that the update loop translates
//! into Messages. This keeps commands decoupled from UI framework details.

use crate::message::Message;
use crate::state::FluxChat;

/// Result of executing a slash command.
pub enum CommandResult {
    /// Command handled — emit these messages.
    Messages(Vec<Message>),
    /// Rewrite the input text and send as a normal message.
    Rewrite(String),
    /// Show feedback text to the user.
    Help(String),
    /// Do nothing.
    Noop,
}

/// A registered slash command.
pub struct Command {
    pub name: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
    pub needs_room: bool,
}

/// Every registered command (for dispatch, /help and autocomplete).
static COMMANDS: &[Command] = &[
    Command { name: "/help", usage: "[command]", description: "Show available commands", needs_room: false },
    Command { name: "/settings", usage: "", description: "Open settings", needs_room: false },
    Command { name: "/account", usage: "", description: "Open account settings", needs_room: false },
    Command { name: "/sessions", usage: "", description: "Open sessions settings", needs_room: false },
    Command { name: "/security", usage: "", description: "Open security settings", needs_room: false },
    Command { name: "/join", usage: "<room>", description: "Join a room", needs_room: false },
    Command { name: "/create", usage: "[name]", description: "Create a new room", needs_room: false },
    Command { name: "/leave", usage: "", description: "Leave the current room", needs_room: true },
    Command { name: "/part", usage: "", description: "Leave the current room", needs_room: true },
    Command { name: "/topic", usage: "[new topic]", description: "View or set room topic", needs_room: true },
    Command { name: "/me", usage: "<action>", description: "Send an emote", needs_room: true },
    Command { name: "/nick", usage: "<name>", description: "Change your display name", needs_room: false },
    Command { name: "/msg", usage: "<user> <message>", description: "Send a direct message", needs_room: false },
    Command { name: "/invite", usage: "<user>", description: "Invite user to room", needs_room: true },
    Command { name: "/kick", usage: "<user> [reason]", description: "Kick user from room", needs_room: true },
    Command { name: "/ban", usage: "<user> [reason]", description: "Ban user from room", needs_room: true },
    Command { name: "/op", usage: "<user> [level]", description: "Set user power level", needs_room: true },
    Command { name: "/deop", usage: "<user>", description: "Remove user power level", needs_room: true },
    Command { name: "/mute", usage: "", description: "Mute room notifications", needs_room: true },
    Command { name: "/unmute", usage: "", description: "Unmute room notifications", needs_room: true },
    Command { name: "/threads", usage: "", description: "Toggle threads panel", needs_room: true },
    Command { name: "/notices", usage: "", description: "Toggle notices panel", needs_room: false },
    Command { name: "/search", usage: "", description: "Toggle search", needs_room: true },
    Command { name: "/members", usage: "", description: "Toggle member list", needs_room: true },
    Command { name: "/pins", usage: "", description: "Toggle pinned messages", needs_room: true },
    Command { name: "/gallery", usage: "", description: "Images and videos in this room or thread", needs_room: true },
    Command { name: "/files", usage: "", description: "Files in this room or thread", needs_room: true },
    Command { name: "/images", usage: "[on|off]", description: "Hide or show this room's images and videos", needs_room: true },
    Command { name: "/clear", usage: "", description: "Clear scrollback", needs_room: true },
    Command { name: "/refresh", usage: "", description: "Drop cached Timeline and rebuild from event cache", needs_room: true },
    Command { name: "/shrug", usage: "[text]", description: r"Append ¯\_(ツ)_/¯", needs_room: true },
    Command { name: "/tableflip", usage: "[text]", description: "Append (╯°□°)╯︵ ┻━┻", needs_room: true },
    Command { name: "/unflip", usage: "[text]", description: "Append ┬─┬ノ( º _ ºノ)", needs_room: true },
    Command { name: "/lenny", usage: "[text]", description: "Append ( ͡° ͜ʖ ͡°)", needs_room: true },
    Command { name: "/spoiler", usage: "<text>", description: "Send a spoiler", needs_room: true },
    Command { name: "/timestamp", usage: "[short|full|off]", description: "Set timestamp format", needs_room: false },
    Command { name: "/compact", usage: "", description: "Toggle compact mode", needs_room: false },
    Command { name: "/joinpart", usage: "", description: "Toggle join/part messages", needs_room: false },
    Command { name: "/zoom", usage: "[50-200]", description: "Set UI zoom level", needs_room: false },
    Command { name: "/knock", usage: "<room> [reason]", description: "Request to join a room", needs_room: false },
    Command { name: "/report", usage: "<event_id> [reason]", description: "Report a message", needs_room: true },
    Command { name: "/location", usage: "<lat> <lon> [description]", description: "Share a location", needs_room: true },
    Command { name: "/quit", usage: "", description: "Log out", needs_room: false },
    Command { name: "/gif", usage: "<query>", description: "Search and send a GIF", needs_room: true },
    Command { name: "/giphykey", usage: "<key>", description: "Set Giphy API key", needs_room: false },
    Command { name: "/attach", usage: "", description: "Attach a file", needs_room: true },
    Command { name: "/forward", usage: "", description: "Forward a message", needs_room: true },
    Command { name: "/ignore", usage: "<user>", description: "Ignore a user", needs_room: false },
    Command { name: "/unignore", usage: "<user>", description: "Unignore a user", needs_room: false },
    Command { name: "/whois", usage: "<user>", description: "Show user info", needs_room: false },
    Command { name: "/query", usage: "<user>", description: "Open DM with user", needs_room: false },
    Command { name: "/status", usage: "[message]", description: "Set your status", needs_room: false },
    Command { name: "/users", usage: "[query]", description: "Search user directory", needs_room: false },
    Command { name: "/directory", usage: "[query]", description: "Browse public rooms", needs_room: false },
    Command { name: "/highlight", usage: "<word>", description: "Add highlight word", needs_room: false },
    Command { name: "/unhighlight", usage: "<word>", description: "Remove highlight word", needs_room: false },
    Command { name: "/slap", usage: "<user>", description: "Slap someone with a trout", needs_room: true },
    Command { name: "/troutslap", usage: "<user>", description: "Slap someone with a trout", needs_room: true },
    Command { name: "/poll", usage: "<question> | <opt1> | <opt2>...", description: "Create a poll", needs_room: true },
    Command { name: "/pollend", usage: "", description: "End the current poll", needs_room: true },
    Command { name: "/away", usage: "[message]", description: "Set away status", needs_room: false },
    Command { name: "/rotatekeys", usage: "", description: "Rotate encryption keys for this room", needs_room: true },
    Command { name: "/unban", usage: "<user>", description: "Unban a user from the room", needs_room: true },
    Command { name: "/roomname", usage: "<name>", description: "Set the room name", needs_room: true },
    Command { name: "/html", usage: "<html>", description: "Send a message as raw HTML", needs_room: true },
    Command { name: "/plain", usage: "<text>", description: "Send without markdown formatting", needs_room: true },
    Command { name: "/upgraderoom", usage: "<version>", description: "Upgrade room to a new version", needs_room: true },
    Command { name: "/devtools", usage: "", description: "Open developer tools", needs_room: true },
    Command { name: "/logs", usage: "", description: "Open the folder with fluxchat's log file", needs_room: false },
    Command { name: "/keys", usage: "", description: "List every keyboard shortcut", needs_room: false },
    Command { name: "/about", usage: "", description: "Version, manual, logs and storage", needs_room: false },
    Command { name: "/snippet", usage: "<name> <text>", description: "Save a prompt to reuse (Ctrl+R); no text lists them", needs_room: false },
    Command { name: "/unsnippet", usage: "<name>", description: "Remove a saved prompt", needs_room: false },
];

/// All registered commands.
pub fn all_commands() -> &'static [Command] {
    COMMANDS
}

/// Dispatch a slash command from the input text.
pub fn dispatch(input: &str, state: &FluxChat) -> CommandResult {
    // Room commands act on the parent room when a thread tab is open.
    let current_room: Option<String> = state.active_real_room().map(str::to_string);
    let trimmed = input.trim();
    let (cmd, args) = match trimmed.split_once(' ') {
        Some((c, a)) => (c, a.trim()),
        None => (trimmed, ""),
    };

    if current_room.is_none() && all_commands().iter().any(|c| c.name == cmd && c.needs_room) {
        return CommandResult::Help(format!("{cmd} needs a room selected"));
    }

    match cmd {
        "/help" => {
            let cmds = all_commands();
            if args.is_empty() {
                let help = cmds
                    .iter()
                    .map(|c| format!("{} {} — {}", c.name, c.usage, c.description))
                    .collect::<Vec<_>>()
                    .join("\n");
                CommandResult::Help(help)
            } else {
                let target = if args.starts_with('/') { args } else { &format!("/{args}") };
                match cmds.iter().find(|c| c.name == target) {
                    Some(c) => CommandResult::Help(format!("{} {} — {}", c.name, c.usage, c.description)),
                    None => CommandResult::Help(format!("Unknown command: {target}")),
                }
            }
        }

        // --- UI commands ---
        "/settings" => CommandResult::Messages(vec![Message::OpenModal(
            crate::state::Modal::Settings { tab: "account".into() },
        )]),
        "/account" => CommandResult::Messages(vec![Message::OpenModal(
            crate::state::Modal::Settings { tab: "account".into() },
        )]),
        "/sessions" => CommandResult::Messages(vec![Message::OpenModal(
            crate::state::Modal::Settings { tab: "sessions".into() },
        )]),
        "/security" => CommandResult::Messages(vec![Message::OpenModal(
            crate::state::Modal::Settings { tab: "security".into() },
        )]),
        "/create" => CommandResult::Messages(vec![Message::OpenModal(
            crate::state::Modal::CreateRoom,
        )]),
        "/threads" => CommandResult::Messages(vec![Message::ToggleThreads]),
        "/notices" => CommandResult::Messages(vec![Message::ToggleNotices]),
        "/search" => CommandResult::Messages(vec![Message::ToggleSearch]),
        "/members" => CommandResult::Messages(vec![Message::ToggleMemberList]),
        "/pins" => CommandResult::Messages(vec![Message::TogglePins]),
        "/gallery" => CommandResult::Messages(vec![Message::OpenGallery(crate::state::GalleryTab::Media)]),
        "/files" => CommandResult::Messages(vec![Message::OpenGallery(crate::state::GalleryTab::Files)]),
        "/images" => {
            let hidden = current_room.as_deref().is_some_and(|r| state.room_media_hidden(r));
            let want_hidden = match args.to_ascii_lowercase().as_str() {
                "" => !hidden,
                "on" | "show" => false,
                "off" | "hide" => true,
                _ => return CommandResult::Help("Usage: /images [on|off]".into()),
            };
            if want_hidden == hidden {
                CommandResult::Noop
            } else {
                CommandResult::Messages(vec![Message::ToggleRoomMedia(current_room.clone())])
            }
        }
        "/quit" => CommandResult::Messages(vec![Message::Logout]),

        // --- Prefs ---
        "/timestamp" => {
            let fmt = match args {
                "short" | "full" | "off" => args.to_string(),
                _ => {
                    // Cycle
                    match state.timestamp_format.as_str() {
                        "short" => "full".into(),
                        "full" => "off".into(),
                        _ => "short".into(),
                    }
                }
            };
            CommandResult::Messages(vec![
                Message::SetTimestampFormat(fmt.clone()),
                Message::Noop, // clear input handled by caller
            ])
        }
        "/compact" => CommandResult::Messages(vec![Message::ToggleCompactMode]),
        "/joinpart" => CommandResult::Messages(vec![Message::ToggleJoinPart]),
        "/zoom" => {
            let level = if args.is_empty() {
                match state.zoom_level {
                    z if z < 100 => 100,
                    100 => 110,
                    110 => 125,
                    125 => 150,
                    _ => 100,
                }
            } else if let Ok(l) = args.parse::<u32>() {
                if (50..=200).contains(&l) {
                    l
                } else {
                    return CommandResult::Help("Zoom must be between 50 and 200".into());
                }
            } else {
                return CommandResult::Help("Usage: /zoom [50-200]".into());
            };
            CommandResult::Messages(vec![Message::SetZoomLevel(level)])
        }

        // --- Room commands (async) ---
        "/join" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /join <room>".into());
            }
            CommandResult::Messages(vec![Message::JoinRoom(args.to_string())])
        }
        "/knock" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /knock <room> [reason]".into());
            }
            let mut parts = args.splitn(2, ' ');
            let room = parts.next().unwrap().to_string();
            let reason = parts.next().map(|s| s.to_string());
            CommandResult::Messages(vec![Message::KnockRoom(room, reason)])
        }
        "/location" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /location <lat> <lon> [description]".into());
            }
            let parts: Vec<&str> = args.splitn(3, ' ').collect();
            if parts.len() < 2 {
                return CommandResult::Help("Usage: /location <lat> <lon> [description]".into());
            }
            let lat = match parts[0].parse::<f64>() {
                Ok(v) if (-90.0..=90.0).contains(&v) => v,
                _ => return CommandResult::Help("Latitude must be a number from -90 to 90".into()),
            };
            let lon = match parts[1].parse::<f64>() {
                Ok(v) if (-180.0..=180.0).contains(&v) => v,
                _ => return CommandResult::Help("Longitude must be a number from -180 to 180".into()),
            };
            let geo_uri = format!("geo:{lat},{lon}");
            CommandResult::Messages(vec![Message::SendLocation(geo_uri)])
        }
        "/report" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /report <event_id> [reason]".into());
            }
            let (event_id, reason) = args.split_once(' ').unwrap_or((args, ""));
            let room_id = current_room.clone().unwrap_or_default();
            CommandResult::Messages(vec![
                Message::OpenModal(crate::state::Modal::Report { event_id: event_id.to_string(), room_id }),
                Message::ReportReasonChanged(reason.trim().to_string()),
            ])
        }
        "/leave" | "/part" => {
            if let Some(room_id) = &current_room {
                CommandResult::Messages(vec![Message::AskLeaveRoom(room_id.clone())])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/invite" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /invite <user>".into());
            }
            if let Some(room_id) = &current_room {
                CommandResult::Messages(vec![Message::InviteUser(room_id.clone(), args.to_string())])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/kick" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /kick <user> [reason]".into());
            }
            if let Some(room_id) = &current_room {
                let (user_id, rest) = split_user_arg(args, room_id, state);
                let reason = (!rest.is_empty()).then(|| rest.to_string());
                CommandResult::Messages(vec![Message::KickUser(room_id.clone(), user_id, reason)])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/ban" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /ban <user> [reason]".into());
            }
            if let Some(room_id) = &current_room {
                let (user_id, rest) = split_user_arg(args, room_id, state);
                let reason = (!rest.is_empty()).then(|| rest.to_string());
                CommandResult::Messages(vec![Message::BanUser(room_id.clone(), user_id, reason)])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/topic" => {
            if let Some(room_id) = &current_room {
                if args.is_empty() {
                    // Show current topic
                    let topic = state.rooms.iter()
                        .find(|r| r.room_id == *room_id)
                        .and_then(|r| r.topic.clone())
                        .unwrap_or_else(|| "(no topic)".into());
                    CommandResult::Help(format!("Topic: {topic}"))
                } else {
                    CommandResult::Messages(vec![Message::SetTopic(room_id.clone(), args.to_string())])
                }
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/nick" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /nick <name>".into());
            }
            CommandResult::Messages(vec![Message::SetNick(args.to_string())])
        }
        "/msg" => {
            let parts: Vec<&str> = args.splitn(2, ' ').collect();
            if parts.len() < 2 {
                return CommandResult::Help("Usage: /msg <user> <message>".into());
            }
            CommandResult::Messages(vec![Message::SendDm(parts[0].to_string(), parts[1].to_string())])
        }

        // --- Text rewrites ---
        "/me" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /me <action>".into())
            } else {
                // /me is special — we need to send as emote, not rewrite
                CommandResult::Rewrite(format!("/me {args}"))
            }
        }
        "/shrug" => CommandResult::Rewrite(
            if args.is_empty() { r"¯\_(ツ)_/¯".into() } else { format!(r"{args} ¯\_(ツ)_/¯") }
        ),
        "/tableflip" => CommandResult::Rewrite(
            if args.is_empty() { "(╯°□°)╯︵ ┻━┻".into() } else { format!("{args} (╯°□°)╯︵ ┻━┻") }
        ),
        "/unflip" => CommandResult::Rewrite(
            if args.is_empty() { "┬─┬ノ( º _ ºノ)".into() } else { format!("{args} ┬─┬ノ( º _ ºノ)") }
        ),
        "/lenny" => CommandResult::Rewrite(
            if args.is_empty() { "( ͡° ͜ʖ ͡°)".into() } else { format!("{args} ( ͡° ͜ʖ ͡°)") }
        ),
        "/spoiler" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /spoiler <text>".into())
            } else {
                CommandResult::Rewrite(format!("||{args}||"))
            }
        }

        // --- Op/deop ---
        "/op" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /op <user> [level]".into());
            }
            if let Some(room_id) = &current_room {
                let (user_id, rest) = split_user_arg(args, room_id, state);
                let level = if rest.is_empty() {
                    50
                } else {
                    match rest.parse::<i64>() {
                        Ok(l) if (0..=100).contains(&l) => l,
                        _ => return CommandResult::Help("Usage: /op <user> [level 0-100]".into()),
                    }
                };
                CommandResult::Messages(vec![Message::SetPowerLevel(room_id.clone(), user_id, level)])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }
        "/deop" => {
            if args.is_empty() {
                return CommandResult::Help("Usage: /deop <user>".into());
            }
            if let Some(room_id) = &current_room {
                let user_id = resolve_user_id(args, room_id, state);
                CommandResult::Messages(vec![Message::SetPowerLevel(room_id.clone(), user_id, 0)])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }

        // --- GIF ---
        "/gif" => {
            if args.is_empty() {
                CommandResult::Messages(vec![Message::ToggleGifs])
            } else {
                CommandResult::Messages(vec![Message::GifSearch(args.to_string())])
            }
        }
        "/giphykey" => {
            if args.is_empty() {
                if state.giphy_api_key.is_empty() {
                    CommandResult::Help("No Giphy API key set. Usage: /giphykey <key>".into())
                } else {
                    CommandResult::Help(format!("Giphy API key: {}...", state.giphy_api_key.chars().take(8).collect::<String>()))
                }
            } else {
                CommandResult::Messages(vec![Message::SetGiphyKey(args.to_string())])
            }
        }

        // --- File/Forward ---
        "/attach" => CommandResult::Messages(vec![Message::PickFile]),
        "/forward" => {
            CommandResult::Help("Select a message to forward first".into())
        }

        // --- User management ---
        "/ignore" => {
            if args.is_empty() {
                let list: Vec<_> = state.ignored_users.iter().cloned().collect();
                if list.is_empty() {
                    CommandResult::Help("No ignored users".into())
                } else {
                    CommandResult::Help(format!("Ignored: {}", list.join(", ")))
                }
            } else if state.ignored_users.contains(args) {
                // The message toggles: ignoring twice must not unignore.
                CommandResult::Help(format!("{args} is already ignored"))
            } else {
                CommandResult::Messages(vec![Message::ToggleIgnoreUser(args.to_string())])
            }
        }
        "/unignore" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /unignore <user>".into())
            } else if !state.ignored_users.contains(args) {
                CommandResult::Help(format!("{args} isn't ignored"))
            } else {
                CommandResult::Messages(vec![Message::ToggleIgnoreUser(args.to_string())])
            }
        }
        "/whois" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /whois <user>".into())
            } else {
                CommandResult::Messages(vec![Message::OpenModal(
                    crate::state::Modal::Profile { user_id: args.to_string() },
                )])
            }
        }
        "/query" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /query <user>".into())
            } else {
                CommandResult::Messages(vec![Message::SendDmToUser(args.to_string())])
            }
        }

        // --- Status ---
        "/status" | "/away" => {
            CommandResult::Messages(vec![Message::SetStatus { away: cmd == "/away", text: args.to_string() }])
        }

        // --- Encryption ---
        "/rotatekeys" => {
            if let Some(room_id) = state.active_real_room() {
                CommandResult::Messages(vec![Message::RotateRoomKeys(room_id.to_string())])
            } else {
                CommandResult::Help("No room selected".into())
            }
        }

        // --- Highlight ---
        "/snippet" => {
            match args.split_once(char::is_whitespace) {
                Some((name, text)) if !text.trim().is_empty() => {
                    CommandResult::Messages(vec![Message::SaveSnippet(name.to_string(), text.trim().to_string())])
                }
                _ if state.snippets.is_empty() => CommandResult::Help(
                    "No snippets yet. /snippet <name> <text> saves one; Ctrl+R finds it.".into(),
                ),
                _ => CommandResult::Help(state.snippets.iter()
                    .map(|(n, t)| format!("{n}: {}", t.lines().next().unwrap_or("")))
                    .collect::<Vec<_>>().join("\n")),
            }
        }
        "/unsnippet" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /unsnippet <name>".into())
            } else {
                CommandResult::Messages(vec![Message::SaveSnippet(args.to_string(), String::new())])
            }
        }
        "/highlight" => {
            if args.is_empty() {
                let words: Vec<_> = state.highlight_words.to_vec();
                if words.is_empty() {
                    CommandResult::Help("No highlight words. Usage: /highlight <word>".into())
                } else {
                    CommandResult::Help(format!("Highlights: {}", words.join(", ")))
                }
            } else {
                CommandResult::Messages(vec![Message::AddHighlight(args.to_string())])
            }
        }
        "/unhighlight" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /unhighlight <word>".into())
            } else {
                CommandResult::Messages(vec![Message::RemoveHighlight(args.to_string())])
            }
        }

        // --- Fun ---
        "/slap" | "/troutslap" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /slap <user>".into())
            } else {
                CommandResult::Rewrite(format!("/me slaps {args} around a bit with a large trout"))
            }
        }

        // --- Directory ---
        "/users" => {
            // The New message dialog searches the user directory.
            let mut messages = vec![
                Message::OpenModal(crate::state::Modal::CreateDm),
                Message::DmSearchChanged(args.to_string()),
            ];
            if !args.is_empty() {
                messages.push(Message::DmSearchSubmit);
            }
            CommandResult::Messages(messages)
        }
        "/directory" => {
            CommandResult::Messages(vec![
                Message::DirectorySearchChanged(args.to_string()),
                Message::OpenModal(crate::state::Modal::Directory),
            ])
        }

        // --- Polls ---
        "/poll" => {
            let mut parts = args.split('|').map(str::trim).filter(|p| !p.is_empty());
            let question = parts.next();
            let answers: Vec<String> = parts.map(str::to_string).collect();
            match question {
                Some(question) if (2..=fluxchat_core::timeline::POLL_MAX_ANSWERS).contains(&answers.len()) => {
                    CommandResult::Messages(vec![Message::PollCreate(question.to_string(), answers)])
                }
                _ => CommandResult::Help(format!(
                    "Usage: /poll <question> | <option1> | <option2>... (2 to {} options)",
                    fluxchat_core::timeline::POLL_MAX_ANSWERS,
                )),
            }
        }
        "/pollend" => CommandResult::Messages(vec![Message::PollEnd(None, None)]),
        "/logs" => CommandResult::Messages(vec![Message::OpenLogs]),
        "/keys" | "/shortcuts" => CommandResult::Messages(vec![Message::OpenModal(crate::state::Modal::Settings { tab: "shortcuts".into() })]),
        "/about" => CommandResult::Messages(vec![Message::OpenModal(crate::state::Modal::Settings { tab: "about".into() })]),

        // --- Mute/unmute ---
        "/mute" => CommandResult::Messages(vec![Message::MuteRoom]),
        "/unmute" => CommandResult::Messages(vec![Message::UnmuteRoom]),

        // --- Clear ---
        "/clear" => {
            // The view on screen (a thread key in thread views), not its room.
            if let Some(room_id) = &state.selected_room_id {
                CommandResult::Messages(vec![Message::SyncEvent(
                    crate::message::SyncEvent::MessagesUpdated(room_id.clone(), Vec::new()),
                )])
            } else {
                CommandResult::Noop
            }
        }

        // --- Refresh (drop + rebuild Timeline for current room) ---
        "/refresh" => {
            if state.selected_room_id.is_some() {
                CommandResult::Messages(vec![Message::RefreshTimeline])
            } else {
                CommandResult::Noop
            }
        }

        // --- Unban ---
        "/unban" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /unban <user>".into())
            } else {
                CommandResult::Messages(vec![Message::UnbanUser(args.to_string())])
            }
        }

        // --- Room name ---
        "/roomname" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /roomname <name>".into())
            } else {
                CommandResult::Messages(vec![Message::SetRoomName(args.to_string())])
            }
        }

        // --- Raw HTML ---
        "/html" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /html <html content>".into())
            } else {
                CommandResult::Messages(vec![Message::SendHtml(args.to_string())])
            }
        }

        // --- Plain text (no markdown) ---
        "/plain" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /plain <text>".into())
            } else {
                CommandResult::Messages(vec![Message::SendPlain(args.to_string())])
            }
        }

        // --- Dev tools ---
        "/devtools" => {
            CommandResult::Messages(vec![Message::OpenModal(crate::state::Modal::DevTools)])
        }

        // --- Upgrade room ---
        "/upgraderoom" => {
            if args.is_empty() {
                CommandResult::Help("Usage: /upgraderoom <version> (e.g., 11)".into())
            } else {
                CommandResult::Messages(vec![Message::UpgradeRoom(args.to_string())])
            }
        }

        _ => CommandResult::Help(format!("Unknown command: {cmd}. Type /help for commands.")),
    }
}

/// Get autocomplete entries for display (name + description).
pub fn autocomplete_entries(prefix: &str) -> Vec<(&'static str, &'static str)> {
    all_commands()
        .iter()
        .filter(|c| c.name.starts_with(prefix))
        .map(|c| (c.name, c.description))
        .collect()
}

/// Resolve a display name or user ID to a user_id.
/// If the input starts with @, treat as user_id directly.
/// Otherwise, search the room's member list for a matching display name.
/// Split `<user> [rest]`, where the user may be a display name with spaces:
/// a `@user:server` ID ends at the first space; otherwise the longest member
/// display name the arguments start with (case-insensitive) wins, so
/// `/kick Bob Smith spamming` finds "Bob Smith". Falls back to the first word.
fn split_user_arg<'a>(args: &'a str, room_id: &str, state: &FluxChat) -> (String, &'a str) {
    let members = state.members_by_room.get(room_id).map(Vec::as_slice).unwrap_or(&[]);
    split_member_arg(args, members)
}

fn split_member_arg<'a>(args: &'a str, members: &[fluxchat_core::MemberInfo]) -> (String, &'a str) {
    let first_word = || {
        let (user, rest) = args.split_once(' ').unwrap_or((args, ""));
        (user, rest.trim())
    };
    if args.starts_with('@') {
        let (user, rest) = first_word();
        return (user.to_string(), rest);
    }
    let lower = args.to_lowercase();
    let best = members.iter()
        .filter(|m| !m.display_name.is_empty())
        .filter(|m| {
            let name = m.display_name.to_lowercase();
            lower.starts_with(&name) && lower[name.len()..].chars().next().is_none_or(|c| c == ' ')
        })
        .max_by_key(|m| m.display_name.len());
    match best {
        // Byte offsets match: lowercasing keeps the lengths of these names.
        Some(m) if args.is_char_boundary(m.display_name.len()) => {
            (m.user_id.clone(), args[m.display_name.len()..].trim())
        }
        _ => {
            let (user, rest) = first_word();
            (user.to_string(), rest)
        }
    }
}

fn resolve_user_id(input: &str, room_id: &str, state: &FluxChat) -> String {
    if input.starts_with('@') {
        return input.to_string();
    }
    if let Some(members) = state.members_by_room.get(room_id) {
        let lower = input.to_lowercase();
        if let Some(member) = members.iter().find(|m| m.display_name.to_lowercase() == lower) {
            return member.user_id.clone();
        }
    }
    input.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, name: &str) -> fluxchat_core::MemberInfo {
        fluxchat_core::MemberInfo {
            user_id: id.into(),
            display_name: name.into(),
            avatar_url: None,
            power_level: 0,
            role: "Member".into(),
            presence: "offline".into(),
            status_msg: None,
            server_name: "x".into(),
            last_active_secs: None,
        }
    }

    #[test]
    fn user_args_match_display_names_with_spaces() {
        let members = [member("@bob:x", "Bob"), member("@bs:x", "Bob Smith")];
        assert_eq!(split_member_arg("Bob Smith spamming", &members), ("@bs:x".to_string(), "spamming"));
        assert_eq!(split_member_arg("bob being rude", &members), ("@bob:x".to_string(), "being rude"));
        assert_eq!(split_member_arg("Bobby", &members), ("Bobby".to_string(), ""));
        assert_eq!(split_member_arg("@z:x 50", &members), ("@z:x".to_string(), "50"));
    }

    #[test]
    fn every_command_has_a_unique_name() {
        let mut names: Vec<&str> = all_commands().iter().map(|c| c.name).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
    }
}
