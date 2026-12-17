//! Flow tests of `update` that belong to no one part of it (a child
//! module of `update`).

use super::*;

/// The composer, through the real `update()`.
#[cfg(test)]
mod composer_tests {
    use fluxchat_core::{MemberInfo, MessageInfo};

    use crate::message::Message;
    use crate::panes::flow_tests::app;
    use crate::state::FluxChat;

    /// Signed in as `@me:x`, in `!a:x`.
    fn in_room() -> FluxChat {
        let mut app = app();
        app.user_id = "@me:x".into();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app
    }

    fn member(id: &str, name: &str) -> MemberInfo {
        MemberInfo {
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

    fn mine(id: &str, body: &str) -> MessageInfo {
        MessageInfo { event_id: id.into(), sender: "@me:x".into(), body: body.into(), ..Default::default() }
    }

    /// Text arriving in the composer the way the editor reports it.
    fn type_text(app: &mut FluxChat, text: &str) {
        use iced::widget::text_editor::{Action, Edit};
        let _ = app.update(Message::InputAction(Action::Edit(Edit::Paste(std::sync::Arc::new(text.to_string())))));
    }

    /// Where the cursor is on the composer's (only) line.
    fn cursor(app: &FluxChat) -> usize {
        app.input_content.cursor().position.column
    }

    fn tab(app: &mut FluxChat, kind: &str) {
        let _ = app.update(Message::InputChanged(format!("{kind}\t")));
    }

    #[tokio::test]
    async fn tab_completes_the_highlighted_mention_not_the_one_after_it() {
        let mut app = in_room();
        app.members_by_room.insert("!a:x".into(), vec![member("@alice:x", "Alice"), member("@alan:x", "Alan")]);
        type_text(&mut app, "ask @al");
        let names: Vec<&str> = app.mention_completions.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["Alice", "Alan"]);
        assert_eq!(app.mention_completion_idx, 0, "Alice is the highlighted one");
        tab(&mut app, "@");
        assert_eq!(app.input_text, "ask @Alice ");
        assert!(app.mention_completions.is_empty());
        assert_eq!(cursor(&app), "ask @Alice ".len(), "typing goes on after the name");
    }

    #[tokio::test]
    async fn tab_takes_the_highlighted_command_and_only_then_moves_on() {
        let mut app = in_room();
        type_text(&mut app, "/jo");
        let names: Vec<&str> = app.cmd_completions.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["/join", "/joinpart"]);
        tab(&mut app, "/");
        assert_eq!(app.input_text, "/join ");
        assert_eq!(cursor(&app), "/join ".len());
        tab(&mut app, "/");
        assert_eq!(app.input_text, "/joinpart ");
        tab(&mut app, "/");
        assert_eq!(app.input_text, "/join ");

        // A row picked with the arrow keys is the one Tab takes.
        let _ = app.update(Message::ClearInput);
        type_text(&mut app, "/jo");
        let _ = app.update(Message::SearchArrowDown);
        assert_eq!(app.cmd_completion_idx, 1);
        tab(&mut app, "/");
        assert_eq!(app.input_text, "/joinpart ");
    }

    #[tokio::test]
    async fn text_put_in_the_composer_leaves_the_cursor_after_it() {
        let mut app = in_room();
        type_text(&mut app, "/jo");
        let _ = app.update(Message::CompleteCommand(0));
        assert_eq!((app.input_text.as_str(), cursor(&app)), ("/join ", 6));

        let _ = app.update(Message::ClearInput);
        type_text(&mut app, "well ");
        let _ = app.update(Message::EmojiSelect("\u{1f600}".into()));
        assert_eq!(app.input_text, "well \u{1f600}");
        assert_eq!(cursor(&app), app.input_text.len());

        let _ = app.update(Message::ClearInput);
        let _ = app.update(Message::StartEdit("$1".into(), "what I said".into()));
        assert_eq!(cursor(&app), "what I said".len());
    }

    #[tokio::test]
    async fn editing_a_message_that_starts_with_a_slash_does_not_run_it_as_a_command() {
        let mut app = in_room();
        app.messages_by_room.insert("!a:x".into(), vec![mine("$1", "/etc/hosts is wrong")]);
        // Up on an empty composer: edit my last message.
        let _ = app.update(Message::InputChanged("\x1b[A".into()));
        assert_eq!(app.edit_event.as_ref().map(|(id, _)| id.as_str()), Some("$1"));
        assert_eq!(app.input_text, "//etc/hosts is wrong", "as it has to be typed to be a message");
        assert!(app.update(Message::SendMessage).units() > 0);
        assert!(app.help_text.is_none(), "not \"Unknown command: /etc/hosts\"");
        assert!(app.edit_event.is_none() && app.input_text.is_empty());
    }

    #[tokio::test]
    async fn up_arrow_edits_my_last_message_that_this_view_shows() {
        let mut app = in_room();
        let in_a_thread = MessageInfo { thread_root: Some("$root".into()), ..mine("$3", "a reply in a thread") };
        let deleted = MessageInfo { row_kind: fluxchat_core::RowKind::Redacted, ..mine("$4", "Message deleted") };
        let theirs = MessageInfo { sender: "@bob:x".into(), ..mine("$5", "not mine") };
        app.messages_by_room.insert("!a:x".into(), vec![mine("$1", "first"), mine("$2", "second"), in_a_thread, deleted, theirs]);
        let _ = app.update(Message::InputChanged("\x1b[A".into()));
        assert_eq!(app.edit_event.as_ref().map(|(id, _)| id.as_str()), Some("$2"));
        assert_eq!(app.input_text, "second");
    }

    #[tokio::test]
    async fn a_command_typed_over_an_edit_ends_the_edit() {
        let mut app = in_room();
        app.messages_by_room.insert("!a:x".into(), vec![mine("$1", "hello")]);
        let _ = app.update(Message::StartEdit("$1".into(), "hello".into()));
        app.input_text = "/help join".into();
        let _ = app.update(Message::SendMessage);
        assert!(app.help_text.is_some());
        assert!(app.edit_event.is_none(), "or the next message would replace $1 instead of being sent");
    }

    #[tokio::test]
    async fn replying_and_editing_are_never_both_armed() {
        let mut app = in_room();
        let _ = app.update(Message::StartReply("$2".into(), "Bob".into(), "a question".into()));
        let _ = app.update(Message::StartEdit("$1".into(), "my old text".into()));
        assert!(app.reply_to.is_none() && app.edit_event.is_some());
        // Reply while editing: the edit is dropped, with the old text it
        // had put in the composer (it would go out again, as the reply).
        let _ = app.update(Message::StartReply("$2".into(), "Bob".into(), "a question".into()));
        assert!(app.edit_event.is_none() && app.reply_to.is_some());
        assert!(app.input_text.is_empty());
    }

    #[tokio::test]
    async fn emptying_a_caption_removes_it_but_a_message_is_never_edited_to_nothing() {
        let mut app = in_room();
        let photo = MessageInfo {
            image_mxc: Some("mxc://x/cat".into()),
            caption: Some("my cat".into()),
            ..mine("$img", "cat.png")
        };
        app.messages_by_room.insert("!a:x".into(), vec![mine("$1", "hello"), photo]);
        let _ = app.update(Message::StartEdit("$img".into(), "my cat".into()));
        app.input_text.clear();
        assert!(app.update(Message::SendMessage).units() > 0, "the edit that removes the caption goes out");
        assert!(app.edit_event.is_none());

        let _ = app.update(Message::StartEdit("$1".into(), "hello".into()));
        app.input_text.clear();
        assert_eq!(app.update(Message::SendMessage).units(), 0);
        assert!(app.edit_event.is_some());
    }

    #[tokio::test]
    async fn deleting_the_message_being_edited_or_answered_drops_that_too() {
        let mut app = in_room();
        app.messages_by_room.insert("!a:x".into(), vec![mine("$1", "oops"), mine("$2", "other")]);
        let _ = app.update(Message::StartEdit("$1".into(), "oops".into()));
        let _ = app.update(Message::DeleteMessage("$1".into()));
        assert!(app.edit_event.is_none() && app.input_text.is_empty());

        let _ = app.update(Message::StartReply("$2".into(), "me".into(), "other".into()));
        type_text(&mut app, "about that");
        let _ = app.update(Message::DeleteMessage("$2".into()));
        assert!(app.reply_to.is_none());
        assert_eq!(app.input_text, "about that", "what was being written stays");
    }

    #[tokio::test]
    async fn a_shrug_answers_the_message_being_replied_to() {
        let mut app = in_room();
        let _ = app.update(Message::StartReply("$2".into(), "Bob".into(), "can you fix it?".into()));
        app.input_text = "/shrug no idea".into();
        assert!(app.update(Message::SendMessage).units() > 0);
        assert!(app.reply_to.is_none(), "or the next message would be the reply");
    }

    #[tokio::test]
    async fn sending_closes_the_suggestion_lists() {
        let mut app = in_room();
        app.members_by_room.insert("!a:x".into(), vec![member("@alice:x", "Alice")]);
        type_text(&mut app, "nice :smi");
        assert!(!app.emoji_completions.is_empty());
        let _ = app.update(Message::SendMessage);
        assert!(app.emoji_completions.is_empty(), "a list of emoji over an empty composer");

        type_text(&mut app, "/invite @al");
        assert!(!app.mention_completions.is_empty());
        let _ = app.update(Message::SendMessage);
        assert!(app.mention_completions.is_empty() && app.input_text.is_empty());
    }
}

/// Opening rooms, through the real `update()`.
#[cfg(test)]
mod navigation_tests {
    use fluxchat_core::MessageInfo;

    use crate::message::Message;
    use crate::panes::flow_tests::app;

    #[tokio::test]
    async fn a_room_loaded_in_the_background_opens_like_any_other() {
        let mut app = app();
        app.user_id = "@me:x".into();
        let msg = |id: &str| MessageInfo { event_id: id.into(), sender: "@me:x".into(), body: "text".into(), ..Default::default() };
        let photo = MessageInfo { image_mxc: Some("mxc://x/cat".into()), ..msg("$2") };
        // An agent's room: its timeline is kept loaded, nobody has opened
        // it yet (so there's no member list for it).
        app.messages_by_room.insert("!agent:x".into(), vec![
            msg("$1"),
            msg(fluxchat_core::timeline::READ_MARKER_ID),
            photo,
        ]);
        let _ = app.update(Message::SelectRoom("!agent:x".into()));
        assert_eq!(
            app.read_anchor,
            Some(("!agent:x".to_string(), "$1".to_string())),
            "at the first unread message, not the bottom",
        );
        assert!(app.image_cache_pending.contains("mxc://x/cat"), "its images are fetched now, not at the next event");
        assert!(app.read_anchor_pending.is_none(), "nothing to wait for: the messages are here");
    }

    #[tokio::test]
    async fn the_invite_and_forward_dialogs_open_without_the_last_ones_target_or_search() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        // Invite… on a space's menu, then closed without inviting anyone.
        let _ = app.update(Message::ContextMenuAction("space_invite".into(), "!space:x".into()));
        assert_eq!(app.invite_target_id.as_deref(), Some("!space:x"));
        let _ = app.update(Message::CloseModal);
        // The member list's Invite button: this room.
        let _ = app.update(Message::OpenModal(crate::state::Modal::Invite));
        assert!(app.invite_target_id.is_none(), "or the invite goes to the space");

        // The forward dialog doesn't open filtered by the last one's search.
        let _ = app.update(Message::ForwardSearchChanged("ops".into()));
        let _ = app.update(Message::ForwardMessage("hello".into(), String::new(), None));
        assert!(app.forward_search.is_empty());
    }

    #[tokio::test]
    async fn a_reply_in_the_same_second_as_the_last_message_is_still_new() {
        let mut app = app();
        app.user_id = "@me:x".into();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let msg = |id: &str, sender: &str| MessageInfo {
            event_id: id.into(), sender: sender.into(), body: "text".into(), timestamp: 1_700_000_000, ..Default::default()
        };
        let list = |msgs: Vec<MessageInfo>| Message::SyncEvent(crate::message::SyncEvent::MessagesUpdated("!a:x".into(), msgs));
        let _ = app.update(list(vec![msg("$1", "@me:x")]));
        // Reading further up when the bot answers, within the second.
        app.messages_at_bottom = false;
        let _ = app.update(list(vec![msg("$1", "@me:x"), msg("$2", "@bot:x")]));
        assert!(app.new_messages_below, "timestamps are whole seconds");
        // The same list again (the watcher re-sends it on every change) is not news.
        app.new_messages_below = false;
        let _ = app.update(list(vec![msg("$1", "@me:x"), msg("$2", "@bot:x")]));
        assert!(!app.new_messages_below);
    }
}

/// Search results, room lists and verification outcomes that arrive late or
/// again, through `update()`.
#[cfg(test)]
mod late_result_tests {
    use fluxchat_core::messages::SearchResult;

    use crate::message::Message;
    use crate::panes::flow_tests::app;
    use crate::state::Modal;

    fn hit(event_id: &str, room: &str) -> SearchResult {
        SearchResult {
            event_id: event_id.into(),
            sender: "@bob:x".into(),
            sender_name: "Bob".into(),
            body: "deploy failed".into(),
            timestamp: 1,
            room_id: room.into(),
        }
    }

    fn results(room: &str, query: &str, hits: Vec<SearchResult>) -> Message {
        Message::SearchResults(room.into(), query.into(), hits)
    }

    #[tokio::test]
    async fn search_results_for_an_earlier_query_or_another_room_are_not_shown() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::SearchQueryChanged("deploy".into()));
        let _ = app.update(Message::SearchQueryChanged("deploy failed".into()));
        // The first search, slower than the second.
        let _ = app.update(results("!a:x", "deploy", vec![hit("$old", "!a:x")]));
        assert!(app.search_results.is_empty() && !app.search_done);
        let _ = app.update(results("!a:x", "deploy failed", vec![hit("$new", "!a:x")]));
        assert_eq!(app.search_results.len(), 1);
        assert!(app.search_done);
        // One started in the room we were in before, that found nothing.
        let _ = app.update(results("!b:x", "deploy failed", Vec::new()));
        assert_eq!(app.search_results.len(), 1);
    }

    #[tokio::test]
    async fn search_results_stay_behind_when_the_room_changes() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::SearchQueryChanged("deploy".into()));
        let _ = app.update(results("!a:x", "deploy", vec![hit("$1", "!a:x")]));
        // A thread of the same room: still its results.
        let thread = fluxchat_core::timeline::thread_key("!a:x", "$root");
        let _ = app.update(Message::SelectRoom(thread));
        assert_eq!(app.search_results.len(), 1);
        // Another room: picking "$1" here would page through !b's history for it.
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert!(app.search_results.is_empty() && !app.search_done && app.search_selected.is_none());
    }

    #[tokio::test]
    async fn search_opened_again_does_not_say_the_last_one_found_nothing() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::ToggleSearch);
        let _ = app.update(Message::SearchQueryChanged("deploy".into()));
        let _ = app.update(results("!a:x", "deploy", vec![hit("$1", "!a:x")]));
        assert!(app.search_done);
        // Esc closes it: the list goes, the query stays in the box.
        let _ = app.update(Message::Escape);
        assert!(!app.search_open && app.search_results.is_empty());
        let _ = app.update(Message::ToggleSearch);
        assert!(app.search_open);
        assert!(!app.search_done, "\"No messages found\" under a query that found one");
    }

    fn invites(rooms: &[&str]) -> Message {
        let invited = rooms.iter()
            .map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), name: id.to_string(), ..Default::default() })
            .collect();
        Message::SyncEvent(crate::message::SyncEvent::RoomListUpdate(
            Vec::new(), Vec::new(), invited, Vec::new(), Vec::new(), Default::default(),
        ))
    }

    /// New invites open the sidebar's Invites section (and notify): whether
    /// a room list brought any is read off that.
    fn announced(app: &mut crate::state::FluxChat, list: Message) -> bool {
        app.collapsed_sections.insert("Invites".into());
        let _ = app.update(list);
        !app.collapsed_sections.contains("Invites")
    }

    #[tokio::test]
    async fn invites_being_answered_are_not_announced_again() {
        let mut app = app();
        // Nothing pops up in a test run.
        app.notifications_enabled = false;
        // The session's first list is what was already waiting.
        assert!(!announced(&mut app, invites(&["!1:x", "!2:x", "!3:x"])));
        assert_eq!(app.invited_rooms.len(), 3);
        // "Decline all": the dialog empties at once, the server takes them
        // one by one — and sends a new room list after each.
        let _ = app.update(Message::ArmDeclineAllInvites(true));
        let _ = app.update(Message::DeclineAllInvites);
        assert!(app.invited_rooms.is_empty());
        assert!(!announced(&mut app, invites(&["!2:x", "!3:x"])), "still waiting their turn, not new");
        assert!(!announced(&mut app, invites(&["!3:x"])));
        assert!(!announced(&mut app, invites(&[])));
        // One that is new, and one invited again after being declined.
        assert!(announced(&mut app, invites(&["!4:x"])));
        assert!(announced(&mut app, invites(&["!4:x", "!1:x"])));
        assert!(!announced(&mut app, invites(&["!4:x", "!1:x"])));
    }

    #[tokio::test]
    async fn a_verification_that_could_not_start_closes_its_dialog_and_says_why() {
        let mut app = app();
        let _ = app.update(Message::StartVerification("@bot:x".into()));
        assert!(matches!(app.modal, Some(Modal::Verification { .. })));
        let _ = app.update(Message::VerificationRequested("@bot:x".into(), Err("No identity found for @bot:x".into())));
        assert!(app.modal.is_none(), "not \"Waiting\u{2026}\" for good");
        assert!(app.help_text.as_deref().is_some_and(|t| t.contains("No identity found")));
    }

    #[tokio::test]
    async fn the_waiting_dialog_learns_its_flow_so_cancel_can_cancel_the_request() {
        let mut app = app();
        let _ = app.update(Message::StartVerification("@bob:x".into()));
        let _ = app.update(Message::VerificationRequested("@bob:x".into(), Ok("flow-1".into())));
        let Some(Modal::Verification { info }) = &app.modal else { panic!("the dialog stays open") };
        assert_eq!(info.flow_id, "flow-1");
    }

    #[tokio::test]
    async fn a_verification_ending_later_closes_its_own_dialog_only() {
        let mut app = app();
        let _ = app.update(Message::StartVerification("@bob:x".into()));
        let _ = app.update(Message::VerificationEnded("@bob:x".into(), None));
        assert!(app.modal.is_none());
        // Bob declines ten minutes on; by then another dialog is open.
        app.modal = Some(Modal::CreateRoom);
        let _ = app.update(Message::VerificationEnded("@bob:x".into(), None));
        assert!(matches!(app.modal, Some(Modal::CreateRoom)));
        // Nor does it close a verification with someone else.
        let _ = app.update(Message::StartVerification("@carol:x".into()));
        let _ = app.update(Message::VerificationEnded("@bob:x".into(), None));
        assert!(matches!(app.modal, Some(Modal::Verification { .. })));
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn matrix_to_links() {
        assert_eq!(
            parse_matrix_to("https://matrix.to/#/!abc%3Aexample.org/%24ev1?via=example.org&via=other.net"),
            Some(("!abc:example.org".into(), Some("$ev1".into()), vec!["example.org".into(), "other.net".into()])),
        );
        assert_eq!(
            parse_matrix_to("https://matrix.to/#/%23room%3Aserver.org"),
            Some(("#room:server.org".into(), None, vec![])),
        );
        assert_eq!(parse_matrix_to("https://matrix.to/#/@me:x.org"), Some(("@me:x.org".into(), None, vec![])));
        assert_eq!(parse_matrix_to("https://example.org/#/!a:b"), None);
        assert_eq!(parse_matrix_to("https://matrix.to/#/"), None);
    }

    #[test]
    fn percent_decoding_keeps_bad_escapes() {
        assert_eq!(percent_decode("a%3Ab%2"), "a:b%2");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
        assert_eq!(percent_decode("%é and %"), "%é and %");
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::list_astray;

    #[test]
    fn a_new_scrollable_at_the_top_is_astray_from_a_view_at_the_bottom() {
        // 5000 px of rows, believed at the bottom; the new scrollable says 0.
        assert!(list_astray(true, 4200.0, 0.0, 4200.0));
        // Already put at the end (the room switch got there first): fine.
        assert!(!list_astray(true, 0.0, 4200.0, 4200.0));
        assert!(!list_astray(true, 0.0, 4170.0, 4200.0), "within reach of the bottom");
    }

    #[test]
    fn a_view_scrolled_up_goes_back_to_its_offset() {
        assert!(list_astray(false, 1300.0, 0.0, 4200.0));
        assert!(!list_astray(false, 1300.0, 1300.4, 4200.0));
        // The list got shorter than where we were: its end is as close as it gets.
        assert!(!list_astray(false, 1300.0, 900.0, 900.0));
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::{read_attachments, MAX_PENDING_UPLOADS};
    use crate::message::Message;
    use crate::panes::flow_tests::app;

    fn file(name: &str) -> Message {
        Message::FileSelected(name.into(), "image/png".into(), vec![0; 4])
    }

    fn names(app: &crate::state::FluxChat) -> Vec<&str> {
        app.upload_pending.iter().map(|(n, _, _)| n.as_str()).collect()
    }

    #[tokio::test]
    async fn several_files_wait_in_the_composer_in_the_order_they_came() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::Batch(vec![file("a.png"), file("b.png"), file("c.png")]));
        assert_eq!(names(&app), ["a.png", "b.png", "c.png"]);

        let _ = app.update(Message::RemoveUpload(1));
        assert_eq!(names(&app), ["a.png", "c.png"]);
        let _ = app.update(Message::RemoveUpload(7)); // gone already: nothing
        assert_eq!(names(&app), ["a.png", "c.png"]);

        let _ = app.update(Message::CancelUpload);
        assert!(app.upload_pending.is_empty());
    }

    #[test]
    fn past_the_limit_a_file_is_turned_away_and_said_so() {
        let mut app = app();
        for i in 0..MAX_PENDING_UPLOADS {
            let _ = app.update(file(&format!("{i}.png")));
        }
        let _ = app.update(file("one-too-many.png"));
        assert_eq!(app.upload_pending.len(), MAX_PENDING_UPLOADS);
        assert!(app.help_text.as_deref().is_some_and(|t| t.contains("one-too-many.png")));
    }

    #[test]
    fn an_oversized_file_stays_out_and_the_rest_go_in() {
        let mut app = app();
        app.max_upload_size = Some(10);
        let big = Message::FileSelected("big.mov".into(), "video/quicktime".into(), vec![0; 11]);
        let _ = app.update(Message::Batch(vec![file("a.png"), big, file("b.png")]));
        assert_eq!(names(&app), ["a.png", "b.png"]);
        assert!(app.help_text.as_deref().is_some_and(|t| t.contains("big.mov")));
    }

    #[tokio::test]
    async fn sending_takes_every_file_and_the_caption_out_of_the_composer() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::Batch(vec![file("a.png"), file("b.png")]));
        app.input_text = "look at these".into();
        let _ = app.update(Message::SendMessage);
        assert!(app.upload_pending.is_empty());
        assert!(app.input_text.is_empty());
    }

    #[tokio::test]
    async fn copied_files_are_read_in_order_and_an_unreadable_one_is_reported() {
        let dir = std::env::temp_dir().join(format!("fluxchat-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("b-first.txt"), dir.join("a-second.png"));
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"two").unwrap();
        let read = read_attachments(vec![a, dir.join("missing.pdf"), b]).await;
        let _ = std::fs::remove_dir_all(&dir);
        match read.as_slice() {
            [Message::FileSelected(n1, m1, d1), Message::ShowError(e), Message::FileSelected(n2, m2, _)] => {
                assert_eq!((n1.as_str(), m1.as_str(), d1.as_slice()), ("b-first.txt", "text/plain", &b"one"[..]));
                assert!(e.contains("missing.pdf"));
                assert_eq!((n2.as_str(), m2.as_str()), ("a-second.png", "image/png"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[cfg(test)]
mod paste_tests {
    use super::strip_pasted_paths;
    use std::path::PathBuf;

    #[test]
    fn pasted_file_text_is_taken_out_of_the_composer() {
        let f = vec![PathBuf::from("/home/me/My Pics/cat.png")];
        assert_eq!(strip_pasted_paths("/home/me/My Pics/cat.png", &f), "");
        assert_eq!(strip_pasted_paths("file:///home/me/My%20Pics/cat.png\n", &f), "");
        assert_eq!(strip_pasted_paths("look at this file:///home/me/My Pics/cat.png", &f), "look at this");
        assert_eq!(strip_pasted_paths("hello\n/home/me/My Pics/cat.png", &f), "hello");
        // Nothing pasted as text: left exactly as typed.
        assert_eq!(strip_pasted_paths("hello  ", &f), "hello  ");
    }
}

#[cfg(test)]
mod selection_tests {
    use crate::message::Message;
    use crate::selectable_text::SelectionWidgetId;

    fn wid(event_id: &str, part_index: usize) -> SelectionWidgetId {
        SelectionWidgetId { event_id: event_id.into(), part_index }
    }

    #[tokio::test]
    async fn copies_the_rendered_text_not_the_markdown_body() {
        let mut app = crate::panes::flow_tests::app();
        app.selected_room_id = Some("!a:x".into());
        app.messages_by_room.insert("!a:x".into(), vec![
            fluxchat_core::MessageInfo { event_id: "$1".into(), body: "🔥 **DEAL** at https://x.org/1".into(), ..Default::default() },
            fluxchat_core::MessageInfo { event_id: "$2".into(), body: "off screen".into(), ..Default::default() },
            fluxchat_core::MessageInfo { event_id: "$3".into(), body: "intro\n```\ncode\n```".into(), ..Default::default() },
        ]);
        // Dragging from "DEAL" in $1 to the middle of $3's code block.
        let _ = app.update(Message::SelectionStarted(wid("$1", 0), 0, "🔥 ".len()));
        let _ = app.update(Message::SelectionMoved(wid("$3", 1), 0, 2));
        // What the view recorded for the rows on screen ($2 wasn't).
        let mut texts = app.selection_texts.borrow_mut();
        texts.insert(wid("$1", 0), "🔥 DEAL at https://x.org/1".into());
        texts.insert(wid("$3", 0), "intro".into());
        texts.insert(wid("$3", 1), "code".into());
        drop(texts);
        assert_eq!(app.extract_selection_text().as_deref(), Some("DEAL at https://x.org/1\noff screen\nintro\nco"));

        // Offsets past the line or inside a character are clamped.
        let _ = app.update(Message::SelectionStarted(wid("$1", 0), 0, 1));
        app.selection_texts.borrow_mut().insert(wid("$1", 0), "🔥 DEAL".into());
        let _ = app.update(Message::SelectionMoved(wid("$1", 0), 0, 99));
        assert_eq!(app.extract_selection_text().as_deref(), Some("🔥 DEAL"));
    }
}

/// Joins that outlast their request, notices that go away, avatars that
/// don't exist.
#[cfg(test)]
mod slow_join_tests {
    use crate::message::{AvatarFetch, Message, SyncEvent};
    use crate::panes::flow_tests::app;

    fn list(rooms: &[&str], spaces: &[&str]) -> Message {
        let info = |id: &&str| fluxchat_core::RoomInfo { room_id: id.to_string(), name: id.to_string(), ..Default::default() };
        Message::SyncEvent(SyncEvent::RoomListUpdate(
            rooms.iter().map(info).collect(), spaces.iter().map(info).collect(),
            vec![], vec![], vec![], Default::default(),
        ))
    }

    #[tokio::test]
    async fn a_join_that_outlasts_its_request_opens_the_room_when_sync_lists_it() {
        let mut app = app();
        let _ = app.update(list(&["!a:x"], &[]));
        let _ = app.update(Message::StillJoining(Some("!big:x".into())));
        assert!(app.help_text.as_deref().is_some_and(|t| t.starts_with("Still joining")), "not \"Join failed\"");
        // Rebuilds without it change nothing...
        let _ = app.update(list(&["!a:x"], &[]));
        assert_eq!(app.pending_join.as_deref(), Some("!big:x"));
        // ...the one that lists it opens it and ends the wait.
        let _ = app.update(list(&["!a:x", "!big:x"], &[]));
        assert_eq!(app.selected_room_id.as_deref(), Some("!big:x"));
        assert!(app.pending_join.is_none() && app.help_text.is_none());
        // A later rebuild doesn't pull you back to it.
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(list(&["!a:x", "!big:x"], &[]));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn a_slowly_joined_space_is_found_among_the_spaces() {
        let mut app = app();
        let _ = app.update(Message::StillJoining(Some("!space:x".into())));
        let _ = app.update(list(&[], &["!space:x"]));
        assert!(app.pending_join.is_none());
        assert!(app.selected_room_id.is_none(), "a space isn't opened as a chat");
    }

    #[test]
    fn an_error_notice_clears_itself_and_can_be_dismissed() {
        let mut app = app();
        let _ = app.update(Message::ShowError("Join failed: nope".into()));
        let shown = app.error_notice.as_ref().unwrap().1;
        app.expire_error_notice(shown + std::time::Duration::from_secs(5));
        assert!(app.help_text.is_some(), "still there after 5 s");
        app.expire_error_notice(shown + super::ERROR_NOTICE_FOR);
        assert!(app.help_text.is_none());
        // A notice that replaced the error isn't taken with it.
        let _ = app.update(Message::ShowError("Join failed: nope".into()));
        let shown = app.error_notice.as_ref().unwrap().1;
        app.help_text = Some("/help output".into());
        app.expire_error_notice(shown + super::ERROR_NOTICE_FOR);
        assert_eq!(app.help_text.as_deref(), Some("/help output"));
        // The close button.
        let _ = app.update(Message::DismissNotice);
        assert!(app.help_text.is_none());
    }

    #[tokio::test]
    async fn a_missing_avatar_waits_far_longer_than_a_failed_one() {
        let mut app = app();
        let _ = app.update(Message::AvatarsResolved(vec![
            ("mxc://gone/a".into(), AvatarFetch::Missing),
            ("mxc://flaky/b".into(), AvatarFetch::Failed),
        ]));
        let now = std::time::Instant::now();
        let after = |mxc: &str| app.avatar_failed[mxc].duration_since(now);
        assert!(after("mxc://gone/a") > std::time::Duration::from_secs(3600 * 23));
        assert!(after("mxc://flaky/b") <= super::AVATAR_RETRY_AFTER);
        // Neither is asked for again now.
        let _ = app.resolve_avatars(vec!["mxc://gone/a".into(), "mxc://flaky/b".into()]);
        assert!(app.avatar_pending.is_empty());
    }
}
