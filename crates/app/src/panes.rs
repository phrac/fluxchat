//! tmux-style panes and windows. Each window is an iced `pane_grid` whose
//! panes show a view key (room or thread) — or nothing yet, until a room is
//! picked. The focused pane of the active window is the main view
//! (`selected_room_id`): it gets the full timeline, panels and composer;
//! other panes get a lighter view with their own composer.
//!
//! Keys (tmux defaults, prefix Ctrl+B): `%` split side by side, `"` split
//! stacked, `x` close pane, `z` zoom, `o` next pane, arrows / h j k l move
//! focus, `c` new window, `n` / `p` next / previous window, `0`–`9` select
//! window, `&` close window, `?` help.

use std::sync::atomic::{AtomicBool, Ordering};

use iced::widget::pane_grid::{self, Axis, Direction};
use iced::Task;
use serde::{Deserialize, Serialize};

use crate::message::{Message, SyncEvent};
use crate::state::FluxChat;

/// What a pane shows.
#[derive(Debug, Clone, Default)]
pub struct PaneSlot {
    /// Room or thread key; `None` = waiting for a room to be picked.
    pub key: Option<String>,
}

/// Where a room or thread opens (`open_at`). A plain click on a thread is
/// `Auto`; the right-click menus, middle-click and Cmd/Ctrl+click pick the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// A thread beside its room in a pane of its own (a thread pane already
    /// open is never replaced), a room beside the focused pane (`show_beside`).
    Auto,
    /// Like `Auto`, but a thread reuses the room's open thread pane (and
    /// replaces a focused thread of that room): agent thread-follows, so a
    /// stream of agent sessions doesn't stack panes.
    Follow,
    /// A new pane to the right of / below the focused one.
    Right,
    Below,
    /// In the focused pane.
    Here,
    /// In a new window.
    NewWindow,
}

/// A tmux "window": its own pane layout and focused pane.
#[derive(Debug)]
pub struct Window {
    pub grid: pane_grid::State<PaneSlot>,
    pub focus: pane_grid::Pane,
    /// A "watch runs" window: agent runs that start get a pane in it.
    pub follow_runs: bool,
}

impl Window {
    pub fn new(key: Option<String>) -> Self {
        let (grid, focus) = pane_grid::State::new(PaneSlot { key });
        Self { grid, focus, follow_runs: false }
    }

    pub fn focused_key(&self) -> Option<&str> {
        self.grid.get(self.focus).and_then(|s| s.key.as_deref())
    }

    /// The pane showing `key`, if any.
    pub fn pane_with(&self, key: &str) -> Option<pane_grid::Pane> {
        self.grid.iter().find(|(_, s)| s.key.as_deref() == Some(key)).map(|(p, _)| *p)
    }

    /// The first empty pane in reading order.
    fn empty_pane(&self) -> Option<pane_grid::Pane> {
        layout_order(self.grid.layout()).into_iter()
            .find(|p| self.grid.get(*p).is_some_and(|s| s.key.is_none()))
    }

    /// Leave zoom unless `pane` is the zoomed one: whatever is about to be
    /// focused or shown must be on screen (tmux unzooms the same way).
    fn unzoom_for(&mut self, pane: pane_grid::Pane) {
        if self.grid.maximized().is_some_and(|m| m != pane) {
            self.grid.restore();
        }
    }

    /// The view keys this window draws: every pane's, or just the zoomed
    /// pane's (the others are hidden behind it).
    fn drawn_keys(&self) -> impl Iterator<Item = &str> {
        let zoomed = self.grid.maximized();
        self.grid.iter()
            .filter(move |(p, _)| zoomed.is_none_or(|z| z == **p))
            .filter_map(|(_, s)| s.key.as_deref())
    }

    /// Close `pane` (not a window's last one): what it showed, with focus
    /// moved to its neighbour if it had it. A pane left alone isn't zoomed
    /// (it would keep a title bar offering to restore nothing).
    fn close_pane(&mut self, pane: pane_grid::Pane) -> Option<PaneSlot> {
        if self.grid.len() <= 1 {
            return None;
        }
        let (slot, sibling) = self.grid.close(pane)?;
        if self.focus == pane {
            self.focus = sibling;
        }
        if self.grid.len() == 1 {
            self.grid.restore();
        }
        Some(slot)
    }
}

/// Armed after Ctrl+B until the next key (read by text-editor key bindings,
/// which would otherwise type the command key into the composer).
pub static PREFIX_ARMED: AtomicBool = AtomicBool::new(false);

pub fn prefix_armed() -> bool {
    PREFIX_ARMED.load(Ordering::Relaxed)
}

pub fn set_prefix_armed(armed: bool) {
    PREFIX_ARMED.store(armed, Ordering::Relaxed);
}

/// Saved layout (settings key `pane_layout`).
#[derive(Debug, Serialize, Deserialize)]
enum SavedNode {
    Split { vertical: bool, ratio: f32, a: Box<SavedNode>, b: Box<SavedNode> },
    Pane(Option<String>),
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedWindow {
    layout: SavedNode,
    focus: Option<String>,
    /// The focused pane's place in reading order. The key alone can't say
    /// which pane it was when it is empty or shows what another pane shows.
    #[serde(default)]
    focus_index: Option<usize>,
    /// The focused pane is zoomed (zoom always follows focus).
    #[serde(default)]
    zoomed: bool,
    /// A "watch runs" window stays one across restarts.
    #[serde(default)]
    follow_runs: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedLayout {
    windows: Vec<SavedWindow>,
    active: usize,
}

const LAYOUT_KEY: &str = "pane_layout";

fn save_node(grid: &pane_grid::State<PaneSlot>, node: &pane_grid::Node) -> SavedNode {
    match node {
        pane_grid::Node::Split { axis, ratio, a, b, .. } => SavedNode::Split {
            vertical: *axis == Axis::Vertical,
            ratio: *ratio,
            a: Box::new(save_node(grid, a)),
            b: Box::new(save_node(grid, b)),
        },
        pane_grid::Node::Pane(p) => SavedNode::Pane(grid.get(*p).and_then(|s| s.key.clone())),
    }
}

fn to_config(node: SavedNode, keep: &dyn Fn(&str) -> bool) -> pane_grid::Configuration<PaneSlot> {
    match node {
        SavedNode::Split { vertical, ratio, a, b } => pane_grid::Configuration::Split {
            axis: if vertical { Axis::Vertical } else { Axis::Horizontal },
            ratio: ratio.clamp(0.1, 0.9),
            a: Box::new(to_config(*a, keep)),
            b: Box::new(to_config(*b, keep)),
        },
        SavedNode::Pane(key) => pane_grid::Configuration::Pane(PaneSlot { key: key.filter(|k| keep(k)) }),
    }
}

impl FluxChat {
    pub(crate) fn window(&self) -> &Window {
        &self.windows[self.active_window.min(self.windows.len() - 1)]
    }

    fn window_mut(&mut self) -> &mut Window {
        let i = self.active_window.min(self.windows.len() - 1);
        &mut self.windows[i]
    }

    /// Every view key shown in any pane of any window.
    pub(crate) fn pane_keys(&self) -> impl Iterator<Item = &str> {
        self.windows.iter().flat_map(|w| w.grid.iter().filter_map(|(_, s)| s.key.as_deref()))
    }

    /// Whether `key` is on screen: in a pane of the active window that is
    /// drawn (with a pane zoomed, the others aren't).
    pub(crate) fn visible(&self, key: &str) -> bool {
        self.window().drawn_keys().any(|k| k == key)
    }

    /// Whether any view of `room_id` (the room or one of its threads) is on screen.
    pub(crate) fn room_visible(&self, room_id: &str) -> bool {
        self.window().drawn_keys().any(|k| fluxchat_core::timeline::real_room_id(k) == room_id)
    }

    /// Make window `i` the active one. A pane press still waiting for its
    /// release belonged to the window we're leaving (pane ids repeat across
    /// windows: it would focus that id's pane here).
    pub(crate) fn activate_window(&mut self, i: usize) {
        if i != self.active_window {
            self.active_window = i;
            self.pending_pane_focus = None;
            self.layout_dirty = true;
        }
    }

    /// Esc with nothing else to dismiss, in a thread pane: back to its room
    /// if the room is on screen (the pane stays open).
    pub(crate) fn escape_to_room(&mut self) -> Option<Task<Message>> {
        let key = self.window().focused_key()?;
        if !key.starts_with("thread::") {
            return None;
        }
        let room = fluxchat_core::timeline::real_room_id(key).to_string();
        let pane = self.window().pane_with(&room)?;
        Some(self.focus_pane(pane))
    }

    /// Whether `key` is visible in some pane (focused or not).
    pub(crate) fn shown_in_pane(&self, key: &str) -> bool {
        self.pane_keys().any(|k| k == key)
    }

    /// Scrollable id of a pane's message list.
    pub(crate) fn pane_scroll_id(key: &str) -> iced::widget::Id {
        iced::widget::Id::from(format!("pane-scroll:{key}"))
    }

    /// Scroll a side pane to its newest message. Its list is `anchor_bottom`,
    /// so offsets count from the bottom: `snap_to_end` would go to the *top*.
    pub(crate) fn pane_snap_bottom<T>(key: &str) -> Task<T> {
        iced::widget::operation::snap_to(Self::pane_scroll_id(key), iced::widget::scrollable::RelativeOffset::START)
    }

    /// Persist the window/pane layout.
    pub(crate) fn save_layout(&self) {
        let saved = SavedLayout {
            windows: self.windows.iter().map(|w| SavedWindow {
                layout: save_node(&w.grid, w.grid.layout()),
                focus: w.focused_key().map(str::to_string),
                focus_index: layout_order(w.grid.layout()).iter().position(|p| *p == w.focus),
                zoomed: w.grid.maximized().is_some(),
                follow_runs: w.follow_runs,
            }).collect(),
            active: self.active_window,
        };
        if let Ok(json) = serde_json::to_string(&saved) {
            let _ = self.core.db.set_setting(LAYOUT_KEY, &json);
        }
    }

    /// Rebuild the saved layout once the room list is known. Returns false
    /// when there's nothing saved. Panes whose room is gone come back empty.
    pub(crate) fn restore_layout(&mut self) -> Option<Task<Message>> {
        let json = self.core.db.get_setting(LAYOUT_KEY)?;
        let saved: SavedLayout = serde_json::from_str(&json).ok()?;
        if saved.windows.is_empty() {
            return None;
        }
        let rooms: std::collections::HashSet<String> = self.rooms.iter().map(|r| r.room_id.clone()).collect();
        let keep = |k: &str| rooms.contains(fluxchat_core::timeline::real_room_id(k));
        let mut windows = Vec::new();
        for w in saved.windows {
            let mut grid = pane_grid::State::with_configuration(to_config(w.layout, &keep));
            // The pane that had focus: by its place (layouts saved before
            // that was recorded: the first pane showing the focused view).
            let order = layout_order(grid.layout());
            let focus = w.focus_index.and_then(|i| order.get(i).copied())
                .or_else(|| w.focus.as_deref()
                    .and_then(|f| order.iter().copied().find(|p| grid.get(*p).is_some_and(|s| s.key.as_deref() == Some(f)))))
                .or_else(|| order.first().copied());
            if let Some(focus) = focus {
                if w.zoomed && grid.len() > 1 {
                    grid.maximize(focus);
                }
                windows.push(Window { grid, focus, follow_runs: w.follow_runs });
            }
        }
        // None of what it showed exists here: the layout is this device's,
        // and another account has signed in (logging out leaves it saved).
        // Its windows and splits, every pane asking for a room, are not a
        // layout to bring back.
        if windows.iter().all(|w| w.grid.iter().all(|(_, s)| s.key.is_none())) {
            return None;
        }
        self.active_window = saved.active.min(windows.len() - 1);
        self.windows = windows;
        // Load every pane's view; the focused one becomes the main view.
        let keys: Vec<String> = self.pane_keys().map(str::to_string).collect();
        let mut tasks: Vec<Task<Message>> = keys.into_iter().map(|k| self.ensure_pane_view(k)).collect();
        if let Some(focus) = self.window().focused_key().map(str::to_string) {
            self.selected_room_id = None; // force SelectRoom to run fully
            tasks.push(self.update(Message::SelectRoom(focus)));
        }
        Some(Task::batch(tasks))
    }

    /// Make sure a pane's view is loading (timeline + members) and has a composer.
    pub(crate) fn ensure_pane_view(&mut self, key: String) -> Task<Message> {
        self.pane_inputs.entry(key.clone()).or_default();
        if self.messages_by_room.contains_key(&key) && self.members_by_room.contains_key(&key) {
            return Task::none();
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                use futures_util::FutureExt;
                let client = core.get_client().await.ok()?;
                if !core.timelines.request_snapshot(&key).await {
                    // Boxed: these SDK futures nest deeply enough to overflow
                    // rustc's layout query depth in release builds.
                    let opened = fluxchat_core::timeline::get_or_create_for_key(&client, &core.timelines, &key).boxed().await;
                    if let Err(e) = opened {
                        tracing::warn!("Failed to open {key} in a pane: {e}");
                    }
                }
                let room = fluxchat_core::timeline::real_room_id(&key).to_string();
                let members = fluxchat_core::messages::get_room_members(&client, &room).boxed().await.ok()?;
                Some((key, members))
            },
            |r| match r {
                Some((key, members)) => Message::SyncEvent(SyncEvent::MembersUpdated(key, members)),
                None => Message::Noop,
            },
        )
    }

    /// The window and pane showing `key`: the active window first, then the
    /// others in order.
    pub(crate) fn locate(&self, key: &str) -> Option<(usize, pane_grid::Pane)> {
        let active = self.active_window.min(self.windows.len() - 1);
        std::iter::once(active)
            .chain((0..self.windows.len()).filter(|&i| i != active))
            .find_map(|i| self.windows[i].pane_with(key).map(|p| (i, p)))
    }

    /// Point the focused pane at `key` (from SelectRoom). If a pane already
    /// shows it — in this window or another — focus that pane instead (a
    /// second copy of a room is never what a click means). If this window
    /// has an empty pane (just split, "Choose a room for this pane"), that's
    /// where a room picked from the list or switcher goes, not over the room
    /// you were reading.
    ///
    /// Returns the view the pane showed before, if it was replaced.
    pub(crate) fn focus_key_in_pane(&mut self, key: &str) -> Option<String> {
        if self.window().focused_key() == Some(key) {
            return None;
        }
        self.layout_dirty = true;
        if let Some((i, p)) = self.locate(key) {
            self.activate_window(i);
            let w = self.window_mut();
            w.focus = p;
            w.unzoom_for(p);
            return None;
        }
        let w = self.window_mut();
        let target = match w.focused_key() {
            Some(_) => w.empty_pane().unwrap_or(w.focus),
            None => w.focus,
        };
        w.focus = target;
        w.unzoom_for(target);
        w.grid.get_mut(target).and_then(|slot| slot.key.replace(key.to_string()))
    }

    /// Open a room or thread view at `at`. One that's already open is
    /// focused instead for plain opens (`Auto` / `Follow`); an explicit
    /// placement (menu / middle-click / Cmd+Ctrl-click) opens a pane of its
    /// own even when it's already on screen — "open below" means a second
    /// view you can read while the first one lives.
    pub(crate) fn open_at(&mut self, key: String, at: Placement) -> Task<Message> {
        let explicit = matches!(at, Placement::Right | Placement::Below | Placement::Here | Placement::NewWindow);
        if !explicit {
            if self.selected_room_id.as_deref() == Some(key.as_str()) {
                return Task::none();
            }
            if let Some((i, p)) = self.locate(&key) {
                self.activate_window(i);
                return self.focus_pane(p);
            }
        }
        // An empty focused pane is waiting for a view: "beside it" would
        // leave the blank pane in focus with the view next to it. (A thread
        // opened plainly still brings its room along, below.)
        let focus_empty = self.window().focused_key().is_none();
        let beside = match at {
            Placement::Right | Placement::Below => true,
            Placement::Auto | Placement::Follow => !key.starts_with("thread::"),
            Placement::Here | Placement::NewWindow => false,
        };
        if focus_empty && beside {
            return self.replace_focused(key);
        }
        match at {
            Placement::NewWindow => {
                // Even when open elsewhere: it goes into the new window's
                // pane, not back to the pane that already shows it.
                let window = self.update(Message::WindowNew);
                Task::batch([window, self.replace_focused(key)])
            }
            Placement::Here => self.replace_focused(key),
            Placement::Right | Placement::Below => {
                let axis = if at == Placement::Right { Axis::Vertical } else { Axis::Horizontal };
                let w = self.window_mut();
                let focus = w.focus;
                w.grid.restore(); // the new pane must be on screen
                let _ = w.grid.split(axis, focus, PaneSlot { key: Some(key.clone()) });
                self.layout_dirty = true;
                self.ensure_pane_view(key)
            }
            // A thread goes beside its room in a pane of its own (opened in
            // the focused pane first if its room isn't on screen); `Follow`
            // swaps the room's open thread pane instead (agent thread-follows,
            // so a stream of runs doesn't stack a pane per session). A room
            // beside the focused pane.
            Placement::Auto | Placement::Follow => {
                let follow = at == Placement::Follow;
                let room_id = fluxchat_core::timeline::real_room_id(&key).to_string();
                let select = if key.starts_with("thread::") && self.active_real_room() != Some(room_id.as_str()) {
                    self.update(Message::SelectRoom(room_id))
                } else {
                    Task::none()
                };
                Task::batch([select, self.show_beside(key, follow)])
            }
        }
    }

    /// A room / thread dropped on `pane`: an edge splits that side, the middle
    /// shows it in that pane. Either way it ends up focused. One that's
    /// already open is focused instead (as everywhere else).
    pub(crate) fn drop_on_pane(&mut self, key: String, pane: pane_grid::Pane, zone: crate::dnd::DropZone) -> Task<Message> {
        use crate::dnd::DropZone;
        if self.window().grid.get(pane).is_none() {
            return Task::none();
        }
        if self.locate(&key).is_some() {
            return self.open_at(key, Placement::Auto);
        }
        let w = self.window_mut();
        w.unzoom_for(pane);
        let target = match zone {
            DropZone::Center if pane == w.focus => return self.replace_focused(key),
            DropZone::Center => {
                let old = w.grid.get_mut(pane).and_then(|s| s.key.replace(key.clone()));
                self.layout_dirty = true;
                let release = self.release_view(old);
                return Task::batch([release, self.focus_pane(pane)]);
            }
            DropZone::Left | DropZone::Right => Axis::Vertical,
            DropZone::Top | DropZone::Bottom => Axis::Horizontal,
        };
        w.grid.restore();
        let Some((new, _)) = w.grid.split(target, pane, PaneSlot { key: Some(key) }) else {
            return Task::none();
        };
        // split() puts the new pane right / below; swap for left / top.
        if matches!(zone, DropZone::Left | DropZone::Top) {
            w.grid.swap(new, pane);
        }
        self.layout_dirty = true;
        self.focus_pane(new)
    }

    /// A room is gone (left, kicked, removed): close every pane showing it or
    /// one of its threads (a window's last pane is emptied instead), drop
    /// those thread views, and point the main view at whatever is focused now.
    pub(crate) fn forget_room_in_panes(&mut self, room_id: &str) -> Task<Message> {
        let of_room = |k: &str| fluxchat_core::timeline::real_room_id(k) == room_id;
        let mut gone: Vec<String> = Vec::new();
        for w in &mut self.windows {
            let panes: Vec<pane_grid::Pane> = w.grid.iter()
                .filter(|(_, s)| s.key.as_deref().is_some_and(of_room))
                .map(|(p, _)| *p)
                .collect();
            for p in panes {
                if w.grid.len() > 1 {
                    gone.extend(w.close_pane(p).and_then(|slot| slot.key));
                } else if let Some(slot) = w.grid.get_mut(p) {
                    gone.extend(slot.key.take());
                }
            }
        }
        if gone.is_empty() && !self.selected_room_id.as_deref().is_some_and(of_room) {
            return Task::none();
        }
        self.layout_dirty = true;
        for k in &gone {
            self.pane_inputs.remove(k);
            self.pane_fill.remove(k);
        }
        if self.selected_room_id.as_deref().is_some_and(of_room) {
            self.selected_room_id = None;
            self.input_text.clear();
            self.input_content = iced::widget::text_editor::Content::new();
        }
        let threads = self.close_thread_views(gone);
        let focus = self.window().focus;
        Task::batch([threads, self.focus_pane(focus)])
    }

    /// Show `key` in the focused pane — this pane, even when the window has
    /// an empty one (where a plain SelectRoom would put it).
    fn replace_focused(&mut self, key: String) -> Task<Message> {
        let w = self.window_mut();
        let focus = w.focus;
        let old = w.grid.get_mut(focus).and_then(|s| s.key.replace(key.clone()));
        self.layout_dirty = true;
        let select = self.update(Message::SelectRoom(key));
        Task::batch([select, self.release_view(old)])
    }

    /// Show `key` in a pane beside the focused one without moving focus:
    /// reuse an empty pane, else split the focused pane side by side. A
    /// thread never replaces a pane that already shows another thread — every
    /// thread gets a pane of its own. With `follow` (agent thread-follows,
    /// where a stream of sessions must not stack panes) a thread instead
    /// swaps the room's open thread pane (the one next to the focused pane
    /// first, so a room shown above its thread keeps its thread below it), or
    /// the focused pane when that is itself a thread of the room. Zoom is
    /// left so the result is on screen.
    pub(crate) fn show_beside(&mut self, key: String, follow: bool) -> Task<Message> {
        let is_thread = key.starts_with("thread::");
        let room = fluxchat_core::timeline::real_room_id(&key).to_string();
        let w = self.window_mut();
        let in_focused_thread = follow && w.focused_key().is_some_and(|k| {
            k.starts_with("thread::") && fluxchat_core::timeline::real_room_id(k) == room
        });
        if is_thread && in_focused_thread && w.pane_with(&key).is_none() {
            return self.replace_focused(key);
        }
        let mut replaced = None;
        if w.pane_with(&key).is_none() {
            let same_room_thread = |p: &pane_grid::Pane| *p != w.focus && w.grid.get(*p)
                .and_then(|s| s.key.as_deref())
                .is_some_and(|k| k.starts_with("thread::") && fluxchat_core::timeline::real_room_id(k) == room);
            let reuse = follow.then(|| {
                [Direction::Down, Direction::Right, Direction::Up, Direction::Left].into_iter()
                    .filter_map(|d| w.grid.adjacent(w.focus, d))
                    .find(&same_room_thread)
                    .or_else(|| w.grid.iter().map(|(p, _)| *p).find(&same_room_thread))
            }).flatten().or_else(|| w.empty_pane().filter(|p| *p != w.focus));
            w.grid.restore();
            match reuse {
                Some(p) => {
                    if let Some(slot) = w.grid.get_mut(p) {
                        replaced = slot.key.replace(key.clone());
                    }
                }
                None => {
                    let focus = w.focus;
                    let _ = w.grid.split(Axis::Vertical, focus, PaneSlot { key: Some(key.clone()) });
                }
            }
        }
        self.layout_dirty = true;
        Task::batch([self.ensure_pane_view(key), self.release_view(replaced)])
    }

    /// Handle pane / window messages. Returns Some(task) if handled.
    pub(crate) fn handle_pane_message(&mut self, message: Message) -> Option<Task<Message>> {
        let task = match message {
            Message::PaneClicked(pane) => {
                // Already focused: nothing to do (and no view rebuild that
                // could swallow the click on whatever was pressed).
                self.pending_pane_focus = (pane != self.window().focus).then_some(pane);
                Task::none()
            }
            Message::InView(key, inner) => {
                // The pane that was pressed, when it shows this view: with the
                // same view in two panes, "a pane showing it" may be the other.
                let w = self.window();
                let pane = self.pending_pane_focus
                    .filter(|p| w.grid.get(*p).is_some_and(|s| s.key.as_deref() == Some(key.as_str())))
                    .or_else(|| w.pane_with(&key));
                let focus = match pane {
                    Some(p) if self.selected_room_id.as_deref() != Some(key.as_str()) => {
                        self.pending_pane_focus = None;
                        self.focus_pane(p)
                    }
                    _ => Task::none(),
                };
                Task::batch([focus, self.update(*inner)])
            }
            Message::FillPane(pane, key) => {
                let w = self.window_mut();
                if w.grid.get(pane).is_none() {
                    return Some(Task::none());
                }
                if pane == w.focus {
                    // The focused pane is the main view.
                    return Some(self.update(Message::SelectRoom(key)));
                }
                if self.locate(&key).is_some() {
                    // Already open: go there instead of duplicating.
                    return Some(self.open_at(key, Placement::Auto));
                }
                // Picked for this pane: fill it and go there.
                let w = self.window_mut();
                if let Some(slot) = w.grid.get_mut(pane) {
                    slot.key = Some(key.clone());
                }
                self.layout_dirty = true;
                let load = self.ensure_pane_view(key);
                Task::batch([load, self.focus_pane(pane)])
            }
            Message::PaneFocus(pane) => {
                self.pending_pane_focus = None;
                if pane == self.window().focus || self.window().grid.get(pane).is_none() {
                    Task::none()
                } else {
                    self.focus_pane(pane)
                }
            }
            Message::PaneResized(e) => {
                self.window_mut().grid.resize(e.split, e.ratio);
                self.layout_dirty = true;
                Task::none()
            }
            Message::PaneDragged(e) => {
                if let pane_grid::DragEvent::Dropped { pane, target } = e {
                    self.window_mut().grid.drop(pane, target);
                    self.layout_dirty = true;
                }
                Task::none()
            }
            Message::PaneSplit(axis) => {
                let w = self.window_mut();
                let focus = w.focus;
                if w.grid.maximized().is_some() {
                    w.grid.restore();
                }
                // The new pane is empty and shows its own room picker. Focus
                // stays on the room you're reading (moving it would shrink
                // that room to a compact pane and land you on a blank one).
                if w.grid.split(axis, focus, PaneSlot::default()).is_some() {
                    self.layout_dirty = true;
                }
                Task::none()
            }
            Message::PaneClose(target) => {
                let w = self.window_mut();
                let pane = target.unwrap_or(w.focus);
                if w.grid.len() > 1 {
                    if let Some(slot) = w.close_pane(pane) {
                        self.layout_dirty = true;
                        // Refocus first: release_view keeps whatever is the main view.
                        let refocus = self.focus_pane(self.window().focus);
                        let release = self.release_view(slot.key);
                        Task::batch([refocus, release])
                    } else {
                        Task::none()
                    }
                } else if self.windows.len() > 1 {
                    // Last pane of a window: close the window (like tmux).
                    self.update(Message::WindowClose)
                } else {
                    Task::none()
                }
            }
            Message::PaneZoom => {
                let w = self.window_mut();
                if w.grid.maximized().is_some() {
                    w.grid.restore();
                } else if w.grid.len() > 1 {
                    let focus = w.focus;
                    w.grid.maximize(focus);
                }
                self.layout_dirty = true;
                Task::none()
            }
            Message::PaneFocusDirection(dir) => {
                let w = self.window();
                match w.grid.adjacent(w.focus, dir) {
                    Some(p) => self.focus_pane(p),
                    None => Task::none(),
                }
            }
            Message::PaneCycle => {
                let w = self.window();
                let panes: Vec<pane_grid::Pane> = layout_order(w.grid.layout());
                let idx = panes.iter().position(|p| *p == w.focus).unwrap_or(0);
                match panes.get((idx + 1) % panes.len().max(1)).copied() {
                    Some(p) => self.focus_pane(p),
                    None => Task::none(),
                }
            }
            Message::WindowNew => {
                self.windows.push(Window::new(None));
                self.activate_window(self.windows.len() - 1);
                self.layout_dirty = true;
                // An empty window shows the welcome view (jump to room, …);
                // focusing its pane keeps the draft of the view we're leaving.
                let p = self.window().focus;
                self.focus_pane(p)
            }
            Message::WindowSelect(i) => {
                if i < self.windows.len() && i != self.active_window {
                    self.activate_window(i);
                    let p = self.window().focus;
                    self.focus_pane(p)
                } else {
                    Task::none()
                }
            }
            Message::WindowNext => {
                let n = self.windows.len();
                self.update(Message::WindowSelect((self.active_window + 1) % n))
            }
            Message::WindowPrev => {
                let n = self.windows.len();
                self.update(Message::WindowSelect((self.active_window + n - 1) % n))
            }
            Message::WindowClose => {
                if self.windows.len() <= 1 {
                    return Some(Task::none());
                }
                let closed = self.windows.remove(self.active_window);
                self.active_window = self.active_window.min(self.windows.len() - 1);
                self.pending_pane_focus = None;
                self.layout_dirty = true;
                // Refocus first: release_view keeps whatever is still the main view.
                let p = self.window().focus;
                let mut tasks = vec![self.focus_pane(p)];
                tasks.extend(closed.grid.iter().map(|(_, s)| s.key.clone()).collect::<Vec<_>>()
                    .into_iter().map(|k| self.release_view(k)));
                Task::batch(tasks)
            }
            Message::PaneInputAction(key, action) => {
                self.pane_inputs.entry(key).or_default().perform(action);
                Task::none()
            }
            Message::DropOnPane(key, pane, zone) => self.drop_on_pane(key, pane, zone),
            Message::PaneSend(key) => {
                let Some(content) = self.pane_inputs.get(&key) else { return Some(Task::none()) };
                let mut body = content.text().trim_end_matches('\n').to_string();
                if body.trim().is_empty() {
                    return Some(Task::none());
                }
                // A task for an agent over its budget waits for Send anyway.
                if self.budget_blocks(&key, &body) {
                    self.budgets.hold = Some(key);
                    return Some(Task::none());
                }
                let Some(content) = self.pane_inputs.get_mut(&key) else { return Some(Task::none()) };
                *content = iced::widget::text_editor::Content::new();
                // The pane's composer held the view's draft: it's sent now.
                self.drafts.remove(&key);
                self.remember_prompt(&body);
                if let Some(text) = self.agent_outgoing(&key, &body) {
                    body = text;
                }
                if self.prefs.auto_replace_emoji {
                    body = crate::prefs::replace_emoticons(&body);
                }
                let markdown = self.prefs.use_markdown;
                let core = self.core.clone();
                let k = key.clone();
                Task::batch([
                    Task::perform(
                        async move {
                            let client = core.get_client().await.map_err(|e| e.to_string())?;
                            // Thread keys get the m.thread relation from their Timeline.
                            fluxchat_core::timeline::send_text(&client, &core.timelines, &k, &body, None, markdown)
                                .await.map_err(|e| e.to_string())
                        },
                        |r| match r {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::ShowError(format!("Couldn't send: {e}")),
                        },
                    ),
                    Self::pane_snap_bottom(&key),
                ])
            }
            Message::TmuxPrefix => {
                set_prefix_armed(true);
                self.tmux_prefix = true;
                Task::none()
            }
            Message::TmuxKey(key) => {
                set_prefix_armed(false);
                self.tmux_prefix = false;
                match tmux_command(&key) {
                    Some(m) => self.update(m),
                    None => Task::none(),
                }
            }
            _ => return None,
        };
        Some(task)
    }

    /// Finish a click on an unfocused pane (on mouse release): focus it and
    /// put the cursor in its composer, so the click selects where you type.
    pub(crate) fn commit_pane_focus(&mut self, pane: pane_grid::Pane) -> Task<Message> {
        let w = self.window();
        if pane == w.focus || w.grid.get(pane).is_none() {
            return Task::none(); // closed or refocused by the click itself
        }
        let has_view = w.grid.get(pane).is_some_and(|s| s.key.is_some());
        let task = self.focus_pane(pane);
        if has_view && self.modal.is_none() && !self.quick_switcher_open {
            Task::batch([task, iced::widget::operation::focus(crate::view::input_id())])
        } else {
            task
        }
    }

    /// Focus a pane: it becomes the main view (or the welcome / picker if empty).
    pub(crate) fn focus_pane(&mut self, pane: pane_grid::Pane) -> Task<Message> {
        let w = self.window_mut();
        w.focus = pane;
        w.unzoom_for(pane);
        let key = w.grid.get(pane).and_then(|s| s.key.clone());
        self.layout_dirty = true;
        match key {
            Some(k) if self.selected_room_id.as_deref() != Some(k.as_str()) => self.update(Message::SelectRoom(k)),
            Some(_) => Task::none(),
            None => {
                // Keep the composer draft of the view we're leaving (and show
                // it in the pane the view stays in).
                if let Some(prev) = self.selected_room_id.take() {
                    self.stash_draft(prev.clone());
                    self.show_draft_in_pane(&prev);
                    self.input_content = iced::widget::text_editor::Content::new();
                }
                Task::none()
            }
        }
    }

    /// A pane stopped showing `key`. If nothing shows it anymore, its pane
    /// composer and paging state go, and a thread's timeline with them.
    pub(crate) fn release_view(&mut self, key: Option<String>) -> Task<Message> {
        match key {
            Some(k) if !self.shown_in_pane(&k) && self.selected_room_id.as_deref() != Some(k.as_str()) => {
                self.pane_inputs.remove(&k);
                self.pane_fill.remove(&k);
                if k.starts_with("thread::") {
                    self.close_thread_views(vec![k])
                } else {
                    Task::none()
                }
            }
            _ => Task::none(),
        }
    }
}

/// Panes in reading order (for `o` cycling).
pub(crate) fn layout_order(node: &pane_grid::Node) -> Vec<pane_grid::Pane> {
    match node {
        pane_grid::Node::Split { a, b, .. } => {
            let mut v = layout_order(a);
            v.extend(layout_order(b));
            v
        }
        pane_grid::Node::Pane(p) => vec![*p],
    }
}

/// Route a side pane's message-row message. Actions that work on "the
/// current room" (react, reply, edit, delete, pin, open thread, menus…) go through
/// `InView` so the pane is focused first; hover, selection, links and
/// media controls pass straight through, so hovering a pane never moves focus.
pub fn in_view(key: &str, message: Message) -> Message {
    match message {
        Message::ToggleReaction(..)
        | Message::StartReply(..)
        | Message::StartEdit(..)
        | Message::RetrySend(..)
        | Message::PinMessage(..)
        | Message::OpenEmojiReact(..)
        | Message::ToggleEmojiPicker
        | Message::EmojiSelect(..)
        | Message::DeleteMessage(..)
        | Message::JumpToEvent(..)
        | Message::OpenThread(..)
        | Message::OpenAt(..)
        | Message::ListClick(..)
        | Message::OpenReview(..)
        | Message::OpenContextMenu(..)
        | Message::OpenModal(..) => Message::InView(key.to_string(), Box::new(message)),
        other => other,
    }
}

/// The command for a key pressed after the Ctrl+B prefix.
pub fn tmux_command(key: &str) -> Option<Message> {
    Some(match key {
        "%" => Message::PaneSplit(Axis::Vertical),
        "\"" => Message::PaneSplit(Axis::Horizontal),
        "x" => Message::PaneClose(None),
        "z" => Message::PaneZoom,
        "o" => Message::PaneCycle,
        "ArrowLeft" | "h" => Message::PaneFocusDirection(Direction::Left),
        "ArrowRight" | "l" => Message::PaneFocusDirection(Direction::Right),
        "ArrowUp" | "k" => Message::PaneFocusDirection(Direction::Up),
        "ArrowDown" | "j" => Message::PaneFocusDirection(Direction::Down),
        "c" => Message::WindowNew,
        "n" => Message::WindowNext,
        "p" => Message::WindowPrev,
        "&" => Message::WindowClose,
        "?" => Message::ShowTmuxHelp,
        d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
            Message::WindowSelect(d.parse().ok()?)
        }
        _ => return None,
    })
}

/// Key name for `tmux_command` from an iced key (None = ignore, e.g. modifiers).
pub fn key_name(key: &iced::keyboard::Key) -> Option<String> {
    use iced::keyboard::{key::Named, Key};
    match key {
        Key::Character(c) => Some(c.to_string()),
        Key::Named(Named::ArrowLeft) => Some("ArrowLeft".into()),
        Key::Named(Named::ArrowRight) => Some("ArrowRight".into()),
        Key::Named(Named::ArrowUp) => Some("ArrowUp".into()),
        Key::Named(Named::ArrowDown) => Some("ArrowDown".into()),
        Key::Named(Named::Shift | Named::Control | Named::Alt | Named::Super) => None,
        Key::Named(Named::Escape) => Some("Escape".into()),
        _ => Some(String::new()),
    }
}

/// Help text for `?`.
pub const TMUX_HELP: &str = "Panes (Ctrl+B, then): % split side by side \u{00b7} \" split stacked \u{00b7} x close \u{00b7} z zoom \u{00b7} o next \u{00b7} arrows/hjkl move \u{00b7} c new window \u{00b7} n/p next/prev window \u{00b7} 0\u{2013}9 window \u{00b7} & close window";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tmux_keys_map_to_commands() {
        assert!(matches!(tmux_command("%"), Some(Message::PaneSplit(Axis::Vertical))));
        assert!(matches!(tmux_command("\""), Some(Message::PaneSplit(Axis::Horizontal))));
        assert!(matches!(tmux_command("3"), Some(Message::WindowSelect(3))));
        assert!(matches!(tmux_command("h"), Some(Message::PaneFocusDirection(Direction::Left))));
        assert!(tmux_command("q").is_none());
    }

    #[test]
    fn layout_round_trips() {
        let (mut grid, first) = pane_grid::State::new(PaneSlot { key: Some("!a:x".into()) });
        let (second, _) = grid.split(Axis::Vertical, first, PaneSlot { key: Some("!b:x".into()) }).unwrap();
        grid.split(Axis::Horizontal, second, PaneSlot { key: None });
        let saved = save_node(&grid, grid.layout());
        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedNode = serde_json::from_str(&json).unwrap();
        let restored = pane_grid::State::with_configuration(to_config(back, &|k| k != "!b:x"));
        assert_eq!(restored.len(), 3);
        let keys: Vec<Option<String>> = restored.iter().map(|(_, s)| s.key.clone()).collect();
        assert!(keys.contains(&Some("!a:x".into())));
        // A pane whose room is gone comes back empty.
        assert!(!keys.contains(&Some("!b:x".into())));
    }
}

/// Pane operations driven through the real `update()`, with no client.
#[cfg(test)]
pub(crate) mod flow_tests {
    use super::*;
    use crate::state::FluxChat;

    /// The app on a temp database, with no client (tasks aren't run).
    pub(crate) fn app() -> FluxChat {
        // A counter, not the clock: parallel tests can start in the same tick.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fluxchat-pane-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = fluxchat_core::db::AppDb::open(&dir.join("t.db")).unwrap();
        FluxChat::new(std::sync::Arc::new(fluxchat_core::state::AppState::new(db)))
    }

    fn keys(app: &FluxChat) -> Vec<Option<String>> {
        app.window().grid.iter().map(|(_, s)| s.key.clone()).collect()
    }

    fn pane_of(app: &FluxChat, key: Option<&str>) -> pane_grid::Pane {
        *app.window().grid.iter().find(|(_, s)| s.key.as_deref() == key).unwrap().0
    }

    /// Press + release on a pane's title-bar control, as iced delivers it:
    /// `PaneClicked` on press, the button's message on release, then the
    /// global left-release.
    fn click(app: &mut FluxChat, pane: pane_grid::Pane, msg: Message) {
        let _ = app.update(Message::PaneClicked(pane));
        let _ = app.update(msg);
        let _ = app.update(Message::SidebarDragEnd);
    }

    fn split_stacked_from_title_bar(app: &mut FluxChat) {
        let a = app.window().focus;
        click(app, a, Message::Batch(vec![Message::PaneFocus(a), Message::PaneSplit(Axis::Horizontal)]));
    }

    fn rooms(ids: &[&str]) -> Vec<fluxchat_core::RoomInfo> {
        ids.iter().map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), ..Default::default() }).collect()
    }

    #[tokio::test]
    async fn ctrl_tab_walks_back_through_recent_rooms_and_settles_when_ctrl_is_let_go() {
        let mut app = app();
        app.rooms = rooms(&["!a:x", "!b:x", "!c:x"]);
        for room in ["!a:x", "!b:x", "!c:x"] {
            let _ = app.update(Message::SelectRoom(room.into()));
        }
        assert_eq!(app.recent_rooms, ["!c:x", "!b:x", "!a:x"]);

        // One press and release: the room before this one, like Alt+Tab.
        let _ = app.update(Message::RecentRoom(1));
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        assert_eq!(app.recent_rooms, ["!c:x", "!b:x", "!a:x"], "not reshuffled mid-walk");
        let _ = app.update(Message::RecentRoomCommit);
        assert_eq!(app.recent_rooms, ["!b:x", "!c:x", "!a:x"]);
        // So pressing it again goes back where you were.
        let _ = app.update(Message::RecentRoom(1));
        let _ = app.update(Message::RecentRoomCommit);
        assert_eq!(app.selected_room_id.as_deref(), Some("!c:x"));

        // Ctrl held, Tab twice: two rooms back; Shift steps the other way; it wraps.
        let _ = app.update(Message::RecentRoom(1));
        let _ = app.update(Message::RecentRoom(1));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        let _ = app.update(Message::RecentRoom(-1));
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        let _ = app.update(Message::RecentRoom(1));
        let _ = app.update(Message::RecentRoom(1));
        assert_eq!(app.selected_room_id.as_deref(), Some("!c:x"), "past the oldest: back to where it started");
        let _ = app.update(Message::RecentRoom(-1));
        let _ = app.update(Message::RecentRoomCommit);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert_eq!(app.recent_rooms, ["!a:x", "!c:x", "!b:x"]);
    }

    #[tokio::test]
    async fn recent_rooms_skip_rooms_you_left_and_a_walk_ends_when_the_window_loses_the_keyboard() {
        let mut app = app();
        app.rooms = rooms(&["!a:x", "!b:x", "!c:x"]);
        for room in ["!a:x", "!b:x", "!c:x"] {
            let _ = app.update(Message::SelectRoom(room.into()));
        }
        // A thread of a room counts as that room, not as a stop of its own.
        let thread = fluxchat_core::timeline::thread_key("!c:x", "$root");
        let _ = app.update(Message::OpenAt(thread.clone(), Placement::Here));
        assert_eq!(app.selected_room_id.as_deref(), Some(thread.as_str()), "the thread is the main view");
        assert_eq!(app.recent_rooms, ["!c:x", "!b:x", "!a:x"]);

        // Left !b: the walk goes straight to !a.
        app.rooms = rooms(&["!a:x", "!c:x"]);
        let _ = app.update(Message::RecentRoom(1));
        assert_eq!(app.active_real_room(), Some("!a:x"));
        // Ctrl is let go while another app has the keyboard: we never hear it.
        let _ = app.update(Message::WindowFocusChanged(false));
        assert!(app.recent_cycle.is_none());
        assert_eq!(app.recent_rooms.first().map(String::as_str), Some("!a:x"));

        // Nothing to walk with a single room.
        let mut app = super::flow_tests::app();
        app.rooms = rooms(&["!a:x"]);
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::RecentRoom(1));
        assert!(app.recent_cycle.is_none());
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn rooms_you_stopped_using_are_let_go_and_the_ones_in_use_are_not() {
        let row = |id: &str| fluxchat_core::MessageInfo { event_id: id.into(), sender: "@u:x".into(), body: "hi".into(), ..Default::default() };
        let mut app = app();
        let ids: Vec<String> = (0..30).map(|i| format!("!r{i}:x")).collect();
        app.rooms = rooms(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        // Thirty rooms visited one after the other, each loaded as it opens.
        for id in &ids {
            let _ = app.update(Message::SelectRoom(id.clone()));
            app.messages_by_room.insert(id.clone(), vec![row("$m")]);
            app.members_by_room.insert(id.clone(), Vec::new());
        }
        app.drafts.insert("!r5:x".into(), "half a thought".into());
        // An agent's room (followed in the background), one with a message
        // still on its way, one in another pane, and one in another window.
        app.agent_rooms = vec!["!r0:x".into()];
        app.messages_by_room.get_mut("!r1:x").unwrap().push(fluxchat_core::MessageInfo {
            event_id: "~local-1".into(), body: "sending".into(), ..Default::default()
        });
        let _ = app.update(Message::OpenAt("!r2:x".into(), Placement::Right));
        let _ = app.update(Message::SelectRoom("!r29:x".into()));
        let _ = app.update(Message::OpenAt("!r3:x".into(), Placement::NewWindow));
        let _ = app.update(Message::WindowSelect(0));
        // A thread of an idle room on screen keeps its room.
        let thread = fluxchat_core::timeline::thread_key("!r4:x", "$root");
        let _ = app.update(Message::OpenAt(thread.clone(), Placement::Right));
        app.messages_by_room.insert(thread.clone(), vec![row("$root")]);

        let _ = app.release_idle_rooms();
        let loaded = |app: &FluxChat, id: &str| app.messages_by_room.contains_key(id);
        for kept in ["!r0:x", "!r1:x", "!r2:x", "!r3:x", "!r4:x", "!r29:x"] {
            assert!(loaded(&app, kept), "{kept} is in use and was let go");
        }
        assert!(loaded(&app, &thread));
        // The recently used ones stay too; the long unvisited ones are gone.
        assert!(loaded(&app, "!r25:x") && loaded(&app, "!r20:x"));
        assert!(!loaded(&app, "!r5:x") && !loaded(&app, "!r6:x"));
        assert!(!app.members_by_room.contains_key("!r5:x"));
        let rooms_loaded = app.messages_by_room.keys().filter(|k| !k.starts_with("thread::")).count();
        assert!(rooms_loaded <= app.recent_rooms.len() + 5, "{rooms_loaded} rooms still loaded");
        // What you typed there is not part of what's let go.
        assert_eq!(app.drafts.get("!r5:x").map(String::as_str), Some("half a thought"));
        // Opening one again asks for its messages, as for a room never opened.
        let _ = app.update(Message::SelectRoom("!r5:x".into()));
        assert_eq!(app.selected_room_id.as_deref(), Some("!r5:x"));
        assert!(!loaded(&app, "!r5:x"), "nothing pretends to be loaded until the timeline answers");
        // (That visit pushed the oldest recent room out.) Once they're gone
        // there is nothing more to let go, and no work.
        let _ = app.release_idle_rooms();
        assert_eq!(app.release_idle_rooms().units(), 0);
    }

    #[tokio::test]
    async fn close_view_closes_the_pane_then_the_window_then_the_side_panel() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.threads_open = true;
        // Two panes: the focused one goes, the panel stays.
        let _ = app.update(Message::PaneSplit(Axis::Vertical));
        assert_eq!(app.window().grid.len(), 2);
        let _ = app.update(Message::CloseView);
        assert_eq!(app.window().grid.len(), 1);
        assert!(app.threads_open);
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        // A second window with one pane: the window goes.
        let _ = app.update(Message::WindowNew);
        assert_eq!(app.windows.len(), 2);
        let _ = app.update(Message::CloseView);
        assert_eq!(app.windows.len(), 1);
        assert!(app.threads_open);
        // One pane, one window: the side panel.
        let _ = app.update(Message::CloseView);
        assert!(!app.threads_open);
        // Nothing left to close: nothing happens (the room stays).
        let _ = app.update(Message::CloseView);
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn split_keeps_focus_and_opens_no_palette() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.window().focused_key(), Some("!a:x"));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert!(!app.quick_switcher_open);
    }

    #[tokio::test]
    async fn close_new_empty_pane_restores_room() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        let empty = pane_of(&app, None);
        click(&mut app, empty, Message::PaneClose(Some(empty)));
        assert_eq!(keys(&app), vec![Some("!a:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn media_menu_opens_and_copy_mxc_closes_it() {
        let mut app = app();
        let _ = app.update(Message::OpenContextMenu(crate::state::ContextMenu::Media {
            url: "mxc://x/y".into(),
        }));
        assert!(matches!(
            app.context_menu,
            Some(crate::state::ContextMenu::Media { .. })
        ));
        // The action is pure clipboard, run headless: just must close the menu.
        let _ = app.update(Message::ContextMenuAction("copy_mxc".into(), "mxc://x/y".into()));
        assert!(app.context_menu.is_none());
    }

    #[tokio::test]
    async fn ctrl_b_x_closes_focused_pane() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        let _ = app.update(Message::TmuxPrefix);
        let _ = app.update(Message::TmuxKey("x".into()));
        assert_eq!(keys(&app), vec![Some("!b:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
    }

    #[tokio::test]
    async fn picking_a_room_in_an_empty_pane_fills_that_pane() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        let empty = pane_of(&app, None);
        click(&mut app, empty, Message::FillPane(empty, "!b:x".into()));
        let mut k = keys(&app);
        k.sort();
        assert_eq!(k, vec![Some("!a:x".to_string()), Some("!b:x".to_string())]);
        // The click also focuses the pane it filled.
        assert_eq!(app.window().focus, empty);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
    }

    #[tokio::test]
    async fn closing_an_unfocused_pane_keeps_the_main_view() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        let pb = pane_of(&app, Some("!b:x"));
        click(&mut app, pb, Message::PaneClose(Some(pb)));
        assert_eq!(keys(&app), vec![Some("!a:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn closing_a_pane_from_its_title_bar_never_refocuses_it() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        let pb = pane_of(&app, Some("!b:x"));
        click(&mut app, pb, Message::PaneClose(Some(pb)));
        assert!(app.window().grid.get(app.window().focus).is_some());
        assert!(app.pending_pane_focus.is_none());
    }

    #[tokio::test]
    async fn new_window_keeps_draft_and_closing_it_returns() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.input_text = "half-written".into();
        let _ = app.update(Message::WindowNew);
        assert_eq!(app.windows.len(), 2);
        assert_eq!(app.selected_room_id, None);
        assert_eq!(app.drafts.get("!a:x").map(String::as_str), Some("half-written"));
        let _ = app.update(Message::WindowClose);
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert_eq!(app.input_text, "half-written");
    }

    #[tokio::test]
    async fn closing_last_pane_of_second_window_closes_the_window() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::PaneClose(None));
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn every_thread_gets_its_own_pane_and_they_close_cleanly() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t1".into()));
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"), "focus stays on the room");
        // A second thread of the same room opens in a pane of its own; the
        // first thread pane is never replaced.
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t2".into()));
        let t2 = fluxchat_core::timeline::thread_key("!a:x", "$t2");
        assert_eq!(app.window().grid.len(), 3, "a third pane, not a replacement");
        assert!(app.shown_in_pane(&t2) && app.shown_in_pane(&t1));
        // Close t2 from its title bar; t1 and the room remain.
        let pt = pane_of(&app, Some(t2.as_str()));
        click(&mut app, pt, Message::PaneClose(Some(pt)));
        let ks = keys(&app);
        assert_eq!(ks.len(), 2);
        assert!(ks.contains(&Some("!a:x".to_string())) && ks.contains(&Some(t1.clone())), "{ks:?}");
        assert!(!app.shown_in_pane(&t2));
    }

    #[tokio::test]
    async fn a_followed_thread_replaces_the_rooms_thread_pane() {
        // An agent thread-follow (Placement::Follow) keeps the old swap: one
        // thread pane per room, so a stream of runs doesn't stack panes.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t1".into()));
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        let _ = app.update(Message::OpenAt(fluxchat_core::timeline::thread_key("!a:x", "$t2"), Placement::Follow));
        let t2 = fluxchat_core::timeline::thread_key("!a:x", "$t2");
        assert_eq!(app.window().grid.len(), 2, "reused, not split");
        assert!(app.shown_in_pane(&t2) && !app.shown_in_pane(&t1));
        assert!(!app.pane_inputs.contains_key(&t1), "the replaced thread is released");
    }

    #[tokio::test]
    async fn actions_in_a_side_pane_apply_to_that_pane() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        let pb = pane_of(&app, Some("!b:x"));
        // Delete from b's hover bar: press in b, release on the button.
        let wrapped = in_view("!b:x", Message::DeleteMessage("$e".into()));
        click(&mut app, pb, wrapped);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        assert!(app.pending_redactions.get("!b:x").is_some_and(|p| p.contains("$e")));
        assert!(!app.pending_redactions.contains_key("!a:x"));
        // Hover / links aren't wrapped, so they never move focus.
        assert!(matches!(in_view("!b:x", Message::OpenUrl("u".into())), Message::OpenUrl(_)));
    }

    #[tokio::test]
    async fn thread_opened_from_a_side_pane_splits_beside_that_pane() {
        // Left: room a over thread t1; right: room b. Focus on t1.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        let pa = pane_of(&app, Some("!a:x"));
        click(&mut app, pa, Message::PaneFocus(pa));
        split_stacked_from_title_bar(&mut app);
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        let below = pane_of(&app, None);
        let _ = app.update(Message::FillPane(below, t1.clone()));
        click(&mut app, below, Message::PaneFocus(below));
        assert_eq!(app.selected_room_id.as_deref(), Some(t1.as_str()));
        // A new thread's summary clicked in a's (unfocused) pane: the click
        // makes a the origin, and the thread gets a pane of its own beside it
        // — t1 below stays open.
        let t2 = fluxchat_core::timeline::thread_key("!a:x", "$t2");
        click(&mut app, pa, in_view("!a:x", Message::OpenThread("!a:x".into(), "$t2".into())));
        assert_eq!(app.window().grid.len(), 4, "a new pane, not a replacement");
        assert!(app.shown_in_pane(&t2) && app.shown_in_pane(&t1));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"), "focus on the room it was opened from");
    }

    #[tokio::test]
    async fn a_thread_opened_from_the_sidebar_splits_beside_the_focused_thread() {
        // Room a over thread t1, focus on t1; open t2 from the sidebar.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t1".into()));
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        let pt = pane_of(&app, Some(t1.as_str()));
        click(&mut app, pt, Message::PaneFocus(pt));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t2".into()));
        let t2 = fluxchat_core::timeline::thread_key("!a:x", "$t2");
        assert_eq!(app.window().grid.len(), 3, "a new pane, not a replacement");
        assert!(app.shown_in_pane(&t2) && app.shown_in_pane(&t1), "both threads stay open");
        assert_eq!(app.selected_room_id.as_deref(), Some(t1.as_str()), "focus stays where you were");
        assert!(app.window().pane_with("!a:x").is_some(), "the room pane stays");
        // A followed thread (agent run) still swaps the focused thread pane.
        let _ = app.update(Message::OpenAt(fluxchat_core::timeline::thread_key("!a:x", "$t3"), Placement::Follow));
        let t3 = fluxchat_core::timeline::thread_key("!a:x", "$t3");
        assert_eq!(pane_of(&app, Some(t3.as_str())), pt);
        assert!(!app.shown_in_pane(&t1), "the followed thread replaced the focused one");
    }

    #[tokio::test]
    async fn thread_roots_keep_their_summary_in_a_side_pane() {
        // Room a split beside a thread: a is now a side pane, not the main view.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$root".into()));
        let pt = pane_of(&app, Some(fluxchat_core::timeline::thread_key("!a:x", "$root").as_str()));
        click(&mut app, pt, Message::PaneFocus(pt));
        assert_ne!(app.selected_room_id.as_deref(), Some("!a:x"));
        let root = fluxchat_core::MessageInfo { event_id: "$root".into(), thread_count: Some(3), ..Default::default() };
        let plain = fluxchat_core::MessageInfo { event_id: "$plain".into(), ..Default::default() };
        assert!(app.thread_summary_row("!a:x", &root).is_some());
        assert!(app.thread_summary_row("!a:x", &plain).is_none());
    }

    #[tokio::test]
    async fn thread_menu_opens_where_asked() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let pa = app.window().focus;
        let t = |r: &str| fluxchat_core::timeline::thread_key("!a:x", r);
        let at = |r: &str, p| Message::OpenAt(t(r), p);

        let _ = app.update(at("$below", Placement::Below));
        assert_eq!(app.window().grid.adjacent(pa, Direction::Down), Some(pane_of(&app, Some(t("$below").as_str()))));
        let _ = app.update(at("$right", Placement::Right));
        assert_eq!(app.window().grid.adjacent(pa, Direction::Right), Some(pane_of(&app, Some(t("$right").as_str()))));
        assert_eq!(app.window().grid.len(), 3, "explicit placement never reuses a thread pane");
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"), "focus stays where you were");

        // Already open in a pane: an explicit placement opens a second view
        // of it (focus still stays put); a plain open goes to a copy.
        let _ = app.update(at("$below", Placement::Right));
        assert_eq!(app.window().grid.len(), 4);
        assert_eq!(app.window().grid.iter().filter(|(_, s)| s.key.as_deref() == Some(t("$below").as_str())).count(), 2);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"), "explicit placement never steals focus");
        let _ = app.update(at("$below", Placement::Auto));
        assert_eq!(app.window().grid.len(), 4, "a plain open goes to a copy, never a third one");
        assert_eq!(app.window().focused_key(), Some(t("$below").as_str()));
        // Close the copy that isn't focused; the thread stays shown once.
        let extra = *app.window().grid.iter()
            .find(|(p, s)| s.key.as_deref() == Some(t("$below").as_str()) && **p != app.window().focus)
            .unwrap().0;
        click(&mut app, extra, Message::PaneClose(Some(extra)));
        assert_eq!(app.window().grid.len(), 3);
        assert!(app.shown_in_pane(&t("$below")), "the other copy keeps it open");

        // Here: the focused pane shows it (the thread it replaces is released).
        let _ = app.update(at("$here", Placement::Here));
        assert_eq!(app.window().grid.len(), 3);
        assert_eq!(app.selected_room_id.as_deref(), Some(t("$here").as_str()));
        assert!(!app.shown_in_pane(&t("$below")));

        // New window: its only pane.
        let _ = app.update(at("$win", Placement::NewWindow));
        assert_eq!(app.windows.len(), 2);
        assert_eq!(keys(&app), vec![Some(t("$win"))]);
        assert_eq!(app.selected_room_id.as_deref(), Some(t("$win").as_str()));
        // A new window of a thread that's already open goes to the new
        // window's pane, not back to the pane that shows it.
        let _ = app.update(at("$below", Placement::NewWindow));
        assert_eq!(app.windows.len(), 3);
        assert_eq!(keys(&app), vec![Some(t("$below"))]);
    }

    #[tokio::test]
    async fn clicking_an_open_thread_goes_to_it() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t1".into()));
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t1".into()));
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.selected_room_id.as_deref(), Some(t1.as_str()));
    }

    #[tokio::test]
    async fn dropping_on_a_pane_edge_splits_that_side_and_the_middle_replaces() {
        use crate::dnd::DropZone;
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let pa = app.window().focus;
        let _ = app.update(Message::DropOnPane("!b:x".into(), pa, DropZone::Left));
        let pb = pane_of(&app, Some("!b:x"));
        assert_eq!(app.window().grid.adjacent(pa, Direction::Left), Some(pb));
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"), "the dropped room is focused");
        let _ = app.update(Message::DropOnPane("!c:x".into(), pa, DropZone::Bottom));
        assert_eq!(app.window().grid.adjacent(pa, Direction::Down), Some(pane_of(&app, Some("!c:x"))));
        // The middle of an unfocused pane: shown there (a's pane now holds d).
        let _ = app.update(Message::DropOnPane("!d:x".into(), pa, DropZone::Center));
        assert_eq!(pane_of(&app, Some("!d:x")), pa);
        assert!(!app.shown_in_pane("!a:x"));
        assert_eq!(app.selected_room_id.as_deref(), Some("!d:x"));
        // Something already open is focused, not duplicated.
        let _ = app.update(Message::DropOnPane("!b:x".into(), pa, DropZone::Right));
        assert_eq!(app.window().grid.len(), 3);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
    }

    #[tokio::test]
    async fn a_room_open_in_another_window_is_switched_to() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert_eq!(app.active_window, 1);
        // Clicking a (from the room list, a notification, …) goes back to window 0.
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        assert_eq!(app.active_window, 0);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert_eq!(app.windows[1].focused_key(), Some("!b:x"), "window 1 is left as it was");
        assert_eq!(app.pane_keys().filter(|k| *k == "!a:x").count(), 1);
    }

    #[tokio::test]
    async fn rooms_in_unfocused_panes_count_as_on_screen() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert!(app.visible("!b:x") && app.room_visible("!b:x"));
        let _ = app.update(Message::OpenThread("!c:x".into(), "$t".into()));
        assert!(app.room_visible("!c:x"), "a thread puts its room on screen");
        let _ = app.update(Message::WindowNew);
        assert!(!app.room_visible("!b:x"), "other windows aren't on screen");
    }

    #[tokio::test]
    async fn escape_in_a_thread_pane_goes_back_to_its_room() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t".into()));
        let t = fluxchat_core::timeline::thread_key("!a:x", "$t");
        let pt = pane_of(&app, Some(t.as_str()));
        click(&mut app, pt, Message::PaneFocus(pt));
        assert_eq!(app.selected_room_id.as_deref(), Some(t.as_str()));
        let _ = app.update(Message::Escape);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert_eq!(app.window().grid.len(), 2, "the thread pane stays open");
        // In the room, Esc with nothing to dismiss does nothing.
        let _ = app.update(Message::Escape);
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn after_a_split_the_next_room_picked_fills_the_empty_pane() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        let empty = pane_of(&app, None);
        // From the room list (or the switcher): a stays, b goes in the new pane.
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert_eq!(pane_of(&app, Some("!b:x")), empty);
        assert!(app.shown_in_pane("!a:x"));
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        // No empty pane left: the focused pane switches as usual.
        let _ = app.update(Message::SelectRoom("!c:x".into()));
        assert_eq!(pane_of(&app, Some("!c:x")), empty);
        assert!(app.shown_in_pane("!a:x"));
    }

    #[tokio::test]
    async fn zoom_never_hides_what_you_go_to() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let pa = pane_of(&app, Some("!a:x"));
        let _ = app.update(Message::PaneZoom);
        assert_eq!(app.window().grid.maximized(), Some(pa));
        // Moving focus to a hidden pane unzooms (tmux does the same).
        let _ = app.update(Message::PaneFocusDirection(Direction::Right));
        assert_eq!(app.window().grid.maximized(), None);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        // Opening something beside a zoomed pane unzooms so it's visible.
        let _ = app.update(Message::PaneZoom);
        let _ = app.update(Message::OpenThread("!b:x".into(), "$t".into()));
        assert_eq!(app.window().grid.maximized(), None);
        // A room picked into the zoomed pane itself keeps the zoom.
        let pb = app.window().focus;
        let _ = app.update(Message::PaneZoom);
        let _ = app.update(Message::OpenAt("!c:x".into(), Placement::Here));
        assert_eq!(app.window().grid.maximized(), Some(pb));
        // A lone pane can't be zoomed.
        let mut solo = super::flow_tests::app();
        let _ = solo.update(Message::SelectRoom("!a:x".into()));
        let _ = solo.update(Message::PaneZoom);
        assert_eq!(solo.window().grid.maximized(), None);
    }

    #[tokio::test]
    async fn zoom_is_restored_with_the_layout() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = app.update(Message::PaneZoom);
        app.save_layout();
        app.rooms = ["!a:x", "!b:x"].iter()
            .map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), ..Default::default() })
            .collect();
        app.windows = vec![Window::new(None)];
        let _ = app.restore_layout();
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.window().grid.maximized(), Some(app.window().focus));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
    }

    #[tokio::test]
    async fn leaving_a_room_closes_its_panes_everywhere() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Below));
        let _ = app.update(Message::OpenAt("!a:x".into(), Placement::Auto));
        let _ = app.update(Message::LeaveRoom("!a:x".into()));
        // a and its thread are gone; b is the main view, and nothing's stale.
        assert_eq!(keys(&app), vec![Some("!b:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        assert_eq!(app.window().focused_key(), app.selected_room_id.as_deref());
    }

    #[tokio::test]
    async fn leaving_the_only_room_on_screen_moves_to_its_neighbour() {
        let mut app = app();
        app.rooms = ["!a:x", "!b:x"].iter()
            .map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), name: id.to_string(), ..Default::default() })
            .collect();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::LeaveRoom("!a:x".into()));
        assert_eq!(keys(&app), vec![Some("!b:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
    }

    #[tokio::test]
    async fn picking_a_room_open_in_another_window_goes_there() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        split_stacked_from_title_bar(&mut app);
        let empty = pane_of(&app, None);
        let _ = app.update(Message::FillPane(empty, "!a:x".into()));
        assert_eq!(app.active_window, 0);
        assert_eq!(app.pane_keys().filter(|k| *k == "!a:x").count(), 1);
    }

    #[tokio::test]
    async fn a_thread_replaced_by_a_room_pick_is_released() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt(fluxchat_core::timeline::thread_key("!a:x", "$t"), Placement::Here));
        let t = fluxchat_core::timeline::thread_key("!a:x", "$t");
        assert!(app.pane_inputs.contains_key(&t) || app.selected_room_id.as_deref() == Some(t.as_str()));
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert!(!app.shown_in_pane(&t));
        assert!(!app.pane_inputs.contains_key(&t));
    }

    #[tokio::test]
    async fn open_here_and_drops_go_exactly_where_asked_even_with_an_empty_pane() {
        use crate::dnd::DropZone;
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        let pa = pane_of(&app, Some("!a:x"));
        let empty = pane_of(&app, None);
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Here));
        assert_eq!(pane_of(&app, Some("!b:x")), pa);
        let _ = app.update(Message::DropOnPane("!c:x".into(), pa, DropZone::Center));
        assert_eq!(pane_of(&app, Some("!c:x")), pa);
        assert_eq!(pane_of(&app, None), empty, "the empty pane is still waiting");
        assert_eq!(app.selected_room_id.as_deref(), Some("!c:x"));
    }

    #[tokio::test]
    async fn a_followed_thread_reuses_the_thread_pane_next_to_its_room() {
        // Left: room a over thread t1; right: thread t9 of a too.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let t9 = fluxchat_core::timeline::thread_key("!a:x", "$t9");
        let _ = app.update(Message::OpenAt(t9.clone(), Placement::Auto));
        let pa = pane_of(&app, Some("!a:x"));
        split_stacked_from_title_bar(&mut app);
        let t1 = fluxchat_core::timeline::thread_key("!a:x", "$t1");
        let below = pane_of(&app, None);
        let _ = app.update(Message::FillPane(below, t1.clone()));
        assert_eq!(app.selected_room_id.as_deref(), Some(t1.as_str()), "a picked pane is focused");
        click(&mut app, pa, Message::PaneFocus(pa));
        // A plain click gives t2 its own pane; the panes above/below stay.
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t2".into()));
        let t2 = fluxchat_core::timeline::thread_key("!a:x", "$t2");
        assert_eq!(app.window().grid.len(), 4, "a new pane beside the room");
        assert!(app.shown_in_pane(&t2) && app.shown_in_pane(&t1) && app.shown_in_pane(&t9));
        // A followed thread swaps the thread pane next to the focused room.
        let _ = app.update(Message::OpenAt(fluxchat_core::timeline::thread_key("!a:x", "$t3"), Placement::Follow));
        let t3 = fluxchat_core::timeline::thread_key("!a:x", "$t3");
        assert_eq!(pane_of(&app, Some(t3.as_str())), below);
        assert!(!app.shown_in_pane(&t1), "the pane next to the room is the one replaced");
        assert!(app.shown_in_pane(&t9));
    }

    #[tokio::test]
    async fn closing_the_window_saves_the_layout_immediately() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Auto));
        assert!(app.layout_dirty);
        let _ = app.update(Message::CloseRequested);
        assert!(!app.layout_dirty);
        let saved = app.core.db.get_setting(LAYOUT_KEY).expect("layout saved");
        assert!(saved.contains("!b:x"));
    }

    #[tokio::test]
    async fn pins_open_as_a_persisted_sidebar() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::TogglePins);
        assert!(app.pins_open);
        assert_eq!(app.core.db.get_setting("pins_open").as_deref(), Some("true"));
        let _ = app.update(Message::TogglePins);
        assert_eq!(app.core.db.get_setting("pins_open").as_deref(), Some("false"));
    }

    #[tokio::test]
    async fn back_pagination_is_one_page_at_a_time_and_stops() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.last_scroll_offset = 0.0;
        let _ = app.start_back_pagination("!a:x".into(), 5);
        assert!(app.paginating);
        assert_eq!(app.paginate_empty_budget, 5);
        // A second request while one is in flight is ignored.
        let _ = app.start_back_pagination("!a:x".into(), 1);
        assert_eq!(app.paginate_empty_budget, 5);

        // A page that showed nothing, still at the top: one more, budget down.
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert!(app.paginating);
        assert_eq!(app.paginate_empty_budget, 4);

        // Scrolled away meanwhile: stop.
        app.last_scroll_offset = 500.0;
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert!(!app.paginating);

        // Budget used up: stop even at the top.
        app.last_scroll_offset = 0.0;
        let _ = app.start_back_pagination("!a:x".into(), 0);
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert!(!app.paginating);

        // Reached the start of history: never again for this view.
        let _ = app.start_back_pagination("!a:x".into(), 5);
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(true)));
        assert!(!app.paginating);
        let _ = app.start_back_pagination("!a:x".into(), 5);
        assert!(!app.paginating);
    }

    #[tokio::test]
    async fn an_underfilled_view_keeps_loading_until_it_fills() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.last_scroll_offset = 0.0;
        app.messages_underfilled = true;
        let _ = app.start_back_pagination("!a:x".into(), 0);
        // The page showed a row, but the view is still short: next page,
        // with a fresh budget.
        app.messages_by_room.insert("!a:x".into(), vec![fluxchat_core::MessageInfo {
            event_id: "$1".into(), body: "hi".into(), ..Default::default()
        }]);
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert!(app.paginating);
        assert_eq!(app.paginate_empty_budget, crate::update::MAX_EMPTY_PAGES);

        // Pages of only hidden events (thread replies, edits) don't stop it
        // either, up to its own cap.
        for _ in 0..3 {
            let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
            assert!(app.paginating);
            assert_eq!(app.paginate_empty_budget, crate::update::MAX_EMPTY_PAGES);
        }
        app.underfill_pages = u8::MAX;
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert_eq!(app.paginate_empty_budget, crate::update::MAX_EMPTY_PAGES - 1);
        app.underfill_pages = 0;

        // A failed page is retried (after a delay) while it doesn't fill...
        let _ = app.update(Message::PaginateSettled("!a:x".into(), None));
        assert!(!app.paginating);
        let _ = app.update(Message::PaginateRetry("!a:x".into(), 2));
        assert!(app.paginating);
        assert_eq!(app.paginate_empty_budget, 2);

        // ...but not once it fills.
        let _ = app.update(Message::PaginateSettled("!a:x".into(), None));
        app.messages_underfilled = false;
        let _ = app.update(Message::PaginateRetry("!a:x".into(), 1));
        assert!(!app.paginating);
    }

    #[tokio::test]
    async fn scrolling_up_at_the_top_loads_more() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::TimelineWheelUpAtTop);
        assert!(app.paginating);
        // Not again while that page is in flight.
        app.paginate_empty_budget = 0;
        let _ = app.update(Message::TimelineWheelUpAtTop);
        assert_eq!(app.paginate_empty_budget, 0);
    }

    #[tokio::test]
    async fn room_icon_upload_shows_progress_errors_and_the_new_icon() {
        let mut app = app();
        let _ = app.update(Message::RoomAvatarPicked("!a:x".into(), "image/png", vec![1, 2, 3]));
        assert!(app.room_avatar_status.as_deref().is_some_and(|s| s.starts_with("Uploading")));
        let _ = app.update(Message::RoomAvatarUploaded("!a:x".into(), Err("too big".into())));
        assert!(app.room_avatar_status.as_deref().is_some_and(|s| s.contains("too big")));
        let _ = app.update(Message::RoomAvatarUploaded("!a:x".into(), Ok(("mxc://x/new".into(), vec![1, 2, 3]))));
        assert!(app.room_avatar_status.is_none());
        // Shown from the uploaded bytes, without downloading it back.
        assert!(app.avatar_cache.contains_key("mxc://x/new"));
    }

    #[tokio::test]
    async fn update_check_result_arms_and_clears_the_chip() {
        let mut app = app();
        assert_eq!(app.update_available, None);
        // A failure stays silent: no chip, no state.
        let _ = app.update(Message::UpdateChecked(Err("HTTP 404".into())));
        assert_eq!(app.update_available, None);
        // A newer release arms the chip with its version.
        let _ = app.update(Message::UpdateChecked(Ok(Some("9.9.9".into()))));
        assert_eq!(app.update_available.as_deref(), Some("9.9.9"));
        // A later check finding nothing (repo downgraded, say) clears it.
        let _ = app.update(Message::UpdateChecked(Ok(None)));
        assert_eq!(app.update_available, None);
    }

    fn typed(app: &FluxChat, key: &str) -> Option<String> {
        app.pane_inputs.get(key).map(|c| c.text().trim_end_matches('\n').to_string())
    }

    fn row(id: &str) -> fluxchat_core::MessageInfo {
        fluxchat_core::MessageInfo { event_id: id.into(), body: "hi".into(), sender: "@u:x".into(), ..Default::default() }
    }

    #[tokio::test]
    async fn a_room_left_in_a_side_pane_keeps_a_composer_with_its_draft() {
        // a was opened as the main view: nothing ever gave it a pane composer.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        app.input_text = "half-written".into();
        let pb = pane_of(&app, Some("!b:x"));
        click(&mut app, pb, Message::PaneFocus(pb));
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        assert_eq!(typed(&app, "!a:x").as_deref(), Some("half-written"), "a's pane shows what was being written");
        assert_eq!(app.input_text, "", "b's composer starts with b's own draft");
        // Back in a, the draft is in the main composer; b's pane has a composer too.
        let pa = pane_of(&app, Some("!a:x"));
        click(&mut app, pa, Message::PaneFocus(pa));
        assert_eq!(app.input_text, "half-written");
        assert_eq!(typed(&app, "!b:x").as_deref(), Some(""));
        // A room picked into a fresh split leaves the first room a composer as well.
        let mut app = super::flow_tests::app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert!(app.pane_inputs.contains_key("!a:x"));
        // A view that left the screen keeps no pane composer behind.
        let _ = app.update(Message::SelectRoom("!c:x".into()));
        assert!(!app.pane_inputs.contains_key("!b:x"));
    }

    #[tokio::test]
    async fn sending_from_a_side_pane_sends_the_draft_once() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        app.input_text = "ship it".into();
        let pb = pane_of(&app, Some("!b:x"));
        click(&mut app, pb, Message::PaneFocus(pb));
        let _ = app.update(Message::PaneSend("!a:x".into()));
        assert_eq!(typed(&app, "!a:x").as_deref(), Some(""));
        assert!(!app.drafts.contains_key("!a:x"), "or it would come back in a's composer");
    }

    #[tokio::test]
    async fn opening_beside_an_empty_focused_pane_fills_it() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::WindowNew);
        // Cmd+click / "Open to the right" in an empty window: the room, not
        // a blank pane with the room beside it.
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        assert_eq!(keys(&app), vec![Some("!b:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        // The same for a plain open of a room (a run opened from the Runs dialog).
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::OpenAt("!c:x".into(), Placement::Auto));
        assert_eq!(keys(&app), vec![Some("!c:x".to_string())]);
        assert_eq!(app.selected_room_id.as_deref(), Some("!c:x"));
        // A thread opened plainly still brings its room: room, thread beside it.
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::OpenThread("!d:x".into(), "$t".into()));
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.selected_room_id.as_deref(), Some("!d:x"));
        // With a view in focus, "to the right" still splits.
        let _ = app.update(Message::OpenAt("!e:x".into(), Placement::Right));
        assert_eq!(app.window().grid.len(), 3);
    }

    #[tokio::test]
    async fn a_pane_left_alone_is_not_zoomed() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = app.update(Message::PaneZoom);
        assert!(app.window().grid.maximized().is_some());
        // b's pane goes (the room was left) while a is zoomed.
        let _ = app.update(Message::LeaveRoom("!b:x".into()));
        assert_eq!(keys(&app), vec![Some("!a:x".to_string())]);
        assert_eq!(app.window().grid.maximized(), None);
    }

    #[tokio::test]
    async fn the_focused_pane_and_a_watch_window_come_back_with_the_layout() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        split_stacked_from_title_bar(&mut app);
        // Focus on the empty pane: no key to find it by.
        let empty = pane_of(&app, None);
        click(&mut app, empty, Message::PaneFocus(empty));
        assert_eq!(app.selected_room_id, None);
        app.windows[0].follow_runs = true;
        app.save_layout();
        app.rooms = vec![fluxchat_core::RoomInfo { room_id: "!a:x".into(), ..Default::default() }];
        app.windows = vec![Window::new(None)];
        let _ = app.restore_layout();
        assert_eq!(app.window().grid.len(), 2);
        assert_eq!(app.window().focused_key(), None, "the empty pane has focus again");
        assert_eq!(app.selected_room_id, None);
        assert!(app.window().follow_runs);
        // A layout saved before the place was recorded: found by its view.
        let old = r#"{"windows":[{"layout":{"Split":{"vertical":true,"ratio":0.5,"a":{"Pane":"!a:x"},"b":{"Pane":"!b:x"}}},"focus":"!b:x"}],"active":0}"#;
        let _ = app.core.db.set_setting(LAYOUT_KEY, old);
        app.rooms = ["!a:x", "!b:x"].iter()
            .map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), ..Default::default() })
            .collect();
        app.windows = vec![Window::new(None)];
        let _ = app.restore_layout();
        assert_eq!(app.window().focused_key(), Some("!b:x"));
        assert!(!app.window().follow_runs);
    }

    #[tokio::test]
    async fn a_layout_whose_rooms_are_all_gone_is_not_restored() {
        // Two windows, three panes.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::SelectRoom("!c:x".into()));
        app.save_layout();
        // Signed out; someone else signs in on this device.
        app.windows = vec![Window::new(None)];
        app.active_window = 0;
        app.selected_room_id = None;
        app.rooms = vec![fluxchat_core::RoomInfo { room_id: "!theirs:y".into(), ..Default::default() }];
        assert!(app.restore_layout().is_none());
        assert_eq!(app.windows.len(), 1);
        assert_eq!(keys(&app), vec![None], "not the other account's splits, every pane empty");
        // With one of its rooms still here, it comes back (the rest empty).
        app.rooms.push(fluxchat_core::RoomInfo { room_id: "!b:x".into(), ..Default::default() });
        assert!(app.restore_layout().is_some());
        assert_eq!(app.windows.len(), 2);
        assert_eq!(app.windows[0].grid.len(), 2);
    }

    #[tokio::test]
    async fn an_action_in_the_second_copy_of_a_view_focuses_that_copy() {
        // a in focus, b beside it and b again below it.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Below));
        let copies: Vec<pane_grid::Pane> = app.window().grid.iter()
            .filter(|(_, s)| s.key.as_deref() == Some("!b:x")).map(|(p, _)| *p).collect();
        assert_eq!(copies.len(), 2);
        for pressed in copies {
            let pa = pane_of(&app, Some("!a:x"));
            click(&mut app, pa, Message::PaneFocus(pa));
            click(&mut app, pressed, in_view("!b:x", Message::StartReply("$e".into(), "u".into(), "hi".into())));
            assert_eq!(app.window().focus, pressed, "the pane that was clicked, not the other copy");
            assert_eq!(app.selected_room_id.as_deref(), Some("!b:x"));
        }
    }

    #[tokio::test]
    async fn closing_the_focused_thread_pane_lets_the_thread_go() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenThread("!a:x".into(), "$t".into()));
        let t = fluxchat_core::timeline::thread_key("!a:x", "$t");
        let pt = pane_of(&app, Some(t.as_str()));
        click(&mut app, pt, Message::PaneFocus(pt));
        app.messages_by_room.insert(t.clone(), vec![row("$t")]);
        app.history_start.insert(t.clone());
        // Ctrl+B x on the thread: its rows, composer and "start reached"
        // go with it (it was still the main view when it was let go of).
        let _ = app.update(Message::PaneClose(None));
        assert_eq!(app.selected_room_id.as_deref(), Some("!a:x"));
        assert!(!app.messages_by_room.contains_key(&t));
        assert!(!app.pane_inputs.contains_key(&t));
        assert!(!app.history_start.contains(&t));
    }

    #[tokio::test]
    async fn what_a_zoomed_pane_hides_is_not_on_screen() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        assert!(app.visible("!b:x") && app.room_visible("!b:x"));
        let _ = app.update(Message::PaneZoom);
        assert!(app.visible("!a:x"));
        assert!(!app.visible("!b:x") && !app.room_visible("!b:x"), "hidden behind the zoomed pane");
        assert!(app.shown_in_pane("!b:x"), "still open");
        let _ = app.update(Message::PaneZoom);
        assert!(app.visible("!b:x"));
    }

    #[tokio::test]
    async fn a_pane_press_does_not_carry_into_another_window() {
        // Two windows of two panes each: their pane ids are the same.
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = app.update(Message::WindowNew);
        let _ = app.update(Message::SelectRoom("!c:x".into()));
        let _ = app.update(Message::OpenAt("!d:x".into(), Placement::Right));
        let _ = app.update(Message::WindowSelect(0));
        // Pressed in b's pane; what the click does goes to window 1.
        let pb = pane_of(&app, Some("!b:x"));
        let _ = app.update(Message::PaneClicked(pb));
        let _ = app.update(Message::SelectRoom("!c:x".into()));
        let _ = app.update(Message::SidebarDragEnd);
        assert_eq!(app.active_window, 1);
        assert_eq!(app.selected_room_id.as_deref(), Some("!c:x"), "not the pane with b's id over here");
    }

    /// The "mounted" flag of every message list in the app's widget tree,
    /// after bringing `tree` up to date with the current view.
    fn lists(app: &FluxChat, tree: &mut iced::advanced::widget::Tree) -> Vec<bool> {
        let view = app.view();
        tree.diff(&view);
        let mut flags = Vec::new();
        crate::list_probe::each_probe(tree, &mut |mounted| flags.push(*mounted));
        flags
    }

    #[tokio::test]
    async fn the_message_list_keeps_its_widget_state_when_the_layout_around_it_changes() {
        // iced keeps widget state (the list's scroll position) by position in
        // the view tree. Anything that shifted the list threw it away, and
        // the view came up blank or at its oldest message.
        let mut app = app();
        app.screen = crate::state::Screen::Main;
        app.rooms = ["!a:x", "!b:x"].iter()
            .map(|id| fluxchat_core::RoomInfo { room_id: id.to_string(), name: id.to_string(), ..Default::default() })
            .collect();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.messages_by_room.insert("!a:x".into(), (0..40).map(|i| row(&format!("$a{i}"))).collect());
        app.messages_by_room.insert("!b:x".into(), (0..40).map(|i| row(&format!("$b{i}"))).collect());
        let mut tree = iced::advanced::widget::Tree::new(app.view());
        // (A new pane grid rebuilds its panes on its first diff: iced's
        // `Memory::order` starts empty. Get that out of the way.)
        let _ = lists(&app, &mut tree);
        let mut seen = 0;
        crate::list_probe::each_probe(&mut tree, &mut |mounted| { *mounted = true; seen += 1; });
        assert_eq!(seen, 1, "one message list on screen");

        // A split moves the room header into the pane's title bar...
        let _ = app.update(Message::PaneSplit(Axis::Horizontal));
        assert_eq!(lists(&app, &mut tree), vec![true]);
        // ...and closing back to one pane moves it out again.
        let empty = pane_of(&app, None);
        let _ = app.update(Message::PaneClose(Some(empty)));
        assert_eq!(lists(&app, &mut tree), vec![true]);
        // Hiding and showing the room list.
        let _ = app.update(Message::ToggleRoomList);
        assert_eq!(lists(&app, &mut tree), vec![true]);
        let _ = app.update(Message::ToggleRoomList);
        assert_eq!(lists(&app, &mut tree), vec![true]);
        // A topic being set.
        app.rooms[0].topic = Some("now with a topic".into());
        assert_eq!(lists(&app, &mut tree), vec![true]);
        // Zooming a pane and back.
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let _ = lists(&app, &mut tree);
        crate::list_probe::each_probe(&mut tree, &mut |mounted| *mounted = true);
        let _ = app.update(Message::PaneZoom);
        let _ = app.update(Message::PaneZoom);
        assert_eq!(lists(&app, &mut tree), vec![true, true]);

        // Moving focus to the other pane is different: the full view is now
        // built in that pane, on new state. The list says so (`on_mount`)
        // and `MessagesMounted` puts it back where the view was.
        let pb = pane_of(&app, Some("!b:x"));
        click(&mut app, pb, Message::PaneFocus(pb));
        assert_eq!(lists(&app, &mut tree), vec![false, false]);
    }

    #[tokio::test]
    async fn a_view_that_does_not_fill_loads_history_without_a_scroll() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.messages_viewport_h = 300.0;
        assert!(!app.messages_underfilled && !app.paginating);
        let bounds = iced::Rectangle { x: 300.0, y: 40.0, width: 800.0, height: 900.0 };
        // Still loading (placeholder rows fit as well): nothing to page yet.
        let _ = app.update(Message::MessagesFit(bounds, 80.0));
        assert!(app.messages_underfilled && !app.paginating);
        // A few rows in a tall list: nothing to scroll, so no scroll event
        // will ever come. The list says so itself.
        app.messages_by_room.insert("!a:x".into(), vec![row("$1"), row("$2")]);
        let _ = app.update(Message::MessagesFit(bounds, 120.0));
        assert!(app.messages_underfilled && app.messages_at_bottom);
        assert_eq!(app.messages_viewport_h, 900.0);
        assert!(app.paginating, "older history is fetched");
        // ...page after page while it still doesn't fill,
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(false)));
        assert!(app.paginating);
        // ...until the room's start.
        let _ = app.update(Message::PaginateSettled("!a:x".into(), Some(true)));
        assert!(!app.paginating);
        let _ = app.update(Message::MessagesFit(bounds, 180.0));
        assert!(!app.paginating, "nothing older to fetch");

        // Another view starts from scratch: it hasn't said it's short.
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert!(!app.messages_underfilled);
        app.messages_by_room.insert("!b:x".into(), vec![row("$b1")]);
        // The allowance per view is finite (a long stretch it doesn't show).
        app.underfill_pages = u8::MAX;
        let _ = app.update(Message::MessagesFit(bounds, 120.0));
        assert!(!app.paginating);
        // A scroll-up over the short list still asks for more.
        let _ = app.update(Message::TimelineWheelUpAtTop);
        assert!(app.paginating);

        // Offline: a page fails, is retried a few times, and then it stops.
        // (The list reports again each time "Loading older messages…" comes
        // and goes: that must not start the retries over, forever.)
        let mut app = super::flow_tests::app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        app.messages_by_room.insert("!a:x".into(), vec![row("$1")]);
        let _ = app.update(Message::MessagesFit(bounds, 60.0));
        assert!(app.paginating);
        let mut budget = app.paginate_empty_budget;
        while budget > 0 {
            let _ = app.update(Message::PaginateSettled("!a:x".into(), None));
            assert!(!app.paginating, "waits before the retry");
            budget -= 1;
            let _ = app.update(Message::PaginateRetry("!a:x".into(), budget));
            assert!(app.paginating);
        }
        let _ = app.update(Message::PaginateSettled("!a:x".into(), None));
        let _ = app.update(Message::MessagesFit(bounds, 40.0));
        assert!(!app.paginating, "given up until asked");
        // Back online: it picks up where it stopped.
        let _ = app.update(Message::SyncReconnected);
        assert!(app.paginating);
    }

    #[tokio::test]
    async fn a_new_scrollable_is_put_back_where_the_view_was() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::MessagesMounted);
        assert!(app.messages_remounted);
        // A list that fits has nothing to put back.
        let bounds = iced::Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 900.0 };
        let _ = app.update(Message::MessagesFit(bounds, 100.0));
        assert!(!app.messages_remounted);
    }

    #[tokio::test]
    async fn history_loads_again_after_the_timeline_was_reset() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let update = |ids: &[&str]| Message::SyncEvent(SyncEvent::MessagesUpdated(
            "!a:x".into(), ids.iter().map(|id| row(id)).collect(),
        ));
        let _ = app.update(update(&["$1", "$2", "$3"]));
        app.history_start.insert("!a:x".into());
        // New messages at the end: still loaded back to the start.
        let _ = app.update(update(&["$1", "$2", "$3", "$4"]));
        assert!(app.history_start.contains("!a:x"));
        // A gap in sync: the timeline starts over with recent events only.
        let _ = app.update(update(&["$8", "$9"]));
        assert!(!app.history_start.contains("!a:x"), "or scrolling up would never load $1..$7 again");
        let _ = app.update(Message::TimelineWheelUpAtTop);
        assert!(app.paginating);
    }

    #[tokio::test]
    async fn a_side_pane_loads_older_history_too() {
        let mut app = app();
        let _ = app.update(Message::SelectRoom("!a:x".into()));
        let _ = app.update(Message::OpenAt("!b:x".into(), Placement::Right));
        let flying = |app: &FluxChat, key: &str| app.pane_fill.get(key).is_some_and(|f| f.in_flight);
        // Not before its first rows are in.
        let _ = app.update(Message::PaneFit("!b:x".into()));
        assert!(!flying(&app, "!b:x"));
        for key in ["!a:x", "!b:x", "!z:x"] {
            app.messages_by_room.insert(key.into(), vec![row("$1")]);
        }
        // b's list has room to spare: a page, one at a time.
        let _ = app.update(Message::PaneFit("!b:x".into()));
        assert!(flying(&app, "!b:x"));
        assert_eq!(app.pane_fill["!b:x"].auto_pages, 1);
        let _ = app.update(Message::PaneFit("!b:x".into()));
        assert_eq!(app.pane_fill["!b:x"].auto_pages, 1, "not while one is on its way");
        // The page showed nothing (hidden thread replies; still its one
        // row): the next follows.
        let _ = app.update(Message::PanePaged("!b:x".into(), 1, 2, Some(false)));
        assert!(flying(&app, "!b:x"));
        // Out of follow-ups: it waits for the list to change or a scroll.
        let _ = app.update(Message::PanePaged("!b:x".into(), 1, 0, Some(false)));
        assert!(!flying(&app, "!b:x"));
        // A page that did show something isn't followed either: the list
        // changed size, and says so itself if it still has room.
        let _ = app.update(Message::PaneLoadOlder("!b:x".into()));
        let _ = app.update(Message::PanePaged("!b:x".into(), 0, 5, Some(false)));
        assert!(!flying(&app, "!b:x"));
        // Filling by itself is capped; a scroll-up at the top is not.
        app.pane_fill.get_mut("!b:x").unwrap().auto_pages = u8::MAX;
        let _ = app.update(Message::PaneFit("!b:x".into()));
        assert!(!flying(&app, "!b:x"));
        let _ = app.update(Message::PaneLoadOlder("!b:x".into()));
        assert!(flying(&app, "!b:x"));
        // The room's start: nothing more to ask for.
        let _ = app.update(Message::PanePaged("!b:x".into(), 0, 5, Some(true)));
        assert!(app.history_start.contains("!b:x"));
        let _ = app.update(Message::PaneLoadOlder("!b:x".into()));
        assert!(!flying(&app, "!b:x"));

        // The main view pages for itself, and a view in no pane isn't paged.
        let _ = app.update(Message::PaneFit("!a:x".into()));
        let _ = app.update(Message::PaneFit("!z:x".into()));
        assert!(!flying(&app, "!a:x") && !flying(&app, "!z:x"));
        // A pane already holding all the rows it shows asks for no more.
        let _ = app.update(Message::OpenAt("!c:x".into(), Placement::Below));
        app.messages_by_room.insert("!c:x".into(),
            (0..crate::view_thread_pane::SIDE_PANE_ROWS).map(|i| row(&format!("${i}"))).collect());
        let _ = app.update(Message::PaneLoadOlder("!c:x".into()));
        assert!(!flying(&app, "!c:x"));
        // Focused, a view gets a fresh allowance for its next time in a pane.
        app.history_start.remove("!b:x");
        let _ = app.update(Message::SelectRoom("!b:x".into()));
        assert!(!app.pane_fill.contains_key("!b:x"));
    }

    #[tokio::test]
    async fn room_list_collapses_and_remembers() {
        let mut app = app();
        let _ = app.update(Message::ToggleRoomList);
        assert!(app.room_list_collapsed);
        assert_eq!(app.core.db.get_setting("room_list_collapsed").as_deref(), Some("true"));
        let _ = app.update(Message::ToggleRoomList);
        assert!(!app.room_list_collapsed);
    }
}
