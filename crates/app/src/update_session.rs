//! Signing in and what is loaded right after it (a child module of
//! `update`).

use super::*;

impl FluxChat {
    /// Complete login: set user info, load settings, start sync.
    pub(super) fn finish_login(&mut self, success: LoginSuccess) -> Task<Message> {
        self.user_id = success.user_id;
        self.display_name = success.display_name;
        self.session_protection = Some(success.protection);
        self.screen = Screen::Main;
        self.loading = false;
        self.login_submitting = false;
        self.load_persisted_settings();

        // Learn the server's upload limit so oversized files are rejected
        // before a doomed upload.
        let upload_limit = {
            let core = self.core.clone();
            Task::perform(
                async move {
                    let client = core.get_client().await.ok()?;
                    use fluxchat_core::ruma::api::client::authenticated_media::get_media_config;
                    let response = client.send(get_media_config::v1::Request::new()).await.ok()?;
                    Some(u64::from(response.upload_size))
                },
                Message::MaxUploadSizeLoaded,
            )
        };

        // Bound the on-disk media cache (it grew without limit before).
        {
            let core = self.core.clone();
            tokio::task::spawn_blocking(move || core.db.prune_media_cache(MEDIA_DB_CACHE_LIMIT, MEDIA_DB_CACHE_BYTES));
        }

        // Start sync and load initial rooms
        let core = self.core.clone();
        let tx = self.timeline_tx.clone();
        let start = Task::perform(
            async move {
                let client = match core.get_client().await {
                    Ok(c) => c,
                    Err(_) => return None,
                };

                // Store device ID
                if let Some(did) = client.device_id() {
                    let _ = core.db.set_setting("device_id", did.as_ref());
                }

                // Enable event cache
                let _ = client.event_cache().subscribe();

                // Register typing handler — fires under sliding sync
                {
                    let tx = tx.clone();
                    let own_user_id = client.user_id().map(|u| u.to_owned());
                    client.add_event_handler(move |ev: matrix_sdk::ruma::events::typing::SyncTypingEvent, room: matrix_sdk::Room| {
                        let tx = tx.clone();
                        let own_id = own_user_id.clone();
                        async move {
                            let user_ids: Vec<String> = ev.content.user_ids.iter()
                                .filter(|u| own_id.as_ref() != Some(*u))
                                .map(|u| u.to_string())
                                .collect();
                            let _ = tx.send(Message::SyncEvent(SyncEvent::TypingUpdate(
                                room.room_id().to_string(), user_ids,
                            )));
                        }
                    });
                }

                // Desktop notifications for every room, using the push actions
                // the SDK computes per synced event from the user's push rules
                // (so room mute / mentions-only / keyword rules all apply).
                {
                    let tx = tx.clone();
                    let own_user_id = client.user_id().map(|u| u.to_owned());
                    // Sliding sync delivers a slice of recent history per room
                    // on startup — never notify for that.
                    let started = fluxchat_core::ruma::MilliSecondsSinceUnixEpoch::now();
                    client.add_event_handler(move |
                        ev: fluxchat_core::ruma::events::room::message::OriginalSyncRoomMessageEvent,
                        room: matrix_sdk::Room,
                        actions: Vec<fluxchat_core::ruma::push::Action>,
                    | {
                        let tx = tx.clone();
                        let own_user_id = own_user_id.clone();
                        async move {
                            if own_user_id.as_deref() == Some(&*ev.sender) || ev.origin_server_ts < started {
                                return;
                            }
                            if !actions.iter().any(|a| a.should_notify()) {
                                return;
                            }
                            let is_mention = actions.iter().any(|a| a.is_highlight());
                            let sender_name = room.get_member_no_sync(&ev.sender).await.ok().flatten()
                                .and_then(|m| m.display_name().map(|s| s.to_string()))
                                .unwrap_or_else(|| ev.sender.localpart().to_string());
                            let room_name = room.name().unwrap_or_else(|| sender_name.clone());
                            let _ = tx.send(Message::SyncEvent(SyncEvent::Notify(crate::message::NotificationInfo {
                                room_id: room.room_id().to_string(),
                                room_name,
                                sender: ev.sender.to_string(),
                                sender_name,
                                body: ev.content.body().to_string(),
                                is_mention,
                                event_id: ev.event_id.to_string(),
                                timestamp: ev.origin_server_ts.as_secs().into(),
                            })));
                        }
                    });
                }

                // Register verification handler — fires under sliding sync
                {
                    let tx = tx.clone();
                    let client_clone = client.clone();
                    client.add_event_handler(move |ev: matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent| {
                        let tx = tx.clone();
                        let client = client_clone.clone();
                        async move {
                            let request = client.encryption()
                                .get_verification_request(&ev.sender, &ev.content.transaction_id)
                                .await;
                            if let Some(request) = request {
                                let _ = tx.send(Message::SyncEvent(SyncEvent::VerificationRequest(
                                    fluxchat_core::VerificationInfo {
                                        flow_id: request.flow_id().to_string(),
                                        other_user_id: request.other_user_id().to_string(),
                                        is_self_verification: request.is_self_verification(),
                                        state: "requested".into(),
                                        emojis: None,
                                    },
                                )));
                            }
                        }
                    });
                }

                // Resume unsent messages and keep the send queue going after errors.
                fluxchat_core::send_queue::spawn_send_queue_keeper(&client);

                // Start sync service (sliding sync)
                match fluxchat_core::sync_service::create_sync_service(&client).await {
                    Ok(sync_service) => {
                        // Spawn room list watcher for reactive updates
                        {
                            let tx = tx.clone();
                            fluxchat_core::sync_service::spawn_room_list_watcher(
                                &client, &sync_service, move |rooms, spaces, invited, knocked, space_tree, space_descendants| {
                                    let _ = tx.send(Message::SyncEvent(SyncEvent::RoomListUpdate(
                                        rooms, spaces, invited, knocked, space_tree, space_descendants,
                                    )));
                                },
                            ).await;
                        }
                        // Spawn reconnection watcher
                        {
                            let mut state_sub = sync_service.state();
                            let core_reconnect = core.clone();
                            let tx_reconnect = tx.clone();
                            tokio::spawn(async move {
                                use fluxchat_core::SyncState;
                                // Retry delay doubles while the server stays
                                // unreachable (5 s → 60 s) and resets once
                                // sync is running again — which is also when
                                // "reconnecting…" clears (not when start()
                                // returns, which may fail again right away).
                                const FIRST_RETRY: std::time::Duration = std::time::Duration::from_secs(5);
                                const MAX_RETRY: std::time::Duration = std::time::Duration::from_secs(60);
                                let mut delay = FIRST_RETRY;
                                let mut reconnecting = false;
                                loop {
                                    // While reconnecting, don't wait forever for a
                                    // state change: a failed start() may leave the
                                    // state as it was, so re-check periodically.
                                    let next: Option<SyncState> = if reconnecting {
                                        tokio::time::timeout(MAX_RETRY, state_sub.next()).await
                                            .unwrap_or_else(|_| Some(state_sub.get()))
                                    } else {
                                        state_sub.next().await
                                    };
                                    if next.is_none() { break; }
                                    let current = state_sub.get();
                                    let retry = match current {
                                        SyncState::Running => {
                                            if reconnecting {
                                                reconnecting = false;
                                                tracing::info!("Sync running again");
                                                let _ = tx_reconnect.send(Message::SyncReconnected);
                                            }
                                            delay = FIRST_RETRY;
                                            false
                                        }
                                        SyncState::Error(ref e) => {
                                            if fluxchat_core::sync_service::is_invalid_token_error(e) {
                                                tracing::warn!("Sync error: access token rejected by server (M_UNKNOWN_TOKEN), logging out");
                                                let _ = tx_reconnect.send(Message::Logout);
                                                break;
                                            }
                                            tracing::warn!("Sync error: {e}, reconnecting in {}s", delay.as_secs());
                                            true
                                        }
                                        SyncState::Terminated => {
                                            tracing::warn!("Sync terminated, reconnecting in {}s", delay.as_secs());
                                            true
                                        }
                                        _ => false,
                                    };
                                    if retry {
                                        reconnecting = true;
                                        let _ = tx_reconnect.send(Message::SyncStatus(Some("reconnecting…".into())));
                                        tokio::time::sleep(delay).await;
                                        delay = (delay * 2).min(MAX_RETRY);
                                        match *core_reconnect.sync_service.lock().await {
                                            Some(ref svc) => svc.start().await,
                                            None => break, // logged out meanwhile
                                        }
                                    }
                                }
                            });
                        }

                        *core.sync_service.lock().await = Some(sync_service);
                    }
                    Err(e) => {
                        tracing::warn!("SyncService failed: {e}");
                    }
                }

                // Load initial rooms
                let rooms = fluxchat_core::rooms::get_rooms(&client).await.ok()?;
                let spaces = fluxchat_core::rooms::get_spaces(&client).await.ok()?;
                let invited = fluxchat_core::rooms::get_invited_rooms(&client).await.ok()?;
                let knocked = fluxchat_core::rooms::get_knocked_rooms(&client).await.ok()?;
                let (space_tree, space_descendants) = fluxchat_core::rooms::get_space_tree(&client).await;

                Some((rooms, spaces, invited, knocked, space_tree, space_descendants))
            },
            |result| match result {
                Some((rooms, spaces, invited, knocked, space_tree, space_descendants)) => {
                    Message::InitialRoomsLoaded(rooms, spaces, invited, knocked, space_tree, space_descendants)
                }
                None => Message::SyncStarted,
            },
        );
        Task::batch([start, upload_limit])
    }

    /// Load persisted settings from SQLite into state.
    pub(super) fn load_persisted_settings(&mut self) {
        // read_rooms is session-only — SDK notification_count is authoritative on startup
        if let Some(v) = self.core.db.get_setting("show_member_list") {
            self.show_member_list = v != "false";
        }
        if let Some(json) = self.core.db.get_setting("collapsed_room_threads") {
            self.collapsed_room_threads = serde_json::from_str(&json).unwrap_or_default();
        }
        if let Some(v) = self.core.db.get_setting("room_list_collapsed") {
            self.room_list_collapsed = v == "true";
        }
        if let Some(v) = self.core.db.get_setting("pins_open") {
            self.pins_open = v == "true";
        }
        if let Some(w) = self.core.db.get_setting("pins_width").and_then(|v| v.parse::<f32>().ok()) {
            self.pins_width = w.clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
        }
        if let Some(v) = self.core.db.get_setting("mentions_open") {
            self.mentions_open = v == "true";
        }
        if let Some(w) = self.core.db.get_setting("mentions_width").and_then(|v| v.parse::<f32>().ok()) {
            self.mentions_width = w.clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
        }
        if let Some(v) = self.core.db.get_setting("threads_open") {
            self.threads_open = v == "true";
        }
        if let Some(w) = self.core.db.get_setting("thread_list_width").and_then(|v| v.parse::<f32>().ok()) {
            self.thread_list_width = w.clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
        }
        if let Some(w) = self.core.db.get_setting("member_list_width").and_then(|v| v.parse::<f32>().ok()) {
            self.member_list_width = w.clamp(MEMBER_LIST_MIN_WIDTH, MEMBER_LIST_MAX_WIDTH);
        }
        if let Some(w) = self.core.db.get_setting("sidebar_width").and_then(|v| v.parse::<f32>().ok()) {
            self.sidebar_width = w.clamp(150.0, 400.0);
        }
        if let Some(json) = self.core.db.get_setting("collapsed_sections") {
            if let Ok(sections) = serde_json::from_str::<Vec<String>>(&json) {
                self.collapsed_sections = sections.into_iter().collect();
            }
        }
        if let Some(json) = self.core.db.get_setting("hidden_media_rooms") {
            if let Ok(rooms) = serde_json::from_str::<Vec<String>>(&json) {
                self.hidden_media_rooms = rooms.into_iter().collect();
            }
        }
        if let Some(val) = self.core.db.get_setting("timestamp_format") {
            self.timestamp_format = val;
        }
        if let Some(val) = self.core.db.get_setting("compact_mode") {
            self.compact_mode = val == "true";
        }
        if let Some(val) = self.core.db.get_setting("show_joinpart") {
            self.show_joinpart = val == "true";
        }
        if let Some(val) = self.core.db.get_setting("zoom_level") {
            if let Ok(level) = val.parse::<u32>() {
                self.zoom_level = level;
            }
        }
        if let Some(val) = self.core.db.get_setting("msg_font_size") {
            if let Ok(size) = val.parse::<f32>() {
                self.msg_font_size = size.clamp(10.0, 24.0);
            }
        }
        if let Some(val) = self.core.db.get_setting("msg_font_family") {
            self.msg_font_family = val;
        }
        if let Some(val) = self.core.db.get_setting("sidebar_font_family") {
            self.sidebar_font_family = val;
        }
        self.available_fonts = crate::view::discover_system_fonts();
        self.available_themes = crate::theme::discover_themes();
        crate::harness::discover();
        if let Some(val) = self.core.db.get_setting("theme") {
            self.active_theme_name = val.clone();
            if let Some(theme) = self.available_themes.iter().find(|t| t.name == val) {
                crate::theme::set_active_theme(theme.clone());
                self.body_cache.clear();
            }
        }
        if let Some(key) = self.core.db.get_setting("giphy_api_key") {
            self.giphy_api_key = key;
        }
        if let Some(val) = self.core.db.get_setting("notifications_enabled") {
            self.notifications_enabled = val != "false";
        }
        if let Some(val) = self.core.db.get_setting("notify_mentions_only") {
            self.notify_mentions_only = val == "true";
        }
        if let Some(val) = self.core.db.get_setting("notify_show_preview") {
            self.notify_show_preview = val != "false";
        }
        if let Some(val) = self.core.db.get_setting("notify_sound") {
            self.notify_sound = val != "false";
        }
        if let Some(words) = self.core.db.get_setting("highlight_words") {
            self.highlight_words = serde_json::from_str(&words).unwrap_or_default();
        }
        if let Some(json) = self.core.db.get_setting("emoji_freq") {
            self.emoji_freq = serde_json::from_str(&json).unwrap_or_default();
        }
        if let Some(did) = self.core.db.get_setting("device_id") {
            self.device_id = Some(did);
        }
        if let Some(json) = self.core.db.get_setting(crate::prefs::PREFS_KEY) {
            self.prefs = serde_json::from_str(&json).unwrap_or_default();
        }
        fluxchat_core::audio_devices::set_audio_prefs(self.prefs.audio());
    }
}

/// Signing in and out, through the real `update()` (no client; tasks aren't
/// run, but `Task::units` says whether one was started).
#[cfg(test)]
mod session_tests {
    use std::sync::atomic::Ordering;

    use crate::message::Message;
    use crate::panes::flow_tests::app;

    #[tokio::test]
    async fn enter_pressed_twice_on_the_login_form_signs_in_once() {
        let mut app = app();
        assert!(app.update(Message::LoginSubmit).units() > 0);
        assert!(app.login_submitting);
        // The buttons are disabled while it runs; Enter in a field isn't.
        assert_eq!(app.update(Message::LoginSubmit).units(), 0);
        assert_eq!(app.update(Message::LoginSso).units(), 0);
        // Once it has failed, the form works again.
        let _ = app.update(Message::LoginResult(Err("wrong password".into())));
        assert!(app.update(Message::LoginSubmit).units() > 0);
    }

    #[tokio::test]
    async fn a_password_sign_in_takes_over_from_an_sso_one_waiting_on_the_browser() {
        let mut app = app();
        assert!(app.update(Message::LoginSso).units() > 0);
        let sso = app.login_sso.clone().expect("the SSO sign-in can be stopped");
        assert!(!sso.is_aborted());
        assert!(app.update(Message::LoginSubmit).units() > 0);
        assert!(sso.is_aborted(), "or both would sign in, each on the other's store");
        assert!(app.login_sso.is_none() && app.login_submitting);
        assert_eq!(app.update(Message::LoginSubmit).units(), 0);
    }

    #[tokio::test]
    async fn typing_on_in_the_homeserver_field_overtakes_the_lookup_before_it() {
        let mut app = app();
        let _ = app.update(Message::LoginHomeserverChanged("matrix.o".into()));
        let first = app.login_lookup.load(Ordering::Relaxed);
        let _ = app.update(Message::LoginHomeserverChanged("matrix.or".into()));
        assert_ne!(app.login_lookup.load(Ordering::Relaxed), first, "matrix.o is never looked up");
        // Emptying the field overtakes it as well, though nothing is looked up.
        let second = app.login_lookup.load(Ordering::Relaxed);
        assert_eq!(app.update(Message::LoginHomeserverChanged(" ".into())).units(), 0);
        assert_ne!(app.login_lookup.load(Ordering::Relaxed), second);
    }

    #[tokio::test]
    async fn signing_out_leaves_nothing_of_the_session_in_the_way_of_the_next() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.login_password = "hunter2".into();
        app.sync_status = Some("reconnecting\u{2026}".into());
        app.calls_supported = true;
        app.rooms_with_calls.insert("!a:x".into());
        app.agent_list_loaded = true;
        app.agent_rooms = vec!["!a:x".into()];
        app.voice_ready = Some((vec![1, 2, 3], 1200));
        app.search_open = true;
        app.search_query = "what I looked for".into();
        app.security_shown_recovery_key = Some("EsTc 5Wq4 xyzz".into());
        app.settings_banner_data = Some(vec![1, 2, 3]);
        app.settings_old_password = "hunter2".into();
        let video = std::env::temp_dir().join(format!("fluxchat-logout-test-{}.mp4", std::process::id()));
        std::fs::write(&video, b"decrypted").unwrap();
        app.video_temp_path = Some(video.clone());

        let _ = app.update(Message::Logout);

        assert!(app.login_password.is_empty(), "the login form must not come back filled in");
        assert!(app.sync_status.is_none(), "or the next session says \"reconnecting\" for good");
        assert!(!app.calls_supported && app.rooms_with_calls.is_empty());
        assert!(!app.agent_list_loaded, "or our list is saved over the next account's unread one");
        assert!(app.agent_rooms.is_empty());
        assert!(app.voice_ready.is_none(), "a recording waiting to be sent");
        assert!(!app.search_open && app.search_query.is_empty());
        assert!(app.security_shown_recovery_key.is_none(), "shown on the Security tab to whoever signs in next");
        assert!(app.settings_banner_data.is_none() && app.settings_old_password.is_empty());
        assert!(!video.exists(), "a playing video's decrypted temp file");
    }
}
