use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use fluxchat_core::{
    AppState, MemberInfo, MessageInfo, RoomInfo, VerificationInfo,
};

/// Channel for timeline diff stream watcher to send updates back to the Iced event loop.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1200.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;

/// Read the persisted window size ("WxH"), if any.
pub fn saved_window_size(db: &fluxchat_core::AppDb) -> Option<(f32, f32)> {
    let value = db.get_setting("window_size")?;
    let (w, h) = value.split_once('x')?;
    let (w, h) = (w.parse::<f32>().ok()?, h.parse::<f32>().ok()?);
    (w >= 400.0 && h >= 300.0).then_some((w, h))
}

pub type TimelineUpdateTx = tokio::sync::mpsc::UnboundedSender<crate::message::Message>;
pub type TimelineUpdateRx = tokio::sync::mpsc::UnboundedReceiver<crate::message::Message>;

/// A background task that stops when the last copy of its guard is dropped
/// (so a `Message` can carry it, and replacing the stored guard stops it).
#[derive(Debug, Clone)]
pub struct TaskGuard {
    _task: std::sync::Arc<AbortOnDrop>,
}

#[derive(Debug)]
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl TaskGuard {
    pub fn new(handle: &tokio::task::JoinHandle<()>) -> Self {
        Self { _task: std::sync::Arc::new(AbortOnDrop(handle.abort_handle())) }
    }
}

/// Channel for call events from LiveKit to the Iced event loop.
pub type CallEventTx = tokio::sync::mpsc::UnboundedSender<crate::message::Message>;
pub type CallEventRx = tokio::sync::mpsc::UnboundedReceiver<crate::message::Message>;

/// Global channel receiver — taken by the Iced subscription on first call.
pub static TIMELINE_RX: std::sync::OnceLock<std::sync::Mutex<Option<TimelineUpdateRx>>> =
    std::sync::OnceLock::new();

/// Global call event channel receiver.
pub static CALL_RX: std::sync::OnceLock<std::sync::Mutex<Option<CallEventRx>>> =
    std::sync::OnceLock::new();


#[derive(Debug, Clone)]
pub enum ContextMenu {
    Room { room_id: String, is_dm: bool },
    Space { space_id: String },
    Message { event_id: String },
    /// A thread (summary row, sidebar entry, threads panel): where to open it.
    Thread { room_id: String, root_id: String },
    /// The agent chip in a room header: quick commands (view key).
    Agent { key: String },
    /// A gallery tile/file row or a message's media: its full content MXC.
    Media { url: String },
}

/// Which modal is currently open.
#[derive(Debug, Clone)]
pub enum Modal {
    Settings { tab: String },
    CreateRoom,
    CreateDm,
    RoomSettings,
    Profile { user_id: String },
    Verification { info: VerificationInfo },
    /// An enlarged image; `from_gallery` returns to the gallery on close and
    /// steps through it with the arrows.
    Lightbox { url: String, from_gallery: bool },
    /// The media gallery (`FluxChat::gallery`).
    Gallery,
    /// Every agent run across rooms (agents.rs).
    Runs,
    /// Several agents' answers to one task (compare.rs; `FluxChat::compare`).
    Compare,
    /// Reviewing an agent's changes (review.rs; state in `FluxChat::review`).
    Review,
    Forward { body: String, formatted_body: String, sender_name: Option<String> },
    Invite,
    Report { event_id: String, room_id: String },
    ConfirmLeave { room_id: String, name: String },
    /// A link points to a room we're not in: ask before joining.
    ConfirmJoin { target: String, via: Vec<String> },
    /// Raw event JSON for "View source".
    EventSource { event_id: String, json: String },
    SpaceDetails { space_id: String },
    PendingInvites,
    DevTools,
    Directory,
}



/// The gallery's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GalleryTab {
    #[default]
    Media,
    Files,
}

/// Every image, video and file of a room or thread view: the loaded history
/// first, then older pages from the server as the grid scrolls.
#[derive(Debug, Clone, Default)]
pub struct Gallery {
    pub view_key: String,
    pub tab: GalleryTab,
    /// Newest first, one per event.
    pub items: Vec<fluxchat_core::MessageInfo>,
    /// Token for the next older server page.
    pub next: Option<String>,
    /// The first server page was requested (`next` is meaningful).
    pub started: bool,
    /// The start of the room / thread was reached.
    pub done: bool,
    pub loading: bool,
    /// Events scanned since the user last asked for more: automatic loading
    /// (filling the view in a room with few attachments) stops at a cap.
    pub burst: usize,
    /// Scroll offset and viewport height of the grid.
    pub offset: f32,
    pub viewport: f32,
    pub error: Option<String>,
}

/// A row in the Ctrl/Cmd+K command palette.
#[derive(Debug, Clone)]
pub enum PaletteItem {
    Room(String),
    Action(PaletteAction),
    /// A past prompt or a snippet (name): puts its text in the composer.
    Prompt(String, Option<String>),
}

/// A palette action: label, short description, and what it does.
#[derive(Debug, Clone)]
pub struct PaletteAction {
    pub label: String,
    pub hint: &'static str,
    pub message: crate::message::Message,
}

impl PaletteAction {
    pub fn new(label: &'static str, hint: &'static str, message: crate::message::Message) -> Self {
        Self { label: label.to_string(), hint, message }
    }

    pub fn new_owned(label: String, hint: &'static str, message: crate::message::Message) -> Self {
        Self { label, hint, message }
    }
}

/// Older history being loaded for a view in a side pane.
/// A URL the server gave no preview for.
#[derive(Debug, Clone, Copy)]
pub struct PreviewMiss {
    /// When it was last asked for.
    pub at: std::time::Instant,
    /// How many times the server has said it has none.
    pub misses: u32,
}

impl PreviewMiss {
    /// How long the URL is left alone after its `misses`-th miss. A page
    /// that has no preview rarely grows one: every ten minutes, for as long
    /// as its message was on screen, came to a hundred requests a month for
    /// one dead link. None yet (the server couldn't be asked): a minute.
    pub fn retry_after(misses: u32) -> std::time::Duration {
        std::time::Duration::from_secs(match misses {
            0 => 60,
            1 => 10 * 60,
            2 => 60 * 60,
            3 => 6 * 60 * 60,
            _ => 24 * 60 * 60,
        })
    }

    /// Whether it is still being left alone.
    pub fn waiting(&self) -> bool {
        self.at.elapsed() < Self::retry_after(self.misses)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PaneFill {
    /// A page is on its way.
    pub in_flight: bool,
    /// Pages fetched because the pane's list didn't fill it (capped: a long
    /// stretch of events the pane doesn't show can't page forever).
    pub auto_pages: u8,
}

/// Resizable panels (each has a drag divider).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeTarget {
    /// Room list (left).
    RoomList,
    /// Pinned messages sidebar.
    Pins,
    /// Threads list sidebar.
    ThreadList,
    /// Mentions inbox sidebar.
    Mentions,
    /// Member list (far right).
    MemberList,
}

/// Tabs of the room settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomSettingsTab {
    General,
    Security,
    Roles,
    Advanced,
    Bridges,
}

/// Tabs of the space dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceTab {
    Rooms,
    Members,
    Settings,
}

/// What action selecting an emoji should perform.
#[derive(Debug, Clone, PartialEq)]
pub enum EmojiPickerMode {
    /// Insert the emoji character into the message input.
    Insert,
    /// Send the emoji as a reaction to the given event.
    React(String), // event_id
}

/// The screen the app is on.
#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Login,
    Main,
}

/// All application state — replaces Dioxus signals with plain fields.
pub struct FluxChat {
    pub core: Arc<AppState>,
    pub screen: Screen,
    pub loading: bool,

    // Auth
    pub user_id: String,
    pub display_name: Option<String>,

    // Rooms
    pub rooms: Vec<RoomInfo>,
    pub spaces: Vec<RoomInfo>,
    pub space_tree: Vec<fluxchat_core::rooms::SpaceNode>,
    pub space_descendants: HashMap<String, Vec<String>>,
    pub invited_rooms: Vec<RoomInfo>,
    /// Invites in the server's list as last received (`None`: no list yet
    /// this session). What makes an invite new: `invited_rooms` can't say,
    /// answering an invite takes it out of there before the server has.
    pub known_invites: Option<HashSet<String>>,
    /// Invites dialog: "Decline all" asked for, awaiting confirmation.
    pub decline_all_armed: bool,
    /// Rooms we just put in a space (room -> space) that the server's room
    /// list may not reflect yet: applied to each rebuild until it does.
    pub pending_space_links: HashMap<String, String>,
    /// Favourite toggles (room -> favourite) the synced room list may not
    /// show yet: applied to each rebuild until it does, so the star doesn't
    /// flip back in the meantime.
    pub pending_favourites: HashMap<String, bool>,
    /// Join requests of the room in view (room id, requests), live while
    /// `join_requests_watch` (same room) is kept; the list is expanded or not.
    pub join_requests: Option<(String, fluxchat_core::room_admin::JoinRequests)>,
    pub join_requests_watch: Option<(String, TaskGuard)>,
    pub join_requests_open: bool,
    pub knocked_rooms: Vec<RoomInfo>,
    pub selected_room_id: Option<String>,
    pub selected_space_id: Option<String>,

    // Messages & members
    pub messages_by_room: HashMap<String, Vec<MessageInfo>>,
    pub members_by_room: HashMap<String, Vec<MemberInfo>>,
    pub typing_by_room: HashMap<String, (Vec<String>, std::time::Instant)>, // (user_ids, last_updated)

    // Message actions
    pub reply_to: Option<(String, String, String)>,  // (event_id, sender_name, body)
    pub edit_event: Option<(String, String)>,         // (event_id, original_body)
    /// Files waiting in the composer, in the order they were added:
    /// (filename, mime, data). Sent one message each, the composer text as
    /// the first one's caption.
    pub upload_pending: Vec<(String, String, Vec<u8>)>,

    // UI panels
    pub show_member_list: bool,
    pub search_open: bool,
    pub pins_open: bool,
    pub threads_open: bool,
    pub notices_open: bool,
    pub gifs_open: bool,
    pub audio_playing: Option<String>,      // event_id of currently playing audio
    /// Which playback `audio_playing` is: every play and stop takes the next
    /// number, so a download or a player that ends late is known as stale.
    pub audio_token: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub voice_recording: bool,
    /// The mic is held down (push to talk), since when.
    pub ptt_held: Option<std::time::Instant>,
    pub voice_record_start: Option<std::time::Instant>,
    pub voice_ready: Option<(Vec<u8>, u64)>, // encoded ogg bytes + duration_ms, waiting to send
    pub new_messages_below: bool, // true when msgs arrived while scrolled up
    pub expanded_code_blocks: HashSet<(String, usize)>, // (event_id, block index) toggled from the default
    pub report_reason: String,
    pub quick_switcher_open: bool,
    pub quick_switcher_query: String,
    pub quick_switcher_selected: usize,
    pub audio_progress: f32,                // 0.0..1.0 playback progress
    pub audio_start_time: Option<std::time::Instant>, // when playback started
    pub audio_duration_ms: u64,             // duration of current audio
    pub selection: crate::selectable_text::CrossMessageSelection,
    /// While there's a selection: each selectable widget's text as rendered
    /// (filled by the view), so copying takes what's on screen rather than
    /// the raw body, whose markdown and line breaks don't match the offsets.
    /// Agent budgets: warnings given, sends waved through, a held send.
    pub budgets: crate::budgets::BudgetState,
    /// Run transcripts for full-text search (run_search.rs).
    pub run_texts: crate::run_search::RunTexts,
    /// Ask-all comparisons (compare.rs).
    pub compare: crate::compare::CompareState,
    pub selection_texts: std::cell::RefCell<HashMap<crate::selectable_text::SelectionWidgetId, String>>,
    pub video_thumb_sizes: HashMap<String, (u32, u32)>,  // thumb_key -> (width, height)
    pub video_player: Option<iced_video_player::Video>, // inline video player
    pub video_playing_event: Option<String>,            // event_id of video being played
    pub video_temp_path: Option<std::path::PathBuf>,    // temp file to clean up
    pub video_position: f64,                            // current position in seconds
    pub video_dragging: bool,                           // true while seeking via slider
    pub location_open: bool,
    pub location_lat: String,
    pub location_lon: String,
    pub emoji_open: bool,
    pub emoji_mode: EmojiPickerMode,
    pub emoji_query: String,
    pub emoji_category: u8, // 0=frequent, 1-9=emojis::Group
    pub emoji_freq: std::collections::HashMap<String, u32>,
    pub create_menu_open: bool,
    pub context_menu: Option<ContextMenu>,
    pub context_menu_position: (f32, f32),
    /// Rooms we're in the process of leaving (filter from sync updates)
    pub leaving_rooms: HashSet<String>,
    pub hovered_message: Option<String>, // event_id of hovered message
    /// The message whose floating action bar has the cursor: leaving its row
    /// (onto the bar) doesn't end the hover.
    pub hover_bar: Option<String>,
    pub devtools_state_events: Vec<(String, String)>, // (event_type, json)
    pub devtools_tab: String,                         // "state" or "send"
    pub devtools_send_type: String,                   // event type to send
    pub devtools_send_state_key: String,              // state key (empty for message events)
    pub devtools_send_body: String,                   // JSON body to send
    pub devtools_is_state: bool,                      // sending state event vs message event
    pub directory_results: Vec<fluxchat_core::rooms::PublicRoomResult>,
    pub directory_search: String,
    pub directory_server: String,                      // server to query ("" = own homeserver)
    pub directory_next_batch: Option<String>,
    pub directory_loading: bool,
    /// The directory search the results on screen answer (older ones are dropped).
    pub directory_request: u64,
    pub gif_query: String,
    pub gif_searched: bool, // true after a search has completed
    pub help_text: Option<String>,
    /// The error `help_text` shows and when (`ShowError`): it clears itself
    /// after `ERROR_NOTICE_FOR`, a command's output stays until dismissed.
    pub error_notice: Option<(String, std::time::Instant)>,
    /// A room whose join outlasted its request (`StillJoining`): opened when
    /// sync lists it.
    pub pending_join: Option<String>,
    pub modal: Option<Modal>,

    /// Agent run states worked out from the loaded timelines (agents.rs).
    pub agent_runs: crate::agents::AgentRuns,
    /// Agent runs seen live, oldest first (history.rs; encrypted).
    pub run_history: Vec<crate::history::RunRecord>,
    /// Runs dialog search.
    pub runs_query: String,
    /// A run whose transcript is to be exported once its thread loads.
    pub pending_export: Option<String>,
    /// The diff being reviewed (review.rs).
    pub review: Option<crate::review::Review>,
    /// What you've sent, oldest first (prompts.rs; Ctrl+R).
    pub prompt_history: Vec<String>,
    /// Saved prompts: (name, text), by name (`/snippet`).
    pub snippets: Vec<(String, String)>,
    /// Joined rooms an AI agent is in: their timelines stay loaded so runs
    /// everywhere are tracked (agents.rs).
    pub agent_rooms: Vec<String>,
    /// The account's agent list (`org.fluxchat.agents`) has been read: local
    /// changes are saved to it from then on (agent_list.rs).
    pub agent_list_loaded: bool,
    /// Threads panel in an agent room: only runs still going (task board filter).
    pub threads_active_only: bool,
    /// Agent step logs and long answers shown in full (event IDs; folded by default).
    pub expanded_agent: HashSet<String>,
    /// How the lightbox shows its picture: the image it is for, and its
    /// zoom. Anything else on screen (another image, no lightbox) is fitted;
    /// `settle_lightbox_zoom` forgets it then.
    pub lightbox_zoom: Option<(String, crate::zoomable::Zoom)>,
    /// Folds of an agent's work you opened or shut yourself (work_fold.rs):
    /// the fold's first work row → open. Anything else is as the preference
    /// has it.
    pub work_open: HashMap<String, bool>,
    /// Tool calls per agent message (event → body length, steps), so the
    /// message list doesn't parse every step log on every draw.
    pub work_steps_memo: std::cell::RefCell<HashMap<String, (usize, usize)>>,
    /// tmux-style windows, each a grid of panes (see `panes.rs`).
    pub windows: Vec<crate::panes::Window>,
    pub active_window: usize,
    /// Ctrl+B pressed, waiting for the command key.
    pub tmux_prefix: bool,
    /// Pane pressed but not yet focused. Focusing swaps the pane's widgets
    /// (full view vs. compact body), so it waits for the mouse release: the
    /// press/release pair stays on one widget tree and the click lands.
    pub pending_pane_focus: Option<iced::widget::pane_grid::Pane>,
    /// Width of the member list (resizable).
    pub member_list_width: f32,
    /// Width of the threads list sidebar (resizable).
    pub thread_list_width: f32,
    /// Width of the pinned messages sidebar (resizable).
    pub pins_width: f32,
    /// Room list hidden to give the panes more room (persisted).
    pub room_list_collapsed: bool,
    /// Mentions inbox: messages that mentioned us, newest first.
    pub mentions: Vec<fluxchat_core::MentionItem>,
    pub mentions_open: bool,
    pub mentions_width: f32,
    /// Jump to this message once its room's messages load (room, event).
    pub pending_jump: Option<(String, String)>,
    /// Pages left to load while looking for `pending_jump`'s event further
    /// back than the loaded history (gallery "Jump to message").
    pub jump_search_pages: u16,
    /// The media gallery's state; kept after closing so reopening the same
    /// view doesn't start over.
    pub gallery: Option<Gallery>,
    /// Composers of non-focused panes, by view key.
    pub pane_inputs: HashMap<String, iced::widget::text_editor::Content>,

    // Unread tracking
    pub read_rooms: HashSet<String>,
    /// The open room's last-read message when it was opened (view key,
    /// event id): the "NEW" divider sits after it until the room changes.
    pub read_anchor: Option<(String, String)>,
    /// View whose read anchor is still to be captured (messages not loaded yet).
    pub read_anchor_pending: Option<String>,
    pub last_seen_timestamp: HashMap<String, u64>, // room_id → newest message timestamp we've processed
    pub thread_counts: HashMap<String, HashMap<String, u32>>, // room_id → { thread_root → reply_count }

    // User prefs (persisted to SQLite)
    /// The account's ignore list (`m.ignored_user_list`, loaded at login).
    pub ignored_users: HashSet<String>,
    /// Where media shows without a click (account data, loaded at login),
    /// and the hidden media clicked open this session (event ids).
    pub media_previews: fluxchat_core::profile::MediaPreviewConfig,
    pub revealed_media: HashSet<String>,
    /// Rooms whose images and videos are hidden behind "Show" buttons
    /// (the header toggle; real room ids, persisted as `hidden_media_rooms`).
    pub hidden_media_rooms: HashSet<String>,
    pub highlight_words: Vec<String>,
    pub timestamp_format: String,  // "short", "full", "off"
    pub compact_mode: bool,
    /// Settings → Preferences (persisted under `prefs::PREFS_KEY`).
    pub prefs: crate::prefs::Prefs,
    /// Voice & Video tab: device names (loaded when the tab opens).
    pub audio_inputs: Vec<String>,
    pub audio_outputs: Vec<String>,
    /// Running microphone test, and its latest level (0–1).
    pub mic_test: Option<fluxchat_core::audio_devices::MicTest>,
    /// The mic test only hears exact silence (blocked by the OS).
    pub mic_blocked: bool,
    pub mic_level: f32,
    /// Account-wide push rules (Settings → Notifications), `None` until loaded.
    pub notify_rules: Option<fluxchat_core::notify_rules::NotifyRules>,
    pub keyword_input: String,
    pub show_joinpart: bool,
    pub zoom_level: u32,
    pub msg_font_size: f32,
    pub msg_font_family: String,     // font family name for message area
    pub sidebar_font_family: String, // font family name for sidebar
    pub available_fonts: Vec<String>, // discovered system font families
    pub available_themes: Vec<crate::theme::ThemeColors>,
    pub active_theme_name: String,
    pub giphy_api_key: String,

    // Notifications
    pub notifications_enabled: bool,
    pub notify_mentions_only: bool,
    pub notify_show_preview: bool,
    pub notify_sound: bool,
    pub app_focused: bool,

    // Status
    /// Rooms that were the main view, most recently used first
    /// (`track_recent_room`); Ctrl+Tab walks it.
    pub recent_rooms: Vec<String>,
    /// A Ctrl+Tab walk in progress: how far into `recent_rooms` it is. The
    /// list isn't reordered until Ctrl is let go (`RecentRoomCommit`).
    pub recent_cycle: Option<usize>,
    /// Bytes the last "Clear the media cache" freed (Settings → Help & About).
    pub media_cache_cleared: Option<u64>,
    pub sync_lag_ms: u64,
    /// Lag pings that failed in a row, and how many slow ticks the next one
    /// sits out (`lag_ping_due`): one every 30 s into a dead connection was
    /// a wall of errors in the log and a request the radio woke up for.
    pub lag_failures: u32,
    pub lag_sit_out: u32,
    /// A GitHub release newer than this build (release.rs); the status-bar
    /// chip's payload. None = up to date, or the check hasn't run/failed.
    pub update_available: Option<String>,
    pub sidebar_width: f32,
    /// Divider being dragged, if any.
    pub resizing: Option<ResizeTarget>,
    /// Layout values changed since they were last written to SQLite;
    /// flushed on the next Tick so resize drags don't hammer the database.
    pub layout_dirty: bool,
    pub window_size: (f32, f32),
    pub device_id: Option<String>,

    // Media/avatar cache — maps MXC URI to stable image handles (avoids flicker on re-render)
    pub avatar_cache: HashMap<String, iced::widget::image::Handle>,
    /// Room settings icon upload: "Uploading…" or an error (None when idle).
    pub room_avatar_status: Option<String>,
    /// Avatar MXC URIs with a fetch in flight.
    pub avatar_pending: std::collections::HashSet<String>,
    /// Avatar MXC URIs whose last fetch failed, and when to ask again
    /// (`AVATAR_RETRY_AFTER`, or `AVATAR_MISSING_RETRY_AFTER` for a 404).
    pub avatar_failed: HashMap<String, std::time::Instant>,

    // Inline image cache — maps MXC URI to image handle (full size for message images)
    pub image_cache: HashMap<String, iced::widget::image::Handle>,
    pub image_cache_pending: std::collections::HashSet<String>,
    /// Inline images / video thumbnails whose last fetch failed, and when.
    pub image_failed: HashMap<String, std::time::Instant>,

    // URL preview cache — maps URL to preview data
    pub url_previews: HashMap<String, fluxchat_core::UrlPreview>,
    pub url_preview_images: HashMap<String, iced::widget::image::Handle>, // og:image mxc/url -> handle
    pub url_previews_pending: std::collections::HashSet<String>, // URLs currently being fetched
    /// URLs with no preview: when the server was last asked and how often
    /// it has said no (each miss waits longer, `PreviewMiss::retry_after`).
    pub url_preview_failed: HashMap<String, PreviewMiss>,

    // Login form state
    pub login_homeserver: String,
    pub login_username: String,
    pub login_password: String,
    pub login_error: Option<String>,
    pub login_submitting: bool,
    pub login_caps: Option<fluxchat_core::auth::LoginCapabilities>,
    /// The SSO sign-in in flight: it waits for the browser to come back,
    /// which it may never do, so a password sign-in may take its place.
    pub login_sso: Option<iced::task::Handle>,
    /// Counts changes of the homeserver field: a login-type lookup waiting
    /// out its pause is dropped once a later change has moved this on.
    pub login_lookup: Arc<std::sync::atomic::AtomicU64>,

    // Room list UI
    pub collapsed_sections: HashSet<String>,

    // Search
    pub search_query: String,
    pub search_results: Vec<fluxchat_core::messages::SearchResult>,
    pub search_selected: Option<usize>,
    /// The current query has been searched (results, possibly none, arrived).
    pub search_done: bool,
    pub highlight_event_id: Option<String>,

    // Sync state
    pub sync_running: bool,

    // Timeline channel — background diff watchers send updates through this
    pub timeline_tx: TimelineUpdateTx,

    // Input state
    pub input_content: iced::widget::text_editor::Content,
    pub input_text: String, // plain text mirror of input_content
    pub cmd_completions: Vec<(String, String)>, // (name, description)
    pub cmd_completion_idx: usize,
    pub mention_completions: Vec<(String, String)>, // (user_id, display_name)
    pub mention_completion_idx: usize,
    pub emoji_completions: Vec<(String, String)>, // (emoji, shortcode)
    pub emoji_completion_idx: usize,
    /// Sync problem shown in the status bar (None = healthy).
    pub sync_status: Option<String>,
    /// Homeserver upload limit in bytes, if it reported one.
    pub max_upload_size: Option<u64>,
    /// Unsent input text per view, restored when switching back.
    pub drafts: HashMap<String, String>,
    /// Member list filter (name / user ID substring).
    pub member_filter: String,
    /// The view whose member list was asked to show more, and how many rows
    /// of each section it shows (other views show the first few).
    pub member_rows: Option<(String, usize)>,

    // Settings modal state
    pub settings_devices: Vec<fluxchat_core::devices::DeviceInfo>,
    pub settings_nick_input: String,
    pub settings_status: Option<String>,
    pub settings_signout_password: String,
    pub settings_signout_device: Option<String>, // device_id being signed out

    // Account tab - avatar/banner (cached handles to avoid flicker)
    pub settings_avatar_data: Option<Vec<u8>>,
    pub settings_avatar_handle: Option<iced::widget::image::Handle>,
    pub settings_banner_data: Option<Vec<u8>>,
    pub settings_banner_handle: Option<iced::widget::image::Handle>,
    pub settings_banner_offset: f32, // vertical crop offset 0.0 (top) to 1.0 (bottom)
    pub settings_banner_dimensions: Option<(u32, u32)>, // original width, height
    // Password change
    pub settings_old_password: String,
    pub settings_new_password: String,
    pub settings_confirm_password: String,
    /// Account deactivation: password, and armed (asks before doing it).
    pub deactivate_password: String,
    pub deactivate_armed: bool,
    pub deactivating: bool,

    // Room creation modal state
    pub create_room_name: String,
    pub create_room_topic: String,
    pub create_room_public: bool,
    pub create_room_encrypted: bool,
    pub create_room_space: Option<String>, // space room_id to create in
    pub create_room_is_space: bool,

    // Room settings modal state
    pub room_settings_name: String,
    pub room_settings_topic: String,
    /// Notification mode of the room in Room Settings ("all"/"mentions"/"mute").
    pub room_notify_mode: Option<String>,
    /// Spaces the room in Room Settings belongs to (`None` while loading).
    pub room_parent_spaces: Option<Vec<String>>,
    pub room_settings_tab: RoomSettingsTab,
    /// Security & privacy of the room in Room Settings (`None` while loading).
    pub room_security: Option<fluxchat_core::room_admin::RoomSecurity>,
    /// Power levels + ban list of the room in Room Settings.
    pub room_perms: Option<(fluxchat_core::room_admin::RoomPermissions, Vec<fluxchat_core::room_admin::BannedUser>)>,
    /// Version, upgrade links and addresses of the room in Room Settings.
    pub room_advanced: Option<fluxchat_core::room_admin::RoomAdvanced>,
    /// Bridges in the room in Room Settings (the tab shows when non-empty).
    pub room_bridges: Option<Vec<fluxchat_core::room_admin::BridgeInfo>>,
    /// New-address input on the Advanced tab.
    pub room_alias_input: String,
    /// Upgrade asked for and awaiting confirmation (or running).
    pub room_upgrade_confirm: bool,
    pub room_upgrading: bool,
    /// Spaces we may add rooms to (for Room Settings' "Add to space").
    pub manageable_spaces: Vec<String>,
    /// Space picked in Room Settings' "Add to space" picker.
    pub room_settings_add_space: Option<String>,

    // Profile modal state
    pub profile_power_input: String,
    /// Whether the user shown in profile modal is verified (None = not yet loaded)
    pub profile_user_verified: Option<bool>,
    /// Moderation action awaiting confirmation on the profile card.
    pub profile_confirm: Option<String>,
    /// Presence fetched from the server when the profile opened
    /// (`Some(None)` = server wouldn't say).
    pub profile_presence: Option<Option<fluxchat_core::Presence>>,

    // Forward modal state
    pub forward_search: String,

    // Invite modal state
    pub invite_search: String,
    pub invite_results: Vec<fluxchat_core::rooms::UserSearchResult>,
    pub invite_target_id: Option<String>, // override room_id for space invites

    // DM modal state
    pub dm_search: String,
    pub dm_results: Vec<fluxchat_core::rooms::UserSearchResult>,

    // Space details modal state
    /// Space dialog: children (`None` while loading), members, permissions.
    pub space_detail_rooms: Option<Vec<fluxchat_core::spaces::SpaceChild>>,
    pub space_detail_members: Vec<fluxchat_core::MemberInfo>,
    pub space_perms: fluxchat_core::spaces::SpacePermissions,
    pub space_tab: SpaceTab,
    pub space_filter: String,
    /// Showing the "add existing rooms" picker instead of the children list.
    pub space_adding: bool,
    /// Child awaiting remove confirmation.
    pub space_confirm_remove: Option<String>,
    /// Rooms with an add/remove/join in flight.
    pub space_busy: HashSet<String>,
    pub space_name_input: String,
    pub space_topic_input: String,
    pub space_status: Option<String>,

    /// Measured height of each message row (by event ID), filled in by the
    /// `Measured` wrapper during layout. Unmeasured rows use an estimate.
    pub row_heights: crate::measured::RowHeights,
    /// Height of the message scrollable's viewport (from the last scroll event).
    pub messages_viewport_h: f32,
    /// The first row intersecting the viewport at the last render and its
    /// offset from the top of the list, so height changes above it (rows
    /// getting measured, history prepended) can be compensated.
    pub virt_anchor: std::cell::RefCell<Option<(String, f32)>>,
    /// Diagnostic hints for undecryptable sessions, keyed by session ID.
    pub utd_hints: HashMap<String, String>,
    /// Session IDs whose diagnostics have been (or are being) computed.
    pub utd_checked: HashSet<String>,
    /// Number of 5s Ticks since startup, for slower periodic work.
    pub tick_count: u64,
    /// Messages deleted locally whose redaction the timeline hasn't shown yet, per room.
    pub pending_redactions: HashMap<String, std::collections::HashSet<String>>,
    /// Parsed message bodies, so view() doesn't re-parse HTML every frame.
    pub body_cache: crate::html::BodyCache,

    // Scroll tracking — true when messages scrollable is at/near bottom
    pub messages_at_bottom: bool,
    // Previous scroll offset — used to distinguish user scroll-up from content growth
    pub last_scroll_offset: f32,
    // Whether a back-pagination request is currently in flight
    pub paginating: bool,
    /// Visible rows when the current pagination started (to tell whether a
    /// page added anything that shows).
    pub paginate_visible_before: usize,
    /// More pages that may be fetched automatically while pages keep adding
    /// nothing visible (all hidden thread replies/edits).
    pub paginate_empty_budget: u8,
    /// The message list's content was shorter than its viewport at the last
    /// scroll event, so history keeps loading until it fills.
    pub messages_underfilled: bool,
    /// Pages fetched so far to fill the current view (`MAX_UNDERFILL_PAGES`).
    pub underfill_pages: u8,
    /// The main list's scrollable is a new one (see `Message::MessagesMounted`):
    /// its first report says where it starts, not where the user went.
    pub messages_remounted: bool,
    /// History loading for views in side panes, by view key.
    pub pane_fill: HashMap<String, PaneFill>,
    /// Views whose history has been loaded back to the room's start.
    pub history_start: std::collections::HashSet<String>,

    // Animated GIF cache for inline messages
    pub gif_frames_cache: crate::anim::FramesCache,

    // GIF panel state
    pub gif_results: Vec<fluxchat_core::gif::GifResult>,
    pub gif_searching: bool,
    pub gif_preview_cache: crate::anim::FramesCache, // preview_url -> animated frames

    // Panels data
    pub pinned_messages: Vec<fluxchat_core::MessageInfo>,
    /// Threads panel: the room's threads, most recently active first.
    pub thread_list: Vec<fluxchat_core::ThreadPreview>,
    /// Sidebar: each room's most recently active threads (top few).
    pub room_threads: HashMap<String, Vec<fluxchat_core::ThreadPreview>>,
    /// Rooms whose thread list is collapsed in the sidebar (persisted).
    pub collapsed_room_threads: HashSet<String>,
    /// Right-click room menu: that room's recent threads (`None` = loading).
    pub context_threads: Option<(String, Option<Vec<fluxchat_core::ThreadPreview>>)>,

    // Security tab state
    pub security_state: Option<SecurityState>,
    /// Where the session and store key are kept (`core::vault`).
    pub session_protection: Option<fluxchat_core::vault::Protection>,
    pub security_recovery_key_input: String,
    pub security_shown_recovery_key: Option<String>,
    // Reset-identity flow (when recovery key is lost)
    pub security_reset_confirm: bool,          // one-click confirmation gate
    pub security_reset_password: String,       // UIAA password
    pub security_resetting: bool,              // in-flight flag

    // --- Call/RTC state ---
    pub expanded_previews: HashSet<String>, // event_ids with all URL previews shown
    pub calls_supported: bool, // true if homeserver has LiveKit configured
    pub call_state: fluxchat_core::rtc::CallConnectionState,
    pub call_room_id: Option<String>,
    pub call_participants: Vec<fluxchat_core::rtc::CallParticipant>,
    pub rooms_with_calls: HashSet<String>,
    pub call_mic_muted: bool,
    pub call_disconnect_tx: Option<tokio::sync::watch::Sender<bool>>,
    /// Tells the call's session task to mute / unmute the microphone track.
    pub call_mute_tx: Option<tokio::sync::watch::Sender<bool>>,
    pub call_event_tx: CallEventTx,
}

/// Encryption/backup state fetched from Matrix SDK.
#[derive(Debug, Clone)]
pub struct SecurityState {
    pub is_verified: bool,
    pub backup_exists: bool,
    pub backup_enabled: bool,
    pub recovery_state: String,
}

impl FluxChat {
    pub fn new(core: Arc<AppState>) -> Self {
        let (timeline_tx, timeline_rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let tx: TimelineUpdateTx = timeline_tx.clone();
            core.timelines.set_sink(Arc::new(move |room_id, messages| {
                let _ = tx.send(crate::message::Message::SyncEvent(
                    crate::message::SyncEvent::MessagesUpdated(room_id, messages),
                ));
            }));
        }
        let _ = TIMELINE_RX.set(std::sync::Mutex::new(Some(timeline_rx)));
        let (call_event_tx, call_event_rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = CALL_RX.set(std::sync::Mutex::new(Some(call_event_rx)));
        Self {
            core,
            screen: Screen::Login,
            loading: true,
            user_id: String::new(),
            display_name: None,
            rooms: Vec::new(),
            spaces: Vec::new(),
            space_tree: Vec::new(),
            space_descendants: HashMap::new(),
            invited_rooms: Vec::new(),
            known_invites: None,
            decline_all_armed: false,
            pending_space_links: HashMap::new(),
            pending_favourites: HashMap::new(),
            join_requests: None,
            join_requests_watch: None,
            join_requests_open: false,
            knocked_rooms: Vec::new(),
            selected_room_id: None,
            selected_space_id: None,
            messages_by_room: HashMap::new(),
            members_by_room: HashMap::new(),
            typing_by_room: HashMap::new(),
            reply_to: None,
            edit_event: None,
            upload_pending: Vec::new(),
            show_member_list: true,
            search_open: false,
            pins_open: false,
            threads_open: false,
            notices_open: false,
            create_menu_open: false,
            context_menu: None,
            context_menu_position: (0.0, 0.0),
            leaving_rooms: HashSet::new(),
            hovered_message: None,
            hover_bar: None,
            devtools_state_events: Vec::new(),
            devtools_tab: "state".into(),
            devtools_send_type: String::new(),
            devtools_send_state_key: String::new(),
            devtools_send_body: "{}".into(),
            devtools_is_state: true,
            directory_results: Vec::new(),
            directory_search: String::new(),
            directory_server: String::new(),
            directory_next_batch: None,
            directory_loading: false,
            directory_request: 0,
            gifs_open: false,
            audio_playing: None,
            audio_token: Default::default(),
            voice_recording: false,
            voice_record_start: None,
            voice_ready: None,
            new_messages_below: false,
            expanded_code_blocks: HashSet::new(),
            report_reason: String::new(),
            quick_switcher_open: false,
            quick_switcher_query: String::new(),
            quick_switcher_selected: 0,
            audio_progress: 0.0,
            audio_start_time: None,
            audio_duration_ms: 0,
            selection: Default::default(),
            selection_texts: Default::default(),
            budgets: Default::default(),
            run_texts: Default::default(),
            compare: Default::default(),
            video_thumb_sizes: HashMap::new(),
            video_player: None,
            video_playing_event: None,
            video_temp_path: None,
            video_position: 0.0,
            video_dragging: false,
            location_open: false,
            location_lat: String::new(),
            location_lon: String::new(),
            emoji_open: false,
            emoji_mode: EmojiPickerMode::Insert,
            emoji_query: String::new(),
            emoji_category: 0,
            emoji_freq: std::collections::HashMap::new(),
            gif_query: String::new(),
            gif_searched: false,
            help_text: None,
            error_notice: None,
            pending_join: None,
            modal: None,
            run_history: Vec::new(),
            runs_query: String::new(),
            pending_export: None,
            review: None,
            prompt_history: Vec::new(),
            snippets: Vec::new(),
            ptt_held: None,
            agent_rooms: Vec::new(),
            agent_list_loaded: false,
            threads_active_only: false,
            expanded_agent: HashSet::new(),
            lightbox_zoom: None,
            work_open: HashMap::new(),
            work_steps_memo: Default::default(),
            agent_runs: Default::default(),
            windows: vec![crate::panes::Window::new(None)],
            active_window: 0,
            tmux_prefix: false,
            pending_pane_focus: None,
            member_list_width: 220.0,
            thread_list_width: 280.0,
            pins_width: 300.0,
            room_list_collapsed: false,
            mentions: Vec::new(),
            mentions_open: false,
            mentions_width: 300.0,
            pending_jump: None,
            jump_search_pages: 0,
            gallery: None,
            pane_inputs: HashMap::new(),
            read_rooms: HashSet::new(),
            read_anchor: None,
            read_anchor_pending: None,
            last_seen_timestamp: HashMap::new(),
            thread_counts: HashMap::new(),
            ignored_users: HashSet::new(),
            media_previews: Default::default(),
            revealed_media: HashSet::new(),
            hidden_media_rooms: HashSet::new(),
            highlight_words: Vec::new(),
            timestamp_format: "short".into(),
            compact_mode: false,
            prefs: Default::default(),
            audio_inputs: Vec::new(),
            audio_outputs: Vec::new(),
            mic_test: None,
            mic_blocked: false,
            mic_level: 0.0,
            notify_rules: None,
            keyword_input: String::new(),
            show_joinpart: true,
            zoom_level: 100,
            msg_font_size: 14.0,
            msg_font_family: "JetBrainsMono Nerd Font".to_string(),
            sidebar_font_family: "JetBrainsMono Nerd Font".to_string(),
            available_fonts: Vec::new(),
            available_themes: Vec::new(),
            active_theme_name: "FluxChat".to_string(),
            giphy_api_key: String::new(),
            notifications_enabled: true,
            notify_mentions_only: false,
            notify_show_preview: true,
            notify_sound: true,
            app_focused: true,
            recent_rooms: Vec::new(),
            recent_cycle: None,
            media_cache_cleared: None,
            sync_lag_ms: 0,
            lag_failures: 0,
            lag_sit_out: 0,
            update_available: None,
            sidebar_width: 220.0,
            resizing: None,
            layout_dirty: false,
            window_size: (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT),
            device_id: None,
            avatar_cache: HashMap::new(),
            room_avatar_status: None,
            avatar_pending: Default::default(),
            avatar_failed: HashMap::new(),
            login_homeserver: "matrix.org".into(),
            login_username: String::new(),
            login_password: String::new(),
            login_error: None,
            login_submitting: false,
            login_caps: None,
            login_sso: None,
            login_lookup: Default::default(),
            collapsed_sections: HashSet::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            search_selected: None,
            search_done: false,
            highlight_event_id: None,
            timeline_tx,
            sync_running: false,
            input_content: iced::widget::text_editor::Content::new(),
            input_text: String::new(),
            cmd_completions: Vec::new(),
            cmd_completion_idx: 0,
            mention_completions: Vec::new(),
            mention_completion_idx: 0,
            emoji_completions: Vec::new(),
            emoji_completion_idx: 0,
            sync_status: None,
            max_upload_size: None,
            drafts: HashMap::new(),
            member_filter: String::new(),
            member_rows: None,
            settings_devices: Vec::new(),
            settings_nick_input: String::new(),
            settings_status: None,
            settings_signout_password: String::new(),
            settings_signout_device: None,
            image_cache: HashMap::new(),
            image_cache_pending: std::collections::HashSet::new(),
            image_failed: HashMap::new(),
            url_previews: HashMap::new(),
            url_preview_images: HashMap::new(),
            url_previews_pending: std::collections::HashSet::new(),
            url_preview_failed: HashMap::new(),
            create_room_name: String::new(),
            create_room_topic: String::new(),
            create_room_public: false,
            create_room_encrypted: false,
            create_room_space: None,
            create_room_is_space: false,
            room_settings_name: String::new(),
            room_settings_topic: String::new(),
            room_notify_mode: None,
            room_parent_spaces: None,
            room_settings_tab: RoomSettingsTab::General,
            room_security: None,
            room_advanced: None,
            room_bridges: None,
            room_alias_input: String::new(),
            room_upgrade_confirm: false,
            room_upgrading: false,
            room_perms: None,
            manageable_spaces: Vec::new(),
            room_settings_add_space: None,
            profile_power_input: String::new(),
            profile_user_verified: None,
            profile_confirm: None,
            profile_presence: None,
            forward_search: String::new(),
            invite_search: String::new(),
            dm_search: String::new(),
            dm_results: Vec::new(),
            invite_results: Vec::new(),
            invite_target_id: None,
            space_detail_rooms: None,
            space_detail_members: Vec::new(),
            space_perms: Default::default(),
            space_tab: SpaceTab::Rooms,
            space_filter: String::new(),
            space_adding: false,
            space_confirm_remove: None,
            space_busy: HashSet::new(),
            space_name_input: String::new(),
            space_topic_input: String::new(),
            space_status: None,
            tick_count: 0,
            row_heights: Default::default(),
            messages_viewport_h: 700.0,
            virt_anchor: Default::default(),
            utd_hints: HashMap::new(),
            utd_checked: HashSet::new(),
            body_cache: Default::default(),
            pending_redactions: HashMap::new(),
            messages_at_bottom: true,
            last_scroll_offset: 0.0,
            paginating: false,
            paginate_visible_before: 0,
            paginate_empty_budget: 0,
            messages_underfilled: false,
            underfill_pages: 0,
            messages_remounted: false,
            pane_fill: HashMap::new(),
            history_start: std::collections::HashSet::new(),
            gif_frames_cache: crate::anim::FramesCache::new(crate::anim::FRAMES_CACHE_BYTES),
            gif_results: Vec::new(),
            gif_searching: false,
            gif_preview_cache: crate::anim::FramesCache::new(crate::anim::PREVIEW_CACHE_BYTES),
            pinned_messages: Vec::new(),
            thread_list: Vec::new(),
            room_threads: HashMap::new(),
            collapsed_room_threads: HashSet::new(),
            context_threads: None,
            settings_avatar_data: None,
            settings_avatar_handle: None,
            settings_banner_data: None,
            settings_banner_handle: None,
            settings_banner_offset: 0.5,
            settings_banner_dimensions: None,
            settings_old_password: String::new(),
            settings_new_password: String::new(),
            settings_confirm_password: String::new(),
            deactivate_password: String::new(),
            deactivate_armed: false,
            deactivating: false,
            security_state: None,
            session_protection: None,
            security_recovery_key_input: String::new(),
            security_shown_recovery_key: None,
            security_reset_confirm: false,
            security_reset_password: String::new(),
            security_resetting: false,
            expanded_previews: HashSet::new(),
            calls_supported: false,
            call_state: fluxchat_core::rtc::CallConnectionState::Disconnected,
            call_room_id: None,
            call_participants: Vec::new(),
            rooms_with_calls: HashSet::new(),
            call_mic_muted: true,
            call_disconnect_tx: None,
            call_mute_tx: None,
            call_event_tx,
        }
    }
}
