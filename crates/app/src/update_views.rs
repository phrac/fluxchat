//! What keeps the message views going: loading and letting go of
//! timelines, paging, drafts, thread lists, the mentions inbox (a child
//! module of `update`).

use super::*;

impl FluxChat {
    /// For undecryptable messages with an unexplained cause, work out whether
    /// the sender's device is unknown or has changed its identity keys (a
    /// reset client reusing a device ID), which the SDK reports only as
    /// "Unknown". Runs once per session ID.
    pub(super) fn check_utd_reasons(&mut self, room_id: &str) -> Task<Message> {
        let mut pending: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
        if let Some(msgs) = self.messages_by_room.get(room_id) {
            for m in msgs {
                let Some(utd) = &m.utd else { continue };
                if utd.cause != "Unknown" || !self.utd_checked.insert(utd.session_id.clone()) {
                    continue;
                }
                pending.push((utd.session_id.clone(), m.sender.clone(), utd.device_id.clone(), utd.sender_key.clone()));
            }
        }
        if pending.is_empty() {
            return Task::none();
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                let Ok(client) = core.get_client().await else { return Vec::new() };
                // A server-side key backup we haven't connected to may hold
                // these keys — worth saying so instead of blaming the sender.
                let backups = client.encryption().backups();
                let backup_available = !matches!(backups.state(), matrix_sdk::encryption::backups::BackupState::Enabled)
                    && backups.exists_on_server().await.unwrap_or(false);
                let backup_hint = if backup_available {
                    " A key backup exists on the server: connect it in Settings → Security with your recovery key to fetch missing keys."
                } else {
                    ""
                };
                let mut hints = Vec::new();
                for (session_id, sender, device_id, sender_key) in pending {
                    let Ok(user_id) = fluxchat_core::ruma::UserId::parse(&sender) else { continue };
                    let Some(device_id) = device_id else {
                        hints.push((session_id, "The key for this message was never received.".to_string()));
                        continue;
                    };
                    let device = client.encryption()
                        .get_device(&user_id, device_id.as_str().into())
                        .await
                        .ok()
                        .flatten();
                    let hint = match device {
                        None => format!(
                            "Sender's device {device_id} is unknown to this client (deleted, or never announced). \
                             The sender needs to sign in again."
                        ),
                        Some(device) => {
                            let known_key = device.curve25519_key().map(|k| k.to_base64());
                            if sender_key.is_some() && known_key != sender_key {
                                format!(
                                    "Sender's device {device_id} changed its encryption keys — their client was \
                                     reset while keeping the device ID, so its keys are rejected. \
                                     The sender needs to sign in as a new device."
                                )
                            } else {
                                "The key for this message was never shared with this session. \
                                 Ask the sender to resend, or verify this session so their client trusts it."
                                    .to_string()
                            }
                        }
                    };
                    hints.push((session_id, format!("{hint}{backup_hint}")));
                }
                hints
            },
            Message::UtdHintsResolved,
        )
    }

    /// Reload a view's member list in the background (thread views share
    /// their parent room's members, stored under the view key).
    pub(super) fn reload_members(&self, key: String) -> Task<Message> {
        let core = self.core.clone();
        Task::perform(
            async move {
                let client = core.get_client().await.ok()?;
                let real_room = fluxchat_core::timeline::real_room_id(&key);
                let members = fluxchat_core::messages::get_room_members(&client, real_room).await.ok()?;
                Some((key, members))
            },
            |result| match result {
                Some((rid, members)) => Message::SyncEvent(SyncEvent::MembersUpdated(rid, members)),
                None => Message::Noop,
            },
        )
    }

    /// Point the sliding-sync room subscription at the active room so it gets
    /// full timeline batches instead of the room list's tiny window.
    /// Forget closed thread views: their cached rows and their SDK Timelines
    /// (stopping the watchers), so reopening a thread starts from a fresh one.
    /// Visible timeline rows of a view.
    pub(super) fn visible_count(&self, key: &str) -> usize {
        self.messages_by_room.get(key).map(|m| self.visible_rows(key, m).len()).unwrap_or(0)
    }

    /// Fetch one page of older history for `key`, unless one is in flight
    /// or the view already reaches the room's start. `budget` is how many
    /// more pages may follow automatically if this one shows nothing.
    pub(crate) fn start_back_pagination(&mut self, key: String, budget: u8) -> Task<Message> {
        if self.paginating || self.history_start.contains(&key) {
            return Task::none();
        }
        self.paginating = true;
        self.paginate_empty_budget = budget;
        self.paginate_visible_before = self.visible_count(&key);
        self.update(Message::PaginateBack(key))
    }

    /// Leaving view `prev`: keep what's typed in the main composer as its draft.
    pub(crate) fn stash_draft(&mut self, prev: String) {
        let draft = std::mem::take(&mut self.input_text);
        if draft.trim().is_empty() {
            self.drafts.remove(&prev);
        } else {
            self.drafts.insert(prev, draft);
        }
    }

    /// View `key` stopped being the main view. If a pane still shows it, give
    /// that pane its composer, holding the view's draft (a room first opened
    /// as the main view had none, so its side pane came without a composer).
    pub(crate) fn show_draft_in_pane(&mut self, key: &str) {
        if !self.shown_in_pane(key) {
            return;
        }
        let draft = self.drafts.get(key).map(String::as_str).unwrap_or("");
        self.pane_inputs.insert(key.to_string(), iced::widget::text_editor::Content::with_text(draft));
    }

    /// Whether a view that doesn't fill may fetch another page by itself
    /// (`key`: also only once its first rows are in).
    pub(super) fn can_fill(&self, key: Option<&str>) -> bool {
        self.underfill_pages < MAX_UNDERFILL_PAGES
            && key.is_none_or(|k| self.messages_by_room.contains_key(k))
    }

    /// Put the main list's scrollable where we believe the view is (after
    /// its widget state was recreated).
    pub(super) fn restore_scroll(&self) -> Task<Message> {
        let id = crate::view::messages_scrollable_id();
        if self.messages_at_bottom {
            iced::widget::operation::snap_to_end(id)
        } else {
            iced::widget::operation::scroll_to(
                id,
                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: self.last_scroll_offset },
            )
        }
    }

    /// Fetch a page of older history for a view in a side pane: its list has
    /// room for more (`auto`, capped per view) or was scrolled up at its top.
    /// `budget` is how many more pages may follow if this one shows nothing.
    pub(crate) fn load_older_in_pane(&mut self, key: String, auto: bool, budget: u8) -> Task<Message> {
        // The main view pages for itself; a pane only shows so many rows.
        if self.selected_room_id.as_deref() == Some(key.as_str())
            || self.history_start.contains(&key)
            || !self.shown_in_pane(&key)
            || !self.messages_by_room.contains_key(&key)
        {
            return Task::none();
        }
        let visible = self.visible_count(&key);
        if visible >= crate::view_thread_pane::SIDE_PANE_ROWS {
            return Task::none();
        }
        let fill = self.pane_fill.entry(key.clone()).or_default();
        if fill.in_flight || (auto && fill.auto_pages >= MAX_PANE_FILL_PAGES) {
            return Task::none();
        }
        fill.in_flight = true;
        if auto {
            fill.auto_pages += 1;
        }
        let core = self.core.clone();
        let k = key.clone();
        Task::perform(
            async move {
                use futures_util::FutureExt;
                let client = core.get_client().await.ok()?;
                let timeline = fluxchat_core::timeline::get_or_create_for_key(&client, &core.timelines, &k).boxed().await.ok()?;
                let outcome = timeline.paginate_backwards(UNDERFILL_PAGE_EVENTS).await
                    .map_err(|e| tracing::warn!("Back-pagination failed for pane {k}: {e}"))
                    .ok();
                // The page's rows reach us through the timeline watcher.
                tokio::time::sleep(PAGINATE_SETTLE).await;
                outcome
            },
            move |outcome| Message::PanePaged(key.clone(), visible, budget, outcome),
        )
    }

    /// Persist window size, panel widths and the pane layout if changed.
    pub(super) fn flush_layout(&mut self) {
        if !self.layout_dirty {
            return;
        }
        self.layout_dirty = false;
        let (w, h) = self.window_size;
        let _ = self.core.db.set_setting("window_size", &format!("{w:.0}x{h:.0}"));
        let _ = self.core.db.set_setting("sidebar_width", &format!("{:.0}", self.sidebar_width));
        self.save_layout();
        let _ = self.core.db.set_setting("member_list_width", &format!("{:.0}", self.member_list_width));
        let _ = self.core.db.set_setting("thread_list_width", &format!("{:.0}", self.thread_list_width));
        let _ = self.core.db.set_setting("mentions_width", &format!("{:.0}", self.mentions_width));
        let _ = self.core.db.set_setting("pins_width", &format!("{:.0}", self.pins_width));
    }

    pub(crate) fn close_thread_views(&mut self, keys: Vec<String>) -> Task<Message> {
        let keys: Vec<String> = keys.into_iter().filter(|k| k.starts_with("thread::")).collect();
        if keys.is_empty() {
            return Task::none();
        }
        for key in &keys {
            self.messages_by_room.remove(key);
            self.members_by_room.remove(key);
            self.thread_counts.remove(key);
            self.forget_agent_view(key);
            // Its Timeline goes too: the next one starts from what's cached.
            self.history_start.remove(key);
            self.pane_fill.remove(key);
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                for key in keys {
                    core.timelines.remove(&key).await;
                }
            },
            |_| Message::Noop,
        )
    }

    pub(super) fn subscribe_active_room(&self) {
        let Some(room_id) = self.active_real_room() else { return };
        let core = self.core.clone();
        let room_id = room_id.to_string();
        tokio::spawn(async move {
            if let Ok(parsed) = fluxchat_core::ruma::RoomId::parse(&room_id) {
                if let Some(svc) = core.sync_service.lock().await.as_ref() {
                    fluxchat_core::sync_service::subscribe_to_room(svc, &parsed).await;
                }
            }
        });
    }

    /// Fetch a room's thread list from the server (for the room menu or the
    /// threads panel).
    pub(super) fn load_thread_list(&self, room_id: String, for_menu: bool, limit: u32) -> Task<Message> {
        let core = self.core.clone();
        Task::perform(
            async move {
                let threads = match core.get_client().await {
                    Ok(client) => fluxchat_core::messages::recent_threads(&client, &room_id, limit).await
                        .map_err(|e| tracing::warn!("Thread list for {room_id}: {e}"))
                        .unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                (room_id, threads)
            },
            move |(rid, threads)| Message::ThreadListLoaded(rid, for_menu, threads),
        )
    }

    /// Remember the message just before the room's read marker (the last one
    /// we'd read) and scroll so unread messages start near the top. With no
    /// unread (no marker, or nothing after it), open at the bottom.
    pub(super) fn capture_read_anchor(&mut self, key: &str) -> Task<Message> {
        let marker = fluxchat_core::timeline::READ_MARKER_ID;
        let anchor = self.messages_by_room.get(key).and_then(|msgs| {
            let pos = msgs.iter().position(|m| m.event_id == marker)?;
            // Something real must follow the marker, or there's nothing unread.
            msgs[pos + 1..].iter().find(|m| !m.is_system() && m.event_id != marker)?;
            msgs[..pos].iter().rev().find(|m| !m.event_id.starts_with('~')).map(|m| m.event_id.clone())
        });
        match anchor {
            Some(event_id) => {
                self.read_anchor = Some((key.to_string(), event_id));
                // A frame later, once rows near the anchor have been measured.
                Task::done(Message::ScrollToReadAnchor)
            }
            None => Task::done(Message::ScrollToBottom),
        }
    }

    /// Add a mention to the inbox (deduplicated, newest first, capped).
    pub(super) fn add_mention(&mut self, item: fluxchat_core::MentionItem) {
        if item.event_id.is_empty() || self.mentions.iter().any(|m| m.event_id == item.event_id) {
            return;
        }
        let pos = self.mentions.partition_point(|m| m.timestamp >= item.timestamp);
        self.mentions.insert(pos, item);
        self.mentions.truncate(MENTIONS_LIMIT);
    }

    /// Fill the inbox: mentions in loaded timelines now, the server's
    /// highlight list in the background.
    pub(super) fn refresh_mentions(&mut self) -> Task<Message> {
        let local: Vec<fluxchat_core::MentionItem> = self.messages_by_room.iter()
            .filter(|(key, _)| !key.starts_with("thread::"))
            .flat_map(|(room_id, msgs)| msgs.iter()
                .filter(|m| self.is_highlight(m))
                .map(move |m| fluxchat_core::MentionItem {
                    room_id: room_id.clone(),
                    event_id: m.event_id.clone(),
                    sender: m.sender.clone(),
                    sender_name: m.sender_name.clone(),
                    body: m.body.lines().next().unwrap_or("").chars().take(200).collect(),
                    timestamp: m.timestamp,
                }))
            .collect();
        for m in local {
            self.add_mention(m);
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                match core.get_client().await {
                    Ok(client) => fluxchat_core::messages::fetch_highlights(&client, MENTIONS_FETCH).await
                        .map_err(|e| tracing::warn!("{e}")).unwrap_or_default(),
                    Err(_) => Vec::new(),
                }
            },
            Message::MentionsLoaded,
        )
    }

    /// Reopen the room (and thread pane) that was open when the app last
    /// closed, if nothing is selected yet and the room still exists.
    pub(super) fn restore_last_view(&mut self) -> Task<Message> {
        if self.selected_room_id.is_some() {
            return Task::none();
        }
        // The saved pane layout (all windows) wins; else just the last room.
        if let Some(task) = self.restore_layout() {
            return task;
        }
        let Some(room) = self.core.db.get_setting(LAST_ROOM_KEY)
            .filter(|r| self.rooms.iter().any(|x| x.room_id == *r))
        else {
            return Task::none();
        };
        self.update(Message::SelectRoom(room))
    }

    /// Fetch every room's most recent threads for the sidebar (once, in the
    /// background, a few rooms at a time).
    pub(super) fn load_all_room_threads(&self) -> Task<Message> {
        let rooms: Vec<String> = self.rooms.iter().filter(|r| !r.is_direct).map(|r| r.room_id.clone()).collect();
        let core = self.core.clone();
        Task::perform(
            async move {
                use futures_util::StreamExt;
                let Ok(client) = core.get_client().await else { return Vec::new() };
                futures_util::stream::iter(rooms)
                    .map(|room| {
                        let client = client.clone();
                        async move {
                            let threads = fluxchat_core::messages::recent_threads(&client, &room, SIDEBAR_THREADS as u32)
                                .await.unwrap_or_default();
                            (room, threads)
                        }
                    })
                    .buffer_unordered(ROOM_THREADS_CONCURRENCY)
                    .collect::<Vec<_>>()
                    .await
            },
            Message::RoomThreadsLoaded,
        )
    }

    /// Keep a room's sidebar threads current from its loaded timeline.
    pub(super) fn merge_room_threads(&mut self, room_id: &str) {
        let live = self.loaded_thread_previews(room_id);
        if live.is_empty() {
            return;
        }
        let list = self.room_threads.entry(room_id.to_string()).or_default();
        for t in live {
            match list.iter_mut().find(|x| x.root_id == t.root_id) {
                Some(x) => {
                    if t.last_activity > x.last_activity {
                        x.last_activity = t.last_activity;
                        x.latest_sender = t.latest_sender.clone();
                        x.latest_sender_name = t.latest_sender_name.clone();
                        x.latest_body = t.latest_body.clone();
                    }
                    x.reply_count = x.reply_count.max(t.reply_count);
                }
                None => list.push(t),
            }
        }
        list.sort_by_key(|t| std::cmp::Reverse(t.last_activity));
        list.truncate(SIDEBAR_THREADS);
    }

    /// Fold live activity from the loaded timeline into the threads sidebar:
    /// newer reply counts / activity win, new threads are added, order kept
    /// newest first. (The server list stays the base for older threads.)
    pub(super) fn merge_loaded_threads(&mut self, room_id: &str) {
        for live in self.loaded_thread_previews(room_id) {
            match self.thread_list.iter_mut().find(|t| t.root_id == live.root_id) {
                Some(t) => {
                    if live.last_activity > t.last_activity {
                        t.last_activity = live.last_activity;
                        t.latest_sender = live.latest_sender.clone();
                        t.latest_sender_name = live.latest_sender_name.clone();
                        t.latest_body = live.latest_body.clone();
                    }
                    t.reply_count = t.reply_count.max(live.reply_count);
                }
                None => self.thread_list.push(live),
            }
        }
        self.thread_list.sort_by_key(|t| std::cmp::Reverse(t.last_activity));
    }

    /// Thread previews from the room's loaded messages (shown until the
    /// server's list arrives).
    pub(super) fn loaded_thread_previews(&self, room_id: &str) -> Vec<fluxchat_core::ThreadPreview> {
        let Some(msgs) = self.messages_by_room.get(room_id) else { return Vec::new() };
        // root -> (latest ts, latest sender name, reply count, latest body, latest sender id)
        let mut latest: std::collections::HashMap<&str, (u64, &str, u32, &str, &str)> = std::collections::HashMap::new();
        for m in msgs {
            if let Some(root) = m.thread_root.as_deref() {
                let e = latest.entry(root).or_insert((0, "", 0, "", ""));
                e.2 += 1;
                if m.timestamp >= e.0 {
                    e.0 = m.timestamp;
                    e.1 = &m.sender_name;
                    e.3 = &m.body;
                    e.4 = &m.sender;
                }
            }
        }
        let mut out: Vec<fluxchat_core::ThreadPreview> = msgs.iter()
            .filter(|m| latest.contains_key(m.event_id.as_str()) || m.thread_count.is_some_and(|c| c > 0))
            .map(|m| {
                let l = latest.get(m.event_id.as_str());
                fluxchat_core::ThreadPreview {
                    root_id: m.event_id.clone(),
                    sender: m.sender.clone(),
                    sender_name: m.sender_name.clone(),
                    body: m.body.lines().next().unwrap_or("").chars().take(120).collect(),
                    reply_count: l.map(|l| l.2).unwrap_or(0).max(m.thread_count.unwrap_or(0)),
                    last_activity: l.map(|l| l.0).unwrap_or(m.timestamp),
                    latest_sender: l.map(|l| l.4.to_string())
                        .or_else(|| m.thread_latest.as_ref().map(|t| t.sender.clone())),
                    latest_sender_name: l.map(|l| l.1.to_string())
                        .or_else(|| m.thread_latest.as_ref().map(|t| t.sender_name.clone())),
                    full_body: m.body.trim().chars().take(600).collect(),
                    latest_body: l.map(|l| l.3.trim().chars().take(600).collect::<String>())
                        .filter(|b| !b.is_empty())
                        .or_else(|| m.thread_latest.as_ref().map(|t| t.body.clone())),
                }
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.last_activity));
        out
    }

    /// Let go of rooms nothing needs loaded any more: their rows, member
    /// list and SDK Timeline (with its watcher task). Every room visited
    /// used to stay loaded until the app quit, each one converting every
    /// sync update it got for a view nobody was looking at.
    ///
    /// Kept: rooms in a pane of any window (and their threads' rooms), the
    /// `recent_rooms` (Ctrl+Tab comes back to them at once), agent rooms
    /// (loaded in the background on purpose: runs are tracked from them),
    /// the room of a call, and a room with a message of ours still on its
    /// way. A room let go loads again from the event cache when it's opened.
    pub(crate) fn release_idle_rooms(&mut self) -> Task<Message> {
        use fluxchat_core::timeline::real_room_id;
        let mut kept: std::collections::HashSet<&str> = self.pane_keys().map(real_room_id).collect();
        kept.extend(self.selected_room_id.as_deref().map(real_room_id));
        kept.extend(self.recent_rooms.iter().map(String::as_str));
        kept.extend(self.agent_rooms.iter().map(String::as_str));
        kept.extend(self.call_room_id.as_deref());
        let idle: Vec<String> = self.messages_by_room.iter()
            .filter(|(key, _)| !key.starts_with("thread::") && !kept.contains(key.as_str()))
            .filter(|(_, msgs)| !msgs.iter().any(|m| m.send_state.is_some() || m.is_local_echo()))
            .map(|(key, _)| key.clone())
            .collect();
        if idle.is_empty() {
            return Task::none();
        }
        tracing::debug!("Releasing {} idle room timeline(s)", idle.len());
        for room in &idle {
            self.messages_by_room.remove(room);
            self.members_by_room.remove(room);
            self.thread_counts.remove(room);
            // Its Timeline goes too: the next one starts from what's cached.
            self.history_start.remove(room);
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                for room in idle {
                    core.timelines.remove(&room).await;
                }
            },
            |_| Message::Noop,
        )
    }
}
