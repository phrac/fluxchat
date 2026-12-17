use iced::Task;
use gstreamer::prelude::*;
use gstreamer_pbutils::prelude::*;

use crate::message::{LoginSuccess, Message, SyncEvent};
use crate::state::{FluxChat, Screen};

// Parts of `update` kept in files of their own: child modules, so they
// share its private items (`use super::*`) and it uses theirs.
#[path = "update_media.rs"]
mod media;
#[path = "update_views.rs"]
mod views;
#[path = "update_palette.rs"]
mod palette;
#[path = "update_session.rs"]
mod session;
#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
#[allow(unused_imports)]
use self::{media::*, palette::*, session::*, views::*};
// Used by other modules under its old path.
pub(crate) use self::media::extract_urls;

/// Cache size limits
const AVATAR_CACHE_LIMIT: usize = 1000;
/// Files the composer holds at once (each is read into memory).
pub(crate) const MAX_PENDING_UPLOADS: usize = 10;
const IMAGE_CACHE_LIMIT: usize = 500;
const URL_PREVIEW_LIMIT: usize = 200;
/// Max entries kept in the SQLite media cache (avatars, inline images, GIFs).
const MEDIA_DB_CACHE_LIMIT: usize = 1500;
/// Scroll offset (px from the top) within which scrolling up loads history.
const PAGINATE_TOP_ZONE: f32 = 100.0;
/// Events requested per back-pagination page.
const PAGINATE_PAGE_EVENTS: u16 = 20;
/// Extra pages fetched automatically when a page adds nothing visible.
pub(crate) const MAX_EMPTY_PAGES: u8 = 5;
/// Events per page while the view doesn't fill: its recent history may be
/// thousands of hidden thread replies / edits (a bot streaming answers).
const UNDERFILL_PAGE_EVENTS: u16 = 100;
/// Pages fetched to fill a view (per room open) before waiting for a scroll.
const MAX_UNDERFILL_PAGES: u8 = 30;
/// Pages fetched to fill a side pane's list (until the view is focused again).
const MAX_PANE_FILL_PAGES: u8 = 10;
/// Distance from the end (px) within which the list counts as at the bottom.
const NEAR_BOTTOM: f32 = 50.0;

/// Whether a scrollable reporting `offset` (of `max_scroll`) is somewhere
/// other than where we believe the view is: at the bottom, or at `last`.
fn list_astray(at_bottom: bool, last: f32, offset: f32, max_scroll: f32) -> bool {
    if at_bottom {
        max_scroll - offset >= NEAR_BOTTOM
    } else {
        (offset - last.min(max_scroll)).abs() > 1.0
    }
}

/// Wait before retrying a failed page while the view doesn't fill.
const PAGINATE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
/// Wait after a page finishes before judging what it added.
const PAGINATE_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);
/// Total size cap of the SQLite media cache (base64 bytes).
const MEDIA_DB_CACHE_BYTES: u64 = 300 * 1024 * 1024;
/// How long to wait before retrying an avatar that failed to download.
const AVATAR_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(600);
/// An avatar the server says doesn't exist (404: often a user on a server
/// that is gone) is asked for again only after this. Big rooms have many.
pub(crate) const AVATAR_MISSING_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// How long an error stays above the composer (`ShowError`).
const ERROR_NOTICE_FOR: std::time::Duration = std::time::Duration::from_secs(30);
/// Parallel avatar downloads per batch.
const AVATAR_FETCH_CONCURRENCY: usize = 8;
/// Inline image / video downloads in flight at once, across all views. Opening
/// a media-heavy room with an empty cache otherwise starts every download at
/// once; they share the link and all hit the SDK's 30 s request timeout —
/// together with the timeline/thread requests queued behind them.
const MEDIA_FETCH_CONCURRENCY: usize = 4;
static MEDIA_FETCHES: std::sync::LazyLock<tokio::sync::Semaphore> =
    std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(MEDIA_FETCH_CONCURRENCY));
/// How long to wait before retrying an inline image / video thumbnail that failed.
const IMAGE_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether a message carries an attachment (so its text is a caption).
fn has_attachment(msg: &fluxchat_core::MessageInfo) -> bool {
    msg.image_mxc.is_some() || msg.is_video || msg.file_mxc.is_some() || msg.audio_mxc.is_some()
}

/// What editing this message replaces.
fn edit_kind(msg: &fluxchat_core::MessageInfo) -> fluxchat_core::messages::EditKind {
    use fluxchat_core::messages::EditKind;
    if has_attachment(msg) {
        EditKind::Caption
    } else if msg.is_emote {
        EditKind::Emote
    } else {
        EditKind::Text
    }
}

/// The text the composer starts an edit with: an attachment's caption (its
/// body is the file name), else the message.
pub(crate) fn editable_text(msg: &fluxchat_core::MessageInfo) -> String {
    if has_attachment(msg) {
        msg.caption.clone().unwrap_or_default()
    } else {
        msg.body.clone()
    }
}

/// A composer holding `text` with the cursor after it. A new `Content` has
/// its cursor at the very start, so what was typed next went in front of
/// the completion, emoji or edited message just put there.
fn composer_with(text: &str) -> iced::widget::text_editor::Content {
    use iced::widget::text_editor::{Action, Content, Motion};
    let mut content = Content::with_text(text);
    content.perform(Action::Move(Motion::DocumentEnd));
    content
}

/// Mentions kept in the inbox / fetched from the server.
const MENTIONS_LIMIT: usize = 200;
const MENTIONS_FETCH: u32 = 50;
/// Actions listed under the rooms when the palette query isn't `>`-prefixed.
const PALETTE_ACTION_LIMIT: usize = 5;
/// Space kept above the last-read message when opening at the first unread.
const READ_ANCHOR_MARGIN: f32 = 60.0;
/// Space kept above a message that is jumped to.
const JUMP_TOP_MARGIN: f32 = 80.0;
/// Settings keys for restoring the last view on launch.
const LAST_ROOM_KEY: &str = "last_room";
/// Threads listed under each room in the sidebar.
pub(crate) const SIDEBAR_THREADS: usize = 3;
/// Rooms whose thread lists are fetched at once at startup.
const ROOM_THREADS_CONCURRENCY: usize = 6;
/// Threads shown in a room's right-click menu.
const MENU_THREAD_COUNT: u32 = 3;
/// Threads fetched for the threads panel.
const THREAD_LIST_LIMIT: u32 = 50;
/// Threads list sidebar width limits.
const THREAD_LIST_MIN_WIDTH: f32 = 200.0;
const THREAD_LIST_MAX_WIDTH: f32 = 480.0;
/// Member list width limits.
const MEMBER_LIST_MIN_WIDTH: f32 = 160.0;
const MEMBER_LIST_MAX_WIDTH: f32 = 420.0;
/// Tick runs every 5s; slower housekeeping (member presence, call scan) runs every Nth tick.
const SLOW_TICK_EVERY: u64 = 6;

/// Evict entries from a HashMap when it exceeds the limit.
fn evict_cache<K: std::hash::Hash + Eq + Clone, V>(cache: &mut std::collections::HashMap<K, V>, limit: usize) {
    if cache.len() > limit {
        let to_remove: Vec<K> = cache.keys().take(cache.len() - limit).cloned().collect();
        for key in to_remove {
            cache.remove(&key);
        }
    }
}

/// Transcode animated WebP bytes into GIF bytes so they can be fed into
/// `iced_gif::Frames`, which only understands GIF. Returns None if the input
/// isn't an animated WebP (static WebPs stay on the static image path).
/// Heavy CPU work — always run under `spawn_blocking`.
fn webp_to_gif_bytes(data: &[u8]) -> Option<Vec<u8>> {
    use image_webp::WebPDecoder;
    use gif::{Encoder, Frame, Repeat};

    let mut decoder = match WebPDecoder::new(std::io::Cursor::new(data)) {
        Ok(d) => d,
        Err(e) => { tracing::warn!("webp decode init failed: {e}"); return None; }
    };
    if !decoder.is_animated() || decoder.num_frames() < 2 {
        return None;
    }
    let (w_u32, h_u32) = decoder.dimensions();
    if crate::anim::webp_decoded_bytes(w_u32, h_u32, decoder.num_frames()) > crate::anim::ANIMATION_MAX_BYTES {
        tracing::info!("animated WebP not decoded: {w_u32}x{h_u32}, {} frames exceeds the limit", decoder.num_frames());
        return None;
    }
    let (w, h): (u16, u16) = (w_u32.try_into().ok()?, h_u32.try_into().ok()?);
    let has_alpha = decoder.has_alpha();
    let buf_size = match decoder.output_buffer_size() {
        Some(s) => s,
        None => { tracing::warn!("webp output_buffer_size returned None"); return None; }
    };

    let mut out = Vec::new();
    {
        let mut encoder = match Encoder::new(&mut out, w, h, &[]) {
            Ok(e) => e,
            Err(e) => { tracing::warn!("gif encoder init failed: {e}"); return None; }
        };
        let _ = encoder.set_repeat(Repeat::Infinite);

        for i in 0..decoder.num_frames() {
            let mut frame_buf = vec![0u8; buf_size];
            let duration_ms = match decoder.read_frame(&mut frame_buf) {
                Ok(d) => d,
                Err(e) => { tracing::warn!("webp read_frame {i} failed: {e}"); return None; }
            };
            let mut rgba = if has_alpha {
                frame_buf
            } else {
                let mut r = Vec::with_capacity(w as usize * h as usize * 4);
                for chunk in frame_buf.as_chunks::<3>().0 {
                    r.extend_from_slice(chunk);
                    r.push(255);
                }
                r
            };
            // Speed 30 = fastest NeuQuant quantization (default is 1 = slowest).
            // For animated stickers we want snappy loading, color fidelity can
            // take the hit. Large animated WebPs (600x400, 20+ frames) go from
            // tens of seconds to sub-second with speed=30.
            let mut frame = Frame::from_rgba_speed(w, h, &mut rgba, 30);
            // GIF delay is in units of 10ms; floor at 2 to avoid 0-delay frames.
            frame.delay = ((duration_ms / 10) as u16).max(2);
            if let Err(e) = encoder.write_frame(&frame) {
                tracing::warn!("gif write_frame {i} failed: {e}");
                return None;
            }
        }
    }
    Some(out)
}

/// Global voice recording handle (cpal::Stream isn't Send, can't store in async state).
/// Safety: only accessed from the main UI thread.
struct SendHandle(Option<fluxchat_core::voice::RecordingHandle>);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}
static VOICE_HANDLE: std::sync::Mutex<SendHandle> = std::sync::Mutex::new(SendHandle(None));
/// In-process audio playback currently running, if any.
static AUDIO_PLAYBACK: std::sync::Mutex<Option<fluxchat_core::voice::PlaybackHandle>> = std::sync::Mutex::new(None);

/// Bytes of an inline image from the SQLite media cache (the in-memory
/// cache only holds opaque `image::Handle`s).
async fn cached_image_bytes(core: &fluxchat_core::AppState, mxc: &str) -> Option<Vec<u8>> {
    core.db.get_cached_media(&format!("iced_img:{mxc}")).filter(|d| !d.is_empty())
}

/// Whether any room's display name differs between two room lists.
fn room_names_changed(old: &[fluxchat_core::RoomInfo], new: &[fluxchat_core::RoomInfo]) -> bool {
    if old.len() != new.len() {
        return true;
    }
    let old_names: std::collections::HashMap<&str, &str> = old.iter()
        .map(|r| (r.room_id.as_str(), r.name.as_str()))
        .collect();
    new.iter().any(|r| old_names.get(r.room_id.as_str()) != Some(&r.name.as_str()))
}

/// Show a desktop notification without blocking the UI thread (`show()` does a
/// synchronous D-Bus round trip on Linux).
///
/// `on_click` names a room to open when the notification is activated
/// (freedesktop/D-Bus only — macOS and Windows backends don't report clicks).
/// Read files to attach, in order: a `FileSelected` for each, or an error
/// for one that can't be read (a folder, or a file we may not read) rather
/// than attaching nothing.
async fn read_attachments(paths: Vec<std::path::PathBuf>) -> Vec<Message> {
    let mut read = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().to_string();
        read.push(match tokio::fs::read(&path).await {
            Ok(data) => {
                let mime = mime_from_extension(&name);
                Message::FileSelected(name, mime, data)
            }
            Err(e) => Message::ShowError(format!("Couldn't attach {name}: {e}")),
        });
    }
    read
}

/// `text` without `files` written out as paths or `file://` URIs — what a
/// composer pastes as text from a file manager's copy.
fn strip_pasted_paths(text: &str, files: &[std::path::PathBuf]) -> String {
    // URIs before plain paths: a raw `file:///a b` contains the path `/a b`.
    let mut forms: Vec<String> = files.iter().flat_map(|f| {
        let path = f.to_string_lossy().to_string();
        let uri = url::Url::from_file_path(f).map(|u| u.to_string()).ok();
        [uri, Some(format!("file://{path}")), Some(path)].into_iter().flatten()
    }).collect();
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let mut out = text.to_string();
    for form in &forms {
        out = out.replace(form.as_str(), "");
    }
    if out == text {
        return out;
    }
    let lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.join("\n").trim_end().to_string()
}

/// Holding the mic at least this long is push to talk (sent on release);
/// shorter is a tap (record until the next press, then a preview).
const PTT_HOLD: std::time::Duration = std::time::Duration::from_millis(400);

/// PDFs bigger than this get no preview (it means downloading them).
const PDF_PREVIEW_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Width PDF first pages are rendered at (shown smaller).
const PDF_PREVIEW_WIDTH: u32 = 560;

/// A desktop notification with buttons (an agent waiting on you): clicking
/// one sends its message, clicking the notification opens `room`. Linux
/// (freedesktop) and macOS show the buttons; elsewhere it's a plain one.
pub(crate) fn show_actionable_notification(
    summary: String,
    body: String,
    sound: bool,
    actions: Vec<(String, Message)>,
    tx: crate::state::TimelineUpdateTx,
    room: String,
) {
    // Tests never post to the real desktop: a notification with an action
    // holds its thread until it is clicked or closed, and the test runtime
    // waits for that thread (a test hung until the popup was dismissed).
    #[cfg(test)]
    {
        let _ = (summary, body, sound, actions, tx, room);
        return;
    }
    #[cfg_attr(test, allow(unreachable_code))]
    tokio::task::spawn_blocking(move || {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let mut n = notify_rust::Notification::new();
            n.summary(&summary).body(&body).timeout(notify_rust::Timeout::Never);
            if sound {
                n.sound_name("message-new-instant");
            }
            n.action("default", "Open");
            for (i, (label, _)) in actions.iter().enumerate() {
                n.action(&format!("a{i}"), label);
            }
            match n.show() {
                Ok(handle) => handle.wait_for_action(|action| {
                    let msg = match action {
                        "default" => Some(Message::NotificationClicked(room.clone())),
                        a => a.strip_prefix('a').and_then(|i| i.parse::<usize>().ok())
                            .and_then(|i| actions.get(i)).map(|(_, m)| m.clone()),
                    };
                    if let Some(m) = msg {
                        let _ = tx.send(m);
                    }
                }),
                Err(e) => tracing::debug!("Desktop notification failed: {e}"),
            }
        }
        #[cfg(target_os = "macos")]
        {
            use mac_notification_sys::{MainButton, Notification, NotificationResponse};
            let labels: Vec<&str> = actions.iter().map(|(l, _)| l.as_str()).collect();
            let mut n = Notification::default();
            n.title(&summary).message(&body).wait_for_click(true);
            if sound {
                n.sound("default");
            }
            match labels.as_slice() {
                [] => {}
                [one] => { n.main_button(MainButton::SingleAction(one)); }
                many => { n.main_button(MainButton::DropdownActions("Answer", many)); }
            }
            n.close_button("Later");
            match n.send() {
                Ok(NotificationResponse::ActionButton(label)) => {
                    if let Some((_, m)) = actions.iter().find(|(l, _)| *l == label) {
                        let _ = tx.send(m.clone());
                    }
                }
                Ok(NotificationResponse::Click) => {
                    let _ = tx.send(Message::NotificationClicked(room));
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("Desktop notification failed: {e}"),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (actions, tx, room, sound);
            let mut n = notify_rust::Notification::new();
            n.summary(&summary).body(&body);
            if let Err(e) = n.show() {
                tracing::debug!("Desktop notification failed: {e}");
            }
        }
    });
}

pub(crate) fn show_notification(
    summary: String,
    body: String,
    sound: bool,
    on_click: Option<(crate::state::TimelineUpdateTx, String)>,
) {
    // Tests never post to the real desktop: a notification with an action
    // holds its thread until it is clicked or closed, and the test runtime
    // waits for that thread (a test hung until the popup was dismissed).
    #[cfg(test)]
    {
        let _ = (summary, body, sound, on_click);
        return;
    }
    #[cfg_attr(test, allow(unreachable_code))]
    tokio::task::spawn_blocking(move || {
        let mut notification = notify_rust::Notification::new();
        notification.summary(&summary).body(&body).timeout(5000);
        if sound {
            // Standard freedesktop sound-theme name; macOS uses the default alert.
            notification.sound_name("message-new-instant");
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if on_click.is_some() {
            notification.action("default", "Open");
        }
        match notification.show() {
            Err(e) => tracing::debug!("Desktop notification failed: {e}"),
            #[cfg(all(unix, not(target_os = "macos")))]
            Ok(handle) => {
                if let Some((tx, room_id)) = on_click {
                    // Blocks this pool thread until the notification is acted on or closed.
                    handle.wait_for_action(|action| {
                        if action == "default" {
                            let _ = tx.send(Message::NotificationClicked(room_id));
                        }
                    });
                }
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            Ok(_) => {
                let _ = on_click;
            }
        }
    });
}

impl FluxChat {
    /// Create state and return an initial task (attempt session restore).
    pub fn new_with_init(
        core: std::sync::Arc<fluxchat_core::AppState>,
    ) -> (Self, Task<Message>) {
        let state = Self::new(core.clone());

        // Try to restore a saved session on startup
        let restore_core = core.clone();
        let task = Task::perform(
            async move {
                fluxchat_core::auth::restore_session(&restore_core).await
                    .map(|restored| restored.map(|(_, result)| LoginSuccess {
                        user_id: result.user_id,
                        display_name: result.display_name,
                        protection: result.protection,
                    }))
            },
            |result| match result {
                Ok(Some(success)) => Message::SessionRestored(success),
                Ok(None) => Message::NoSavedSession,
                Err(e) => {
                    tracing::warn!("{e}");
                    // Signing in again replaces the store (and this device's
                    // keys), so it's the last resort.
                    Message::LoginResult(Err(format!(
                        "{e}. If another FluxChat window is open, close it and restart. \
                         Signing in again creates a new session."
                    )))
                }
            },
        );

        // Discover our own updates at startup (once a day, silent on
        // failure): newest GitHub Release vs. the version this binary was
        // compiled with. It rides the initial task batch, not the login
        // path — an update notice shouldn't wait for a session restore.
        let update_check = Self::start_update_check(core.clone());

        (state, Task::batch([task, update_check]))
    }

    /// The Releases check, gated by the once-a-day window (the attempt is
    /// stamped first, so failures rate-limit too). No self-update
    /// installer: the chip that this arms opens the release page.
    fn start_update_check(core: std::sync::Arc<fluxchat_core::AppState>) -> Task<Message> {
        if !fluxchat_core::release::due_now(&core.db, false) {
            return Task::none();
        }
        fluxchat_core::release::stamp_attempt(&core.db);
        Task::perform(
            async move {
                match fluxchat_core::release::fetch_latest_tag().await {
                    Ok(tag) => Ok(fluxchat_core::release::available_update(
                        env!("CARGO_PKG_VERSION"),
                        &tag,
                    )),
                    Err(e) => Err(format!("{e}")),
                }
            },
            Message::UpdateChecked,
        )
    }

    /// Elm-style update: process a message and return a task.
    pub fn update(&mut self, message: Message) -> Task<Message> {
        // Room Settings, Invite and DevTools act on the room on screen, and
        // show what was loaded for it when they opened. If the selection
        // moves under one (a notification click, Alt+arrows, the palette),
        // close it rather than apply room A's fields to room B.
        let bound_to = self.room_bound_modal()
            .then(|| self.active_real_room().map(str::to_string))
            .flatten();
        let task = self.update_inner(message);
        if let Some(room) = bound_to {
            if self.room_bound_modal() && self.active_real_room() != Some(room.as_str()) {
                self.modal = None;
            }
        }
        self.track_recent_room();
        self.settle_lightbox_zoom();
        task
    }

    /// The image the lightbox is showing, if one is open.
    pub(crate) fn lightbox_url(&self) -> Option<&str> {
        match &self.modal {
            Some(crate::state::Modal::Lightbox { url, .. }) => Some(url),
            _ => None,
        }
    }

    /// How the lightbox shows `url`: fitted, unless that image was zoomed.
    pub(crate) fn lightbox_zoom_of(&self, url: &str) -> crate::zoomable::Zoom {
        match &self.lightbox_zoom {
            Some((of, zoom)) if of == url => *zoom,
            _ => Default::default(),
        }
    }

    /// A zoom belongs to the image it was made on, while that image is
    /// open: stepping to the next one, closing the lightbox, or opening
    /// the same image again all start fitted. Checked after every message,
    /// since the lightbox closes and changes in many places.
    fn settle_lightbox_zoom(&mut self) {
        let Some((of, zoom)) = &self.lightbox_zoom else { return };
        if *zoom == Default::default() || self.lightbox_url() != Some(of.as_str()) {
            self.lightbox_zoom = None;
        }
    }

    /// Keep `recent_rooms` in step with the main view, whichever way it
    /// changed (sidebar, palette, notification, pane focus): the room on
    /// screen is first. Left alone during a Ctrl+Tab walk, which would
    /// otherwise reshuffle the list it is walking.
    fn track_recent_room(&mut self) {
        if self.recent_cycle.is_some() {
            return;
        }
        let Some(room) = self.active_real_room() else { return };
        if self.recent_rooms.first().is_some_and(|first| first == room) {
            return;
        }
        let room = room.to_string();
        self.recent_rooms.retain(|r| *r != room);
        self.recent_rooms.insert(0, room);
        self.recent_rooms.truncate(RECENT_ROOMS_KEPT);
    }

    /// Send ready-made content into the view on screen (the thread, in a
    /// thread view) through its Timeline; failures go to the notice line.
    fn send_content_here(
        &self,
        content: fluxchat_core::ruma::events::room::message::RoomMessageEventContent,
        failed: &'static str,
    ) -> Task<Message> {
        let Some(key) = self.selected_room_id.clone() else { return Task::none() };
        let core = self.core.clone();
        Task::perform(
            async move {
                let client = core.get_client().await.map_err(|e| e.to_string())?;
                fluxchat_core::timeline::send_content(&client, &core.timelines, &key, content)
                    .await.map_err(|e| e.to_string())
            },
            move |result| match result {
                Ok(()) => Message::Noop,
                Err(e) => Message::ShowError(format!("{failed}: {e}")),
            },
        )
    }

    /// Whether the open dialog works on whichever room is selected.
    fn room_bound_modal(&self) -> bool {
        match self.modal {
            Some(crate::state::Modal::RoomSettings | crate::state::Modal::DevTools) => true,
            // An invite opened for a named room or space carries its target.
            Some(crate::state::Modal::Invite) => self.invite_target_id.is_none(),
            _ => false,
        }
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            // --- Auth ---
            // iced's inputs have no native Tab traversal: the keys
            // subscription maps Tab/Shift-Tab to this, walking the runtime
            // focus chain (fields, then SSO/Sign In buttons).
            Message::LoginTab(back) if self.screen == Screen::Login => {
                return if back {
                    iced::widget::operation::focus_previous::<Message>()
                } else {
                    iced::widget::operation::focus_next::<Message>()
                };
            }
            Message::LoginTab(_) => {}
            Message::LoginHomeserverChanged(s) => {
                self.login_homeserver = s.clone();
                self.login_caps = None;
                // Discover login types once typing pauses — each lookup does
                // .well-known discovery, so not on every keystroke: a lookup
                // that finds the field changed during its pause is dropped
                // (they all went out, to "matrix.o", "matrix.or", … in turn).
                use std::sync::atomic::Ordering;
                let turn = self.login_lookup.fetch_add(1, Ordering::Relaxed) + 1;
                let homeserver = s.trim().to_string();
                if homeserver.is_empty() {
                    return Task::none();
                }
                let latest = self.login_lookup.clone();
                return Task::perform(
                    async move {
                        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                        if latest.load(Ordering::Relaxed) != turn {
                            return None;
                        }
                        let caps = fluxchat_core::auth::get_login_capabilities(&homeserver).await.ok();
                        Some((homeserver, caps))
                    },
                    |found| match found {
                        Some((homeserver, caps)) => Message::LoginCapsLoaded(homeserver, caps),
                        None => Message::Noop,
                    },
                );
            }
            Message::LoginUsernameChanged(s) => {
                self.login_username = s;
            }
            Message::LoginPasswordChanged(s) => {
                self.login_password = s;
            }
            Message::LoginCapsLoaded(homeserver, caps) => {
                if self.login_homeserver.trim() == homeserver {
                    self.login_caps = caps;
                }
            }
            Message::LoginSubmit => {
                // Enter in a field while a sign-in is running (the button is
                // disabled, the fields aren't). Two at once each set the
                // other's store aside and both end in `finish_login`: two
                // syncs, every notification twice, and a saved session whose
                // store the other attempt deleted.
                if self.login_submitting {
                    match self.login_sso.take() {
                        // Waiting on a browser that may never come back:
                        // the password sign-in takes its place.
                        Some(sso) => sso.abort(),
                        None => return Task::none(),
                    }
                }
                self.login_error = None;
                self.login_submitting = true;
                let core = self.core.clone();
                let homeserver = self.login_homeserver.trim().to_string();
                let username = self.login_username.trim().to_string();
                let password = self.login_password.clone();

                return Task::perform(
                    async move {
                        match fluxchat_core::auth::login(&core, &homeserver, &username, &password)
                            .await
                        {
                            Ok((_, result)) => Ok(LoginSuccess {
                                user_id: result.user_id,
                                display_name: result.display_name,
                                protection: result.protection,
                            }),
                            Err(e) => Err(format!("{e}")),
                        }
                    },
                    Message::LoginResult,
                );
            }
            Message::LoginSso => {
                if self.login_submitting {
                    return Task::none();
                }
                self.login_error = None;
                self.login_submitting = true;
                let core = self.core.clone();
                let homeserver = self.login_homeserver.trim().to_string();

                let (task, handle) = Task::perform(
                    async move {
                        match fluxchat_core::auth::login_sso(&core, &homeserver).await {
                            Ok((_, result)) => Ok(LoginSuccess {
                                user_id: result.user_id,
                                display_name: result.display_name,
                                protection: result.protection,
                            }),
                            Err(e) => Err(format!("{e}")),
                        }
                    },
                    Message::LoginResult,
                ).abortable();
                self.login_sso = Some(handle);
                return task;
            }
            Message::LoginResult(Ok(success)) => {
                self.login_submitting = false;
                self.login_sso = None;
                // Not kept past the sign-in: the form would come back filled
                // in after signing out, one click from signing in again.
                self.login_password.clear();
                return self.finish_login(success);
            }
            Message::LoginResult(Err(e)) => {
                self.login_error = Some(e);
                self.login_submitting = false;
                self.login_sso = None;
                self.loading = false;
            }
            Message::NoSavedSession => {
                self.loading = false;
            }
            Message::UpdateChecked(result) => {
                match result {
                    Ok(Some(version)) => {
                        tracing::info!("update: {version} available (running {})", env!("CARGO_PKG_VERSION"));
                        self.update_available = Some(version);
                    }
                    // Logged so the screenshot of a quiet chip can be told
                    // apart from a quiet 404.
                    Ok(None) => {
                        tracing::info!("update: up to date (running {})", env!("CARGO_PKG_VERSION"));
                        self.update_available = None;
                    }
                    // Silent by design (the repo being private 404s today);
                    // the log line is the whole diagnostics surface.
                    Err(e) => tracing::warn!("update check (github releases): {e}"),
                }
            }
            Message::SessionRestored(success) => {
                return self.finish_login(success);
            }
            Message::Logout => {
                self.screen = Screen::Login;
                self.user_id.clear();
                self.display_name = None;
                self.rooms.clear();
                self.spaces.clear();
                self.space_tree.clear();
                self.space_descendants.clear();
                self.invited_rooms.clear();
                self.known_invites = None;
                self.knocked_rooms.clear();
                self.selected_room_id = None;
                self.selected_space_id = None;
                self.messages_by_room.clear();
                self.members_by_room.clear();
                self.work_open.clear();
                self.work_steps_memo.borrow_mut().clear();
                self.read_rooms.clear();
                self.read_anchor = None;
                self.read_anchor_pending = None;
                self.last_seen_timestamp.clear();
                self.thread_counts.clear();
                self.pending_redactions.clear();
                self.history_start.clear();
                self.row_heights.borrow_mut().clear();
                *self.virt_anchor.borrow_mut() = None;
                self.utd_hints.clear();
                self.utd_checked.clear();
                self.typing_by_room.clear();
                self.ignored_users.clear();
                self.media_previews = Default::default();
                self.revealed_media.clear();
                self.join_requests = None;
                self.join_requests_watch = None;
                self.decline_all_armed = false;
                self.pending_space_links.clear();
                self.pending_favourites.clear();
                self.deactivate_password.clear();
                self.deactivate_armed = false;
                self.deactivating = false;
                self.modal = None;
                self.sync_running = false;
                // Everything else that belongs to the account: the next
                // sign-in here may be someone else, and the loaders only
                // overwrite what the (now wiped) store has.
                self.prompt_history.clear();
                self.snippets.clear();
                self.run_history.clear();
                self.run_texts = Default::default();
                self.agent_runs = Default::default();
                self.budgets = Default::default();
                self.compare = Default::default();
                self.review = None;
                self.mentions.clear();
                self.pending_jump = None;
                self.gallery = None;
                self.search_results.clear();
                self.pinned_messages.clear();
                self.thread_list.clear();
                self.room_threads.clear();
                self.context_threads = None;
                self.drafts.clear();
                self.pane_inputs.clear();
                self.pane_fill.clear();
                self.messages_remounted = false;
                self.messages_underfilled = false;
                self.input_text.clear();
                self.input_content = iced::widget::text_editor::Content::new();
                self.reply_to = None;
                self.edit_event = None;
                self.upload_pending.clear();
                self.windows = vec![crate::panes::Window::new(None)];
                self.active_window = 0;
                self.pending_pane_focus = None;
                // What only a successful load replaces, so a failed one (or
                // none: `calls_supported` is only ever set) left the last
                // account's in place: "reconnecting…" in the status bar for
                // good, its keywords highlighting, its server's call button.
                self.sync_status = None;
                self.notify_rules = None;
                self.calls_supported = false;
                self.rooms_with_calls.clear();
                // The next account's agent list is read before ours is saved
                // to it (`save_agent_list` waits for this).
                self.agent_list_loaded = false;
                self.agent_rooms.clear();
                self.leaving_rooms.clear();
                self.search_open = false;
                self.search_query.clear();
                self.search_selected = None;
                self.search_done = false;
                self.highlight_event_id = None;
                self.login_password.clear();
                // Settings keeps what it showed and what was typed into it:
                // the recovery key stayed on the Security tab for whoever
                // signed in next, the banner ready to be saved to their
                // profile, the last account's sessions listed.
                self.security_shown_recovery_key = None;
                self.security_recovery_key_input.clear();
                self.security_reset_password.clear();
                self.security_reset_confirm = false;
                self.security_resetting = false;
                self.security_state = None;
                self.settings_signout_password.clear();
                self.settings_signout_device = None;
                self.settings_old_password.clear();
                self.settings_new_password.clear();
                self.settings_confirm_password.clear();
                self.settings_devices.clear();
                self.settings_status = None;
                self.settings_avatar_data = None;
                self.settings_avatar_handle = None;
                self.settings_banner_data = None;
                self.settings_banner_handle = None;
                self.settings_banner_dimensions = None;
                self.help_text = None;
                self.error_notice = None;
                self.pending_join = None;
                self.context_menu = None;
                self.quick_switcher_open = false;
                self.pending_export = None;
                // The microphone and what it recorded, and what was playing
                // (a video's decrypted temp file), don't outlive the session.
                self.mic_test = None;
                self.voice_ready = None;
                self.ptt_held = None;
                let _ = self.update(Message::CancelVoiceRecording);
                let _ = self.update(Message::VideoClose);
                if self.audio_playing.is_some() {
                    let _ = self.update(Message::StopAudio);
                }
                // A call in progress ends with the session: hang up, and take
                // our membership out of the room while the token still works.
                crate::update_call::set_call_on_exit(&self.core, None);
                if let Some(tx) = self.call_disconnect_tx.take() {
                    let _ = tx.send(true);
                }
                self.call_mute_tx = None;
                self.call_participants.clear();
                self.call_state = fluxchat_core::rtc::CallConnectionState::Disconnected;
                let call_room = self.call_room_id.take();
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        if let Some(room_id) = call_room {
                            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                                if let Ok(client) = core.get_client().await {
                                    let _ = fluxchat_core::rtc::leave_call(&client, &room_id).await;
                                }
                            }).await;
                        }
                        if let Err(e) = fluxchat_core::auth::logout(&core).await {
                            tracing::warn!("Logout failed: {e}");
                        }
                        // It names this account's rooms and devices.
                        crate::logfile::clear();
                    },
                    |_| Message::Noop,
                );
            }

            // --- Post-login startup ---
            Message::SyncStarted => {
                self.sync_running = true;
            }
            Message::SyncReconnected => {
                self.sync_status = None;
                // Timelines survive a sync restart: the event cache handles the
                // gap and pushes the result through each room's diff stream.
                // Just make sure the active room's subscription is in place.
                tracing::info!("Sync reconnected");
                self.subscribe_active_room();
                // The lag meter comes back with the connection.
                self.lag_sit_out = 0;
                // A short view that gave up loading history while offline.
                if self.messages_underfilled {
                    self.underfill_pages = 0;
                    if let Some(room_id) = self.selected_room_id.clone().filter(|k| self.can_fill(Some(k))) {
                        return self.start_back_pagination(room_id, MAX_EMPTY_PAGES);
                    }
                }
            }
            Message::InitialRoomsLoaded(rooms, spaces, invited, knocked, space_tree, space_descendants) => {
                let mut mxc_uris: Vec<String> = spaces.iter()
                    .filter_map(|s| s.avatar_url.clone())
                    .collect();
                mxc_uris.extend(rooms.iter().filter_map(|r| r.avatar_url.clone()));
                if room_names_changed(&self.rooms, &rooms) {
                    self.body_cache.clear();
                }
                self.rooms = rooms;
                self.spaces = spaces;
                self.space_tree = space_tree;
                self.space_descendants = space_descendants;
                self.known_invites.get_or_insert_with(Default::default)
                    .extend(invited.iter().map(|r| r.room_id.clone()));
                self.invited_rooms = invited;
                self.knocked_rooms = knocked;
                self.sync_running = true;
                // Load security state for status bar + resolve space/room avatars
                let sec_task = self.update(Message::SecurityLoadState);
                let avatar_task = self.resolve_avatars(mxc_uris);
                // Check if LiveKit/calls are supported + scan all rooms for active calls
                let core_lk = self.core.clone();
                let room_ids: Vec<String> = self.rooms.iter().map(|r| r.room_id.clone()).collect();
                let lk_check = Task::perform(
                    async move {
                        let client = core_lk.get_client().await.ok()?;
                        if fluxchat_core::rtc::get_livekit_service_url(&client).await.is_err() {
                            return None;
                        }
                        let mut rooms_with_calls = std::collections::HashSet::new();
                        for rid in &room_ids {
                            if fluxchat_core::rtc::has_active_call(&client, rid).await {
                                rooms_with_calls.insert(rid.clone());
                            }
                        }
                        Some(rooms_with_calls)
                    },
                    |result| match result {
                        Some(rooms) => Message::CallRoomsWithCallsUpdated(rooms),
                        _ => Message::Noop,
                    },
                );
                // Not sharing presence: tell the server once we're connected.
                let presence = if self.prefs.share_presence { Task::none() } else { self.sync_own_presence() };
                // Keywords drive message highlighting, so load the rules now.
                let rules = self.load_notify_rules();
                // Reopen where the user left off: last room, its thread pane.
                let restore = self.restore_last_view();
                let mentions = if self.mentions_open { self.refresh_mentions() } else { Task::none() };
                let room_threads = self.load_all_room_threads();
                let ignored = self.load_ignored_users();
                let media = self.load_media_previews();
                let agents = self.watch_agent_rooms();
                let agent_list = self.load_agent_list();
                // Encrypted, so readable now that we're signed in.
                self.load_prompts();
                self.load_run_history();
                let run_texts = self.load_run_texts();
                return Task::batch([sec_task, avatar_task, lk_check, presence, rules, restore, mentions, room_threads, ignored, media, agents, agent_list, run_texts]);
            }
            // --- Sync events ---
            Message::SyncEvent(event) => match event {
                SyncEvent::RoomListUpdate(rooms, spaces, invited, knocked, space_tree, space_descendants) => {
                    // Zero unread for rooms we've marked as read or the currently selected room
                    let selected = self.selected_room_id.clone();
                    // Room pills in cached message bodies bake in room names.
                    if room_names_changed(&self.rooms, &rooms) {
                        self.body_cache.clear();
                    }
                    let previous: std::collections::HashSet<String> =
                        self.rooms.iter().map(|r| r.room_id.clone()).collect();
                    self.rooms = rooms
                        .into_iter()
                        .filter(|r| !self.leaving_rooms.contains(&r.room_id))
                        .map(|mut r| {
                            if self.read_rooms.contains(&r.room_id)
                                || selected.as_deref() == Some(&r.room_id)
                            {
                                r.unread_count = 0;
                                r.highlight_count = 0;
                            }
                            r
                        })
                        .collect();
                    self.apply_pending_space_links();
                    self.apply_pending_favourites();
                    // Drop the selection and thread tabs of rooms that were in
                    // the list and are gone now (left elsewhere / pruned). Views
                    // are compared by their real room — a thread key is never in
                    // the room list — and a room that isn't listed yet (just
                    // joined or created) must not lose its selection.
                    let vanished = |key: &str| {
                        let room = fluxchat_core::timeline::real_room_id(key);
                        previous.contains(room) && !self.rooms.iter().any(|r| r.room_id == room)
                    };
                    // Panes (any window) showing a vanished room or its threads.
                    let mut gone_rooms: Vec<String> = self.pane_keys()
                        .chain(self.selected_room_id.as_deref())
                        .filter(|k| vanished(k))
                        .map(|k| fluxchat_core::timeline::real_room_id(k).to_string())
                        .collect();
                    gone_rooms.sort();
                    gone_rooms.dedup();
                    let mut close_tabs = Vec::new();
                    for room in gone_rooms {
                        close_tabs.push(self.forget_room_in_panes(&room));
                    }
                    let close_tabs = Task::batch(close_tabs);

                    // Resolve space and room avatars
                    let mut mxc_uris: Vec<String> = spaces.iter()
                        .filter_map(|s| s.avatar_url.clone())
                        .collect();
                    mxc_uris.extend(self.rooms.iter().filter_map(|r| r.avatar_url.clone()));
                    self.spaces = spaces;
                    self.space_tree = space_tree;
                    self.space_descendants = space_descendants;
                    // A join that outlasted its request, now done.
                    let joined = self.joined_pending_room();

                    // Detect new invites and notify. New to the server's
                    // list, not to `invited_rooms`: answering an invite takes
                    // it out of that at once, so a list that arrived before
                    // the server caught up announced it again — "Decline
                    // all" on twenty: every one still waiting, each update.
                    let listed: std::collections::HashSet<String> =
                        invited.iter().map(|r| r.room_id.clone()).collect();
                    let new_invites: Vec<&fluxchat_core::models::RoomInfo> = match &self.known_invites {
                        // The session's first list: what was already waiting
                        // (it can get here before `InitialRoomsLoaded`).
                        None => Vec::new(),
                        Some(known) => invited.iter().filter(|r| !known.contains(&r.room_id)).collect(),
                    };
                    self.known_invites = Some(listed);
                    if !new_invites.is_empty() {
                        // Auto-expand the Invites section
                        self.collapsed_sections.remove("Invites");
                        // Fire desktop notifications for new invites
                        if self.notifications_enabled {
                            for invite in &new_invites {
                                show_notification(
                                    "Room Invite".into(),
                                    format!("You've been invited to {}", invite.name),
                                    self.notify_sound,
                                    None,
                                );
                            }
                        }
                    }

                    // Invite avatars only when the media settings allow them.
                    if self.media_previews.invite_avatars {
                        mxc_uris.extend(invited.iter().filter_map(|r| r.avatar_url.clone()));
                    }
                    self.invited_rooms = invited;
                    self.knocked_rooms = knocked;
                    let open_joined = match joined {
                        Some((room_id, true)) => self.update(Message::SelectSpace(Some(room_id))),
                        Some((room_id, false)) => self.update(Message::SelectRoom(room_id)),
                        None => Task::none(),
                    };
                    return Task::batch([close_tabs, self.resolve_avatars(mxc_uris), open_joined]);
                }
                SyncEvent::MessagesUpdated(room_id, new_messages) => {
                    tracing::debug!(
                        "MessagesUpdated {}: {} msgs arrived, existing={:?}",
                        room_id,
                        new_messages.len(),
                        self.messages_by_room.get(&room_id).map(|v| v.len()),
                    );
                    // Detect truly new messages for notifications
                    // Detect new messages by comparing against the last seen timestamp
                    let last_ts = self.last_seen_timestamp.get(&room_id).copied().unwrap_or(0);
                    // Timestamps are whole seconds: one sent in the same
                    // second as the newest we had (a bot answering at once)
                    // is new too, if it wasn't in the list before (or taken
                    // out of it by a delete the timeline hasn't shown yet).
                    let had = |m: &fluxchat_core::MessageInfo| {
                        self.messages_by_room.get(&room_id).is_some_and(|old| old.iter().any(|o| o.event_id == m.event_id))
                            || self.pending_redactions.get(&room_id).is_some_and(|gone| gone.contains(&m.event_id))
                    };
                    let brand_new: Vec<&fluxchat_core::MessageInfo> = new_messages.iter()
                        .filter(|m| last_ts > 0
                            && (m.timestamp > last_ts || (m.timestamp == last_ts && !had(m)))
                            && !m.event_id.starts_with("~")
                            && m.sender != self.user_id)
                        .collect();
                    // Update last seen timestamp
                    if let Some(max_ts) = new_messages.iter().map(|m| m.timestamp).max() {
                        self.last_seen_timestamp.insert(room_id.clone(), max_ts);
                    }

                    // Re-mark room as unread if new messages arrive while not viewing it
                    let is_active = self.selected_room_id.as_deref() == Some(&room_id);
                    if !brand_new.is_empty() && (!is_active || !self.app_focused) {
                        self.read_rooms.remove(&room_id);
                    }

                    // Track new messages arriving while scrolled up
                    if is_active && !brand_new.is_empty() && !self.messages_at_bottom {
                        self.new_messages_below = true;
                    }

                    // Filter out empty messages upfront instead of per-render.
                    let before_filter = new_messages.len();
                    let new_messages: Vec<fluxchat_core::MessageInfo> = new_messages.into_iter()
                        .inspect(|m| {
                            if m.body.trim().is_empty()
                                && m.formatted_body.as_ref().map(|f| f.trim().is_empty()).unwrap_or(true)
                                && !m.event_id.starts_with("~")
                                && !m.is_emote
                                && m.image_mxc.is_none()
                                && !m.is_video
                                && m.poll.is_none()
                                && m.reactions.is_empty()
                            {
                                // debug: the watcher re-sends the whole room on
                                // every change, so this would repeat each time.
                                tracing::debug!(
                                    "filtering empty message: id={} sender={} ts={}",
                                    m.event_id, m.sender, m.timestamp,
                                );
                            }
                        })
                        .filter(|m| {
                            // Always keep system events, emotes, images, videos, polls, reactions
                            if m.event_id.starts_with("~") || m.is_emote || m.image_mxc.is_some()
                                || m.is_video || m.poll.is_some() || !m.reactions.is_empty() {
                                return true;
                            }
                            // Check body
                            if !m.body.trim().is_empty() {
                                return true;
                            }
                            // Check formatted body — strip HTML tags
                            if let Some(ref f) = m.formatted_body {
                                let text_only: String = f.split('<')
                                    .flat_map(|s| s.split('>').skip(1))
                                    .collect();
                                if !text_only.trim().is_empty() {
                                    return true;
                                }
                            }
                            false
                        })
                        .collect();
                    if new_messages.len() != before_filter {
                        tracing::debug!(
                            "MessagesUpdated {} filter: {} -> {}",
                            room_id, before_filter, new_messages.len(),
                        );
                    }

                    // A new membership/state event in the active room means the
                    // member list may have changed.
                    let state_events = |msgs: &[fluxchat_core::MessageInfo]| {
                        msgs.iter().filter(|m| m.event_id.starts_with("~state-")).count()
                    };
                    let members_stale = is_active
                        && self.messages_by_room.get(&room_id)
                            .is_some_and(|old| state_events(&new_messages) > state_events(old));

                    // The watcher sends the Timeline's complete, ordered state,
                    // so it replaces what we had outright — except messages we
                    // deleted whose redaction hasn't reached the timeline yet.
                    let mut merged = new_messages;
                    // The agent's runtime footer moves to the chip / status bar.
                    self.take_agent_footers(&room_id, &mut merged);
                    if let Some(pending) = self.pending_redactions.get_mut(&room_id) {
                        pending.retain(|id| merged.iter().any(|m| &m.event_id == id
                            && m.row_kind != fluxchat_core::RowKind::Redacted));
                        merged.retain(|m| !pending.contains(&m.event_id));
                    }

                    // "Loaded back to the start" was said of the list we had. If
                    // its oldest event is gone, the Timeline was reset (a gap in
                    // sync) and holds recent events only: older history loads
                    // again, instead of never (scrolling up did nothing).
                    if self.history_start.contains(&room_id) {
                        let oldest = self.messages_by_room.get(&room_id)
                            .and_then(|old| old.iter().find(|m| !m.event_id.starts_with('~')));
                        if oldest.is_some_and(|o| !merged.iter().any(|m| m.event_id == o.event_id)) {
                            self.history_start.remove(&room_id);
                        }
                    }

                    // Compute thread reply counts once here instead of per-render
                    let mut tc: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
                    for m in &merged {
                        if let Some(ref root) = m.thread_root {
                            *tc.entry(root.clone()).or_insert(0) += 1;
                        }
                    }
                    self.thread_counts.insert(room_id.clone(), tc);
                    let refresh_thread_list = self.threads_open && is_active;
                    // First load of the room just opened: capture where its
                    // read marker is, and open there.
                    let capture_anchor = is_active && self.read_anchor_pending.as_deref() == Some(room_id.as_str())
                        && merged.iter().any(|m| !m.is_system());
                    let mxc_uris: Vec<String> = merged
                        .iter()
                        .flat_map(|m| [
                            m.avatar_url.clone(),
                            m.thread_latest.as_ref().and_then(|t| t.avatar_url.clone()),
                        ])
                        .flatten()
                        .collect();
                    // Only fetch media for the view on screen — background rooms
                    // with open timelines (notifications, mark-as-read) would
                    // otherwise download every image they receive.
                    let in_pane = !is_active && self.shown_in_pane(&room_id);
                    let (preview_task, image_task) = if is_active || in_pane {
                        (self.resolve_url_previews(&merged), self.resolve_images(&room_id, &merged))
                    } else {
                        (Task::none(), Task::none())
                    };
                    let new_count = merged.len();
                    let members_task = if members_stale {
                        self.reload_members(room_id.clone())
                    } else {
                        Task::none()
                    };
                    // An agent just started a thread on your request: open it.
                    let follow = self.thread_to_follow(&room_id, &merged);
                    self.messages_by_room.insert(room_id.clone(), merged);
                    let new_prompts = self.refresh_agent_state(&room_id);
                    // The room's reactions end runs its open threads show.
                    let thread_prompts = self.refresh_thread_views_of(&room_id);
                    self.capture_run_texts(&room_id);
                    let compare_threads = self.load_compare_threads();
                    let anchor_scroll = if capture_anchor {
                        self.read_anchor_pending = None;
                        self.capture_read_anchor(&room_id)
                    } else {
                        Task::none()
                    };
                    if refresh_thread_list {
                        self.merge_loaded_threads(&room_id);
                    }
                    if !room_id.starts_with("thread::") {
                        self.merge_room_threads(&room_id);
                    }
                    // Prepended history shifts content; the viewport anchor
                    // correction in MessagesScrolled compensates. Pagination
                    // ends in PaginateSettled, not here: live messages change
                    // the count too, and clearing early let pages overlap.
                    let _ = new_count;
                    let utd_task = if is_active { self.check_utd_reasons(&room_id) } else { Task::none() };
                    let mut tasks = vec![self.resolve_avatars(mxc_uris), preview_task, image_task, members_task, utd_task, compare_threads];
                    let jump_now = self.pending_jump.as_ref()
                        .filter(|(r, e)| is_active && *r == room_id
                            && self.messages_by_room.get(&room_id).is_some_and(|m| m.iter().any(|m| m.event_id == *e)))
                        .map(|(_, e)| e.clone());
                    if let Some(event_id) = jump_now {
                        self.pending_jump = None;
                        tasks.push(Task::done(Message::JumpToEvent(event_id)));
                    } else if capture_anchor {
                        tasks.push(anchor_scroll);
                    } else if is_active && self.messages_at_bottom {
                        tasks.push(iced::widget::operation::snap_to_end(
                            crate::view::messages_scrollable_id(),
                        ));
                    }
                    if is_active {
                        tasks.push(self.update(Message::SendReadReceipt));
                    }
                    if let Some(thread) = follow {
                        tasks.push(self.open_at(thread, crate::panes::Placement::Follow));
                    }
                    self.announce_prompts(&room_id, &new_prompts);
                    for (view, prompts) in &thread_prompts {
                        self.announce_prompts(view, prompts);
                    }
                    self.announce_finished();
                    tasks.push(self.export_if_pending(&room_id));
                    tasks.push(self.follow_started_runs());
                    if in_pane {
                        // No scroll here: the pane's list is anchored to the
                        // bottom, so it follows new messages while at the end
                        // and stays put while you read further up.
                        // Visible in a pane while the window is focused: read.
                        // A pane of another window, or one hidden behind a
                        // zoomed pane, isn't being looked at.
                        if self.app_focused && self.visible(&room_id) {
                            let core = self.core.clone();
                            let key = room_id.clone();
                            let private = !self.prefs.send_read_receipts;
                            tasks.push(Task::perform(
                                async move {
                                    if let Err(e) = fluxchat_core::timeline::mark_as_read(&core.timelines, &key, private).await {
                                        tracing::warn!("Failed to mark pane {key} as read: {e}");
                                    }
                                },
                                |_| Message::Noop,
                            ));
                        }
                    }
                    return Task::batch(tasks);
                }
                SyncEvent::Notify(n) => {
                    // Collect mentions for the inbox (works in encrypted rooms too:
                    // these arrive decrypted with client-side push actions).
                    if n.is_mention {
                        self.add_mention(fluxchat_core::MentionItem {
                            room_id: n.room_id.clone(),
                            event_id: n.event_id.clone(),
                            sender: n.sender.clone(),
                            sender_name: n.sender_name.clone(),
                            body: n.body.lines().next().unwrap_or("").chars().take(200).collect(),
                            timestamp: n.timestamp,
                        });
                    }
                    // On screen in any pane of the active window (not just the focused one).
                    let viewing = self.room_visible(&n.room_id) && self.app_focused;
                    let wanted = self.notifications_enabled
                        && (!self.notify_mentions_only || n.is_mention);
                    if wanted && !viewing {
                        let body = if self.notify_show_preview {
                            n.body.chars().take(200).collect::<String>()
                        } else {
                            "New message".into()
                        };
                        self.agent_runs.notified.insert(n.event_id.clone());
                        show_notification(
                            format!("{} - {}", n.sender_name, n.room_name),
                            body,
                            self.notify_sound,
                            Some((self.timeline_tx.clone(), n.room_id.clone())),
                        );
                    }
                }
                SyncEvent::MembersUpdated(room_id, members) => {
                    let mxc_uris: Vec<String> = members
                        .iter()
                        .filter_map(|m| m.avatar_url.clone())
                        .collect();
                    self.members_by_room.insert(room_id, members);
                    return self.resolve_avatars(mxc_uris);
                }
                SyncEvent::TypingUpdate(room_id, user_ids) => {
                    self.note_agent_typing(&room_id, &user_ids);
                    if user_ids.is_empty() {
                        self.typing_by_room.remove(&room_id);
                    } else {
                        self.typing_by_room.insert(room_id, (user_ids, std::time::Instant::now()));
                    }
                }
                SyncEvent::VerificationRequest(info) => {
                    self.modal = Some(crate::state::Modal::Verification { info });
                }
                SyncEvent::SyncLag(ms) => {
                    self.sync_lag_ms = ms;
                    self.lag_failures = 0;
                    self.lag_sit_out = 0;
                }
            },

            // --- Room navigation ---
            Message::SelectRoom(room_id) => {
                let _already_loaded = self.messages_by_room.contains_key(&room_id);
                self.quick_switcher_open = false;
                // Search results are another room's now: left listed, picking
                // one went looking for it through this room's history.
                if fluxchat_core::timeline::real_room_id(&room_id) != self.active_real_room().unwrap_or("") {
                    self.search_results.clear();
                    self.search_selected = None;
                    self.search_done = false;
                }
                // The threads sidebar follows the room.
                let reload_threads = if self.threads_open
                    && fluxchat_core::timeline::real_room_id(&room_id) != self.active_real_room().unwrap_or("")
                {
                    let real = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                    self.thread_list = self.loaded_thread_previews(&real);
                    self.load_thread_list(real, false, THREAD_LIST_LIMIT)
                } else {
                    Task::none()
                };
                // Keep unsent text per view so switching rooms doesn't lose
                // (or misdirect) a half-written message.
                let left = self.selected_room_id.clone().filter(|prev| *prev != room_id);
                if self.selected_room_id.as_deref() != Some(room_id.as_str()) {
                    if let Some(prev) = self.selected_room_id.clone() {
                        self.stash_draft(prev);
                    }
                    // A jump still looking for its message belongs to the view
                    // it was started in; left armed, scrolling up in that room
                    // later would suddenly jump.
                    if self.pending_jump.as_ref().is_some_and(|(view, _)| *view != room_id) {
                        self.pending_jump = None;
                        self.jump_search_pages = 0;
                    }
                    self.input_text = self.drafts.get(&room_id).cloned().unwrap_or_default();
                    self.input_content = iced::widget::text_editor::Content::with_text(&self.input_text);
                    self.input_content.perform(iced::widget::text_editor::Action::Move(
                        iced::widget::text_editor::Motion::DocumentEnd,
                    ));
                    self.reply_to = None;
                    self.edit_event = None;
                    self.cmd_completions.clear();
                    self.mention_completions.clear();
                    self.emoji_completions.clear();
                    self.member_filter.clear();
                }
                let room_changed = self.selected_room_id.as_deref() != Some(room_id.as_str());
                self.selected_room_id = Some(room_id.clone());
                // The focused pane shows the main view; a thread it stops
                // showing is closed (nothing else shows it).
                let replaced = self.focus_key_in_pane(&room_id);
                let close_threads = self.release_view(replaced);
                // The view we left may still be on screen as a side pane:
                // its composer there shows what was being written.
                if let Some(prev) = left {
                    self.show_draft_in_pane(&prev);
                }
                // This view pages for itself now; as a side pane again it
                // gets a fresh allowance.
                self.pane_fill.remove(&room_id);
                let join_requests = self.watch_join_requests(fluxchat_core::timeline::real_room_id(&room_id));
                let _ = self.core.db.set_setting(LAST_ROOM_KEY, fluxchat_core::timeline::real_room_id(&room_id));
                if room_changed {
                    self.read_anchor = None;
                    self.read_anchor_pending = None;
                }
                self.subscribe_active_room();
                self.messages_at_bottom = true;
                self.pinned_messages.clear();
                crate::view::set_scroll_room(&room_id);
                self.paginating = false;
                self.last_scroll_offset = 0.0;
                // Until the new view reports (a scroll, or that it fits).
                self.messages_underfilled = false;
                self.underfill_pages = 0;
                crate::view::set_timeline_at_top(None);
                *self.virt_anchor.borrow_mut() = None;
                // Mark as read (session-only, SDK handles server-side)
                self.read_rooms.insert(room_id.clone());
                // Load pins in background for pin icon state
                let pin_load = {
                    let core = self.core.clone();
                    let rid = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                    Task::perform(
                        async move {
                            let pins = match core.get_client().await {
                                Ok(client) => fluxchat_core::messages::get_pinned_messages(&client, &rid).await.unwrap_or_default(),
                                Err(_) => Vec::new(),
                            };
                            (rid, pins)
                        },
                        |(rid, pins)| Message::PinsLoaded(rid, pins),
                    )
                };

                let needs_messages = !self.messages_by_room.contains_key(&room_id);
                let needs_members = !self.members_by_room.contains_key(&room_id);

                let focus = iced::widget::operation::focus(crate::view::input_id());
                // Check for active calls in this room immediately
                let call_check = {
                    let core = self.core.clone();
                    let rid = room_id.clone();
                    Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            let participants = fluxchat_core::rtc::get_call_members(&client, &rid).await.ok()?;
                            Some((rid, participants))
                        },
                        |result| match result {
                            Some((rid, participants)) => Message::CallParticipantsUpdated(rid, participants),
                            None => Message::Noop,
                        },
                    )
                };

                let load = if needs_messages || needs_members {
                    // Messages arrive only through the view's watcher (created
                    // together with its Timeline), never from this task — so a
                    // snapshot taken here can't race with and clobber a newer one.
                    let core = self.core.clone();
                    let key = room_id.clone();
                    Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            if needs_messages && !core.timelines.request_snapshot(&key).await {
                                if let Err(e) = fluxchat_core::timeline::get_or_create_for_key(
                                    &client, &core.timelines, &key,
                                ).await {
                                    tracing::warn!("Failed to open timeline for {key}: {e}");
                                }
                            }
                            if !needs_members {
                                return None;
                            }
                            let real_room = fluxchat_core::timeline::real_room_id(&key);
                            let members = fluxchat_core::messages::get_room_members(&client, real_room)
                                .await
                                .map_err(|e| tracing::warn!("Failed to load members for {key}: {e}"))
                                .ok()?;
                            Some((key, members))
                        },
                        |result| match result {
                            Some((key, members)) => Message::SyncEvent(SyncEvent::MembersUpdated(key, members)),
                            None => Message::Noop,
                        },
                    )
                } else {
                    Task::none()
                };
                if needs_messages {
                    // Messages aren't here yet: capture the read marker when they arrive.
                    if room_changed {
                        self.read_anchor_pending = Some(room_id.clone());
                    }
                    return Task::batch([load, focus, call_check, pin_load, close_threads, reload_threads, join_requests, Task::done(Message::ScrollToBottom)]);
                }
                // The messages are here — also when only the members weren't:
                // a room kept loaded in the background (every agent room) and
                // opened for the first time. That used to go the way above,
                // which waits for messages that already came: no images or
                // link previews until the next event, no first-unread position.
                //
                // Load images not fetched yet (failed ones retry after IMAGE_RETRY_AFTER).
                // Borrowed out and back rather than cloning the whole room.
                let image_task = match self.messages_by_room.remove(&room_id) {
                    Some(msgs) => {
                        let t = Task::batch([self.resolve_images(&room_id, &msgs), self.resolve_url_previews(&msgs)]);
                        self.messages_by_room.insert(room_id.clone(), msgs);
                        t
                    }
                    None => Task::none(),
                };
                let utd_task = self.check_utd_reasons(&room_id);
                // A view whose Timeline came up empty (its initial backfill
                // failed or was cut short) would otherwise stay blank until a
                // new event arrives — fetch history now.
                let nothing_visible = match self.messages_by_room.get(&room_id) {
                    Some(msgs) => self.visible_rows(&room_id, msgs).iter().all(|m| m.is_system()),
                    None => true,
                };
                let backfill = if nothing_visible {
                    self.start_back_pagination(room_id.clone(), MAX_EMPTY_PAGES)
                } else {
                    Task::none()
                };
                // Use ScrollToBottom message instead of direct snap_to_end —
                // goes through the update loop, giving iced a frame to render first
                // Open at the first unread message when there is one.
                let scroll = if room_changed {
                    self.capture_read_anchor(&room_id)
                } else {
                    Task::done(Message::ScrollToBottom)
                };
                let read_task = self.update(Message::SendReadReceipt);
                return Task::batch([load, focus, call_check, image_task, utd_task, scroll, pin_load, read_task, close_threads, reload_threads, backfill, join_requests]);
            }
            Message::SelectSpace(space_id) => {
                self.selected_space_id = space_id;
            }
            Message::SwitchTab(n) => {
                if let Some(room_id) = self.sidebar_room_order().get(n).cloned() {
                    return self.update(Message::SelectRoom(room_id));
                }
            }
            Message::ToggleSection(section) => {
                if !self.collapsed_sections.remove(&section) {
                    self.collapsed_sections.insert(section);
                }
                // Persist collapsed sections
                let sections: Vec<&str> = self.collapsed_sections.iter().map(|s| s.as_str()).collect();
                if let Ok(json) = serde_json::to_string(&sections) {
                    let _ = self.core.db.set_setting("collapsed_sections", &json);
                }
            }

            // --- Message input ---
            Message::InputChanged(text) => {
                // Handle special key signals
                if text == "/\t" {
                    // Tab takes the highlighted command; Tab again (the box
                    // then holds that command) moves on to the next. Stepping
                    // first made the first Tab skip the highlighted row, and
                    // a row picked with the arrows gave the one below it.
                    if !self.cmd_completions.is_empty() {
                        let taken = self.cmd_completions.get(self.cmd_completion_idx)
                            .is_some_and(|(name, _)| self.input_text.strip_suffix(' ') == Some(name.as_str()));
                        if taken {
                            self.cmd_completion_idx = (self.cmd_completion_idx + 1) % self.cmd_completions.len();
                        }
                        if let Some((name, _)) = self.cmd_completions.get(self.cmd_completion_idx) {
                            self.input_text = format!("{name} ");
                            self.input_content = composer_with(&self.input_text);
                        }
                    }
                    return iced::widget::operation::focus(crate::view::input_id());
                }
                if text == "@\t" {
                    // Tab takes the highlighted name (it used to step to the
                    // next one first: with two matches, the wrong person).
                    return self.update(Message::CompleteMention(self.mention_completion_idx));
                }
                if text == ":\t" {
                    // Accept the highlighted :shortcode emoji completion
                    return self.update(Message::CompleteEmoji(self.emoji_completion_idx));
                }
                if text == "\x1b[A" {
                    // Up arrow on empty input — edit last own message
                    if let Some(room_id) = &self.selected_room_id {
                        if let Some(msgs) = self.messages_by_room.get(room_id) {
                            // The last one this view shows: the list also
                            // holds my replies in threads (hidden in the
                            // room) and "Message deleted" placeholders, and
                            // the edit went to those.
                            let last = self.visible_rows(room_id, msgs).into_iter().rev().find(|m| {
                                m.sender == self.user_id
                                    && !m.event_id.starts_with('~')
                                    && m.row_kind == fluxchat_core::RowKind::Message
                                    && m.poll.is_none()
                            });
                            if let Some(msg) = last {
                                return self.update(Message::StartEdit(msg.event_id.clone(), editable_text(msg)));
                            }
                        }
                    }
                    return Task::none();
                }

                self.input_text = text.clone();

                self.update_completions(&text);
                // Always keep input focused
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::InputAction(action) => {
                self.input_content.perform(action);
                self.help_text = None;
                // Sync plain text mirror
                let new_text = self.input_content.text();
                // Trim trailing newline that Content always adds
                let new_text = new_text.trim_end_matches('\n').to_string();
                if new_text != self.input_text {
                    // Update text but don't refocus (InputChanged handles it)
                    self.input_text = new_text.clone();

                    self.update_completions(&new_text);

                    // Send typing indicator + refocus
                    let focus = iced::widget::operation::focus(crate::view::input_id());
                    if let Some(room_id) = self.active_real_room().map(str::to_string).filter(|_| self.prefs.send_typing) {
                        let core = self.core.clone();
                        let typing = !new_text.is_empty();
                        let typing_task = Task::perform(
                            async move {
                                let client = core.get_client().await.ok()?;
                                fluxchat_core::messages::send_typing(&client, &room_id, typing).await.ok()
                            },
                            |_| Message::Noop,
                        );
                        return Task::batch([typing_task, focus]);
                    }
                    return focus;
                }
                // Even if text didn't change, keep focus
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::SendMessage => {
                if let Some(rid) = &self.selected_room_id {
                    self.drafts.remove(rid);
                }
                // A pending attachment goes out with the typed text as its
                // caption — one event, not a file and a separate message.
                // (Slash commands and edits still run on their own.)
                let is_command = self.input_text.starts_with('/') && !self.input_text.starts_with("//");
                if !self.upload_pending.is_empty() && !is_command && self.edit_event.is_none() {
                    return self.send_pending_upload();
                }
                if self.input_text.trim().is_empty() {
                    // Nothing is sent empty, except an edit that empties an
                    // attachment's caption: that is how a caption is removed.
                    let clears_caption = self.edit_event.as_ref().zip(self.selected_room_id.as_ref())
                        .and_then(|((event_id, _), view)| self.messages_by_room.get(view)?.iter().find(|m| m.event_id == *event_id))
                        .is_some_and(|m| has_attachment(m) && m.caption.as_deref().is_some_and(|c| !c.trim().is_empty()));
                    if !clears_caption {
                        return Task::none();
                    }
                }
                // "Ask all" armed: a copy to every agent here, then compare.
                let task_text = !self.input_text.starts_with('/') && !self.input_text.starts_with('!');
                if self.edit_event.is_none() && task_text {
                    if let Some(key) = self.selected_room_id.clone().filter(|k| self.compare_armed(k)) {
                        let typed = std::mem::take(&mut self.input_text);
                        self.input_content = iced::widget::text_editor::Content::new();
                        self.remember_prompt(&typed);
                        let send = self.send_comparison(key, typed.trim().to_string());
                        return Task::batch([send, self.load_compare_threads()]);
                    }
                }
                // A task for an agent over its budget waits for Send anyway.
                if self.edit_event.is_none() {
                    if let Some(key) = self.selected_room_id.clone().filter(|k| self.budget_blocks(k, &self.input_text)) {
                        self.budgets.hold = Some(key);
                        return Task::none();
                    }
                }
                // For Ctrl+R (not edits: those change what was sent).
                if self.edit_event.is_none() {
                    let typed = self.input_text.clone();
                    self.remember_prompt(&typed);
                }
                // With an agent here: its commands go to it as `!name`, and
                // while it's working the busy mode applies (`!steer` / `!queue`).
                if self.edit_event.is_none() {
                    if let Some(text) = self.selected_room_id.as_deref()
                        .and_then(|k| self.agent_outgoing(k, &self.input_text))
                    {
                        // `/stop` for the agent must not run as a fluxchat
                        // command: `//` sends it as typed.
                        self.input_text = if text.starts_with('/') { format!("/{text}") } else { text };
                    }
                }

                // Handle slash commands. `//foo` escapes to a literal `/foo` message.
                if self.input_text.starts_with('/') && !self.input_text.starts_with("//") {
                    let result = crate::commands::dispatch(&self.input_text, self);
                    self.input_text.clear();
                    self.input_content = iced::widget::text_editor::Content::new();
                    self.cmd_completions.clear();
                    self.mention_completions.clear();
                    self.emoji_completions.clear();
                    // A command typed over an edit ends the edit: left armed
                    // (its text gone with the command), the next message
                    // replaced the old one instead of being sent.
                    self.edit_event = None;

                    let focus = iced::widget::operation::focus(crate::view::input_id());
                    match result {
                        crate::commands::CommandResult::Messages(msgs) => {
                            let mut task = focus;
                            for msg in msgs {
                                task = Task::batch([task, self.update(msg)]);
                            }
                            return task;
                        }
                        crate::commands::CommandResult::Rewrite(text) => {
                            // Send the rewritten text directly (don't re-enter command dispatch)
                            self.help_text = None;
                            if let Some(room_id) = self.selected_room_id.clone() {
                                let core = self.core.clone();
                                let markdown = self.prefs.use_markdown;
                                // `/me` and `/shrug` answer what you were
                                // replying to, like the text they stand for
                                // (the reply stayed armed for the next message).
                                let reply_to = self.reply_to.take().map(|(event_id, _, _)| event_id);
                                let send = Task::perform(
                                    async move {
                                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                                        // Through the view's Timeline, like typed
                                        // messages: local echo + thread relation.
                                        fluxchat_core::timeline::send_text(
                                            &client, &core.timelines, &room_id, &text, reply_to.as_deref(), markdown,
                                        ).await.map_err(|e| e.to_string())
                                    },
                                    |result| match result {
                                        Ok(()) => Message::Noop,
                                        Err(e) => Message::ShowError(format!("Couldn't send: {e}")),
                                    },
                                );
                                return Task::batch([send, focus]);
                            }
                            return Task::none();
                        }
                        crate::commands::CommandResult::Help(text) => {
                            self.help_text = Some(text);
                            return focus;
                        }
                        crate::commands::CommandResult::Noop => {
                            return focus;
                        }
                    }
                }

                let mut body = std::mem::take(&mut self.input_text);
                if body.starts_with("//") {
                    body.remove(0);
                }
                if self.prefs.auto_replace_emoji {
                    body = crate::prefs::replace_emoticons(&body);
                }
                let markdown = self.prefs.use_markdown;
                self.input_content = iced::widget::text_editor::Content::new();
                self.help_text = None;
                self.cmd_completions.clear();
                self.mention_completions.clear();
                self.emoji_completions.clear();

                if let Some(room_id) = self.selected_room_id.clone() {
                    let core = self.core.clone();
                    let reply_to = self.reply_to.take();
                    // What the edit replaces: an attachment's caption, an
                    // emote, or text (a text edit would turn a file into text).
                    let edit = self.edit_event.take().map(|(event_id, _)| {
                        let kind = self.messages_by_room.get(&room_id)
                            .and_then(|msgs| msgs.iter().find(|m| m.event_id == event_id))
                            .map(edit_kind)
                            .unwrap_or(fluxchat_core::messages::EditKind::Text);
                        (event_id, kind)
                    });
                    let send = Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            let real_room = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                            let result = if let Some((event_id, kind)) = edit {
                                fluxchat_core::messages::edit_message(&client, &real_room, &event_id, &body, kind, markdown).await
                            } else {
                                let reply_to = reply_to.as_ref().map(|(event_id, _, _)| event_id.as_str());
                                fluxchat_core::timeline::send_text(
                                    &client, &core.timelines, &room_id, &body, reply_to, markdown,
                                ).await
                            };
                            if let Err(e) = &result {
                                tracing::warn!("Failed to send message in {room_id}: {e}");
                            }
                            Some(result.err().map(|e| e.to_string()))
                        },
                        |result| match result.flatten() {
                            Some(e) => Message::ShowError(format!("Couldn't send: {e}")),
                            None => Message::Noop,
                        },
                    );
                    let snap = iced::widget::operation::snap_to_end(
                        crate::view::messages_scrollable_id(),
                    );
                    return Task::batch([send, iced::widget::operation::focus(crate::view::input_id()), snap]);
                }
            }
            Message::CompleteCommand(idx) => {
                if let Some((name, _)) = self.cmd_completions.get(idx) {
                    self.input_text = format!("{name} ");
                    self.input_content = composer_with(&self.input_text);
                    self.cmd_completions.clear();
                }
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::CompleteMention(idx) => {
                if let Some((_, display_name)) = self.mention_completions.get(idx) {
                    // Replace @partial with @display_name
                    if let Some(at_pos) = self.input_text.rfind('@') {
                        self.input_text = format!("{}{display_name} ", &self.input_text[..at_pos + 1]);
                        self.input_content = composer_with(&self.input_text);
                    }
                    self.mention_completions.clear();
                    self.mention_completion_idx = 0;
                }
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::CompleteEmoji(idx) => {
                if let Some((emoji, _)) = self.emoji_completions.get(idx).cloned() {
                    if let Some(colon) = self.input_text.rfind(':') {
                        self.input_text = format!("{}{emoji} ", &self.input_text[..colon]);
                        self.input_content = composer_with(&self.input_text);
                    }
                    self.emoji_completions.clear();
                    self.emoji_completion_idx = 0;
                }
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::SwitchRoomRelative(dir) => {
                let order = self.sidebar_room_order();
                if order.is_empty() {
                    return Task::none();
                }
                let current = self.active_real_room()
                    .and_then(|rid| order.iter().position(|r| r == rid));
                let next = match current {
                    Some(i) => (i as i64 + dir as i64).rem_euclid(order.len() as i64) as usize,
                    None => 0,
                };
                return self.update(Message::SelectRoom(order[next].clone()));
            }
            Message::SwitchUnread(dir) => {
                let order = self.sidebar_room_order();
                let current = self.active_real_room()
                    .and_then(|rid| order.iter().position(|r| r == rid))
                    .unwrap_or(0);
                let has_unread = |rid: &String| {
                    !self.read_rooms.contains(rid)
                        && self.rooms.iter().any(|r| &r.room_id == rid && r.unread_count > 0)
                };
                let n = order.len() as i64;
                for step in 1..=n {
                    let idx = (current as i64 + dir as i64 * step).rem_euclid(n) as usize;
                    if has_unread(&order[idx]) {
                        return self.update(Message::SelectRoom(order[idx].clone()));
                    }
                }
            }
            Message::RetrySend(room_id) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        // A failed send disables the queue; re-enabling retries it.
                        client.send_queue().set_enabled(true).await;
                        if let Ok(rid) = fluxchat_core::ruma::RoomId::parse(&room_id) {
                            if let Some(room) = client.get_room(&rid) {
                                room.send_queue().set_enabled(true);
                            }
                        }
                        Some(())
                    },
                    |_| Message::Noop,
                );
            }
            Message::SyncStatus(status) => {
                self.sync_status = status;
            }
            Message::OpenLogs => {
                self.help_text = Some(match crate::logfile::path() {
                    Some(path) => {
                        if let Some(dir) = path.parent() {
                            if let Err(e) = open::that(dir) {
                                tracing::warn!("Couldn't open {}: {e}", dir.display());
                            }
                        }
                        format!("Log file: {} (the one before it, when it filled up, is beside it as fluxchat.log.1)", path.display())
                    }
                    None => "No log file: this system has no data folder to keep one in".into(),
                });
            }
            Message::StartReply(event_id, sender, body) => {
                // Replying or editing, never both: the bar said "replying
                // to" while Enter edited the other message — with its own
                // old text, which is what the composer held.
                if self.edit_event.take().is_some() {
                    self.input_text.clear();
                    self.input_content = iced::widget::text_editor::Content::new();
                }
                self.reply_to = Some((event_id, sender, body));
            }
            Message::CancelReply => {
                self.reply_to = None;
            }
            Message::StartEdit(event_id, body) => {
                self.reply_to = None;
                // As it would be typed: a message that starts with `/` was
                // sent with `//`, and sending the edit without it ran the
                // text as a command instead of changing the message.
                self.input_text = if body.starts_with('/') { format!("/{body}") } else { body.clone() };
                self.input_content = composer_with(&self.input_text);
                self.edit_event = Some((event_id, body));
                // Suggestions for what was in the box before.
                self.cmd_completions.clear();
                self.mention_completions.clear();
                self.emoji_completions.clear();
            }
            Message::CancelEdit => {
                self.edit_event = None;
                self.input_text.clear();
                self.input_content = iced::widget::text_editor::Content::new();
            }

            // --- Message actions ---
            Message::CopyMessageText(body) => {
                return iced::clipboard::write(body);
            }
            Message::SelectionStarted(widget_id, line, index) => {
                use crate::selectable_text::{GlobalSelectionAnchor, CrossMessageSelection};
                let anchor = GlobalSelectionAnchor { widget_id, line, index };
                self.selection_texts.get_mut().clear();
                self.selection = CrossMessageSelection {
                    cursor: Some(anchor.clone()),
                    anchor: Some(anchor),
                    active: true,
                };
            }
            Message::SelectionMoved(widget_id, line, index) => {
                if self.selection.active {
                    self.selection.cursor = Some(crate::selectable_text::GlobalSelectionAnchor {
                        widget_id, line, index,
                    });
                }
            }
            Message::SelectionEnded => {
                self.selection.active = false;
                // Clear if no actual drag occurred (click without movement)
                if self.selection.anchor == self.selection.cursor {
                    self.selection = Default::default();
                } else if let Some(text) = self.extract_selection_text() {
                    // Mirror selection into the X11/Wayland PRIMARY selection so
                    // Shift+Insert / middle-click paste works in terminals.
                    crate::primary_clipboard::set(text);
                }
            }
            Message::CopySelection => {
                if let Some(text) = self.extract_selection_text() {
                    return iced::clipboard::write(text);
                }
            }
            Message::ClearInput => {
                self.input_text.clear();
                self.input_content = iced::widget::text_editor::Content::new();
                self.reply_to = None;
                self.edit_event = None;
                self.cmd_completions.clear();
                self.mention_completions.clear();
                self.emoji_completions.clear();
            }
            Message::ToggleReaction(event_id, emoji) => {
                if let Some(room_id) = self.selected_room_id.clone() {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            // The view's own Timeline (thread views hold their
                            // replies only in the thread-focused one).
                            let timeline = fluxchat_core::timeline::get_or_create_for_key(
                                &client, &core.timelines, &room_id,
                            ).await.ok()?;
                            let eid = fluxchat_core::ruma::EventId::parse(&event_id).ok()?.to_owned();
                            let item_id = fluxchat_core::TimelineEventItemId::EventId(eid);
                            if let Err(e) = timeline.toggle_reaction(&item_id, &emoji).await {
                                tracing::warn!("toggle_reaction failed for {event_id}: {e}");
                            }
                            Some(())
                        },
                        |_| Message::Noop,
                    );
                }
            }
            Message::DeleteMessage(event_id) => {
                if let Some(room_id) = self.selected_room_id.clone() {
                    // Hide immediately; stays hidden until the timeline shows
                    // the redaction (see MessagesUpdated) or the request fails.
                    if let Some(msgs) = self.messages_by_room.get_mut(&room_id) {
                        msgs.retain(|m| m.event_id != event_id);
                    }
                    // An edit of, or a reply to, the message that's going.
                    if self.edit_event.as_ref().is_some_and(|(id, _)| *id == event_id) {
                        self.edit_event = None;
                        self.input_text.clear();
                        self.input_content = iced::widget::text_editor::Content::new();
                    }
                    if self.reply_to.as_ref().is_some_and(|(id, _, _)| *id == event_id) {
                        self.reply_to = None;
                    }
                    self.pending_redactions.entry(room_id.clone()).or_default().insert(event_id.clone());
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            // Not sent yet (or failed): abort it in the send queue.
                            let done = if let Some(txn) = event_id.strip_prefix("~local-") {
                                fluxchat_core::send_queue::cancel_send(&core.timelines, &room_id, txn).await
                            } else {
                                let client = core.get_client().await.ok()?;
                                let real_room = fluxchat_core::timeline::real_room_id(&room_id);
                                fluxchat_core::messages::delete_message(&client, real_room, &event_id).await
                            };
                            match done {
                                Ok(()) => None,
                                Err(e) => {
                                    tracing::warn!("Failed to delete {event_id}: {e}");
                                    Some((room_id, event_id))
                                }
                            }
                        },
                        |failed| match failed {
                            Some((room_id, event_id)) => Message::RedactionFailed(room_id, event_id),
                            None => Message::Noop,
                        },
                    );
                }
            }
            Message::RedactionFailed(room_id, event_id) => {
                if let Some(pending) = self.pending_redactions.get_mut(&room_id) {
                    pending.remove(&event_id);
                }
                // Have the watcher re-send the room so the message reappears.
                let core = self.core.clone();
                return Task::perform(
                    async move { core.timelines.request_snapshot(&room_id).await; },
                    |_| Message::Noop,
                );
            }
            Message::PinMessage(event_id) => {
                if let Some(room_id) = self.selected_room_id.clone() {
                    // Strip thread prefix for pin operations
                    let real_room = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            let pinned = fluxchat_core::messages::pin_message(&client, &real_room, &event_id)
                                .await
                                .map_err(|e| e.to_string());
                            // Re-fetch pins so the icon updates (also after a failure).
                            let pins = fluxchat_core::messages::get_pinned_messages(&client, &real_room).await.unwrap_or_default();
                            Ok::<_, String>((real_room, pins, pinned.err()))
                        },
                        |result| match result {
                            Ok((room, pins, None)) => Message::PinsLoaded(room, pins),
                            Ok((room, pins, Some(e))) => Message::Batch(vec![
                                Message::PinsLoaded(room, pins),
                                Message::ShowError(format!("Couldn't pin: {e}")),
                            ]),
                            Err(e) => Message::ShowError(format!("Couldn't pin: {e}")),
                        },
                    );
                }
            }
            Message::ForwardMessage(body, formatted, sender) => {
                // Every room is offered, not what the last forward searched for.
                self.forward_search.clear();
                self.modal = Some(crate::state::Modal::Forward {
                    body,
                    formatted_body: formatted,
                    sender_name: sender,
                });
            }

            // --- Search ---
            Message::SearchQueryChanged(query) => {
                self.search_query = query;
                self.search_done = false;
                self.search_selected = None;
                self.highlight_event_id = None;
            }
            Message::SearchSubmit => {
                // If a result is selected, navigate to it on Enter
                if let Some(idx) = self.search_selected {
                    return self.update(Message::SearchSelectResult(idx));
                }
                let query = self.search_query.clone();
                if query.trim().is_empty() {
                    return Task::none();
                }
                if let Some(room_id) = self.selected_room_id.clone() {
                    // Strip synthetic thread:: prefix for search
                    let search_room_id = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                    let core = self.core.clone();
                    // Grab local messages for client-side fallback
                    let local_msgs: Vec<fluxchat_core::MessageInfo> = self.messages_by_room
                        .get(&room_id)
                        .cloned()
                        .unwrap_or_default();
                    let (for_room, for_query) = (search_room_id.clone(), query.clone());
                    return Task::perform(
                        async move {
                            // Try server-side search first
                            if let Ok(client) = core.get_client().await {
                                match fluxchat_core::messages::search_messages(
                                    &client, &search_room_id, &query, None,
                                )
                                .await
                                {
                                    Ok((results, _next)) if !results.is_empty() => {
                                        return results;
                                    }
                                    Ok(_) => {
                                        tracing::info!("Server search returned 0 results, trying client-side");
                                    }
                                    Err(e) => {
                                        tracing::warn!("Server search failed: {e}, trying client-side");
                                    }
                                }
                            }
                            // Client-side fallback: search loaded messages
                            let query_lower = query.to_lowercase();
                            local_msgs.iter()
                                .filter(|m| m.body.to_lowercase().contains(&query_lower))
                                .map(|m| fluxchat_core::messages::SearchResult {
                                    event_id: m.event_id.clone(),
                                    sender: m.sender.clone(),
                                    sender_name: m.sender_name.clone(),
                                    body: m.body.clone(),
                                    timestamp: m.timestamp,
                                    room_id: search_room_id.clone(),
                                })
                                .collect()
                        },
                        move |results| Message::SearchResults(for_room.clone(), for_query.clone(), results),
                    );
                }
            }
            Message::SearchResults(room_id, query, results) => {
                // A search started in another room (we switched since), or
                // for what the box said before: a slow first search landing
                // after the second listed its results under the new query
                // (or "no results" for one that was never searched).
                if Some(room_id.as_str()) != self.active_real_room() || query != self.search_query {
                    return Task::none();
                }
                self.search_results = results;
                self.search_done = true;
                self.search_selected = None;
            }
            Message::SearchArrowDown => {
                // Quick switcher takes priority
                if self.quick_switcher_open {
                    return self.update(Message::QuickSwitcherDown);
                }
                // Command completions navigation
                if !self.cmd_completions.is_empty() {
                    self.cmd_completion_idx = (self.cmd_completion_idx + 1) % self.cmd_completions.len().min(12);
                    return Task::none();
                }
                let len = self.search_results.len().min(20);
                if len > 0 {
                    self.search_selected = Some(
                        self.search_selected.map(|i| (i + 1).min(len - 1)).unwrap_or(0)
                    );
                }
            }
            Message::SearchArrowUp => {
                if self.quick_switcher_open {
                    return self.update(Message::QuickSwitcherUp);
                }
                if !self.cmd_completions.is_empty() {
                    let len = self.cmd_completions.len().min(12);
                    self.cmd_completion_idx = if self.cmd_completion_idx == 0 { len - 1 } else { self.cmd_completion_idx - 1 };
                    return Task::none();
                }
                if !self.search_results.is_empty() {
                    self.search_selected = Some(
                        self.search_selected.map(|i| i.saturating_sub(1)).unwrap_or(0)
                    );
                }
            }
            Message::SearchSelectResult(index) => {
                if let Some(result) = self.search_results.get(index) {
                    let event_id = result.event_id.clone();
                    self.highlight_event_id = Some(event_id.clone());
                    // Close search UI
                    self.search_open = false;
                    self.search_results.clear();
                    self.search_query.clear();
                    self.search_selected = None;
                    // Go to it: in this view if it's loaded here, else in the
                    // room (the search covers the room), loading older history
                    // until it turns up — server results are mostly older than
                    // what's loaded, and used to do nothing when clicked.
                    if let Some(view) = self.selected_room_id.clone() {
                        let here = self.messages_by_room.get(&view)
                            .is_some_and(|msgs| msgs.iter().any(|m| m.event_id == event_id));
                        let key = if here { view } else { fluxchat_core::timeline::real_room_id(&view).to_string() };
                        return self.jump_to_message(key, event_id);
                    }
                }
            }

            // --- Threads ---
            Message::OpenThread(room_id, thread_root_id) => {
                let key = fluxchat_core::timeline::thread_key(fluxchat_core::timeline::real_room_id(&room_id), &thread_root_id);
                return self.open_at(key, crate::panes::Placement::Auto);
            }
            Message::SetAgent(user_id, on) => {
                let mut p = self.prefs.clone();
                p.agents.retain(|a| *a != user_id);
                if on {
                    p.agents.push(user_id);
                }
                let set = self.update(Message::SetPrefs(Box::new(p)));
                // Run states depend on who the agents are.
                let keys: Vec<String> = self.messages_by_room.keys().cloned().collect();
                for k in keys {
                    self.refresh_agent_state(&k);
                }
                return Task::batch([set, self.watch_agent_rooms(), self.save_agent_list()]);
            }
            Message::AgentListSynced(list) => {
                return self.agent_list_synced(list);
            }
            Message::AgentRoomsFound(rooms) => {
                return self.load_agent_rooms(rooms);
            }
            Message::WatchRunsWindow => {
                self.modal = None;
                return self.open_runs_window();
            }
            Message::SetThreadsActiveOnly(on) => {
                self.threads_active_only = on;
            }
            Message::WatchRun(key) => {
                if !self.agent_runs.watched.remove(&key) {
                    self.agent_runs.watched.insert(key);
                }
            }
            Message::ToggleAgentFold(event_id) => {
                if !self.expanded_agent.remove(&event_id) {
                    self.expanded_agent.insert(event_id);
                }
            }
            Message::ToggleWork(head, open) => {
                self.work_open.insert(head, open);
            }
            Message::NotAnAgent(user) => {
                let mut p = self.prefs.clone();
                if !p.not_agents.contains(&user) {
                    p.not_agents.push(user);
                }
                let set = self.update(Message::SetPrefs(Box::new(p)));
                return Task::batch([set, self.save_agent_list()]);
            }
            Message::AgentReact(key, event_id, emoji) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let timeline = fluxchat_core::timeline::get_or_create_for_key(&client, &core.timelines, &key)
                            .await.map_err(|e| e.to_string())?;
                        let eid = fluxchat_core::ruma::EventId::parse(&event_id).map_err(|e| e.to_string())?.to_owned();
                        timeline.toggle_reaction(&fluxchat_core::TimelineEventItemId::EventId(eid), &emoji)
                            .await.map(|_| ()).map_err(|e| e.to_string())
                    },
                    // The notification is gone by now, and the agent still
                    // waits: an answer that didn't go out has to say so.
                    |sent: Result<(), String>| match sent {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Couldn't send your answer to the agent: {e}")),
                    },
                );
            }
            Message::RunsQuery(q) => {
                let searching = !q.trim().is_empty();
                self.runs_query = q;
                // The first search fetches older runs' transcripts.
                if searching {
                    return self.backfill_run_texts();
                }
            }
            Message::RunTextsLoaded(texts) => {
                self.run_texts_loaded(texts);
            }
            Message::RunTextFetched(key, msgs) => {
                self.run_text_fetched(key, msgs);
            }
            Message::ExportRun(key) => {
                return self.export_run(key);
            }
            Message::ExportRunOf(key, started) => {
                return self.export_run_of(key, started);
            }
            Message::OpenReview(view_key, event_id) => {
                return self.open_review(view_key, event_id);
            }
            Message::ReviewLoaded(event_id, patch) => {
                self.review_loaded(event_id, patch);
            }
            Message::ReviewSelectFile(i) => {
                if let Some(r) = self.review.as_mut() {
                    r.selected = i;
                }
            }
            Message::ReviewComment(text) => {
                if let Some(r) = self.review.as_mut() {
                    r.comment = text;
                }
            }
            Message::ReviewFinish(approve) => {
                return self.finish_review(approve);
            }
            Message::SetAgentTarget(room, agent) => {
                self.agent_runs.target.insert(room, agent);
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::SetAgentHarness(user_id, harness) => {
                let mut p = self.prefs.clone();
                p.agent_harness.insert(user_id, harness);
                let set = self.update(Message::SetPrefs(Box::new(p)));
                let keys: Vec<String> = self.messages_by_room.keys().cloned().collect();
                for k in keys {
                    self.refresh_agent_state(&k);
                }
                return Task::batch([set, self.save_agent_list()]);
            }
            Message::SetBusyMode(mode) => {
                let mut p = self.prefs.clone();
                p.agent_busy_mode = mode;
                return self.update(Message::SetPrefs(Box::new(p)));
            }
            Message::AgentSend(key, text) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::timeline::send_text(&client, &core.timelines, &key, &text, None, false)
                            .await.map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Couldn't send: {e}")),
                    },
                );
            }
            Message::ListClick(key, plain) => {
                // The release of a drag that ended back on its own row.
                if crate::dnd::was_drag() {
                    return Task::none();
                }
                // Cmd/Ctrl+click opens beside, like a link in a new tab.
                if crate::view::open_modifier_held() {
                    return self.open_at(key, crate::panes::Placement::Right);
                }
                return self.update(*plain);
            }
            Message::OpenAt(key, at) => {
                self.context_menu = None;
                return self.open_at(key, at);
            }
            Message::ShowTmuxHelp => {
                self.help_text = Some(crate::panes::TMUX_HELP.into());
            }
            Message::ToggleRoomList => {
                self.room_list_collapsed = !self.room_list_collapsed;
                let _ = self.core.db.set_setting("room_list_collapsed", if self.room_list_collapsed { "true" } else { "false" });
            }
            Message::ToggleMemberList => {
                self.show_member_list = !self.show_member_list;
                let _ = self.core.db.set_setting("show_member_list", if self.show_member_list { "true" } else { "false" });
            }
            Message::ToggleSearch => {
                self.search_open = !self.search_open;
                if !self.search_open {
                    self.search_results.clear();
                    self.search_selected = None;
                    self.highlight_event_id = None;
                }
                if self.search_open {
                    // Closing (here, Esc, picking a result) empties the list
                    // and keeps this: opened again, the box said "No
                    // messages found" about a search that had found some.
                    self.search_done = false;
                    return iced::widget::operation::focus(crate::view::search_input_id());
                }
            }
            Message::TogglePins => {
                self.pins_open = !self.pins_open;
                let _ = self.core.db.set_setting("pins_open", if self.pins_open { "true" } else { "false" });
                if self.pins_open {
                    if let Some(room_id) = self.active_real_room().map(str::to_string) {
                        let core = self.core.clone();
                        return Task::perform(
                            async move {
                                let pins = match core.get_client().await {
                                    Ok(client) => fluxchat_core::messages::get_pinned_messages(&client, &room_id).await.unwrap_or_default(),
                                    Err(_) => Vec::new(),
                                };
                                (room_id, pins)
                            },
                            |(room_id, pins)| Message::PinsLoaded(room_id, pins),
                        );
                    }
                }
            }
            Message::ToggleThreads => {
                self.threads_open = !self.threads_open;
                let _ = self.core.db.set_setting("threads_open", if self.threads_open { "true" } else { "false" });
                if self.threads_open {
                    if let Some(room_id) = self.active_real_room().map(str::to_string) {
                        // Loaded threads right away, then the server's full list.
                        self.thread_list = self.loaded_thread_previews(&room_id);
                        return self.load_thread_list(room_id, false, THREAD_LIST_LIMIT);
                    }
                }
            }
            Message::ToggleMentions => {
                self.mentions_open = !self.mentions_open;
                let _ = self.core.db.set_setting("mentions_open", if self.mentions_open { "true" } else { "false" });
                if self.mentions_open {
                    return self.refresh_mentions();
                }
            }
            Message::MentionsLoaded(items) => {
                for m in items {
                    self.add_mention(m);
                }
            }
            Message::OpenMention(room_id, event_id) => {
                // Loads older history until the message turns up: an old
                // mention (or a matrix.to event link) used to open the room
                // at the bottom and stop there.
                return self.jump_to_message(room_id, event_id);
            }
            Message::ThreadListLoaded(room_id, for_menu, threads) => {
                if for_menu {
                    if matches!(&self.context_threads, Some((r, _)) if *r == room_id) {
                        self.context_threads = Some((room_id, Some(threads)));
                    }
                } else if self.threads_open && self.active_real_room() == Some(room_id.as_str()) {
                    self.thread_list = threads;
                }
            }
            Message::RoomThreadsLoaded(lists) => {
                for (room, threads) in lists {
                    if !threads.is_empty() {
                        self.room_threads.insert(room, threads);
                    }
                }
            }
            Message::ToggleRoomThreads(room_id) => {
                if !self.collapsed_room_threads.remove(&room_id) {
                    self.collapsed_room_threads.insert(room_id);
                }
                if let Ok(json) = serde_json::to_string(&self.collapsed_room_threads) {
                    let _ = self.core.db.set_setting("collapsed_room_threads", &json);
                }
            }
            Message::ShowRoomThreads(room_id) => {
                self.context_menu = None;
                let select = if self.active_real_room() != Some(room_id.as_str()) {
                    self.update(Message::SelectRoom(room_id))
                } else {
                    Task::none()
                };
                self.threads_open = false;
                return Task::batch([select, self.update(Message::ToggleThreads)]);
            }
            Message::ToggleNotices => {
                self.notices_open = !self.notices_open;
            }
            Message::ToggleGifs => {
                self.gifs_open = !self.gifs_open;
                self.emoji_open = false;
                if self.gifs_open {
                    return iced::widget::operation::focus(crate::view::gif_search_id());
                }
            }
            Message::ToggleEmojiPicker => {
                self.emoji_open = !self.emoji_open;
                self.gifs_open = false;
                if self.emoji_open {
                    self.emoji_mode = crate::state::EmojiPickerMode::Insert;
                    self.emoji_query.clear();
                    self.emoji_category = 0;
                    return iced::widget::operation::focus(crate::view::emoji_search_id());
                }
            }
            Message::OpenEmojiReact(event_id) => {
                self.emoji_open = true;
                self.emoji_mode = crate::state::EmojiPickerMode::React(event_id);
                self.emoji_query.clear();
                self.emoji_category = 0;
                self.gifs_open = false;
                return iced::widget::operation::focus(crate::view::emoji_search_id());
            }
            Message::EmojiQueryChanged(query) => {
                self.emoji_query = query;
            }
            Message::EmojiCategoryChanged(idx) => {
                self.emoji_category = idx;
            }
            Message::EmojiSelect(emoji) => {
                // Update frequency
                *self.emoji_freq.entry(emoji.clone()).or_insert(0) += 1;
                if let Ok(json) = serde_json::to_string(&self.emoji_freq) {
                    let _ = self.core.db.set_setting("emoji_freq", &json);
                }
                match &self.emoji_mode {
                    crate::state::EmojiPickerMode::Insert => {
                        self.input_text.push_str(&emoji);
                        self.input_content = composer_with(&self.input_text);
                        return iced::widget::operation::focus(crate::view::input_id());
                    }
                    crate::state::EmojiPickerMode::React(event_id) => {
                        let eid = event_id.clone();
                        self.emoji_open = false;
                        return self.update(Message::ToggleReaction(eid, emoji));
                    }
                }
            }
            Message::InvitesRefreshed(invited) => {
                self.invited_rooms = invited;
            }
            Message::RefreshRoomList => {
                self.leaving_rooms.clear();
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        let rooms = fluxchat_core::rooms::get_rooms(&client).await.ok()?;
                        let spaces = fluxchat_core::rooms::get_spaces(&client).await.ok()?;
                        let invited = fluxchat_core::rooms::get_invited_rooms(&client).await.ok()?;
                        let knocked = fluxchat_core::rooms::get_knocked_rooms(&client).await.ok()?;
                        let (space_tree, space_descendants) = fluxchat_core::rooms::get_space_tree(&client).await;
                        Some((rooms, spaces, invited, knocked, space_tree, space_descendants))
                    },
                    |result| match result {
                        Some((rooms, spaces, invited, knocked, tree, desc)) =>
                            Message::SyncEvent(SyncEvent::RoomListUpdate(rooms, spaces, invited, knocked, tree, desc)),
                        None => Message::Noop,
                    },
                );
            }
            Message::ToggleCreateMenu => {
                self.create_menu_open = !self.create_menu_open;
            }
            Message::DmSearchChanged(query) => {
                self.dm_search = query;
            }
            Message::DmSearchSubmit => {
                let query = self.dm_search.clone();
                if query.is_empty() { return Task::none(); }
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        fluxchat_core::rooms::search_users(&client, &query, 20).await.ok()
                    },
                    |result| match result {
                        Some(results) => Message::DmSearchResults(results),
                        None => Message::DmSearchResults(Vec::new()),
                    },
                );
            }
            Message::DmSearchResults(mut results) => {
                // If query looks like a user ID and isn't in results, add it
                if self.dm_search.starts_with('@') && self.dm_search.contains(':') {
                    let uid = self.dm_search.clone();
                    if !results.iter().any(|r| r.user_id == uid) {
                        results.insert(0, fluxchat_core::rooms::UserSearchResult {
                            user_id: uid,
                            display_name: None,
                            avatar_url: None,
                        });
                    }
                }
                self.dm_results = results;
            }
            Message::OpenContextMenu(menu) => {
                self.context_menu_position = crate::view::cursor_position();
                // A room's menu lists its most recently active threads.
                let threads = match &menu {
                    crate::state::ContextMenu::Room { room_id, .. } => {
                        self.context_threads = Some((room_id.clone(), None));
                        self.load_thread_list(room_id.clone(), true, MENU_THREAD_COUNT)
                    }
                    _ => Task::none(),
                };
                self.context_menu = Some(menu);
                return threads;
            }
            Message::CloseContextMenu => {
                self.context_menu = None;
            }
            Message::ContextMenuAction(action, target_id) => {
                self.context_menu = None;
                match action.as_str() {
                    "settings" => {
                        // Go to the room (so the focused pane shows it too),
                        // then open its settings.
                        let select = self.update(Message::SelectRoom(target_id));
                        let open = self.update(Message::OpenModal(crate::state::Modal::RoomSettings));
                        return Task::batch([select, open]);
                    }
                    "invite" => {
                        self.invite_target_id = Some(target_id);
                        self.modal = Some(crate::state::Modal::Invite);
                    }
                    "favourite" => {
                        return self.toggle_favourite(target_id);
                    }
                    "leave" => {
                        return self.update(Message::AskLeaveRoom(target_id));
                    }
                    "copy_link" => {
                        return iced::clipboard::write(format!("https://matrix.to/#/{target_id}"));
                    }
                    "msg_copy_link" => {
                        let room = self.active_real_room().unwrap_or_default().to_string();
                        return iced::clipboard::write(format!("https://matrix.to/#/{room}/{target_id}"));
                    }
                    "msg_copy_id" => {
                        return iced::clipboard::write(target_id);
                    }
                    "copy_mxc" => {
                        return iced::clipboard::write(target_id);
                    }
                    "msg_source" => {
                        let Some(room) = self.active_real_room().map(str::to_string) else { return Task::none() };
                        let core = self.core.clone();
                        return Task::perform(
                            async move {
                                let client = core.get_client().await.map_err(|e| e.to_string())?;
                                let json = fluxchat_core::messages::get_event_source(&client, &room, &target_id).await
                                    .map_err(|e| e.to_string())?;
                                Ok::<_, String>((target_id, json))
                            },
                            |r| match r {
                                Ok((event_id, json)) => Message::EventSourceLoaded(event_id, json),
                                Err(e) => Message::ShowError(format!("Couldn't load event: {e}")),
                            },
                        );
                    }
                    "mark_read" => {
                        self.read_rooms.insert(target_id.clone());
                        // Tell the server too, so other devices clear the badge.
                        let core = self.core.clone();
                        let private = !self.prefs.send_read_receipts;
                        return Task::perform(
                            async move {
                                let client = core.get_client().await.ok()?;
                                fluxchat_core::timeline::get_or_create_for_key(&client, &core.timelines, &target_id).await.ok()?;
                                if let Err(e) = fluxchat_core::timeline::mark_as_read(&core.timelines, &target_id, private).await {
                                    tracing::warn!("Failed to mark {target_id} as read: {e}");
                                }
                                Some(())
                            },
                            |_| Message::Noop,
                        );
                    }
                    "space_invite" => {
                        self.invite_target_id = Some(target_id);
                        self.modal = Some(crate::state::Modal::Invite);
                    }
                    "space_details" => {
                        return self.update(Message::OpenSpaceDetails(target_id));
                    }
                    _ => {}
                }
            }

            // --- Modals ---
            Message::OpenModal(modal) => {
                self.create_menu_open = false;
                if matches!(modal, crate::state::Modal::PendingInvites) {
                    self.decline_all_armed = false;
                }
                // Opened this way it is for the room on screen. A room or
                // space it was opened for earlier (from a menu) and closed
                // without inviting anyone was still its target: the invite
                // went there.
                if matches!(modal, crate::state::Modal::Invite) {
                    self.invite_target_id = None;
                    self.invite_search.clear();
                    self.invite_results.clear();
                }
                // Clicking own profile opens settings instead
                if let crate::state::Modal::Profile { ref user_id } = modal {
                    if *user_id == self.user_id {
                        return self.update(Message::OpenModal(crate::state::Modal::Settings {
                            tab: "account".into(),
                        }));
                    }
                }
                // Mic test only runs while the Voice & Video tab is open.
                if !matches!(&modal, crate::state::Modal::Settings { tab } if tab == "voice") {
                    self.mic_test = None;
                }
                // An enlarged GIF animates even if its frames were evicted.
                if let crate::state::Modal::Lightbox { url, .. } = &modal {
                    let frames = self.ensure_gif_frames(url);
                    self.modal = Some(modal);
                    return frames;
                }
                // Load devices when opening sessions tab
                let task = if matches!(&modal, crate::state::Modal::Settings { tab } if tab == "voice") {
                    Task::perform(
                        async {
                            tokio::task::spawn_blocking(|| (
                                fluxchat_core::audio_devices::list_input_devices(),
                                fluxchat_core::audio_devices::list_output_devices(),
                            )).await.unwrap_or_default()
                        },
                        |(i, o)| Message::AudioDevicesLoaded(i, o),
                    )
                } else if matches!(&modal, crate::state::Modal::Settings { tab } if tab == "sessions") {
                    self.settings_nick_input = self.display_name.clone().unwrap_or_default();
                    self.update(Message::SettingsLoadDevices)
                } else if matches!(&modal, crate::state::Modal::Settings { tab } if tab == "account") {
                    self.settings_nick_input = self.display_name.clone().unwrap_or_default();
                    self.settings_status = None;
                    self.update(Message::SettingsLoadProfile)
                } else if matches!(&modal, crate::state::Modal::Settings { tab } if tab == "notifications") {
                    self.load_notify_rules()
                } else if matches!(&modal, crate::state::Modal::Settings { tab } if tab == "security") {
                    self.settings_status = None;
                    self.update(Message::SecurityLoadState)
                } else if matches!(&modal, crate::state::Modal::CreateRoom) {
                    // Pre-select current space
                    self.create_room_space = self.selected_space_id.clone();
                    self.create_room_name.clear();
                    self.create_room_topic.clear();
                    self.create_room_public = false;
                    self.create_room_encrypted = false;
                    Task::none()
                } else if matches!(&modal, crate::state::Modal::RoomSettings) {
                    // Pre-populate with current room data
                    if let Some(room) = self.active_real_room()
                        .and_then(|rid| self.rooms.iter().find(|r| r.room_id == rid))
                    {
                        self.room_settings_name = room.name.clone();
                        self.room_settings_topic = room.topic.clone().unwrap_or_default();
                    }
                    self.room_notify_mode = None;
                    self.room_avatar_status = None;
                    self.room_parent_spaces = None;
                    self.room_security = None;
                    self.room_perms = None;
                    self.room_advanced = None;
                    self.room_bridges = None;
                    self.room_alias_input.clear();
                    self.room_upgrade_confirm = false;
                    self.room_settings_tab = crate::state::RoomSettingsTab::General;
                    match self.active_real_room().map(str::to_string) {
                        Some(rid) => {
                            // The modal must be set before the loaders check it.
                            self.modal = Some(crate::state::Modal::RoomSettings);
                            Task::batch([self.load_room_settings_extras(rid.clone()), self.load_room_admin(rid)])
                        }
                        None => Task::none(),
                    }
                } else if let crate::state::Modal::Profile { ref user_id } = modal {
                    // Initialize power input with current power level
                    let power = self.selected_room_id.as_ref()
                        .and_then(|rid| self.members_by_room.get(rid))
                        .and_then(|members| members.iter().find(|m| m.user_id == *user_id))
                        .map(|m| m.power_level)
                        .unwrap_or(0);
                    self.profile_power_input = power.to_string();
                    // Load verification status
                    self.profile_user_verified = None;
                    self.profile_confirm = None;
                    self.profile_presence = None;
                    let core = self.core.clone();
                    let uid = user_id.clone();
                    let uid2 = user_id.clone();
                    let verified = Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            fluxchat_core::verification::is_user_verified(&client, &uid).await.ok()
                        },
                        move |result| match result {
                            Some(verified) => Message::UserVerifiedStatus(uid2, verified),
                            None => Message::Noop,
                        },
                    );
                    // Fresh presence straight from their server (sync has none).
                    let core = self.core.clone();
                    let uid = user_id.clone();
                    let presence = Task::perform(
                        async move {
                            let presence = match core.get_client().await {
                                Ok(client) => fluxchat_core::messages::fetch_presence(&client, &uid).await.ok(),
                                Err(_) => None,
                            };
                            (uid, presence)
                        },
                        |(uid, p)| Message::ProfilePresenceLoaded(uid, p),
                    );
                    Task::batch([verified, presence])
                } else if matches!(&modal, crate::state::Modal::CreateDm) {
                    self.dm_search.clear();
                    self.dm_results.clear();
                    Task::none()
                } else if matches!(&modal, crate::state::Modal::Report { .. }) {
                    self.report_reason.clear();
                    Task::none()
                } else if matches!(&modal, crate::state::Modal::Directory) {
                    self.directory_results.clear();
                    self.directory_next_batch = None;
                    self.directory_loading = true;
                    // Defer to DirectorySearch which handles MRS vs federation
                    self.modal = Some(modal);
                    return self.update(Message::DirectorySearch);
                } else if matches!(&modal, crate::state::Modal::DevTools) {
                    self.devtools_state_events.clear();
                    self.devtools_tab = "state".into();
                    if let Some(room_id) = self.active_real_room().map(str::to_string) {
                        let core = self.core.clone();
                        Task::perform(
                            async move {
                                let client = core.get_client().await.ok()?;
                                fluxchat_core::rooms::get_room_state_events(&client, &room_id).await.ok()
                            },
                            |result| match result {
                                Some(events) => Message::DevToolsLoaded(events),
                                None => Message::Noop,
                            },
                        )
                    } else {
                        Task::none()
                    }
                } else {
                    Task::none()
                };
                self.modal = Some(modal);
                // Every dialog / tab opens scrolled to the top.
                return Task::batch([task, crate::view::scroll_dialog_to_top()]);
            }
            Message::StartVerification(user_id) => {
                let core = self.core.clone();
                let tx = self.timeline_tx.clone();
                let tx2 = self.timeline_tx.clone();
                // Show a "waiting" verification modal immediately
                self.modal = Some(crate::state::Modal::Verification {
                    info: fluxchat_core::VerificationInfo {
                        flow_id: String::new(),
                        other_user_id: user_id.clone(),
                        is_self_verification: false,
                        state: "requesting...".into(),
                        emojis: None,
                    },
                });
                let (who, ended) = (user_id.clone(), user_id.clone());
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::verification::request_verification(
                            &client, &user_id,
                            move |info| {
                                let _ = tx.send(Message::SyncEvent(SyncEvent::VerificationRequest(info)));
                            },
                            move || {
                                let _ = tx2.send(Message::VerificationEnded(ended.clone(), None));
                            },
                        ).await.map_err(|e| e.to_string())
                    },
                    move |result| Message::VerificationRequested(who.clone(), result),
                );
            }
            Message::StartDeviceVerification(device_id) => {
                let core = self.core.clone();
                let tx = self.timeline_tx.clone();
                let tx2 = self.timeline_tx.clone();
                self.modal = Some(crate::state::Modal::Verification {
                    info: fluxchat_core::VerificationInfo {
                        flow_id: String::new(),
                        other_user_id: self.user_id.clone(),
                        is_self_verification: true,
                        state: "requesting...".into(),
                        emojis: None,
                    },
                });
                let (who, ended) = (self.user_id.clone(), self.user_id.clone());
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::verification::request_device_verification(
                            &client, &device_id,
                            move |info| {
                                let _ = tx.send(Message::SyncEvent(SyncEvent::VerificationRequest(info)));
                            },
                            move || {
                                let _ = tx2.send(Message::VerificationEnded(ended.clone(), None));
                            },
                        ).await.map_err(|e| e.to_string())
                    },
                    move |result| Message::VerificationRequested(who.clone(), result),
                );
            }
            Message::VerificationRequested(user_id, result) => {
                // The dialog that asked, still waiting for its request to go out.
                let waiting = matches!(&self.modal, Some(crate::state::Modal::Verification { info })
                    if info.flow_id.is_empty() && info.other_user_id == user_id);
                match result {
                    // Its Cancel button needs the flow: without it the
                    // request was never cancelled, only the dialog closed.
                    Ok(flow_id) => {
                        if let Some(crate::state::Modal::Verification { info }) = self.modal.as_mut().filter(|_| waiting) {
                            info.flow_id = flow_id;
                        }
                    }
                    // Nothing went out (someone with no cross-signing
                    // identity, a bot): the dialog said "Waiting…" for good.
                    Err(e) => {
                        if waiting {
                            self.modal = None;
                        }
                        return self.update(Message::ShowError(format!("Couldn't start the verification: {e}")));
                    }
                }
            }
            Message::VerificationEnded(user_id, error) => {
                // Only the verification's own dialog: this can come minutes
                // after it was closed (the request timing out, the other
                // side declining), and closed whatever dialog was open then.
                if matches!(&self.modal, Some(crate::state::Modal::Verification { info }) if info.other_user_id == user_id) {
                    self.modal = None;
                }
                if let Some(e) = error {
                    return self.update(Message::ShowError(e));
                }
            }
            Message::VerificationAccept(user_id, flow_id) => {
                let core = self.core.clone();
                let tx = self.timeline_tx.clone();
                let tx2 = self.timeline_tx.clone();
                // Update modal state to show we're accepting
                if let Some(crate::state::Modal::Verification { ref mut info }) = self.modal {
                    info.state = "accepting...".into();
                }
                let (who, ended) = (user_id.clone(), user_id.clone());
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::verification::accept_verification(
                            &client, &user_id, &flow_id,
                            move |info| {
                                let _ = tx.send(Message::SyncEvent(SyncEvent::VerificationRequest(info)));
                            },
                            move || {
                                let _ = tx2.send(Message::VerificationEnded(ended.clone(), None));
                            },
                        ).await.map_err(|e| e.to_string())
                    },
                    // A request that's gone (cancelled, expired) left the
                    // dialog on "accepting..." with nothing to say why.
                    move |result| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::VerificationEnded(who.clone(), Some(format!("Couldn't accept the verification: {e}"))),
                    },
                );
            }
            Message::VerificationConfirm(user_id, flow_id) => {
                if let Some(crate::state::Modal::Verification { ref mut info }) = self.modal {
                    info.state = "confirming...".into();
                }
                let core = self.core.clone();
                let who = user_id.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::verification::confirm_verification(&client, &user_id, &flow_id)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::VerificationEnded(
                        who.clone(),
                        result.err().map(|e| format!("Verification failed: {e}")),
                    ),
                );
            }
            Message::VerificationCancel(user_id, flow_id) => {
                self.modal = None;
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        fluxchat_core::verification::cancel_verification(&client, &user_id, &flow_id).await.ok()
                    },
                    |_| Message::Noop,
                );
            }
            Message::CloseModal => {
                self.modal = self.modal_after_close();
                self.mic_test = None;
            }

            // --- Prefs ---
            Message::SetTimestampFormat(fmt) => {
                self.timestamp_format = fmt.clone();
                let _ = self.core.db.set_setting("timestamp_format", &fmt);
                // Column widths change; re-measure rows.
                self.row_heights.borrow_mut().clear();
            }
            Message::ToggleCompactMode => {
                self.compact_mode = !self.compact_mode;
                let _ = self.core.db.set_setting(
                    "compact_mode",
                    if self.compact_mode { "true" } else { "false" },
                );
            }
            Message::ToggleJoinPart => {
                self.show_joinpart = !self.show_joinpart;
                let _ = self.core.db.set_setting(
                    "show_joinpart",
                    if self.show_joinpart { "true" } else { "false" },
                );
            }
            Message::SetZoomLevel(level) => {
                self.zoom_level = level;
                let _ = self.core.db.set_setting("zoom_level", &level.to_string());
            }
            Message::SetMsgFontSize(size) => {
                self.msg_font_size = size.clamp(10.0, 24.0);
                let _ = self.core.db.set_setting("msg_font_size", &self.msg_font_size.to_string());
            }
            Message::SetMsgFontFamily(name) => {
                self.msg_font_family = name.clone();
                let _ = self.core.db.set_setting("msg_font_family", &name);
            }
            Message::SetSidebarFontFamily(name) => {
                self.sidebar_font_family = name.clone();
                let _ = self.core.db.set_setting("sidebar_font_family", &name);
            }
            Message::SetTheme(name) => {
                if let Some(theme) = self.available_themes.iter().find(|t| t.name == name) {
                    crate::theme::set_active_theme(theme.clone());
                self.body_cache.clear();
                    self.active_theme_name = name.clone();
                    let _ = self.core.db.set_setting("theme", &name);
                }
            }

            // --- Notifications ---
            Message::SetNotificationsEnabled(enabled) => {
                self.notifications_enabled = enabled;
                let _ = self.core.db.set_setting("notifications_enabled", if enabled { "true" } else { "false" });
            }
            Message::SetNotifyMentionsOnly(val) => {
                self.notify_mentions_only = val;
                let _ = self.core.db.set_setting("notify_mentions_only", if val { "true" } else { "false" });
            }
            Message::SetNotifyShowPreview(val) => {
                self.notify_show_preview = val;
                let _ = self.core.db.set_setting("notify_show_preview", if val { "true" } else { "false" });
            }
            Message::SetNotifySound(val) => {
                self.notify_sound = val;
                let _ = self.core.db.set_setting("notify_sound", if val { "true" } else { "false" });
            }
            Message::WindowFocusChanged(focused) => {
                self.app_focused = focused;
                // Ctrl let go while another window had the keyboard never
                // reaches us: a walk through recent rooms ends here.
                if !focused && self.recent_cycle.take().is_some() {
                    crate::view::set_recent_cycling(false);
                }
                if focused {
                    return self.update(Message::SendReadReceipt);
                }
            }

            // --- Room commands ---
            Message::JoinRoom(room_or_alias) => {
                return self.update(Message::JoinRoomVia(room_or_alias, Vec::new()));
            }
            Message::JoinRoomVia(room_or_alias, via) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        use fluxchat_core::rooms::JoinError;
                        let client = core.get_client().await
                            .map_err(|e| JoinError::Failed(fluxchat_core::error::AppError::Other(e.to_string())))?;
                        let result = fluxchat_core::rooms::join_room_via(&client, &room_or_alias, &via).await?;
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        Ok(result)
                    },
                    |result| match result {
                        // A space is picked in the spaces bar, never opened as a chat.
                        Ok(room) if room.is_space => Message::SelectSpace(Some(room.room_id)),
                        Ok(room) => Message::SelectRoom(room.room_id),
                        Err(fluxchat_core::rooms::JoinError::StillJoining { room_id }) => Message::StillJoining(room_id),
                        Err(fluxchat_core::rooms::JoinError::Failed(e)) => Message::ShowError(format!("Join failed: {e}")),
                    },
                ).chain(Task::done(Message::RefreshRoomList));
            }
            Message::LightboxZoom(zoom) => {
                if let Some(url) = self.lightbox_url().map(str::to_string) {
                    self.lightbox_zoom = Some((url, zoom));
                }
            }
            Message::LightboxZoomStep(direction) => {
                if let Some(url) = self.lightbox_url().map(str::to_string) {
                    use crate::zoomable::ZOOM_STEP;
                    let zoom = self.lightbox_zoom_of(&url);
                    let zoom = match direction {
                        0 => Default::default(),
                        d if d > 0 => zoom.stepped(ZOOM_STEP),
                        _ => zoom.stepped(1.0 / ZOOM_STEP),
                    };
                    self.lightbox_zoom = Some((url, zoom));
                }
            }
            Message::SaveImage(mxc) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let data = cached_image_bytes(&core, &mxc).await.ok_or("image not available")?;
                        let ext = match data.get(..4) {
                            Some([0x89, b'P', b'N', b'G']) => "png",
                            Some([0xFF, 0xD8, 0xFF, _]) => "jpg",
                            Some([b'G', b'I', b'F', _]) => "gif",
                            Some([b'R', b'I', b'F', b'F']) => "webp",
                            _ => "bin",
                        };
                        let name = mxc.rsplit('/').next().unwrap_or("image");
                        let handle = rfd::AsyncFileDialog::new()
                            .set_file_name(format!("{name}.{ext}"))
                            .save_file()
                            .await
                            .ok_or("cancelled")?;
                        handle.write(&data).await.map_err(|e| e.to_string())?;
                        Ok::<_, String>(())
                    },
                    |r| match r {
                        Ok(()) => Message::Noop,
                        Err(e) if e == "cancelled" => Message::Noop,
                        Err(e) => Message::ShowError(format!("Save failed: {e}")),
                    },
                );
            }
            Message::CopyImage(mxc) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let data = cached_image_bytes(&core, &mxc).await.ok_or("image not available".to_string())?;
                        tokio::task::spawn_blocking(move || -> Result<(), String> {
                            let img = image::load_from_memory(&data).map_err(|e| e.to_string())?.to_rgba8();
                            let (w, h) = img.dimensions();
                            let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                            clipboard.set_image(arboard::ImageData {
                                width: w as usize,
                                height: h as usize,
                                bytes: std::borrow::Cow::Owned(img.into_raw()),
                            }).map_err(|e| e.to_string())
                        }).await.map_err(|e| e.to_string())?
                    },
                    |r| match r {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Copy failed: {e}")),
                    },
                );
            }
            Message::ScrollMessagesBy(fraction) => {
                // Nowhere to go (at the end already, or everything fits): the
                // scrollable wouldn't move, so it reports nothing back, and
                // an offset past its end would stand as where the view is —
                // "not at the bottom" (new messages no longer followed) with
                // rows built around a place that isn't on screen.
                if self.messages_underfilled || (fraction > 0.0 && self.messages_at_bottom) {
                    return Task::none();
                }
                let delta = self.messages_viewport_h * fraction;
                let y = (self.last_scroll_offset + delta).max(0.0);
                self.messages_at_bottom = false;
                self.last_scroll_offset = y;
                return iced::widget::operation::scroll_to(
                    crate::view::messages_scrollable_id(),
                    iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                );
            }
            Message::MemberFilterChanged(filter) => {
                self.member_filter = filter;
            }
            Message::EventSourceLoaded(event_id, json) => {
                self.modal = Some(crate::state::Modal::EventSource { event_id, json });
            }
            Message::ShowError(message) => {
                tracing::warn!("{message}");
                self.error_notice = Some((message.clone(), std::time::Instant::now()));
                self.help_text = Some(message);
            }
            Message::DismissNotice => {
                self.help_text = None;
                self.error_notice = None;
            }
            Message::StillJoining(room_id) => {
                tracing::info!("join of {room_id:?} outlasted its request; waiting for sync to list it");
                self.pending_join = room_id;
                self.help_text = Some("Still joining: your server is taking a while. The room opens when it's done.".into());
                self.error_notice = None;
            }
            Message::AskLeaveRoom(room_id) => {
                let name = self.rooms.iter().chain(self.spaces.iter())
                    .find(|r| r.room_id == room_id)
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| room_id.clone());
                self.context_menu = None;
                self.modal = Some(crate::state::Modal::ConfirmLeave { room_id, name });
            }
            Message::LeaveRoom(room_id) => {
                self.modal = None;
                // Leaving the room you're in: move to its neighbour in the sidebar.
                let next = (self.active_real_room() == Some(room_id.as_str())).then(|| {
                    let order = self.sidebar_room_order();
                    order.iter().position(|r| *r == room_id)
                        .and_then(|i| order.get(i + 1).or_else(|| i.checked_sub(1).and_then(|j| order.get(j))))
                        .filter(|r| **r != room_id)
                        .cloned()
                }).flatten();
                let panes = self.forget_room_in_panes(&room_id);
                // Only into the emptied pane: a split already shows something else.
                let neighbour = match next {
                    Some(next) if self.selected_room_id.is_none() => self.update(Message::SelectRoom(next)),
                    _ => Task::none(),
                };
                // Remove from sidebar immediately and mark as leaving
                self.leaving_rooms.insert(room_id.clone());
                self.rooms.retain(|r| r.room_id != room_id);
                self.spaces.retain(|s| s.room_id != room_id);
                if self.selected_space_id.as_deref() == Some(room_id.as_str()) {
                    self.selected_space_id = None;
                }
                self.messages_by_room.remove(&room_id);
                self.members_by_room.remove(&room_id);
                self.thread_counts.remove(&room_id);
                let core = self.core.clone();
                let leave = Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::leave_room(&client, &room_id).await
                            .map_err(|e| e.to_string())?;
                        core.timelines.remove(&room_id).await;
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        Ok(())
                    },
                    |result: Result<(), String>| result,
                )
                // Either way the list is rebuilt; on failure the room comes back.
                .then(|result| match result {
                    Ok(()) => Task::done(Message::RefreshRoomList),
                    Err(e) => Task::batch([
                        Task::done(Message::ShowError(format!("Leave failed: {e}"))),
                        Task::done(Message::RefreshRoomList),
                    ]),
                });
                return Task::batch([panes, neighbour, leave]);
            }
            Message::SpaceInvite(space_id) => {
                self.invite_target_id = Some(space_id);
                self.modal = Some(crate::state::Modal::Invite);
            }
            Message::InviteUser(room_id, user_id) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::invite_user(&client, &room_id, &user_id).await
                            .map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Invite failed: {e}")),
                    },
                );
            }
            Message::KickUser(room_id, user_id, reason) => {
                // Issued from the profile card: close it (errors show in the notice line).
                if self.profile_confirm.take().is_some() {
                    self.modal = None;
                }
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::kick_user(&client, &room_id, &user_id, reason.as_deref()).await
                            .map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Kick failed: {e}")),
                    },
                );
            }
            Message::BanUser(room_id, user_id, reason) => {
                // Issued from the profile card: close it (errors show in the notice line).
                if self.profile_confirm.take().is_some() {
                    self.modal = None;
                }
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::ban_user(&client, &room_id, &user_id, reason.as_deref()).await
                            .map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Ban failed: {e}")),
                    },
                );
            }
            Message::UnbanUser(user_input) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    // Resolve display name to user_id via members list
                    let user_id = if user_input.starts_with('@') {
                        user_input
                    } else if let Some(members) = self.members_by_room.get(&room_id) {
                        let lower = user_input.to_lowercase();
                        members.iter().find(|m| m.display_name.to_lowercase() == lower)
                            .map(|m| m.user_id.clone())
                            .unwrap_or(user_input)
                    } else {
                        user_input
                    };
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::unban_user(&client, &room_id, &user_id).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Unban failed: {e}")),
                        },
                    );
                }
            }
            Message::SetRoomName(name) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::set_room_name(&client, &room_id, &name).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Renaming room failed: {e}")),
                        },
                    );
                }
            }
            Message::SendHtml(html) => {
                return self.send_content_here(fluxchat_core::messages::html_message(&html), "Couldn't send");
            }
            Message::SetStatus { away, text } => {
                use fluxchat_core::ruma::presence::PresenceState;
                let text = text.trim().to_string();
                // Away is "unavailable"; otherwise what presence sharing says.
                let state = if away {
                    PresenceState::Unavailable
                } else if self.prefs.share_presence {
                    PresenceState::Online
                } else {
                    PresenceState::Offline
                };
                self.help_text = Some(match (away, text.is_empty()) {
                    (true, true) => "Away".to_string(),
                    (true, false) => format!("Away: {text}"),
                    (false, true) => "Status cleared".to_string(),
                    (false, false) => format!("Status: {text}"),
                });
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let status = (!text.is_empty()).then_some(text.as_str());
                        fluxchat_core::messages::set_status(&client, state, status).await.map_err(|e| e.to_string())
                    },
                    |result| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(e),
                    },
                );
            }
            Message::PollCreate(question, answers) => {
                let Some(key) = self.selected_room_id.clone() else { return Task::none() };
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::timeline::create_poll(&client, &core.timelines, &key, &question, &answers)
                            .await.map_err(|e| e.to_string())
                    },
                    |result| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(e),
                    },
                );
            }
            Message::PollVote(key, poll, answer) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::timeline::vote_poll(&client, &core.timelines, &key, &poll, &answer)
                            .await.map_err(|e| e.to_string())
                    },
                    |result| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(e),
                    },
                );
            }
            Message::PollEnd(key, poll) => {
                let Some(key) = key.or_else(|| self.selected_room_id.clone()) else { return Task::none() };
                // `/pollend`: your latest poll here that's still open.
                let target = self.messages_by_room.get(&key).and_then(|msgs| msgs.iter().rev().find(|m| match &poll {
                    Some(id) => m.event_id == *id,
                    None => m.sender == self.user_id && m.poll.as_ref().is_some_and(|p| !p.is_ended),
                }));
                let Some((event_id, info)) = target.and_then(|m| Some((m.event_id.clone(), m.poll.clone()?))) else {
                    self.help_text = Some("No open poll of yours here".into());
                    return Task::none();
                };
                // What clients without polls show: the outcome.
                let top = info.answers.iter()
                    .max_by_key(|(id, _)| info.votes.get(id).map_or(0, Vec::len))
                    .filter(|_| info.total_votes > 0)
                    .map(|(_, text)| format!("The poll has ended. Top answer: {text}"))
                    .unwrap_or_else(|| "The poll has ended.".to_string());
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::timeline::end_poll(&client, &core.timelines, &key, &event_id, &top)
                            .await.map_err(|e| e.to_string())
                    },
                    |result| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(e),
                    },
                );
            }
            Message::SendPlain(text) => {
                use fluxchat_core::ruma::events::room::message::RoomMessageEventContent;
                return self.send_content_here(RoomMessageEventContent::text_plain(text), "Couldn't send");
            }
            Message::UpgradeRoom(version) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    self.room_upgrading = true;
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let result = match core.get_client().await {
                                Ok(client) => fluxchat_core::rooms::upgrade_room(&client, &room_id, &version).await.map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            };
                            (room_id, result)
                        },
                        |(rid, result)| Message::RoomUpgraded(rid, result),
                    );
                }
            }
            Message::DevToolsLoaded(events) => {
                self.devtools_state_events = events;
            }
            Message::DevToolsTabChanged(tab) => {
                self.devtools_tab = tab;
            }
            Message::DevToolsSendTypeChanged(t) => {
                self.devtools_send_type = t;
            }
            Message::DevToolsSendStateKeyChanged(k) => {
                self.devtools_send_state_key = k;
            }
            Message::DevToolsSendBodyChanged(b) => {
                self.devtools_send_body = b;
            }
            Message::DevToolsToggleIsState => {
                self.devtools_is_state = !self.devtools_is_state;
            }
            Message::DevToolsSend => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    let event_type = self.devtools_send_type.clone();
                    let body = self.devtools_send_body.clone();
                    let state_key = if self.devtools_is_state {
                        Some(self.devtools_send_state_key.clone())
                    } else {
                        None
                    };
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::send_raw_event(
                                &client, &room_id, &event_type,
                                state_key.as_deref(), &body,
                            ).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Event not sent: {e}")),
                        },
                    );
                }
            }
            Message::DirectorySearchChanged(q) => {
                self.directory_search = q;
            }
            Message::DirectoryServerChanged(s) => {
                self.directory_server = s;
                return self.update(Message::DirectorySearch);
            }
            Message::DirectorySearch => {
                self.directory_results.clear();
                self.directory_next_batch = None;
                self.directory_loading = true;
                // A new search: whatever the earlier ones still bring is not for it.
                self.directory_request += 1;
                let request = self.directory_request;
                let core = self.core.clone();
                let query = self.directory_search.clone();
                let server = self.directory_server.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        let search = if query.is_empty() { None } else { Some(query.as_str()) };
                        let srv = if server.is_empty() { None } else { Some(server.as_str()) };
                        fluxchat_core::rooms::list_public_rooms(&client, search, Some(20), None, srv).await.ok()
                    },
                    move |result| match result {
                        Some((rooms, next)) => Message::DirectoryResults(request, rooms, next),
                        None => Message::DirectoryResults(request, vec![], None),
                    },
                );
            }
            Message::DirectoryResults(request, rooms, next_batch) => {
                // An answer to an earlier search (another server, another
                // query): appended here it mixed the two lists, and its
                // "next page" token went to the wrong server.
                if request != self.directory_request {
                    return Task::none();
                }
                self.directory_loading = false;
                let mxc_uris: Vec<String> = rooms.iter()
                    .filter_map(|r| r.avatar_url.clone())
                    .collect();
                self.directory_results.extend(rooms);
                self.directory_next_batch = next_batch;
                if !mxc_uris.is_empty() {
                    return self.resolve_avatars(mxc_uris);
                }
            }
            Message::DirectoryLoadMore => {
                if let Some(since) = self.directory_next_batch.clone() {
                    self.directory_loading = true;
                    let request = self.directory_request;
                    let core = self.core.clone();
                    let query = self.directory_search.clone();
                    let server = self.directory_server.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            let search = if query.is_empty() { None } else { Some(query.as_str()) };
                            let srv = if server.is_empty() { None } else { Some(server.as_str()) };
                            fluxchat_core::rooms::list_public_rooms(&client, search, Some(20), Some(&since), srv).await.ok()
                        },
                        move |result| match result {
                            Some((rooms, next)) => Message::DirectoryResults(request, rooms, next),
                            None => Message::DirectoryResults(request, vec![], None),
                        },
                    );
                }
            }
            Message::DirectoryJoinRoom(room_id) => {
                // Like any other join: through servers that are in the room
                // (one listed by another server's directory can't be joined
                // by its bare ID), into the room, and with failures shown.
                let via = self.directory_results.iter()
                    .find(|r| r.room_id == room_id)
                    .map(crate::update_room_admin::directory_via)
                    .unwrap_or_default();
                self.modal = None;
                return self.update(Message::JoinRoomVia(room_id, via));
            }
            Message::SetTopic(room_id, topic) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::set_room_topic(&client, &room_id, &topic).await
                            .map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Setting topic failed: {e}")),
                    },
                );
            }
            Message::SetNick(name) => {
                // Shown at once; NickSet puts the old one back if the server refuses.
                let previous = self.display_name.replace(name.clone());
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::profile::set_display_name(&client, &name).await.map_err(|e| e.to_string())
                    },
                    move |r| Message::NickSet(r.map_err(|e| (previous, e))),
                );
            }
            Message::NickSet(result) => match result {
                Ok(()) => self.settings_status = Some("Display name updated".into()),
                Err((previous, e)) => {
                    self.display_name = previous;
                    let failed = format!("Couldn't change the display name: {e}");
                    self.settings_status = Some(failed.clone());
                    return self.update(Message::ShowError(failed));
                }
            },
            Message::SendDm(user_id, body) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::send_dm(&client, &user_id, &body).await.map_err(|e| e.to_string())
                    },
                    // The text left the composer when the command ran: say so
                    // when it went nowhere.
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Message not sent: {e}")),
                    },
                );
            }

            // --- File upload ---
            Message::PickFile => {
                return Task::perform(
                    async {
                        let Some(handles) = rfd::AsyncFileDialog::new()
                            .set_title("Attach files")
                            .pick_files()
                            .await
                        else {
                            return Vec::new();
                        };
                        let mut picked = Vec::with_capacity(handles.len());
                        for handle in handles {
                            let name = handle.file_name();
                            let data = handle.read().await;
                            let mime = mime_from_extension(&name);
                            picked.push(Message::FileSelected(name, mime, data));
                        }
                        picked
                    },
                    Message::Batch,
                );
            }
            Message::FileDropped(path) => {
                // The window gets one event per file of a multi-file drop.
                return Task::perform(read_attachments(vec![path]), Message::Batch);
            }
            Message::FileSelected(name, mime, data) => {
                if self.upload_pending.len() >= MAX_PENDING_UPLOADS {
                    self.help_text = Some(format!(
                        "Up to {MAX_PENDING_UPLOADS} files at a time: {name} wasn't attached"
                    ));
                    return Task::none();
                }
                if let Some(limit) = self.max_upload_size {
                    if data.len() as u64 > limit {
                        self.help_text = Some(format!(
                            "{name} is {:.1} MB; this server allows uploads up to {:.1} MB",
                            data.len() as f64 / 1_048_576.0,
                            limit as f64 / 1_048_576.0,
                        ));
                        return Task::none();
                    }
                }
                self.upload_pending.push((name, mime, data));
            }
            Message::PasteClipboardImage => {
                if self.selected_room_id.is_none() || self.modal.is_some() {
                    return Task::none();
                }
                // Files copied in a file manager first (they can come with an
                // icon image too), then image data (screenshots).
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| -> Option<Message> {
                            let mut clipboard = arboard::Clipboard::new().ok()?;
                            if let Ok(files) = clipboard.get().file_list() {
                                let files: Vec<_> = files.into_iter().filter(|p| p.is_file()).collect();
                                if !files.is_empty() {
                                    return Some(Message::ClipboardFiles(files));
                                }
                            }
                            let img = clipboard.get_image().ok()?;
                            let rgba = image::RgbaImage::from_raw(
                                img.width as u32, img.height as u32, img.bytes.into_owned(),
                            )?;
                            let mut png = std::io::Cursor::new(Vec::new());
                            rgba.write_to(&mut png, image::ImageFormat::Png).ok()?;
                            let name = format!("clipboard-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                            Some(Message::FileSelected(name, "image/png".into(), png.into_inner()))
                        }).await.ok().flatten()
                    },
                    |pasted| pasted.unwrap_or(Message::Noop),
                );
            }
            Message::ClipboardFiles(files) => {
                // The composer may also have pasted the files' text form
                // (a path or file:// URI per line): take that back out.
                let text = self.input_content.text();
                let cleaned = strip_pasted_paths(&text, &files);
                if cleaned != text {
                    self.input_text = cleaned;
                    self.input_content = iced::widget::text_editor::Content::with_text(&self.input_text);
                    self.input_content.perform(iced::widget::text_editor::Action::Move(
                        iced::widget::text_editor::Motion::DocumentEnd,
                    ));
                }
                // Read in one task, so they're attached in the order copied.
                return Task::perform(read_attachments(files), Message::Batch);
            }
            Message::MaxUploadSizeLoaded(limit) => {
                self.max_upload_size = limit;
            }
            Message::CancelUpload => {
                self.upload_pending.clear();
            }
            Message::RemoveUpload(index) => {
                if index < self.upload_pending.len() {
                    self.upload_pending.remove(index);
                }
            }
            Message::UploadFile => {
                return self.send_pending_upload();
            }
            Message::UploadFailed(error) => {
                self.help_text = Some(format!("Upload failed: {error}"));
            }

            // --- Settings / Security / Profile / Power levels ---
            msg @ (Message::SettingsNickChanged(_) | Message::SettingsSaveNick
                | Message::SettingsLoadDevices | Message::SettingsDevicesLoaded(_)
                | Message::SettingsSignOutDevice(_) | Message::SettingsSignOutPasswordChanged(_)
                | Message::SettingsSignOutConfirm | Message::SettingsStatus(_)
                | Message::SettingsLoadProfile | Message::SettingsProfileLoaded { .. }
                | Message::SettingsUploadAvatar | Message::SettingsRemoveAvatar
                | Message::SettingsPickBanner | Message::SettingsBannerPicked(_)
                | Message::SettingsSaveBanner | Message::SettingsRemoveBanner
                | Message::SettingsBannerOffsetChanged(_)
                | Message::SettingsOldPasswordChanged(_) | Message::SettingsNewPasswordChanged(_)
                | Message::SettingsConfirmPasswordChanged(_) | Message::SettingsChangePassword
                | Message::RotateRoomKeys(_) | Message::RotateRoomKeysResult(_)
                | Message::SecurityLoadState | Message::SecurityStateLoaded(_)
                | Message::SecurityEnableBackup | Message::SecurityBackupEnabled(_)
                | Message::SecurityRecoveryKeyInputChanged(_) | Message::SecurityRecover
                | Message::SecurityRecoverResult(_)
                | Message::SecurityResetIdentityConfirm | Message::SecurityResetIdentityCancel
                | Message::SecurityResetPasswordChanged(_) | Message::SecurityResetIdentitySubmit
                | Message::SecurityResetIdentityResult(_)
                | Message::ToggleIgnoreUser(_) | Message::IgnoredUsersLoaded(_) | Message::IgnoreDone(..)
                | Message::MediaPreviewsLoaded(_) | Message::SetMediaPreviews(_) | Message::RevealMedia(..)
                | Message::ToggleRoomMedia(_)
                | Message::SettingsDeactivatePasswordChanged(_) | Message::SettingsDeactivateArm(_)
                | Message::SettingsDeactivate | Message::DeactivateDone(_)
                | Message::ProfilePowerInputChanged(_)
                | Message::ProfileSetPowerLevel | Message::SendDmToUser(_)
                | Message::DmCreated(_)
                | Message::ManualVerifyUser(_) | Message::ManualVerifyResult(_, _)
                | Message::UserVerifiedStatus(_, _)
                | Message::SetPowerLevel(_, _, _)) => {
                if let Some(task) = self.handle_settings_message(msg) {
                    return task;
                }
            }

            // --- Avatars ---
            Message::AvatarsResolved(entries) => {
                for (mxc, data) in entries {
                    self.avatar_pending.remove(&mxc);
                    let now = std::time::Instant::now();
                    match data {
                        crate::message::AvatarFetch::Got(data) => {
                            self.avatar_failed.remove(&mxc);
                            let handle = iced::widget::image::Handle::from_bytes(data);
                            self.avatar_cache.insert(mxc, handle);
                        }
                        crate::message::AvatarFetch::Missing => {
                            self.avatar_failed.insert(mxc, now + AVATAR_MISSING_RETRY_AFTER);
                        }
                        crate::message::AvatarFetch::Failed => {
                            self.avatar_failed.insert(mxc, now + AVATAR_RETRY_AFTER);
                        }
                    }
                }
                evict_cache(&mut self.avatar_cache, AVATAR_CACHE_LIMIT);
            }

            // --- Inline images ---
            Message::ImageFailed(key) => {
                // Stays out of the pending set so it's fetched again (after
                // IMAGE_RETRY_AFTER) the next time its view resolves images.
                self.image_cache_pending.remove(&key);
                self.image_failed.insert(key, std::time::Instant::now());
            }
            Message::ImageResolved(mxc, data) => {
                self.image_cache_pending.remove(&mxc);
                self.image_failed.remove(&mxc);
                // Animated GIF (native) or animated WebP (transcoded) frames.
                let frames = match animated_kind(&data) {
                    Some(is_webp) if !self.gif_frames_cache.contains_key(&mxc) => {
                        gif_frames_task(self.core.clone(), mxc.clone(), data.clone(), is_webp)
                    }
                    _ => Task::none(),
                };
                let handle = iced::widget::image::Handle::from_bytes(data);
                self.image_cache.insert(mxc, handle);
                evict_cache(&mut self.image_cache, IMAGE_CACHE_LIMIT);
                return frames;
            }
            Message::GifFramesResolved(mxc, frames) => {
                self.image_cache_pending.remove(&format!("frames:{mxc}"));
                self.gif_frames_cache.insert(mxc, frames);
            }

            // --- URL Previews ---
            Message::UrlPreviewFetched(url, preview) => {
                if let Some(preview) = preview {
                    self.url_previews_pending.remove(&url);
                    // Fetch og:image if present
                    let task = if let Some(ref image_url) = preview.image_url {
                        if !self.url_preview_images.contains_key(image_url) && image_url.starts_with("mxc://") {
                            let core = self.core.clone();
                            let img_url = image_url.clone();
                            Task::perform(
                                async move {
                                    use matrix_sdk::media::{MediaRequestParameters, MediaFormat};
                                    use matrix_sdk::ruma::events::room::MediaSource;
                                    use matrix_sdk::ruma::MxcUri;
                                    let client = core.get_client().await.ok()?;
                                    let mxc_uri = <&MxcUri>::from(img_url.as_str());
                                    let req = MediaRequestParameters {
                                        source: MediaSource::Plain(mxc_uri.to_owned()),
                                        format: MediaFormat::File,
                                    };
                                    let data = client.media().get_media_content(&req, true).await.ok()?;
                                    Some((img_url, data))
                                },
                                |result| match result {
                                    Some((url, data)) => Message::UrlPreviewImageResolved(url, data),
                                    None => Message::Noop,
                                },
                            )
                        } else {
                            Task::none()
                        }
                    } else {
                        Task::none()
                    };
                    self.url_previews.insert(url, preview);
                    evict_cache(&mut self.url_previews, URL_PREVIEW_LIMIT);
                    return task;
                }
                // No preview (the page has none, the server doesn't make
                // them, or the request failed): a miss, however it got here.
                return self.update(Message::UrlPreviewFailed(url));
            }
            Message::UrlPreviewImageResolved(url, data) => {
                let handle = iced::widget::image::Handle::from_bytes(data);
                self.url_preview_images.insert(url, handle);
                evict_cache(&mut self.url_preview_images, URL_PREVIEW_LIMIT);
            }

            // --- Message hover ---
            Message::HoverMessage(id) => {
                self.hovered_message = id;
            }
            Message::HoverLeft(id) => {
                // The bar floats over the list as an overlay: moving onto it
                // reads as leaving the row (and the list) underneath.
                let on_bar = match (&id, &self.hover_bar) {
                    (Some(row), Some(bar)) => row == bar,
                    (None, bar) => bar.is_some(),
                    (Some(_), None) => false,
                };
                if !on_bar && (id.is_none() || self.hovered_message == id) {
                    self.hovered_message = None;
                }
            }
            Message::HoverBar(id) => {
                // Leaving the bar ends the hover; if the cursor went back to
                // the row, its enter (handled after this) brings it back.
                self.hovered_message = id.clone();
                self.hover_bar = id;
            }
            Message::TogglePreviewExpand(event_id) => {
                if !self.expanded_previews.remove(&event_id) {
                    self.expanded_previews.insert(event_id);
                }
            }

            // --- Formatting ---
            Message::InsertFormat(prefix, suffix) => {
                use iced::widget::text_editor::{Action, Motion};
                // From the editor, not its mirror: that one drops trailing
                // line breaks, and a code block started on a fresh line
                // would open on the line before (where it isn't one).
                self.input_text = self.input_content.text();
                self.input_text.push_str(prefix);
                self.input_text.push_str(suffix);
                self.input_content = iced::widget::text_editor::Content::with_text(&self.input_text);
                // New content starts with the caret at the very beginning
                // (the next key went in front of the whole message): put it
                // between the markers, where the text they format goes.
                self.input_content.perform(Action::Move(Motion::DocumentEnd));
                for _ in suffix.chars() {
                    self.input_content.perform(Action::Move(Motion::Left));
                }
                return iced::widget::operation::focus(crate::view::input_id());
            }

            // --- Overflow menu actions ---
            Message::ToggleFavourite => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    return self.toggle_favourite(room_id);
                }
            }
            Message::FavouriteSet(room_id, fav, result) => {
                if let Err(e) = result {
                    // Only undo if nothing newer was asked for since.
                    if self.pending_favourites.get(&room_id) == Some(&fav) {
                        self.pending_favourites.remove(&room_id);
                        if let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == room_id) {
                            room.is_favourite = !fav;
                        }
                    }
                    return Task::done(Message::ShowError(format!("Couldn't change favourite: {e}")));
                }
            }

            // --- Invites ---
            Message::AcceptInvite(room_id) => {
                // Remove from invite list immediately for snappy UI
                self.invited_rooms.retain(|r| r.room_id != room_id);
                let core = self.core.clone();
                let rid = room_id.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::accept_invite(&client, &rid).await.map_err(|e| e.to_string())?;
                        // Brief delay for server to process the join
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        Ok(rid)
                    },
                    |result: Result<String, String>| match result {
                        Ok(room_id) => Message::SelectRoom(room_id),
                        // The room list refresh brings the invite back.
                        Err(e) => Message::ShowError(format!("Couldn't accept the invite: {e}")),
                    },
                ).chain(Task::done(Message::RefreshRoomList));
            }
            Message::RejectInvite(room_id) => {
                // Remove from invite list immediately for snappy UI
                self.invited_rooms.retain(|r| r.room_id != room_id);
                let core = self.core.clone();
                let rid = room_id.clone();
                return Task::perform(
                    async move {
                        let result = match core.get_client().await {
                            Ok(client) => fluxchat_core::rooms::reject_invite(&client, &rid).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        result
                    },
                    |result| match result {
                        Ok(()) => Message::RefreshRoomList,
                        Err(e) => Message::Batch(vec![
                            Message::RefreshRoomList,
                            Message::ShowError(format!("Couldn't decline the invite: {e}")),
                        ]),
                    },
                );
            }
            Message::SpaceLinked(room_id, space_id) => {
                self.pending_space_links.insert(room_id, space_id);
                self.apply_pending_space_links();
            }
            Message::ArmDeclineAllInvites(armed) => {
                self.decline_all_armed = armed;
            }
            Message::AcceptAllInvites => return self.bulk_invites(true),
            Message::DeclineAllInvites => {
                if self.decline_all_armed {
                    return self.bulk_invites(false);
                }
            }
            Message::InvitesBulkDone(failed) => {
                let refresh = Task::done(Message::RefreshRoomList);
                if failed.is_empty() {
                    return refresh;
                }
                let detail = failed.iter().map(|(name, e)| format!("{name} ({e})")).collect::<Vec<_>>().join(", ");
                return Task::batch([refresh, self.update(Message::ShowError(format!("{} invite(s) failed: {detail}", failed.len())))]);
            }

            // --- Knocking ---
            Message::KnockRoom(room_id_or_alias, reason) => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::knock_room(&client, &room_id_or_alias, reason.as_deref()).await
                            .map_err(|e| e.to_string())
                    },
                    |r| match r {
                        Ok(_) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Knock failed: {e}")),
                    },
                );
            }
            Message::CancelKnock(room_id) => {
                // Gone from the list at once, like a declined invite; the
                // refresh brings it back if the server refused.
                self.knocked_rooms.retain(|r| r.room_id != room_id);
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        fluxchat_core::rooms::cancel_knock(&client, &room_id).await.map_err(|e| e.to_string())
                    },
                    |result| match result {
                        Ok(()) => Message::RefreshRoomList,
                        Err(e) => Message::Batch(vec![
                            Message::RefreshRoomList,
                            Message::ShowError(format!("Couldn't withdraw the request: {e}")),
                        ]),
                    },
                );
            }

            // --- Audio playback ---
            Message::PlayAudio(event_id, room_id) => {
                // If already playing this audio, stop it
                if self.audio_playing.as_deref() == Some(&event_id) {
                    return self.update(Message::StopAudio);
                }
                // Stop any current playback first
                if self.audio_playing.is_some() {
                    let _ = self.update(Message::StopAudio);
                }
                // Get duration from the message
                let duration = self.messages_by_room
                    .get(&room_id)
                    .and_then(|msgs| msgs.iter().find(|m| m.event_id == event_id))
                    .and_then(|m| m.duration_ms)
                    .unwrap_or(5000);
                let is_voice = self.messages_by_room
                    .get(&room_id)
                    .and_then(|msgs| msgs.iter().find(|m| m.event_id == event_id))
                    .is_some_and(|m| m.is_voice);
                self.audio_playing = Some(event_id.clone());
                self.audio_start_time = Some(std::time::Instant::now());
                self.audio_duration_ms = duration;
                self.audio_progress = 0.0;
                // This playback's number. A player reports its end when it is
                // stopped too, and a download can finish after Stop: without
                // the number the previous clip's end reset the one just
                // started, and a clip stopped while loading played anyway.
                use std::sync::atomic::Ordering;
                let token = self.audio_token.fetch_add(1, Ordering::SeqCst) + 1;
                let current = self.audio_token.clone();

                let core = self.core.clone();
                let tx = self.timeline_tx.clone();
                let real_room = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let (bytes, _mime) = fluxchat_core::media::get_event_media_bytes(
                            &client, &real_room, &event_id,
                        ).await.map_err(|e| e.to_string())?;
                        // Stopped (or another clip started) while this loaded.
                        if current.load(Ordering::SeqCst) != token {
                            return Ok(());
                        }
                        // Voice messages (OGG Opus) decode and play in-process.
                        if is_voice || _mime.contains("ogg") || _mime.contains("opus") {
                            match fluxchat_core::voice::decode_ogg_opus(&bytes) {
                                Ok((pcm, channels)) => {
                                    let tx_done = tx.clone();
                                    let started = fluxchat_core::voice::play_pcm(
                                        pcm, channels, 48000,
                                        Box::new(move || { let _ = tx_done.send(Message::AudioFinished(token)); }),
                                    );
                                    match started {
                                        Ok(handle) => {
                                            // Checked under the lock Stop takes the handle with.
                                            let mut playing = AUDIO_PLAYBACK.lock().unwrap_or_else(|e| e.into_inner());
                                            if current.load(Ordering::SeqCst) == token {
                                                // (A preview of your own recording may be going.)
                                                if let Some(previous) = playing.replace(handle) {
                                                    previous.stop();
                                                }
                                            } else {
                                                handle.stop();
                                            }
                                            return Ok(());
                                        }
                                        Err(e) => tracing::warn!("In-process playback failed, using system player: {e}"),
                                    }
                                }
                                Err(e) => tracing::warn!("Opus decode failed, using system player: {e}"),
                            }
                        }
                        // Other formats: write to a temp file and use a system player
                        let ext = if _mime.contains("ogg") { "ogg" }
                            else if _mime.contains("mp3") || _mime.contains("mpeg") { "mp3" }
                            else if _mime.contains("wav") { "wav" }
                            else if _mime.contains("mp4") || _mime.contains("m4a") { "m4a" }
                            else { "ogg" };
                        // A file per playback: the previous clip's player removes
                        // its file when it exits, which can be after this one is written.
                        let path = std::env::temp_dir().join(format!("fluxchat_audio_{}_{token}.{ext}", std::process::id()));
                        std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;

                        let tx2 = tx.clone();
                        std::thread::spawn(move || {
                            #[cfg(target_os = "macos")]
                            let mut child = {
                                std::process::Command::new("ffplay")
                                    .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                                    .arg(&path)
                                    .spawn()
                                    .or_else(|_| std::process::Command::new("afplay").arg(&path).spawn())
                                    .or_else(|_| std::process::Command::new("mpv").arg("--no-video").arg(&path).spawn())
                            };
                            #[cfg(target_os = "linux")]
                            let mut child = {
                                std::process::Command::new("ffplay")
                                    .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                                    .arg(&path)
                                    .spawn()
                                    .or_else(|_| std::process::Command::new("pw-play").arg(&path).spawn())
                                    .or_else(|_| std::process::Command::new("paplay").arg(&path).spawn())
                                    .or_else(|_| std::process::Command::new("mpv").arg("--no-video").arg(&path).spawn())
                            };
                            #[cfg(target_os = "windows")]
                            let mut child = {
                                std::process::Command::new("cmd")
                                    .args(["/C", "start", "/wait", "", &path.to_string_lossy()])
                                    .spawn()
                            };
                            if let Ok(ref mut c) = child {
                                let _ = c.wait();
                            }
                            let _ = std::fs::remove_file(&path);
                            let _ = tx2.send(Message::AudioFinished(token));
                        });

                        Ok(())
                    },
                    // Couldn't load it: stop showing it as playing.
                    move |result: Result<(), String>| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::Batch(vec![
                            Message::AudioFinished(token),
                            Message::ShowError(format!("Couldn't play the audio: {e}")),
                        ]),
                    },
                );
            }
            Message::StopAudio => {
                // Whatever is still loading or ending belongs to a playback that's over.
                self.audio_token.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(handle) = AUDIO_PLAYBACK.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    handle.stop();
                }
                // Kill audio player processes playing our temp file
                #[cfg(unix)]
                { let _ = std::process::Command::new("pkill").arg("-f").arg("fluxchat_audio").status(); }
                #[cfg(windows)]
                { let _ = std::process::Command::new("taskkill").args(["/IM", "cmd.exe", "/F"]).status(); }
                self.audio_playing = None;
                self.audio_progress = 0.0;
                self.audio_start_time = None;
            }
            Message::DownloadFile(event_id, room_id) => {
                // Get the filename from the message
                let filename = self.messages_by_room
                    .get(&room_id)
                    .and_then(|msgs| msgs.iter().find(|m| m.event_id == event_id))
                    .or_else(|| self.gallery.as_ref()
                        .and_then(|g| g.items.iter().find(|m| m.event_id == event_id)))
                    .map(|m| m.body.clone())
                    .unwrap_or_else(|| "file".to_string());
                // The name is the sender's: only its last part is suggested.
                let filename = crate::update_spaces::save_name(&filename);
                let core = self.core.clone();
                let real_room = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let (data, _mime) = fluxchat_core::media::get_event_media_bytes(&client, &real_room, &event_id).await
                            .map_err(|e| e.to_string())?;
                        // Open save dialog
                        let Some(handle) = rfd::AsyncFileDialog::new()
                            .set_file_name(&filename)
                            .save_file()
                            .await
                        else {
                            return Ok(()); // cancelled
                        };
                        handle.write(&data).await.map_err(|e| e.to_string())
                    },
                    |result: Result<(), String>| match result {
                        Ok(()) => Message::Noop,
                        Err(e) => Message::ShowError(format!("Download failed: {e}")),
                    },
                );
            }
            Message::PlayVideo(event_id, room_id) => {
                let core = self.core.clone();
                let real_room = fluxchat_core::timeline::real_room_id(&room_id).to_string();
                // The file name is the sender's text: only its extension is
                // used, and only from a known list (see video_temp_path).
                let filename = self.messages_by_room
                    .get(&real_room)
                    .and_then(|msgs| msgs.iter().find(|m| m.event_id == event_id))
                    .map(|m| m.body.clone())
                    .unwrap_or_default();
                let eid = event_id.clone();
                return Task::perform(
                    async move {
                        // Lazy GStreamer init (safe to call multiple times)
                        gstreamer::init().map_err(|e| format!("GStreamer init failed: {e}"))?;
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let (data, _mime) = fluxchat_core::media::get_event_media_bytes(&client, &real_room, &eid).await
                            .map_err(|e| e.to_string())?;
                        let tmp = video_temp_path(&event_id, &filename);
                        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
                        Ok((event_id, tmp))
                    },
                    // A click on Play that does nothing looks like a dead button.
                    |result: Result<_, String>| match result {
                        Ok((eid, path)) => Message::VideoReady(eid, path),
                        Err(e) => Message::ShowError(format!("Couldn't play the video: {e}")),
                    },
                );
            }
            Message::VideoReady(event_id, path) => {
                // Downloaded while we moved on: with its message in no view
                // there would be no player to see or to close, only its sound.
                let on_screen = self.pane_keys().map(str::to_string)
                    .chain(self.selected_room_id.clone())
                    .any(|key| self.messages_by_room.get(&key).is_some_and(|msgs| msgs.iter().any(|m| m.event_id == event_id)));
                if !on_screen {
                    if self.video_temp_path.as_ref() != Some(&path) {
                        let _ = std::fs::remove_file(&path);
                    }
                    return Task::none();
                }
                match url::Url::from_file_path(&path) {
                    Ok(file_url) => {
                        match create_video_player(&file_url) {
                            Ok(mut video) => {
                                video.set_volume(1.0);
                                self.video_player = Some(video);
                                self.video_playing_event = Some(event_id);
                                // The video this one replaces is closed with it.
                                crate::update_spaces::swap_temp_file(&mut self.video_temp_path, path);
                                self.video_position = 0.0;
                                self.video_dragging = false;
                            }
                            Err(e) => {
                                tracing::warn!("Failed to create video player: {e}");
                                let _ = open::that(&path);
                            }
                        }
                    }
                    Err(_) => {
                        tracing::warn!("Invalid video file path");
                        let _ = open::that(&path);
                    }
                }
            }
            Message::VideoTogglePause => {
                if let Some(ref mut video) = self.video_player {
                    video.set_paused(!video.paused());
                }
            }
            Message::VideoSeek(secs) => {
                self.video_dragging = true;
                self.video_position = secs;
                if let Some(ref mut video) = self.video_player {
                    video.set_paused(true);
                }
            }
            Message::VideoSeekRelease => {
                self.video_dragging = false;
                if let Some(ref mut video) = self.video_player {
                    let _ = video.seek(std::time::Duration::from_secs_f64(self.video_position), false);
                    video.set_paused(false);
                }
            }
            Message::VideoTick => {
                if !self.video_dragging {
                    if let Some(ref video) = self.video_player {
                        self.video_position = video.position().as_secs_f64();
                    }
                }
            }
            Message::VideoEndOfStream => {
                if let Some(ref mut video) = self.video_player {
                    video.set_paused(true);
                }
            }
            Message::VideoClose => {
                self.video_player = None;
                self.video_playing_event = None;
                self.video_position = 0.0;
                self.video_dragging = false;
                if let Some(path) = self.video_temp_path.take() {
                    let _ = std::fs::remove_file(&path);
                }
            }
            Message::VideoThumbResolved(key, data, w, h) => {
                self.image_cache_pending.remove(&key);
                let handle = iced::widget::image::Handle::from_bytes(data);
                self.image_cache.insert(key.clone(), handle);
                self.video_thumb_sizes.insert(key, (w, h));
            }
            Message::AudioFinished(token) => {
                // The end of a playback that was stopped or replaced: the one
                // playing now isn't over.
                if token != self.audio_token.load(std::sync::atomic::Ordering::SeqCst) {
                    return Task::none();
                }
                AUDIO_PLAYBACK.lock().unwrap_or_else(|e| e.into_inner()).take();
                self.audio_playing = None;
                self.audio_progress = 0.0;
                self.audio_start_time = None;
            }

            // --- Voice recording ---
            Message::MicPressed => {
                if self.voice_recording {
                    // Recording from a tap: this press stops it (preview).
                    return self.update(Message::StopVoiceRecording);
                }
                self.ptt_held = Some(std::time::Instant::now());
                return self.update(Message::StartVoiceRecording);
            }
            Message::StartVoiceRecording => {
                match fluxchat_core::voice::start_recording() {
                    Ok(handle) => {
                        self.voice_recording = true;
                        self.voice_record_start = Some(std::time::Instant::now());
                        // Store handle in a global — cpal::Stream isn't Send
                        VOICE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(handle);
                    }
                    Err(e) => {
                        // Said out loud: holding the mic with nothing
                        // recording looks like a message being sent.
                        self.ptt_held = None;
                        return self.update(Message::ShowError(format!("Couldn't start recording: {e}")));
                    }
                }
            }
            Message::StopVoiceRecording => {
                self.voice_recording = false;
                self.voice_record_start = None;
                if let Some(handle) = VOICE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()).0.take() {
                    // Encode on main thread (fast for short recordings)
                    match handle.stop_and_encode() {
                        Ok((bytes, duration)) => {
                            return self.update(Message::VoiceRecordingReady(bytes, duration));
                        }
                        Err(e) => return self.update(Message::ShowError(format!("Couldn't save the recording: {e}"))),
                    }
                }
            }
            Message::CancelVoiceRecording => {
                self.voice_recording = false;
                self.voice_record_start = None;
                // Drop the handle to stop recording
                let _ = VOICE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()).0.take();
            }
            Message::VoiceRecordingReady(bytes, duration_ms) => {
                self.voice_ready = Some((bytes, duration_ms));
            }
            Message::SendVoiceMessage => {
                if let Some((bytes, duration_ms)) = self.voice_ready.take() {
                    if let Some(key) = self.selected_room_id.clone() {
                        // Through the view's Timeline: into the thread when
                        // it's a thread view (a voice prompt to an agent).
                        let core = self.core.clone();
                        return Task::perform(
                            async move {
                                let client = core.get_client().await.map_err(|e| e.to_string())?;
                                fluxchat_core::timeline::send_voice(&client, &core.timelines, &key, bytes, duration_ms)
                                    .await.map_err(|e| e.to_string())
                            },
                            |r| match r {
                                Ok(()) => Message::Noop,
                                Err(e) => Message::ShowError(format!("Couldn't send the voice message: {e}")),
                            },
                        );
                    }
                }
            }
            Message::DiscardVoiceMessage => {
                self.voice_ready = None;
            }
            Message::PreviewVoiceMessage => {
                if let Some((ref bytes, _)) = self.voice_ready {
                    let bytes = bytes.clone();
                    std::thread::spawn(move || {
                        // In-process first, the way received voice messages
                        // play: the players below are on few machines (none
                        // of them on a stock Mac), and without one the
                        // button did nothing.
                        if let Ok((pcm, channels)) = fluxchat_core::voice::decode_ogg_opus(&bytes) {
                            if let Ok(handle) = fluxchat_core::voice::play_pcm(pcm, channels, 48000, Box::new(|| {})) {
                                // A second click starts it over.
                                let previous = AUDIO_PLAYBACK.lock().unwrap_or_else(|e| e.into_inner()).replace(handle);
                                if let Some(previous) = previous {
                                    previous.stop();
                                }
                                return;
                            }
                        }
                        let path = std::env::temp_dir().join("fluxchat_voice_preview.ogg");
                        if std::fs::write(&path, &bytes).is_ok() {
                            #[cfg(target_os = "macos")]
                            {
                                let _ = std::process::Command::new("ffplay")
                                    .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                                    .arg(&path).status()
                                    .or_else(|_| std::process::Command::new("mpv").arg("--no-video").arg(&path).status());
                            }
                            #[cfg(target_os = "linux")]
                            {
                                let _ = std::process::Command::new("ffplay")
                                    .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                                    .arg(&path).status()
                                    .or_else(|_| std::process::Command::new("pw-play").arg(&path).status())
                                    .or_else(|_| std::process::Command::new("mpv").arg("--no-video").arg(&path).status());
                            }
                            let _ = std::fs::remove_file(&path);
                        }
                    });
                }
            }

            // --- Navigation ---
            Message::ScrollToReadAnchor => {
                let Some((key, event_id)) = self.read_anchor.clone() else { return Task::none() };
                if self.selected_room_id.as_deref() != Some(key.as_str()) {
                    return Task::none();
                }
                if let (Some(top), Some(msgs)) = (self.row_top(&event_id), self.messages_by_room.get(&key)) {
                    let total: f32 = self.visible_rows(&key, msgs).iter().map(|m| self.row_height(m)).sum();
                    // Unread fits on screen: just stay at the bottom.
                    if total - top <= self.messages_viewport_h.max(200.0) {
                        return self.update(Message::ScrollToBottom);
                    }
                    // Last-read message near the top, unread below it.
                    let y = (top - READ_ANCHOR_MARGIN).max(0.0);
                    self.messages_at_bottom = false;
                    self.last_scroll_offset = y;
                    return iced::widget::operation::scroll_to(
                        crate::view::messages_scrollable_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                    );
                }
                return self.update(Message::ScrollToBottom);
            }
            Message::JumpToEvent(event_id) => {
                self.highlight_event_id = Some(event_id.clone());
                // A message folded away with the rest of an agent's work.
                if let Some(view) = self.selected_room_id.clone() {
                    self.unfold_work_for(&view, &event_id);
                }
                // A thread reply has no row in its room's view: open the
                // thread and go to it there.
                let in_thread = self.selected_room_id.as_ref()
                    .filter(|view| fluxchat_core::timeline::parse_thread_key(view).is_none())
                    .and_then(|view| {
                        let root = self.messages_by_room.get(view)?.iter()
                            .find(|m| m.event_id == event_id)?.thread_root.clone()?;
                        Some((view.clone(), root))
                    });
                if let Some((room, root)) = in_thread {
                    let thread = fluxchat_core::timeline::thread_key(&room, &root);
                    let open = self.update(Message::OpenThread(room, root));
                    return Task::batch([open, self.jump_to_message(thread, event_id)]);
                }
                if let Some(room_id) = &self.selected_room_id {
                    if let Some(msgs) = self.messages_by_room.get(room_id) {
                        if msgs.iter().any(|m| m.event_id == event_id) {
                            if let Some(top) = self.row_top(&event_id) {
                                let y = (top - JUMP_TOP_MARGIN).max(0.0);
                                // In the last screenful of a view that's at its
                                // end: it is on screen, and the scrollable has
                                // nowhere further to go — it wouldn't move, so it
                                // wouldn't report, and "scrolled to y" would
                                // stand: new messages no longer followed, rows
                                // built around an offset past the end. Only
                                // from measured rows (estimates say little
                                // about what is on screen), or a list that fits.
                                let on_screen = self.messages_underfilled || {
                                    let rows = self.visible_rows(room_id, msgs);
                                    let measured = self.row_heights.borrow();
                                    rows.iter().position(|m| m.event_id == event_id)
                                        .and_then(|at| rows[at..].iter().map(|m| measured.get(&m.event_id).copied()).sum::<Option<f32>>())
                                        .is_some_and(|below| below <= self.messages_viewport_h - JUMP_TOP_MARGIN)
                                };
                                if self.messages_at_bottom && on_screen {
                                    return Task::none();
                                }
                                self.messages_at_bottom = false;
                                self.last_scroll_offset = y;
                                return iced::widget::operation::scroll_to(
                                    crate::view::messages_scrollable_id(),
                                    iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                                );
                            }
                        }
                    }
                }
            }

            // --- Code blocks ---
            Message::ToggleCodeBlock(event_id, block) => {
                let key = (event_id, block);
                if !self.expanded_code_blocks.remove(&key) {
                    self.expanded_code_blocks.insert(key);
                }
            }

            // --- Reporting ---
            Message::ReportReasonChanged(reason) => {
                self.report_reason = reason;
            }
            Message::SubmitReport => {
                if let Some(crate::state::Modal::Report { event_id, room_id }) = self.modal.take() {
                    let reason = std::mem::take(&mut self.report_reason);
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::messages::report_message(&client, &room_id, &event_id, &reason).await
                                .map_err(|e| e.to_string())
                        },
                        // The dialog is gone by now: a report that didn't go
                        // through must not look like one that did.
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Report not sent: {e}")),
                        },
                    );
                }
            }

            // --- Quick switcher ---
            Message::OpenPromptHistory => {
                self.quick_switcher_open = true;
                self.quick_switcher_query = "<".into();
                self.quick_switcher_selected = 0;
                return iced::widget::operation::focus(crate::view::quick_switcher_id());
            }
            Message::SaveSnippet(name, text) => {
                let saved = !text.trim().is_empty();
                self.set_snippet(&name, &text);
                self.help_text = Some(if saved {
                    format!("Saved snippet \u{201c}{name}\u{201d}: Ctrl+R (or the palette's < mode) to use it")
                } else {
                    format!("Removed snippet \u{201c}{name}\u{201d}")
                });
            }
            Message::ToggleQuickSwitcher => {
                self.quick_switcher_open = !self.quick_switcher_open;
                self.quick_switcher_query.clear();
                self.quick_switcher_selected = 0;
                if self.quick_switcher_open {
                    return iced::widget::operation::focus(crate::view::quick_switcher_id());
                }
            }
            Message::QuickSwitcherQuery(query) => {
                self.quick_switcher_query = query;
                self.quick_switcher_selected = 0;
            }
            Message::QuickSwitcherDown => {
                if self.quick_switcher_open {
                    let count = self.palette_items().len();
                    if count > 0 {
                        self.quick_switcher_selected = (self.quick_switcher_selected + 1).min(count - 1);
                    }
                }
            }
            Message::QuickSwitcherUp => {
                if self.quick_switcher_open {
                    self.quick_switcher_selected = self.quick_switcher_selected.saturating_sub(1);
                }
            }
            Message::QuickSwitcherSelect => {
                if self.quick_switcher_open {
                    if let Some(item) = self.palette_items().into_iter().nth(self.quick_switcher_selected) {
                        return self.update(Message::PaletteActivate(Box::new(item)));
                    }
                }
            }
            Message::PaletteActivate(item) => {
                self.quick_switcher_open = false;
                self.quick_switcher_query.clear();
                return match *item {
                    crate::state::PaletteItem::Room(room_id) => self.update(Message::SelectRoom(room_id)),
                    crate::state::PaletteItem::Action(action) => self.update(action.message),
                    crate::state::PaletteItem::Prompt(text, _) => {
                        self.input_text = text;
                        self.input_content = iced::widget::text_editor::Content::with_text(&self.input_text);
                        self.input_content.perform(iced::widget::text_editor::Action::Move(
                            iced::widget::text_editor::Motion::DocumentEnd,
                        ));
                        iced::widget::operation::focus(crate::view::input_id())
                    }
                };
            }

            // --- Location ---
            Message::ToggleLocationPicker => {
                self.location_open = !self.location_open;
                if self.location_open {
                    self.location_lat.clear();
                    self.location_lon.clear();
                }
            }
            Message::LocationLatChanged(val) => {
                // Detect pasted "lat, lon" pair and auto-split
                if let Some((lat, lon)) = val.split_once(',') {
                    let lat = lat.trim().to_string();
                    let lon = lon.trim().to_string();
                    if lat.parse::<f64>().is_ok() && lon.parse::<f64>().is_ok() {
                        self.location_lat = lat;
                        self.location_lon = lon;
                        return Task::none();
                    }
                }
                self.location_lat = val;
            }
            Message::LocationLonChanged(val) => {
                self.location_lon = val;
            }
            Message::LocationSubmit => {
                let (Ok(lat), Ok(lon)) = (
                    self.location_lat.trim().parse::<f64>(),
                    self.location_lon.trim().parse::<f64>(),
                ) else {
                    return Task::none();
                };
                // A point on the map: "nan" and "1e9" parse as numbers too,
                // and a pair pasted the other way round (GeoJSON order) is
                // the usual slip. Sent as it was, nobody could show it.
                if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    self.help_text = Some("Latitude goes from -90 to 90, longitude from -180 to 180".into());
                    return Task::none();
                }
                let geo_uri = format!("geo:{lat},{lon}");
                self.location_open = false;
                return self.update(Message::SendLocation(geo_uri));
            }
            Message::SendLocation(geo_uri) => {
                return self.send_content_here(fluxchat_core::messages::location_message(&geo_uri), "Couldn't share location");
            }

            // --- Panels data ---
            Message::PinsLoaded(room_id, msgs) => {
                // Ignore a reply for a room we've since left.
                if self.active_real_room() == Some(room_id.as_str()) {
                    self.pinned_messages = msgs;
                }
            }

            // --- Room creation ---
            Message::CreateRoomNameChanged(name) => {
                self.create_room_name = name;
            }
            Message::CreateRoomTopicChanged(topic) => {
                self.create_room_topic = topic;
            }
            Message::CreateRoomTogglePublic => {
                self.create_room_public = !self.create_room_public;
            }
            Message::CreateRoomToggleEncrypted => {
                self.create_room_encrypted = !self.create_room_encrypted;
            }
            Message::CreateRoomToggleSpace => {
                self.create_room_is_space = !self.create_room_is_space;
            }
            Message::CreateRoomSelectSpace(space_id) => {
                self.create_room_space = space_id;
            }
            Message::CreateRoomSubmit => {
                let name = self.create_room_name.clone();
                if name.trim().is_empty() {
                    return Task::none();
                }
                let topic = if self.create_room_topic.trim().is_empty() { None } else { Some(self.create_room_topic.clone()) };
                let is_public = self.create_room_public;
                let encrypted = self.create_room_encrypted;
                let is_space = self.create_room_is_space;
                let space_id = self.create_room_space.clone();
                self.modal = None;
                self.create_room_name.clear();
                self.create_room_topic.clear();
                self.create_room_public = false;
                self.create_room_encrypted = false;
                self.create_room_is_space = false;
                self.create_room_space = None;
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let (room_id, warning) = fluxchat_core::rooms::create_room(
                            &client, &name, topic.as_deref(), is_public, encrypted, is_space, &[], space_id.as_deref(),
                        ).await.map_err(|e| e.to_string())?;
                        Ok::<_, String>((room_id, name, encrypted, is_space, space_id, warning))
                    },
                    |result| match result {
                        Ok((room_id, name, encrypted, is_space, space_id, warning)) => {
                            let created = Message::RoomCreated(room_id, name, encrypted, is_space, space_id);
                            match warning {
                                Some(w) => Message::Batch(vec![created, Message::ShowError(w)]),
                                None => created,
                            }
                        }
                        Err(e) => Message::ShowError(e),
                    },
                );
            }
            Message::RoomCreated(room_id, name, encrypted, is_space, space_id) => {
                // Sync may have listed the room already, before the space's
                // m.space.child came back: put it in the space either way.
                if let (Some(sid), false) = (&space_id, is_space) {
                    self.pending_space_links.insert(room_id.clone(), sid.clone());
                    self.apply_pending_space_links();
                }
                // Add to local room list immediately so sidebar updates
                let space_name = space_id.as_ref().and_then(|sid|
                    self.spaces.iter().find(|s| s.room_id == *sid).map(|s| s.name.clone())
                );
                if is_space {
                    let info = fluxchat_core::RoomInfo {
                        room_id: room_id.clone(),
                        name,
                        is_encrypted: encrypted,
                        is_space: true,
                        is_direct: false,
                        unread_count: 0,
                        highlight_count: 0,
                        avatar_url: None,
                        topic: None,
                        space_name: None,
                        space_id: None,
                        is_favourite: false,
                        successor: None,
                        is_public: false,
                    };
                    if !self.spaces.iter().any(|s| s.room_id == room_id) {
                        self.spaces.push(info.clone());
                    }
                    if !self.space_tree.iter().any(|n| n.info.room_id == room_id) {
                        self.space_tree.push(fluxchat_core::rooms::SpaceNode {
                            info,
                            depth: 0,
                        });
                    }
                } else if !self.rooms.iter().any(|r| r.room_id == room_id) {
                    self.rooms.push(fluxchat_core::RoomInfo {
                        room_id: room_id.clone(),
                        name,
                        is_encrypted: encrypted,
                        is_space: false,
                        is_direct: false,
                        unread_count: 0,
                        highlight_count: 0,
                        avatar_url: None,
                        topic: None,
                        space_name,
                        space_id,
                        is_favourite: false,
                        successor: None,
                        is_public: false,
                    });
                }
                if !is_space {
                    return self.update(Message::SelectRoom(room_id));
                }
            }

            // --- Room settings ---
            Message::RoomSettingsNameChanged(name) => {
                self.room_settings_name = name;
            }
            Message::RoomSettingsTopicChanged(topic) => {
                self.room_settings_topic = topic;
            }
            Message::EnableEncryption(room_id) => {
                // Update local state immediately
                if let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == room_id) {
                    room.is_encrypted = true;
                }
                if let Some(sec) = self.room_security.as_mut() {
                    sec.encrypted = true;
                }
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let result = async {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            let rid = fluxchat_core::ruma::RoomId::parse(&room_id).map_err(|e| e.to_string())?;
                            let room = client.get_room(&rid).ok_or("Room not found")?;
                            use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
                            room.send_state_event(RoomEncryptionEventContent::with_recommended_defaults()).await
                                .map(|_| ()).map_err(|e| e.to_string())
                        }.await;
                        (room_id, result.err())
                    },
                    // Reloads the Security tab either way (shows the real state on failure).
                    |(rid, err)| match err {
                        None => Message::RoomAdminDone(rid, None),
                        // And the room list: its lock (header, status bar)
                        // was set above and must not keep saying "encrypted".
                        Some(e) => Message::Batch(vec![Message::RoomAdminDone(rid, Some(e)), Message::RefreshRoomList]),
                    },
                );
            }
            Message::RoomSettingsSaveName => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let name = self.room_settings_name.clone();
                    // Update local state immediately
                    if let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == room_id) {
                        room.name = name.clone();
                    }
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::set_room_name(&client, &room_id, &name).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            // The new name above was ours alone: the list is
                            // rebuilt so the room goes by its real one again.
                            Err(e) => Message::Batch(vec![
                                Message::ShowError(format!("Renaming room failed: {e}")),
                                Message::RefreshRoomList,
                            ]),
                        },
                    );
                }
            }
            Message::RoomSettingsSaveTopic => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let topic = self.room_settings_topic.clone();
                    // Update local state immediately
                    if let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == room_id) {
                        room.topic = if topic.is_empty() { None } else { Some(topic.clone()) };
                    }
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::set_room_topic(&client, &room_id, &topic).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::Batch(vec![
                                Message::ShowError(format!("Setting topic failed: {e}")),
                                Message::RefreshRoomList,
                            ]),
                        },
                    );
                }
            }
            Message::RoomSettingsUploadAvatar => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    return Task::perform(crate::update_spaces::pick_image(), move |picked| match picked {
                        Some((mime, data)) => Message::RoomAvatarPicked(room_id.clone(), mime, data),
                        None => Message::Noop, // picker cancelled
                    });
                }
            }
            Message::RoomAvatarPicked(room_id, mime, data) => {
                self.room_avatar_status = Some("Uploading\u{2026}".into());
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.map_err(|e| e.to_string())?;
                        let mxc = fluxchat_core::rooms::upload_room_avatar(&client, &room_id, mime, data.clone()).await
                            .map_err(|e| e.to_string())?;
                        Ok::<_, String>((room_id, mxc, data))
                    },
                    |result| match result {
                        Ok((room_id, mxc, data)) => Message::RoomAvatarUploaded(room_id, Ok((mxc, data))),
                        Err(e) => Message::RoomAvatarUploaded(String::new(), Err(e)),
                    },
                );
            }
            Message::RoomAvatarUploaded(room_id, result) => match result {
                Ok((mxc, data)) => {
                    self.room_avatar_status = None;
                    // Show it from the bytes we just sent rather than
                    // downloading our own upload back.
                    self.avatar_cache.insert(mxc.clone(), iced::widget::image::Handle::from_bytes(data));
                    if let Some(room) = self.rooms.iter_mut().chain(self.spaces.iter_mut()).find(|r| r.room_id == room_id) {
                        room.avatar_url = Some(mxc);
                    }
                }
                Err(e) => self.room_avatar_status = Some(format!("Couldn't upload the icon: {e}")),
            },
            Message::RoomAvatarUpdated(room_id, mxc) => {
                // Update avatar_url in local room / space list
                if let Some(room) = self.rooms.iter_mut().chain(self.spaces.iter_mut()).find(|r| r.room_id == room_id) {
                    room.avatar_url = mxc.clone();
                }
                // Resolve into avatar cache
                if let Some(mxc) = mxc {
                    return self.resolve_avatars(vec![mxc]);
                }
            }
            Message::RoomSettingsRemoveAvatar => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::remove_room_avatar(&client, &room_id).await.map_err(|e| e.to_string())?;
                            Ok(room_id)
                        },
                        |result: Result<String, String>| match result {
                            Ok(room_id) => Message::RoomAvatarUpdated(room_id, None),
                            Err(e) => Message::ShowError(format!("Couldn't remove the icon: {e}")),
                        },
                    );
                }
            }

            // --- Forward ---
            Message::ForwardSearchChanged(query) => {
                self.forward_search = query;
            }
            Message::ForwardToRoom(target_room_id) => {
                if let Some(crate::state::Modal::Forward { body, formatted_body, .. }) = &self.modal {
                    let body = body.clone();
                    let formatted = if formatted_body.is_empty() { None } else { Some(formatted_body.clone()) };
                    let core = self.core.clone();
                    let rid = target_room_id.clone();
                    self.modal = None;
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::messages::forward_message(&client, &rid, &body, formatted.as_deref()).await
                                .map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Forwarding failed: {e}")),
                        },
                    );
                }
            }

            // --- Invite ---
            Message::InviteSearchChanged(query) => {
                self.invite_search = query;
            }
            Message::InviteSearchSubmit => {
                let query = self.invite_search.clone();
                if query.trim().is_empty() {
                    return Task::none();
                }
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        let client = core.get_client().await.ok()?;
                        fluxchat_core::rooms::search_users(&client, &query, 10).await.ok()
                    },
                    |result| match result {
                        Some(results) => Message::InviteSearchResults(results),
                        None => Message::InviteSearchResults(Vec::new()),
                    },
                );
            }
            Message::InviteSearchResults(results) => {
                self.invite_results = results;
            }
            Message::InviteUserFromModal(user_id) => {
                if let Some(room_id) = self.invite_target_id.take().or_else(|| self.active_real_room().map(str::to_string)) {
                    let core = self.core.clone();
                    self.modal = None;
                    self.invite_search.clear();
                    self.invite_results.clear();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::invite_user(&client, &room_id, &user_id).await
                                .map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(_) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Invite failed: {e}")),
                        },
                    );
                }
            }

            // --- Space management ---
            Message::AddRoomToSpace(space_id) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::add_room_to_space(&client, &room_id, &space_id).await
                                .map_err(|e| e.to_string())?;
                            Ok((room_id, space_id))
                        },
                        |r: Result<(String, String), String>| match r {
                            Ok((room_id, space_id)) => Message::Batch(vec![
                                Message::SpaceLinked(room_id, space_id),
                                Message::RefreshRoomList,
                                Message::ReloadRoomSettingsExtras,
                            ]),
                            Err(e) => Message::ShowError(format!("Couldn't add room to space: {e}")),
                        },
                    );
                }
            }
            Message::RemoveRoomFromSpace(space_id) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::remove_room_from_space(&client, &room_id, &space_id).await
                                .map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(()) => Message::Batch(vec![Message::RefreshRoomList, Message::ReloadRoomSettingsExtras]),
                            Err(e) => Message::ShowError(format!("Couldn't remove room from space: {e}")),
                        },
                    );
                }
            }
            Message::AddHighlight(word) => {
                if !self.highlight_words.contains(&word) {
                    self.highlight_words.push(word);
                    if let Ok(json) = serde_json::to_string(&self.highlight_words) {
                        let _ = self.core.db.set_setting("highlight_words", &json);
                    }
                }
            }
            Message::RemoveHighlight(word) => {
                self.highlight_words.retain(|w| w != &word);
                if let Ok(json) = serde_json::to_string(&self.highlight_words) {
                    let _ = self.core.db.set_setting("highlight_words", &json);
                }
            }

            // --- Room notifications ---
            // `/mute`, `/unmute`: the change Room Settings makes, so a refusal
            // is shown (dropped, the room just stayed as loud as it was).
            Message::MuteRoom => return self.update(Message::SetRoomNotifyMode("mute".into())),
            Message::UnmuteRoom => return self.update(Message::SetRoomNotifyMode("all".into())),
            Message::RefreshTimeline => {
                // Manual rebuild: drop the Timeline (aborting its watcher) and
                // open a fresh one; the new watcher replaces the view's messages.
                if let Some(key) = self.selected_room_id.clone() {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.ok()?;
                            core.timelines.remove(&key).await;
                            if let Err(e) = fluxchat_core::timeline::get_or_create_for_key(
                                &client, &core.timelines, &key,
                            ).await {
                                tracing::warn!("Failed to rebuild timeline for {key}: {e}");
                            }
                            Some(())
                        },
                        |_| Message::Noop,
                    );
                }
            }
            Message::ReloadRoomSettingsExtras => {
                if matches!(self.modal, Some(crate::state::Modal::RoomSettings)) {
                    if let Some(rid) = self.active_real_room().map(str::to_string) {
                        return self.load_room_settings_extras(rid);
                    }
                }
            }
            Message::RoomParentSpacesLoaded(room_id, spaces, manageable) => {
                if self.active_real_room() == Some(room_id.as_str()) {
                    self.room_parent_spaces = Some(spaces);
                    self.manageable_spaces = manageable;
                    self.room_settings_add_space = None;
                }
            }
            Message::RoomSettingsPickSpace(space_id) => {
                self.room_settings_add_space = Some(space_id);
            }
            Message::RoomNotifyModeLoaded(room_id, mode) => {
                if self.active_real_room() == Some(room_id.as_str()) {
                    self.room_notify_mode = Some(mode);
                }
            }
            Message::SetRoomNotifyMode(mode) => {
                if let Some(room_id) = self.active_real_room().map(str::to_string) {
                    let previous = self.room_notify_mode.replace(mode.clone()).unwrap_or_else(|| "all".into());
                    let core = self.core.clone();
                    return Task::perform(
                        {
                            let room_id = room_id.clone();
                            async move {
                                let client = core.get_client().await.map_err(|e| e.to_string())?;
                                fluxchat_core::rooms::set_notification_mode(&client, &room_id, &mode).await
                                    .map_err(|e| e.to_string())
                            }
                        },
                        move |r| match r {
                            Ok(()) => Message::Noop,
                            // Put the selector back; the error shows in the notice line.
                            Err(e) => Message::Batch(vec![
                                Message::RoomNotifyModeLoaded(room_id.clone(), previous.clone()),
                                Message::ShowError(format!("Couldn't change notifications: {e}")),
                            ]),
                        },
                    );
                }
            }
            Message::MentionUser(name) => {
                // Insert "@name " at the end of the draft; send-time mention
                // resolution turns it into a pill.
                self.modal = None;
                if !self.input_text.is_empty() && !self.input_text.ends_with(' ') {
                    self.input_text.push(' ');
                }
                self.input_text.push_str(&format!("@{name} "));
                self.input_content = iced::widget::text_editor::Content::with_text(&self.input_text);
                self.input_content.perform(iced::widget::text_editor::Action::Move(
                    iced::widget::text_editor::Motion::DocumentEnd,
                ));
                return iced::widget::operation::focus(crate::view::input_id());
            }
            Message::ProfilePresenceLoaded(user_id, presence) => {
                if matches!(&self.modal, Some(crate::state::Modal::Profile { user_id: open }) if *open == user_id) {
                    self.profile_presence = Some(presence);
                }
            }
            Message::ProfileConfirm(action) => {
                self.profile_confirm = action;
            }
            Message::SetGiphyKey(key) => {
                self.giphy_api_key = key.clone();
                let _ = self.core.db.set_setting("giphy_api_key", &key);
            }
            Message::GifSearch(query) => {
                self.gifs_open = true;
                self.gif_query = query;
                let search = self.update(Message::GifSearchSubmit);
                let focus = iced::widget::operation::focus(crate::view::gif_search_id());
                return Task::batch([search, focus]);
            }
            Message::GifQueryChanged(query) => {
                self.gif_query = query;
                self.gif_searched = false;
            }
            Message::GifSearchSubmit => {
                let query = self.gif_query.clone();
                if query.trim().is_empty() {
                    self.gif_results.clear();
                    return Task::none();
                }
                self.gif_searching = true;
                let api_key = if self.giphy_api_key.is_empty() { None } else { Some(self.giphy_api_key.clone()) };
                return Task::perform(
                    async move {
                        fluxchat_core::gif::search_gifs(&query, api_key.as_deref()).await.unwrap_or_default()
                    },
                    Message::GifResultsLoaded,
                );
            }
            Message::GifResultsLoaded(results) => {
                self.gif_searching = false;
                self.gif_searched = true;
                // Fetch preview images
                let mut tasks = Vec::new();
                for gif in &results {
                    let url = gif.preview_url.clone();
                    if !self.gif_preview_cache.contains_key(&url) {
                        let url_clone = url.clone();
                        tasks.push(Task::perform(
                            async move {
                                let bytes = fluxchat_core::gif::download_gif(&url_clone).await.ok()?;
                                let frames = tokio::task::spawn_blocking(move || crate::anim::decode(bytes)).await.ok()??;
                                Some((url_clone, frames))
                            },
                            |result| match result {
                                Some((url, frames)) => Message::GifPreviewLoaded(url, frames),
                                None => Message::Noop,
                            },
                        ));
                    }
                }
                self.gif_results = results;
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            Message::GifPreviewLoaded(url, frames) => {
                self.gif_preview_cache.insert(url, frames);
            }
            Message::GifSelect(gif_url, description) => {
                self.gifs_open = false;
                self.gif_results.clear();
                self.gif_query.clear();
                if let Some(key) = self.selected_room_id.clone() {
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            // Download the GIF and send it as an image (thread-aware).
                            let data = fluxchat_core::gif::download_gif(&gif_url).await.map_err(|e| e.to_string())?;
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::timeline::send_attachment(
                                &client, &core.timelines, &key, &format!("{description}.gif"), "image/gif",
                                data, None, None,
                            ).await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::UploadFailed(e),
                        },
                    );
                }
            }

            // --- Read receipts ---
            Message::SendReadReceipt => {
                // Only mark read what the user can actually see: the active
                // room, scrolled to the bottom, with the window focused.
                let Some(room_id) = self.selected_room_id.clone() else { return Task::none() };
                if !self.messages_at_bottom || !self.app_focused {
                    return Task::none();
                }
                let core = self.core.clone();
                let private = !self.prefs.send_read_receipts;
                return Task::perform(
                    async move {
                        if let Err(e) = fluxchat_core::timeline::mark_as_read(&core.timelines, &room_id, private).await {
                            tracing::warn!("Failed to mark {room_id} as read: {e}");
                        }
                        Some(())
                    },
                    |_| Message::Noop,
                );
            }

            // --- Misc ---
            Message::PaginateBack(room_id) => {
                let core = self.core.clone();
                let key = room_id.clone();
                // Big pages while the view doesn't fill, and once a page has
                // shown nothing: what's back there is a stretch of events the
                // view hides (an agent's thread replies and edits), and small
                // pages through it look like scrolling up does nothing.
                let events = if self.messages_underfilled || self.paginate_empty_budget < MAX_EMPTY_PAGES {
                    UNDERFILL_PAGE_EVENTS
                } else {
                    PAGINATE_PAGE_EVENTS
                };
                return Task::perform(
                    async move {
                        // get-or-create also rebuilds a Timeline whose watcher stopped.
                        let client = core.get_client().await.ok()?;
                        let timeline = fluxchat_core::timeline::get_or_create_for_key(
                            &client, &core.timelines, &room_id,
                        ).await.ok()?;
                        // Ok(true): reached the start of the room's history.
                        timeline.paginate_backwards(events).await
                            .map_err(|e| tracing::warn!("Back-pagination failed for {room_id}: {e}"))
                            .ok()
                    },
                    move |outcome| Message::PaginateBackDone(key.clone(), outcome),
                );
            }
            Message::PaginateBackDone(key, outcome) => {
                // The page's rows reach us through the timeline watcher, which
                // may land just after this: judge the page a moment later.
                return Task::perform(
                    async { tokio::time::sleep(PAGINATE_SETTLE).await },
                    move |_| Message::PaginateSettled(key.clone(), outcome),
                );
            }
            Message::PaginateRetry(key, budget) => {
                if self.selected_room_id.as_deref() == Some(key.as_str()) && self.messages_underfilled {
                    return self.start_back_pagination(key, budget);
                }
            }
            Message::TimelineWheelUpAtTop => {
                if let Some(room_id) = self.selected_room_id.clone() {
                    return self.start_back_pagination(room_id, MAX_EMPTY_PAGES);
                }
            }
            Message::PaginateSettled(key, outcome) => {
                self.paginating = false;
                let selected = self.selected_room_id.as_deref() == Some(key.as_str());
                match outcome {
                    Some(true) => {
                        self.history_start.insert(key.clone());
                    }
                    Some(false) => {
                        let still_here = selected && self.last_scroll_offset < PAGINATE_TOP_ZONE;
                        let grew = self.visible_count(&key) > self.paginate_visible_before;
                        // The view still doesn't fill: keep going whether or not
                        // the page showed anything (the scroll event from its
                        // rows arrived while it was in flight and was ignored).
                        if still_here && self.messages_underfilled && self.underfill_pages < MAX_UNDERFILL_PAGES {
                            self.underfill_pages += 1;
                            return self.start_back_pagination(key, MAX_EMPTY_PAGES);
                        }
                        // Nothing visible arrived (a stretch of hidden thread
                        // replies/edits) and we're still at the top: fetch a
                        // few more pages, then wait for the next scroll.
                        if still_here && !grew && self.paginate_empty_budget > 0 {
                            let budget = self.paginate_empty_budget - 1;
                            return self.start_back_pagination(key, budget);
                        }
                    }
                    // Failed. A view that doesn't fill can't be scrolled to
                    // retry, so retry a few times; otherwise the next scroll up does.
                    None if selected && self.messages_underfilled && self.paginate_empty_budget > 0 => {
                        let budget = self.paginate_empty_budget - 1;
                        return Task::perform(
                            async { tokio::time::sleep(PAGINATE_RETRY_DELAY).await },
                            move |_| Message::PaginateRetry(key.clone(), budget),
                        );
                    }
                    // Out of retries (offline, most likely): stop filling by
                    // itself. The list reports again whenever its height
                    // changes ("Loading older messages…" going away is one),
                    // which would start the retries over, for as long as the
                    // view is open. A scroll-up or a reconnect resumes it.
                    None if selected && self.messages_underfilled => {
                        self.underfill_pages = MAX_UNDERFILL_PAGES;
                    }
                    None => {}
                }
                // Looking for a message further back (gallery "Jump to message").
                if let Some(task) = self.continue_jump_search(&key, outcome) {
                    return task;
                }
            }
            Message::ScrollToBottom => {
                self.messages_at_bottom = true;
                self.new_messages_below = false;
                return Task::batch([
                    iced::widget::operation::snap_to_end(crate::view::messages_scrollable_id()),
                    self.update(Message::SendReadReceipt),
                ]);
            }
            Message::MessagesScrolled(viewport) => {
                // Fires on user scrolling and whenever the content size changes.
                // offset = 0 at the top (oldest), increases scrolling down.
                let offset = viewport.absolute_offset().y;
                let content_h = viewport.content_bounds().height;
                let viewport_h = viewport.bounds().height;
                self.messages_viewport_h = viewport_h;
                let max_scroll = (content_h - viewport_h).max(0.0);
                let near_top = offset < PAGINATE_TOP_ZONE;
                // A new scrollable's first report says where it starts (the
                // top), not where the user went: taken as a scroll it emptied
                // the view (rows are only built around where we believe it
                // is) or sent it to the oldest loaded message. Put it back.
                if std::mem::take(&mut self.messages_remounted)
                    && list_astray(self.messages_at_bottom, self.last_scroll_offset, offset, max_scroll)
                {
                    return self.restore_scroll();
                }
                // The user scrolled up (programmatic corrections below record
                // their target in last_scroll_offset first, so they never
                // count). Content resizing alone must not load history, or
                // each small page re-triggers the next one forever.
                let moving_up = offset + 0.5 < self.last_scroll_offset;
                let underfilled = max_scroll < 1.0;
                self.messages_underfilled = underfilled;
                if !underfilled {
                    self.underfill_pages = 0;
                }
                // At the very top a further scroll up can't move the view (so
                // no event here): the wheel listener takes over from there.
                crate::view::set_timeline_at_top((offset < 1.0).then(|| viewport.bounds()));
                let near_bottom = (max_scroll - offset) < NEAR_BOTTOM;

                // Keep the row that was at the top of the viewport in place when
                // content above it changes height: rows above got measured (they
                // were spacer estimates), or history was prepended.
                let anchor = self.virt_anchor.borrow().clone();
                if let Some((key, recorded_top)) = anchor {
                    if let Some(now_top) = self.row_top(&key) {
                        let delta = now_top - recorded_top;
                        if delta.abs() > 0.5 && !(self.messages_at_bottom && near_bottom) {
                            let y = (offset + delta).clamp(0.0, max_scroll);
                            *self.virt_anchor.borrow_mut() = Some((key, now_top));
                            self.last_scroll_offset = y;
                            return iced::widget::operation::scroll_to(
                                crate::view::messages_scrollable_id(),
                                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                            );
                        }
                    }
                }

                // Content grew while we were at the bottom (new message, image
                // loaded) — stay pinned to the bottom.
                if self.messages_at_bottom && !near_bottom && offset >= self.last_scroll_offset - 1.0 {
                    self.last_scroll_offset = offset;
                    return iced::widget::operation::snap_to_end(
                        crate::view::messages_scrollable_id(),
                    );
                }
                let reached_bottom = near_bottom && !self.messages_at_bottom;
                self.messages_at_bottom = near_bottom;
                self.last_scroll_offset = offset;
                if near_bottom {
                    self.new_messages_below = false;
                }
                if reached_bottom {
                    return self.update(Message::SendReadReceipt);
                }
                // Scrolled up into the top zone (or the content doesn't even
                // fill the view): fetch older history.
                if near_top && (moving_up || underfilled) {
                    if let Some(room_id) = self.selected_room_id.clone() {
                        return self.start_back_pagination(room_id, MAX_EMPTY_PAGES);
                    }
                }
            }
            Message::MessagesMounted => {
                self.messages_remounted = true;
                return self.restore_scroll();
            }
            Message::MessagesFit(bounds, _content_height) => {
                // Everything loaded is on screen with room to spare, which the
                // scrollable never reports: without this a short view could
                // not load history at all (nothing to scroll, no scroll event).
                self.messages_remounted = false;
                self.messages_viewport_h = bounds.height;
                self.messages_underfilled = true;
                self.messages_at_bottom = true;
                self.new_messages_below = false;
                self.last_scroll_offset = 0.0;
                // A scroll-up over it asks for more, as at the top of a full list.
                crate::view::set_timeline_at_top(Some(bounds));
                // Not before the view's first rows are in (the placeholder
                // fits too): it reports again when they change its height.
                let loaded = self.selected_room_id.clone().filter(|k| self.messages_by_room.contains_key(k));
                if let Some(room_id) = loaded.filter(|_| self.can_fill(None)) {
                    self.underfill_pages += 1;
                    return self.start_back_pagination(room_id, MAX_EMPTY_PAGES);
                }
            }
            Message::PaneFit(key) => {
                return self.load_older_in_pane(key, true, MAX_EMPTY_PAGES);
            }
            Message::PaneLoadOlder(key) => {
                return self.load_older_in_pane(key, false, MAX_EMPTY_PAGES);
            }
            Message::PanePaged(key, visible_before, budget, outcome) => {
                self.pane_fill.entry(key.clone()).or_default().in_flight = false;
                match outcome {
                    Some(true) => {
                        self.history_start.insert(key);
                    }
                    // Nothing it shows arrived (hidden thread replies, edits):
                    // the list didn't change, so it won't ask again by itself.
                    Some(false) if budget > 0 && self.visible_count(&key) <= visible_before => {
                        return self.load_older_in_pane(key, false, budget - 1);
                    }
                    _ => {}
                }
            }
            Message::ResizeStart(target) => {
                self.resizing = Some(target);
            }
            Message::SidebarDragEnd => {
                crate::dnd::released();
                // Push to talk: held long enough → send now; a tap keeps
                // recording until the next press (then a preview).
                if let Some(pressed) = self.ptt_held.take() {
                    if pressed.elapsed() >= PTT_HOLD && self.voice_recording {
                        let stop = self.update(Message::StopVoiceRecording);
                        return Task::batch([stop, self.update(Message::SendVoiceMessage)]);
                    }
                }
                if self.resizing.take().is_some() {
                    self.layout_dirty = true;
                }
                if let Some(pane) = self.pending_pane_focus.take() {
                    return self.commit_pane_focus(pane);
                }
            }
            Message::NotificationClicked(room_id) => {
                let select = self.update(Message::SelectRoom(room_id));
                let focus = iced::window::oldest().and_then(iced::window::gain_focus);
                return Task::batch([select, focus]);
            }
            Message::UtdHintsResolved(hints) => {
                for (session_id, hint) in hints {
                    self.utd_hints.insert(session_id, hint);
                }
            }
            Message::WindowResized(w, h) => {
                if self.window_size != (w, h) {
                    self.window_size = (w, h);
                    self.layout_dirty = true;
                }
            }
            Message::CursorMoved(x, _y) => {
                use crate::state::ResizeTarget;
                let window_w = self.window_size.0;
                // Width of the panels to the right of a divider (left→right:
                // panes | pins | threads | mentions | members), as view_main
                // lays them out: each with its divider, the member list only
                // with a room open, and its rail when it is hidden. Counted
                // wrong, the divider sits that far from the cursor (the
                // panel jumps when the drag starts).
                let handle = crate::view::RESIZE_HANDLE_WIDTH;
                let room_open = self.selected_room_id.is_some();
                let members = if !room_open {
                    0.0
                } else if self.show_member_list {
                    self.member_list_width + handle
                } else {
                    crate::view::MEMBER_RAIL_WIDTH
                };
                let mentions = if self.mentions_open { self.mentions_width + handle } else { 0.0 };
                let threads = if self.threads_open && room_open { self.thread_list_width + handle } else { 0.0 };
                match self.resizing {
                    Some(ResizeTarget::RoomList) => {
                        self.sidebar_width = (x - 56.0).clamp(150.0, 400.0);
                    }
                    Some(ResizeTarget::Pins) => {
                        self.pins_width = (window_w - members - mentions - threads - x).clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
                    }
                    Some(ResizeTarget::ThreadList) => {
                        self.thread_list_width = (window_w - members - mentions - x).clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
                    }
                    Some(ResizeTarget::Mentions) => {
                        self.mentions_width = (window_w - members - x).clamp(THREAD_LIST_MIN_WIDTH, THREAD_LIST_MAX_WIDTH);
                    }
                    Some(ResizeTarget::MemberList) => {
                        self.member_list_width = (window_w - x).clamp(MEMBER_LIST_MIN_WIDTH, MEMBER_LIST_MAX_WIDTH);
                    }
                    None => {}
                }
            }
            Message::OpenUrl(url) => {
                if let Some((target, event, via)) = parse_matrix_to(&url) {
                    return self.update(Message::OpenMatrixLink(target, event, via));
                }
                // Links come from other people's messages: only hand web and
                // mail links to the OS (not file://, app schemes, …).
                let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
                if matches!(scheme.as_str(), "http" | "https" | "mailto") {
                    if let Err(e) = open::that(&url) {
                        return self.update(Message::ShowError(format!("Couldn't open link: {e}")));
                    }
                } else {
                    return self.update(Message::ShowError(format!("Not opening a {scheme}: link")));
                }
            }
            Message::OpenMatrixLink(target, event, via) => {
                if target.starts_with('@') {
                    return self.update(Message::OpenModal(crate::state::Modal::Profile { user_id: target }));
                }
                if target.starts_with('#') {
                    // Aliases resolve on the server (room names aren't aliases).
                    let core = self.core.clone();
                    return Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            fluxchat_core::rooms::resolve_alias(&client, &target).await
                                .map_err(|_| target)
                        },
                        move |result| match result {
                            Ok((room_id, servers)) => Message::OpenMatrixLink(room_id, event.clone(), servers),
                            // Unresolvable here: let the join try (it reports errors).
                            Err(alias) => Message::OpenModal(crate::state::Modal::ConfirmJoin { target: alias, via: via.clone() }),
                        },
                    );
                }
                if self.rooms.iter().any(|r| r.room_id == target) {
                    return match event {
                        Some(event_id) => self.update(Message::OpenMention(target, event_id)),
                        None => self.update(Message::SelectRoom(target)),
                    };
                }
                // A space we're in: show it. (Not a room, so it fell through
                // to "Join?", and joining opened the space as a chat.)
                if self.spaces.iter().any(|s| s.room_id == target) {
                    return self.update(Message::SelectSpace(Some(target)));
                }
                self.modal = Some(crate::state::Modal::ConfirmJoin { target, via });
            }
            Message::Escape => {
                // Priority: quick switcher > overflow > completions > modal > panels > reply/edit
                if self.quick_switcher_open {
                    self.quick_switcher_open = false;
                } else if self.search_open {
                    self.search_open = false;
                    self.search_results.clear();
                    self.search_selected = None;
                    self.highlight_event_id = None;
                } else if self.selection.anchor.is_some() {
                    self.selection = Default::default();
                } else if self.context_menu.is_some() {
                    self.context_menu = None;
                } else if !self.cmd_completions.is_empty() {
                    self.cmd_completions.clear();
                } else if !self.mention_completions.is_empty() {
                    self.mention_completions.clear();
                } else if !self.emoji_completions.is_empty() {
                    self.emoji_completions.clear();
                } else if self.modal.is_some() {
                    // As the close button does: Settings' mic test would
                    // otherwise keep the microphone open behind a closed dialog.
                    return self.update(Message::CloseModal);
                } else if self.tmux_prefix {
                    crate::panes::PREFIX_ARMED.store(false, std::sync::atomic::Ordering::Relaxed);
                    self.tmux_prefix = false;
                } else if self.pins_open {
                    self.pins_open = false;
                } else if self.mentions_open {
                    return self.update(Message::ToggleMentions);
                } else if self.threads_open {
                    self.threads_open = false;
                } else if self.notices_open {
                    self.notices_open = false;
                } else if self.gifs_open {
                    self.gifs_open = false;
                } else if self.emoji_open {
                    self.emoji_open = false;
                } else if self.help_text.is_some() {
                    self.help_text = None;
                } else if self.reply_to.is_some() {
                    self.reply_to = None;
                } else if self.edit_event.is_some() {
                    self.edit_event = None;
                    self.input_text.clear();
                    self.input_content = iced::widget::text_editor::Content::new();
                } else if let Some(back) = self.escape_to_room() {
                    return back;
                }
            }
            Message::CloseRequested => {
                // Save what Tick would have, and leave a call: its membership
                // would otherwise show us in it for hours (it expires after 4 h).
                self.flush_layout();
                crate::update_call::set_call_on_exit(&self.core, None);
                let leave = self.call_room_id.take().map(|room_id| {
                    if let Some(tx) = self.call_disconnect_tx.take() {
                        let _ = tx.send(true);
                    }
                    let core = self.core.clone();
                    Task::perform(
                        async move {
                            // Never let a slow server keep the app open.
                            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                                if let Ok(client) = core.get_client().await {
                                    let _ = fluxchat_core::rtc::leave_call(&client, &room_id).await;
                                }
                            }).await;
                        },
                        |_| Message::Noop,
                    )
                });
                return leave.unwrap_or_else(Task::none).chain(iced::exit());
            }
            Message::Tick => {
                self.flush_layout();
                self.expire_error_notice(std::time::Instant::now());
                self.sweep_stalled_runs();
                self.flush_run_texts();
                let fetch_texts = self.fetch_run_texts();
                if self.sync_running {
                    let mut tasks = Vec::new();
                    self.tick_count = self.tick_count.wrapping_add(1);
                    let slow_tick = self.tick_count.is_multiple_of(SLOW_TICK_EVERY);

                    if slow_tick {
                        tasks.push(self.release_idle_rooms());
                    }

                    // Refresh invites as a fallback (the room list watcher
                    // normally delivers them).
                    if slow_tick {
                        let core_inv = self.core.clone();
                        tasks.push(Task::perform(
                            async move {
                                let client = core_inv.get_client().await.ok()?;
                                let invited = fluxchat_core::rooms::get_invited_rooms(&client).await.ok()?;
                                Some(invited)
                            },
                            |result| match result {
                                Some(invited) => Message::InvitesRefreshed(invited),
                                None => Message::Noop,
                            },
                        ));
                    }

                    // Clear stale typing indicators (timeout after 10s)
                    self.typing_by_room.retain(|_, (_, updated)| updated.elapsed().as_secs() < 10);

                    // Refresh member list for presence/status changes. Joins and
                    // leaves trigger an immediate reload from MessagesUpdated.
                    // Only while it's on screen: each reload also asks every
                    // member's server for presence (small rooms).
                    if slow_tick && self.show_member_list {
                        if let Some(room_id) = self.selected_room_id.clone() {
                            tasks.push(self.reload_members(room_id));
                        }
                    }

                    // Lag meter: time a trivial authenticated request.
                    if slow_tick && self.lag_ping_due() {
                        let core = self.core.clone();
                        tasks.push(Task::perform(
                            async move {
                                let client = core.get_client().await.ok()?;
                                let start = std::time::Instant::now();
                                client.whoami().await.ok()?;
                                Some(start.elapsed().as_millis() as u64)
                            },
                            |ms| match ms {
                                Some(ms) => Message::SyncEvent(SyncEvent::SyncLag(ms.max(1))),
                                None => Message::LagPingFailed,
                            },
                        ));
                    }

                    // Scan all rooms for active calls (sidebar indicators)
                    if slow_tick {
                        let core3 = self.core.clone();
                        let room_ids: Vec<String> = self.rooms.iter().map(|r| r.room_id.clone()).collect();
                        tasks.push(Task::perform(
                            async move {
                                let client = core3.get_client().await.ok()?;
                                let mut rooms_with_calls = std::collections::HashSet::new();
                                for rid in &room_ids {
                                    if fluxchat_core::rtc::has_active_call(&client, rid).await {
                                        rooms_with_calls.insert(rid.clone());
                                    }
                                }
                                Some(rooms_with_calls)
                            },
                            |result| match result {
                                Some(rooms) => Message::CallRoomsWithCallsUpdated(rooms),
                                None => Message::Noop,
                            },
                        ));
                    }

                    // Load participants for selected room (join banner)
                    if let Some(ref room_id) = self.selected_room_id {
                        let core4 = self.core.clone();
                        let rid = room_id.clone();
                        let is_connected = self.call_state == fluxchat_core::rtc::CallConnectionState::Connected;
                        if !is_connected {
                            tasks.push(Task::perform(
                                async move {
                                    let client = core4.get_client().await.ok()?;
                                    let participants = fluxchat_core::rtc::get_call_members(&client, &rid).await.ok()?;
                                    Some((rid, participants))
                                },
                                |result| match result {
                                    Some((rid, participants)) => Message::CallParticipantsUpdated(rid, participants),
                                    None => Message::Noop,
                                },
                            ));
                        }
                    }

                    tasks.push(fetch_texts);
                    return Task::batch(tasks);
                }
                return fetch_texts;
            }
            // --- Ask several agents, compare (compare.rs) ---
            msg @ (Message::ToggleCompare(_) | Message::OpenCompare(_) | Message::CompareOpenThreads) => {
                if let Some(task) = self.handle_compare_message(msg) {
                    return task;
                }
            }
            // --- Agent budgets (budgets.rs) ---
            msg @ (Message::BudgetSendAnyway(_) | Message::BudgetCancel
                | Message::BudgetInput(..) | Message::BudgetPeriod(..)) => {
                if let Some(task) = self.handle_budget_message(msg) {
                    return task;
                }
            }
            // --- Media gallery (update_gallery.rs) ---
            msg @ (Message::OpenGallery(_) | Message::GalleryTabChanged(_)
                | Message::GalleryPageLoaded(..) | Message::GalleryScrolled(..)
                | Message::GalleryLoadMore | Message::GalleryOpen(_)
                | Message::GalleryStep(_) | Message::GalleryJump(_)) => {
                if let Some(task) = self.handle_gallery_message(msg) {
                    return task;
                }
            }
            // --- Room settings: security & roles (update_room_admin.rs) ---
            msg @ (Message::RoomSettingsTabChanged(_) | Message::RoomSecurityLoaded(..)
                | Message::RoomPermsLoaded(..) | Message::SetJoinMode(_)
                | Message::SetHistoryMode(_) | Message::SetGuestAccess(_)
                | Message::SetInDirectory(_) | Message::SetPermission(..)
                | Message::RoomAdminDone(..) | Message::RoomAdvancedLoaded(..)
                | Message::RoomAliasInputChanged(_) | Message::AddRoomAlias | Message::RoomBridgesLoaded(..)
                | Message::RemoveRoomAlias(_) | Message::SetMainAlias(_)
                | Message::SetAliasPublished(..) | Message::ConfirmRoomUpgrade(_)
                | Message::RoomUpgraded(..) | Message::JoinRequestsWatching(..)
                | Message::JoinRequestsUpdated(..) | Message::ToggleJoinRequests
                | Message::RespondJoinRequest(..) | Message::JoinRequestFailed(..)) => {
                if let Some(task) = self.handle_room_admin_message(msg) {
                    return task;
                }
            }
            // --- Panes & windows (delegated to panes.rs) ---
            msg @ (Message::PaneClicked(_) | Message::PaneFocus(_) | Message::FillPane(..) | Message::InView(..) | Message::PaneResized(_) | Message::PaneDragged(_)
                | Message::PaneSplit(_) | Message::PaneClose(_) | Message::PaneZoom
                | Message::PaneFocusDirection(_) | Message::PaneCycle
                | Message::WindowNew | Message::WindowSelect(_) | Message::WindowNext
                | Message::WindowPrev | Message::WindowClose
                | Message::PaneInputAction(..) | Message::PaneSend(_) | Message::DropOnPane(..)
                | Message::TmuxPrefix | Message::TmuxKey(_)) => {
                if let Some(task) = self.handle_pane_message(msg) {
                    return task;
                }
            }
            // --- Space dialog (delegated to update_spaces.rs) ---
            msg @ (Message::OpenSpaceDetails(_) | Message::SpaceDetailsLoaded(..)
                | Message::SpaceTabChanged(_) | Message::SpaceFilterChanged(_)
                | Message::SpaceToggleAdding | Message::SpaceAddChild(..)
                | Message::SpaceAskRemove(_) | Message::SpaceRemoveChild(..)
                | Message::SpaceJoinChild(..) | Message::SpaceChildOpDone(..)
                | Message::SpaceNameChanged(_) | Message::SpaceTopicChanged(_)
                | Message::SpaceSaveDetails(_) | Message::SpaceUploadAvatar(_)
                | Message::SpaceRemoveAvatar(_) | Message::SpaceDetailsSaved(..)
                | Message::SpaceCreateRoom(_) | Message::SpaceOpenChild(_)) => {
                if let Some(task) = self.handle_space_message(msg) {
                    return task;
                }
            }
            // --- Calls/RTC (delegated to update_call.rs) ---
            msg @ (Message::CallJoin(_) | Message::CallJoinResult(_) | Message::CallConnected
                | Message::CallDisconnected(_) | Message::CallError(_) | Message::CallLeave
                | Message::CallParticipantJoined(_) | Message::CallParticipantLeft(_)
                | Message::CallParticipantsUpdated(_, _) | Message::CallToggleMic
                | Message::CallRoomsWithCallsUpdated(_)) => {
                if let Some(task) = self.handle_call_message(msg) {
                    return task;
                }
            }

            Message::SetPrefs(prefs) => {
                let prefs = *prefs;
                let presence_changed = prefs.share_presence != self.prefs.share_presence;
                let render_changed = prefs.big_emoji != self.prefs.big_emoji
                    || prefs.expand_code_blocks != self.prefs.expand_code_blocks;
                let input_changed = prefs.audio_input != self.prefs.audio_input;
                self.prefs = prefs;
                fluxchat_core::audio_devices::set_audio_prefs(self.prefs.audio());
                // Restart a running mic test on the newly chosen device.
                if input_changed && self.mic_test.is_some() {
                    self.mic_test = fluxchat_core::audio_devices::MicTest::start().ok();
                }
                if let Ok(json) = serde_json::to_string(&self.prefs) {
                    let _ = self.core.db.set_setting(crate::prefs::PREFS_KEY, &json);
                }
                if render_changed {
                    self.body_cache.clear();
                    self.row_heights.borrow_mut().clear();
                }
                if presence_changed {
                    return self.sync_own_presence();
                }
            }
            Message::NotifyRulesLoaded(result) => match result {
                Ok(rules) => self.notify_rules = Some(rules),
                Err(e) => return self.update(Message::ShowError(format!("Couldn't load notification rules: {e}"))),
            },
            Message::SetDefaultNotify(dm, level) => {
                if let Some(r) = self.notify_rules.as_mut() {
                    if dm { r.dms = level } else { r.groups = level }
                }
                return self.notify_rule_change(move |c| async move {
                    fluxchat_core::notify_rules::set_default_level(&c, dm, level).await
                });
            }
            Message::SetNotifyToggle(toggle, on) => {
                if let Some(r) = self.notify_rules.as_mut() {
                    use fluxchat_core::notify_rules::NotifyToggle as T;
                    match toggle {
                        T::MentionMe => r.mention_me = on,
                        T::MentionRoom => r.mention_room = on,
                        T::Invites => r.invites = on,
                        T::Calls => r.calls = on,
                        T::BotNotices => r.bot_notices = on,
                        T::RoomUpgrades => r.room_upgrades = on,
                    }
                }
                return self.notify_rule_change(move |c| async move {
                    fluxchat_core::notify_rules::set_toggle(&c, toggle, on).await
                });
            }
            Message::KeywordInputChanged(s) => {
                self.keyword_input = s;
            }
            Message::AddKeyword => {
                let kw = self.keyword_input.trim().to_string();
                if kw.is_empty() {
                    return Task::none();
                }
                self.keyword_input.clear();
                if let Some(r) = self.notify_rules.as_mut() {
                    if !r.keywords.contains(&kw) {
                        r.keywords.push(kw.clone());
                    }
                }
                return self.notify_rule_change(move |c| async move {
                    fluxchat_core::notify_rules::add_keyword(&c, &kw).await
                });
            }
            Message::RemoveKeyword(kw) => {
                if let Some(r) = self.notify_rules.as_mut() {
                    r.keywords.retain(|k| *k != kw);
                }
                return self.notify_rule_change(move |c| async move {
                    fluxchat_core::notify_rules::remove_keyword(&c, &kw).await
                });
            }
            Message::NotifyRuleDone(err) => {
                // Reload so the controls reflect the server.
                let reload = self.load_notify_rules();
                return match err {
                    Some(e) => Task::batch([reload, self.update(Message::ShowError(format!("Couldn't save: {e}")))]),
                    None => reload,
                };
            }
            Message::AudioDevicesLoaded(inputs, outputs) => {
                self.audio_inputs = inputs;
                self.audio_outputs = outputs;
            }
            Message::ToggleMicTest => {
                if self.mic_test.take().is_none() {
                    match fluxchat_core::audio_devices::MicTest::start() {
                        Ok(test) => self.mic_test = Some(test),
                        Err(e) => return self.update(Message::ShowError(e)),
                    }
                }
                self.mic_level = 0.0;
                self.mic_blocked = false;
            }
            Message::MicLevelTick => {
                self.mic_level = self.mic_test.as_ref().map(|t| t.level()).unwrap_or(0.0);
                self.mic_blocked = self.mic_test.as_ref().is_some_and(|t| t.blocked());
            }
            Message::SetCompactMode(on) => {
                self.compact_mode = on;
                let _ = self.core.db.set_setting("compact_mode", if on { "true" } else { "false" });
                self.row_heights.borrow_mut().clear();
            }
            Message::SetShowJoinPart(on) => {
                self.show_joinpart = on;
                let _ = self.core.db.set_setting("show_joinpart", if on { "true" } else { "false" });
            }
            Message::Batch(messages) => {
                let tasks: Vec<Task<Message>> = messages.into_iter().map(|m| self.update(m)).collect();
                return Task::batch(tasks);
            }
            Message::UrlPreviewFailed(url) => {
                // Left alone for a while. Only dropped from the pending set,
                // it was asked for again on every timeline update — each URL
                // without a preview, which is all of them where the server
                // has previews turned off.
                self.note_preview_miss(url, true);
            }
            Message::RecentRoom(step) => {
                // Rooms left since they were used are not stops on the way.
                let joined: std::collections::HashSet<&str> = self.rooms.iter().map(|r| r.room_id.as_str()).collect();
                self.recent_rooms.retain(|r| joined.contains(r.as_str()));
                let n = self.recent_rooms.len() as i32;
                if n < 2 {
                    return Task::none();
                }
                // The first press goes to the room before this one.
                let at = self.recent_cycle.unwrap_or(0) as i32;
                let next = (at + step).rem_euclid(n) as usize;
                self.recent_cycle = Some(next);
                crate::view::set_recent_cycling(true);
                let room = self.recent_rooms[next].clone();
                return self.update(Message::SelectRoom(room));
            }
            Message::RecentRoomCommit => {
                // `update` moves the room it stopped on to the front.
                self.recent_cycle = None;
                crate::view::set_recent_cycling(false);
            }
            Message::CloseView => {
                if self.window().grid.len() > 1 || self.windows.len() > 1 {
                    return self.update(Message::PaneClose(None));
                }
                // One pane, one window: the side panel opened last-to-first
                // as they sit on screen (pins, threads, mentions).
                if self.mentions_open {
                    return self.update(Message::ToggleMentions);
                }
                if self.threads_open {
                    return self.update(Message::ToggleThreads);
                }
                if self.pins_open {
                    return self.update(Message::TogglePins);
                }
            }
            Message::OpenDataDir => {
                // <data dir>/fluxchat/logs/fluxchat.log
                let dir = crate::logfile::path().and_then(|p| p.parent().and_then(|logs| logs.parent()).map(|d| d.to_path_buf()));
                match dir {
                    Some(dir) => {
                        if let Err(e) = open::that(&dir) {
                            return self.update(Message::ShowError(format!("Couldn't open {}: {e}", dir.display())));
                        }
                    }
                    None => return self.update(Message::ShowError("This system has no data folder".into())),
                }
            }
            Message::ClearMediaCache => {
                let core = self.core.clone();
                return Task::perform(
                    async move {
                        // Deleting and compacting a few hundred MB takes a moment.
                        tokio::task::spawn_blocking(move || core.db.clear_media_cache()).await.unwrap_or(0)
                    },
                    Message::MediaCacheCleared,
                );
            }
            Message::MediaCacheCleared(bytes) => {
                self.media_cache_cleared = Some(bytes);
            }
            Message::LagPingFailed => {
                // Each failure in a row doubles the wait, up to ten minutes.
                self.lag_failures = self.lag_failures.saturating_add(1);
                self.lag_sit_out = (1u32 << self.lag_failures.min(5)).saturating_sub(1).min(LAG_SIT_OUT_MAX);
            }
            Message::UrlPreviewUnreachable(url) => {
                // Not the URL's fault: soon again, and not counted against it.
                self.note_preview_miss(url, false);
            }
            Message::ShowMoreMembers => {
                if let Some(key) = self.selected_room_id.clone() {
                    let rows = self.member_rows_shown() + crate::view_members::MEMBER_ROWS_MORE;
                    self.member_rows = Some((key, rows));
                }
            }
            Message::Noop => {}
        }

        Task::none()
    }

    /// Recompute the slash-command and @mention completion lists for the input.
    fn update_completions(&mut self, text: &str) {
        // Skip escaped `//` literal messages
        if text.starts_with('/') && !text.starts_with("//") && !text.contains(' ') {
            let harness = self.selected_room_id.as_deref().and_then(|k| self.agent_harness(k)).map(|(_, h)| h);
            self.cmd_completions = match harness {
                Some(h) => crate::agents::completions(&h, text),
                None => crate::commands::autocomplete_entries(text).into_iter()
                    .map(|(n, d)| (n.to_string(), d.to_string()))
                    .collect(),
            };
            self.cmd_completion_idx = 0;
        } else {
            self.cmd_completions.clear();
        }

        let mention_query = text.rfind('@').map(|at| &text[at + 1..])
            .filter(|after_at| !after_at.is_empty() && !after_at.contains(' '))
            .map(str::to_lowercase);
        let members = self.selected_room_id.as_ref()
            .and_then(|room_id| self.members_by_room.get(room_id));
        // :shortcode emoji completion — at least two characters after a colon
        // that starts the text or follows whitespace.
        let emoji_query = text.rfind(':').filter(|_| self.prefs.emoji_suggestions).and_then(|colon| {
            let before_ok = colon == 0 || text[..colon].ends_with(char::is_whitespace);
            let after = &text[colon + 1..];
            (before_ok && after.len() >= 2 && after.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '+' || c == '-'))
                .then(|| after.to_lowercase())
        });
        match emoji_query {
            Some(query) => {
                self.emoji_completions = emojis::iter()
                    .filter_map(|e| {
                        e.shortcodes().find(|sc| sc.starts_with(&query))
                            .map(|sc| (e.as_str().to_string(), sc.to_string()))
                    })
                    .take(8)
                    .collect();
                self.emoji_completion_idx = 0;
            }
            None => self.emoji_completions.clear(),
        }

        match (mention_query, members) {
            (Some(query), Some(members)) => {
                self.mention_completions = members
                    .iter()
                    .filter(|m| m.display_name.to_lowercase().contains(&query))
                    .take(8)
                    .map(|m| (m.user_id.clone(), m.display_name.clone()))
                    .collect();
                self.mention_completion_idx = 0;
            }
            _ => self.mention_completions.clear(),
        }
    }

    /// The room the current view belongs to (a thread view's parent room).
    pub(crate) fn active_real_room(&self) -> Option<&str> {
        self.selected_room_id.as_deref().map(fluxchat_core::timeline::real_room_id)
    }

    /// Send the pending attachments into the current view, one message
    /// each and in order, the first carrying whatever is typed in the
    /// composer as its caption (and the pending reply, if any).
    fn send_pending_upload(&mut self) -> Task<Message> {
        let Some(key) = self.selected_room_id.clone() else { return Task::none() };
        if self.upload_pending.is_empty() {
            return Task::none();
        }
        let files = std::mem::take(&mut self.upload_pending);
        let mut caption = std::mem::take(&mut self.input_text);
        if caption.starts_with("//") {
            caption.remove(0);
        }
        self.input_content = iced::widget::text_editor::Content::new();
        self.drafts.remove(&key);
        self.help_text = None;
        self.cmd_completions.clear();
        self.mention_completions.clear();
        let reply_to = self.reply_to.take().map(|(event_id, _, _)| event_id);
        let core = self.core.clone();
        let send = Task::perform(
            async move {
                let client = core.get_client().await.map_err(|e| e.to_string())?;
                // One after the other: the room's send queue keeps them in
                // this order. The caption and reply go with the first file
                // that is queued, so a file that failed doesn't take them.
                let mut caption = Some(caption);
                let mut reply_to = reply_to;
                let mut failed = Vec::new();
                for (name, mime, data) in files {
                    match fluxchat_core::timeline::send_attachment(
                        &client, &core.timelines, &key, &name, &mime, data,
                        caption.as_deref(), reply_to.as_deref(),
                    ).await {
                        Ok(()) => {
                            caption = None;
                            reply_to = None;
                        }
                        Err(e) => failed.push(format!("{name}: {e}")),
                    }
                }
                if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
            },
            |r| match r {
                Ok(()) => Message::Noop,
                Err(e) => Message::UploadFailed(e),
            },
        );
        let snap = iced::widget::operation::snap_to_end(crate::view::messages_scrollable_id());
        Task::batch([send, iced::widget::operation::focus(crate::view::input_id()), snap])
    }

    /// An error notice goes once it has been read (`ERROR_NOTICE_FOR`); a
    /// notice that took its place since is left alone.
    pub(crate) fn expire_error_notice(&mut self, now: std::time::Instant) {
        let Some((text, at)) = &self.error_notice else { return };
        if now.duration_since(*at) < ERROR_NOTICE_FOR {
            return;
        }
        if self.help_text.as_ref() == Some(text) {
            self.help_text = None;
        }
        self.error_notice = None;
    }

    /// The room a slow join was waiting for, once sync lists it (and whether
    /// it is a space): taken, with the "still joining" notice.
    fn joined_pending_room(&mut self) -> Option<(String, bool)> {
        let waiting = self.pending_join.as_deref()?;
        let is_space = if self.rooms.iter().any(|r| r.room_id == waiting) {
            false
        } else if self.spaces.iter().any(|r| r.room_id == waiting) {
            true
        } else {
            return None;
        };
        let room_id = self.pending_join.take()?;
        if self.help_text.as_deref().is_some_and(|t| t.starts_with("Still joining")) {
            self.help_text = None;
        }
        Some((room_id, is_space))
    }

    /// Put rooms we just added to a space in it, until the room list (built
    /// from the space's synced m.space.child events) shows them there itself.
    pub(crate) fn apply_pending_space_links(&mut self) {
        let spaces = &self.spaces;
        self.pending_space_links.retain(|room_id, space_id| {
            let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == *room_id) else {
                return true; // not listed yet
            };
            if room.space_id.is_some() {
                return false; // the server's state has caught up
            }
            room.space_name = spaces.iter().find(|s| s.room_id == *space_id).map(|s| s.name.clone());
            room.space_id = Some(space_id.clone());
            true
        });
    }

    /// Flip a room's favourite tag: at once in the list (kept over rebuilds
    /// by `pending_favourites` until sync shows it), then on the server.
    fn toggle_favourite(&mut self, room_id: String) -> Task<Message> {
        let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == room_id) else {
            return Task::none();
        };
        room.is_favourite = !room.is_favourite;
        let new_fav = room.is_favourite;
        self.pending_favourites.insert(room_id.clone(), new_fav);
        let core = self.core.clone();
        Task::perform(
            async move {
                let result = match core.get_client().await {
                    Ok(client) => fluxchat_core::rooms::set_room_favourite(&client, &room_id, new_fav).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                (room_id, new_fav, result)
            },
            |(room_id, fav, r)| Message::FavouriteSet(room_id, fav, r),
        )
    }

    /// Keep favourite toggles over room-list rebuilds until the synced list
    /// shows the new tag itself.
    pub(crate) fn apply_pending_favourites(&mut self) {
        self.pending_favourites.retain(|room_id, want| {
            let Some(room) = self.rooms.iter_mut().find(|r| r.room_id == *room_id) else {
                return true; // not listed (yet)
            };
            if room.is_favourite == *want {
                return false; // sync has caught up
            }
            room.is_favourite = *want;
            true
        });
    }

    /// Accept (or decline) every pending invite, one after another, without
    /// switching rooms. Failures are reported together.
    fn bulk_invites(&mut self, accept: bool) -> Task<Message> {
        self.decline_all_armed = false;
        let rooms: Vec<(String, String)> = std::mem::take(&mut self.invited_rooms).into_iter()
            .map(|r| (r.room_id, r.name))
            .collect();
        let core = self.core.clone();
        Task::perform(
            async move {
                let client = match core.get_client().await {
                    Ok(c) => c,
                    Err(e) => return rooms.into_iter().map(|(_, name)| (name, e.to_string())).collect(),
                };
                let mut failed = Vec::new();
                for (room_id, name) in rooms {
                    let result = if accept {
                        fluxchat_core::rooms::accept_invite(&client, &room_id).await
                    } else {
                        fluxchat_core::rooms::reject_invite(&client, &room_id).await
                    };
                    if let Err(e) = result {
                        failed.push((name, e.to_string()));
                    }
                }
                failed
            },
            Message::InvitesBulkDone,
        )
    }

    /// Load the account-wide notification rules.
    pub(crate) fn load_notify_rules(&self) -> Task<Message> {
        let core = self.core.clone();
        Task::perform(
            async move {
                let client = core.get_client().await.map_err(|e| e.to_string())?;
                fluxchat_core::notify_rules::notify_rules(&client).await.map_err(|e| e.to_string())
            },
            Message::NotifyRulesLoaded,
        )
    }

    /// Apply a notification-rule change on the server.
    fn notify_rule_change<F, Fut>(&self, change: F) -> Task<Message>
    where
        F: FnOnce(fluxchat_core::Client) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), fluxchat_core::AppError>> + Send + 'static,
    {
        let core = self.core.clone();
        Task::perform(
            async move {
                match core.get_client().await {
                    Ok(client) => change(client).await.err().map(|e| e.to_string()),
                    Err(e) => Some(e.to_string()),
                }
            },
            Message::NotifyRuleDone,
        )
    }

    /// Tell the server whether we're sharing presence (Preferences → Privacy).
    pub(crate) fn sync_own_presence(&self) -> Task<Message> {
        let core = self.core.clone();
        let online = self.prefs.share_presence;
        Task::perform(
            async move {
                let client = core.get_client().await.map_err(|e| e.to_string())?;
                fluxchat_core::messages::set_own_presence(&client, online).await.map_err(|e| e.to_string())
            },
            |r| match r {
                Ok(()) => Message::Noop,
                Err(e) => Message::ShowError(e),
            },
        )
    }

    /// Room Settings data not kept in `RoomInfo`: notification mode and
    /// every space the room is in.
    fn load_room_settings_extras(&self, room_id: String) -> Task<Message> {
        let core = self.core.clone();
        Task::perform(
            async move {
                let client = core.get_client().await.ok()?;
                let (mode, spaces, manageable) = tokio::join!(
                    fluxchat_core::rooms::get_notification_mode(&client, &room_id),
                    fluxchat_core::spaces::parent_spaces(&client, &room_id),
                    fluxchat_core::spaces::manageable_spaces(&client),
                );
                Some((room_id, mode.unwrap_or_else(|_| "all".into()), spaces, manageable))
            },
            |r| match r {
                Some((rid, mode, spaces, manageable)) => Message::Batch(vec![
                    Message::RoomNotifyModeLoaded(rid.clone(), mode),
                    Message::RoomParentSpacesLoaded(rid, spaces, manageable),
                ]),
                None => Message::Noop,
            },
        )
    }

    /// Spawn full-size image fetches for message images.
    /// Extract selected text across messages for Ctrl+C copy.
    fn extract_selection_text(&self) -> Option<String> {
        let anchor = self.selection.anchor.as_ref()?;
        let cursor = self.selection.cursor.as_ref()?;

        let room_id = self.selected_room_id.as_ref()?;
        let messages = self.messages_by_room.get(room_id)?;

        let anchor_idx = messages.iter().position(|m| m.event_id == anchor.widget_id.event_id)?;
        let cursor_idx = messages.iter().position(|m| m.event_id == cursor.widget_id.event_id)?;
        let key = |idx: usize, a: &crate::selectable_text::GlobalSelectionAnchor| {
            (idx, a.widget_id.part_index, a.line, a.index)
        };
        let (start, end) = if key(anchor_idx, anchor) <= key(cursor_idx, cursor) {
            ((anchor_idx, anchor), (cursor_idx, cursor))
        } else {
            ((cursor_idx, cursor), (anchor_idx, anchor))
        };

        // Each message's parts as rendered (recorded by the view while the
        // selection exists); the body for rows that weren't on screen.
        let texts = self.selection_texts.borrow();
        let mut result = String::new();
        for (i, msg) in messages.iter().enumerate().take(end.0 + 1).skip(start.0) {
            let mut parts: Vec<(usize, &str)> = texts.iter()
                .filter(|(id, _)| id.event_id == msg.event_id)
                .map(|(id, text)| (id.part_index, text.as_str()))
                .collect();
            parts.sort_by_key(|&(part, _)| part);
            if parts.is_empty() {
                parts.push((0, msg.body.as_str()));
            }
            for (part, text) in parts {
                let at = (i, part);
                if at < (start.0, start.1.widget_id.part_index) || at > (end.0, end.1.widget_id.part_index) {
                    continue;
                }
                let from = if at == (start.0, start.1.widget_id.part_index) {
                    line_index_to_offset(text, start.1.line, start.1.index)
                } else {
                    0
                };
                let to = if at == (end.0, end.1.widget_id.part_index) {
                    line_index_to_offset(text, end.1.line, end.1.index)
                } else {
                    text.len()
                };
                if !result.is_empty() && !result.ends_with('\n') {
                    result.push('\n');
                }
                if from < to {
                    result.push_str(&text[from..to]);
                }
            }
        }

        let result = result.trim_end_matches('\n');
        if result.is_empty() { None } else { Some(result.to_string()) }
    }

    /// Whether this slow tick times a request for the lag meter. Not while
    /// sync itself says the connection is down (it retries with its own
    /// backoff, and the status bar already says so), and after a failed
    /// ping only every so often.
    fn lag_ping_due(&mut self) -> bool {
        if self.sync_status.is_some() {
            return false;
        }
        if self.lag_sit_out > 0 {
            self.lag_sit_out -= 1;
            return false;
        }
        true
    }

}

/// Recently used rooms remembered for Ctrl+Tab.
const RECENT_ROOMS_KEPT: usize = 20;

/// The most slow ticks (30 s each) a failing lag ping sits out: ten minutes.
const LAG_SIT_OUT_MAX: u32 = 19;

/// Convert (line, byte_index) in a multi-line string to a flat byte offset.
fn line_index_to_offset(text: &str, line: usize, index: usize) -> usize {
    let mut offset = 0;
    for (i, text_line) in text.split('\n').enumerate() {
        if i == line {
            // Within the line, and never inside a character
            return text.floor_char_boundary(offset + index.min(text_line.len()));
        }
        offset += text_line.len() + 1; // +1 for the \n
    }
    text.len()
}

/// A video message's thumbnail, fetched through its event so an encrypted
/// one decrypts. (`get_event_media_bytes` gives a message's own media: for a
/// video the whole video, which used to stand in for the thumbnail — every
/// video on screen downloaded in full, for a picture that couldn't draw.)
async fn video_thumbnail_bytes(client: &matrix_sdk::Client, room_id: &str, event_id: &str) -> Option<Vec<u8>> {
    use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
    let room = client.get_room(&matrix_sdk::ruma::RoomId::parse(room_id).ok()?)?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).ok()?;
    let event = room.event(&event_id, None).await.ok()?;
    let source = video_thumbnail_source(&event.raw().deserialize().ok()?)?;
    let request = MediaRequestParameters { source, format: MediaFormat::File };
    client.media().get_media_content(&request, false).await.ok()
}

/// Parse a `https://matrix.to/#/<id>[/<event>][?via=…]` link into
/// (room id / alias / user id, event id, via servers), percent-decoded.
fn parse_matrix_to(url: &str) -> Option<(String, Option<String>, Vec<String>)> {
    let rest = url.strip_prefix("https://matrix.to/#/")?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.split('/').map(percent_decode).filter(|p| !p.is_empty());
    let target = parts.next()?;
    if !target.starts_with(['!', '#', '@']) {
        return None;
    }
    let event = parts.next().filter(|e| e.starts_with('$'));
    let via = query.split('&')
        .filter_map(|kv| kv.strip_prefix("via="))
        .map(percent_decode)
        .filter(|s| !s.is_empty())
        .collect();
    Some((target, event, via))
}

/// Decode `%XX` escapes (invalid escapes are kept as-is).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // Bytes, not a str slice: a multi-byte char after `%` isn't a boundary.
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
