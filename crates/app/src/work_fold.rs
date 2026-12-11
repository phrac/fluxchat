//! An agent's work — tool logs, notes along the way, heartbeats — folded
//! under one line once it has answered, so a session reads as what you asked
//! and what came back. Click the line to see all of it; a run still going
//! shows its work, and folds the same way.
//!
//! A *turn* is what the agents posted after a person's message, up to the
//! next person's. Its answer is the last of those messages that isn't a step
//! log (with the plain messages right before it: text, then a picture);
//! everything else of the agents' in the turn is work. Only turns that follow
//! a person's message fold: a thread a scheduled job writes on its own has
//! none, and what it posts is its output, not work on the way to one.
//!
//! The Android app does the same in `ui/Transcript.kt` (`transcriptEntries`),
//! where the answer is one message; keep the two in step.

use crate::agents::{progress_steps, sent_ms};
use crate::message::Message;
use crate::state::FluxChat;
use crate::ui;
use fluxchat_core::{MessageInfo, RowKind};
use iced::widget::{button, row, text};
use iced::{Alignment, Element};

/// Silence between two of the agent's messages that ends a turn: what it
/// posts after that long is something else (a scheduled job's output in the
/// same room), not more of the answer to the message before.
pub(crate) const TURN_GAP_MS: u64 = 30 * 60 * 1000;
/// Messages whose step count is remembered before the memo starts over.
const STEPS_MEMO_LIMIT: usize = 20_000;

/// The work of one turn, as indices into the turn's rows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TurnFold {
    /// The agent's work rows, oldest first. The first stands for the fold.
    pub work: Vec<usize>,
    /// Tool calls in them.
    pub steps: usize,
    /// Work rows that aren't step logs: what it said along the way.
    pub notes: usize,
    /// From the person's message to the answer.
    pub took_ms: Option<u64>,
    pub answered: bool,
}

/// What of `turn` — the rows after a person's message sent at `asked_ms`, up
/// to the next person's — folds. `steps_of`: the tool calls a row logs, 0 for
/// one that isn't a step log. `live`: the agent is still on it.
pub(crate) fn fold_turn(
    asked_ms: u64,
    turn: &[&MessageInfo],
    is_agent: &dyn Fn(&MessageInfo) -> bool,
    steps_of: &dyn Fn(&MessageInfo) -> usize,
    live: bool,
) -> Option<TurnFold> {
    let mut rows: Vec<usize> = (0..turn.len()).filter(|&i| is_agent(turn[i])).collect();
    let cut = rows.windows(2)
        .position(|w| sent_ms(turn[w[1]]).saturating_sub(sent_ms(turn[w[0]])) > TURN_GAP_MS);
    if let Some(cut) = cut {
        rows.truncate(cut + 1);
    }
    let live = live && cut.is_none();
    let is_step = |i: usize| steps_of(turn[i]) > 0;
    let answer = (!live).then(|| rows.iter().rposition(|&i| !is_step(i))).flatten();
    let (work, took_ms) = match answer {
        Some(last) => {
            // The plain messages right before it are the answer too.
            let mut first = last;
            while first > 0 && !is_step(rows[first - 1]) {
                first -= 1;
            }
            // Nothing before the answer: a reply, not a run.
            if first == 0 {
                return None;
            }
            let work = rows[..first].iter().chain(&rows[last + 1..]).copied().collect::<Vec<_>>();
            (work, Some(sent_ms(turn[rows[last]]).saturating_sub(asked_ms)))
        }
        None => (rows, None),
    };
    let steps: usize = work.iter().map(|&i| steps_of(turn[i])).sum();
    // No answer to stand out and no tool call either: nothing to fold.
    if answer.is_none() && steps == 0 {
        return None;
    }
    Some(TurnFold {
        notes: work.iter().filter(|&&i| !is_step(i)).count(),
        steps,
        took_ms,
        answered: answer.is_some(),
        work,
    })
}

/// A fold as the row that stands for it draws it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkFold {
    /// The event the fold is kept under: its first work row.
    pub head: String,
    pub agent: String,
    pub open: bool,
    pub live: bool,
    pub steps: usize,
    pub notes: usize,
    pub took_ms: Option<u64>,
}

/// "45s", "6m", "1h 20m".
fn took(ms: u64) -> String {
    let secs = (ms / 1000).max(1);
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

impl WorkFold {
    /// "Worked for 6m · 31 steps · 2 notes".
    pub(crate) fn label(&self) -> String {
        let mut parts = Vec::new();
        match self.took_ms {
            _ if self.live => parts.push("Working".to_string()),
            Some(ms) => parts.push(format!("Worked for {}", took(ms))),
            None => {}
        }
        if self.steps > 0 {
            parts.push(count(self.steps, "step"));
        }
        if self.notes > 0 {
            parts.push(count(self.notes, "note"));
        }
        parts.join(" \u{00b7} ")
    }
}

impl FluxChat {
    /// One of the agents' messages (a row a fold can take).
    fn is_agent_row(&self, m: &MessageInfo) -> bool {
        m.row_kind == RowKind::Message && !m.is_system() && !m.is_local_echo() && self.prefs.agents.contains(&m.sender)
    }

    /// A person's message: where a turn starts and where it ends.
    fn is_person_row(&self, m: &MessageInfo) -> bool {
        m.row_kind == RowKind::Message && !m.is_system() && !self.prefs.agents.contains(&m.sender)
    }

    /// The tool calls message `m` logs (0: not a step log). Remembered per
    /// message: the list asks about every agent message on every draw.
    fn work_steps(&self, m: &MessageInfo) -> usize {
        if !self.harness_of(&m.sender).progress_steps {
            return 0;
        }
        let mut memo = self.work_steps_memo.borrow_mut();
        if let Some((len, steps)) = memo.get(&m.event_id) {
            if *len == m.body.len() {
                return *steps;
            }
        }
        let steps = progress_steps(&m.body).map_or(0, |s| s.len().max(1));
        if memo.len() >= STEPS_MEMO_LIMIT {
            memo.clear();
        }
        memo.insert(m.event_id.clone(), (m.body.len(), steps));
        steps
    }

    fn fold_of(&self, asked: &MessageInfo, turn: &[&MessageInfo], live: bool) -> Option<TurnFold> {
        fold_turn(sent_ms(asked), turn, &|m| self.is_agent_row(m), &|m| self.work_steps(m), live)
    }

    /// Whether a fold is open: as you left it, else shut once the agent has
    /// answered (when the preference says so) and open until then.
    fn work_is_open(&self, head: &str, fold: &TurnFold) -> bool {
        self.work_open.get(head).copied().unwrap_or(!(fold.answered && self.prefs.fold_agent_work))
    }

    /// `rows` (a view's shown rows, in order) without the work rows of shut
    /// folds; a fold's first row stays and is drawn as the fold.
    pub(crate) fn fold_work<'m>(&self, key: &str, rows: Vec<&'m MessageInfo>) -> Vec<&'m MessageInfo> {
        if self.prefs.agents.is_empty() {
            return rows;
        }
        let live = self.live_run(key).is_some();
        let mut hidden: Vec<usize> = Vec::new();
        let mut i = 0;
        while i < rows.len() {
            if !self.is_person_row(rows[i]) {
                i += 1;
                continue;
            }
            let start = i + 1;
            let end = rows[start..].iter().position(|m| self.is_person_row(m)).map_or(rows.len(), |n| start + n);
            if let Some(fold) = self.fold_of(rows[i], &rows[start..end], live && end == rows.len()) {
                if !self.work_is_open(&rows[start + fold.work[0]].event_id, &fold) {
                    hidden.extend(fold.work[1..].iter().map(|w| start + w));
                }
            }
            i = end;
        }
        if hidden.is_empty() {
            return rows;
        }
        hidden.sort_unstable();
        rows.into_iter().enumerate()
            .filter(|(i, _)| hidden.binary_search(i).is_err())
            .map(|(_, m)| m)
            .collect()
    }

    /// The fold `msg` stands for in view `view_key`, when it is the first
    /// work row of one.
    pub(crate) fn work_fold(&self, view_key: &str, msg: &MessageInfo) -> Option<WorkFold> {
        if !self.is_agent_row(msg) {
            return None;
        }
        let msgs = self.messages_by_room.get(view_key)?;
        let at = msgs.iter().rposition(|m| m.event_id == msg.event_id)?;
        let is_thread_view = view_key.starts_with("thread::");
        let shown = |m: &&MessageInfo| self.row_shown(is_thread_view, m);
        // Back to the person's message. A fold's first row is the turn's
        // first agent row, so any other row is out after a step or two.
        let mut before: Vec<&MessageInfo> = Vec::new();
        let mut asked = None;
        for m in msgs[..at].iter().rev().filter(shown) {
            if self.is_person_row(m) {
                asked = Some(m);
                break;
            }
            if self.is_agent_row(m) {
                return None;
            }
            before.push(m);
        }
        let asked = asked?;
        before.reverse();
        let lead = before.len();
        let mut turn = before;
        turn.push(&msgs[at]);
        let mut last = true;
        for m in msgs[at + 1..].iter().filter(shown) {
            if self.is_person_row(m) {
                last = false;
                break;
            }
            turn.push(m);
        }
        let live = last && self.live_run(view_key).is_some();
        let fold = self.fold_of(asked, &turn, live)?;
        (fold.work[0] == lead).then(|| WorkFold {
            head: msg.event_id.clone(),
            agent: msg.sender.clone(),
            open: self.work_is_open(&msg.event_id, &fold),
            live: live && !fold.answered,
            steps: fold.steps,
            notes: fold.notes,
            took_ms: fold.took_ms,
        })
    }

    /// Open the fold that hides `event_id` in view `key`, if one does (before
    /// going to a message: a search hit, a link, a pin).
    pub(crate) fn unfold_work_for(&mut self, key: &str, event_id: &str) {
        let Some(msgs) = self.messages_by_room.get(key) else { return };
        let Some(at) = msgs.iter().rposition(|m| m.event_id == event_id) else { return };
        let is_thread_view = key.starts_with("thread::");
        if !self.row_shown(is_thread_view, &msgs[at]) || self.visible_rows(key, msgs).iter().any(|m| m.event_id == event_id) {
            return;
        }
        if let Some(head) = self.turn_head(key, at).map(str::to_string) {
            self.work_open.insert(head, true);
        }
    }

    /// The row a fold over row `at` of view `key` is kept under: its turn's
    /// first agent row.
    fn turn_head(&self, key: &str, at: usize) -> Option<&str> {
        let msgs = self.messages_by_room.get(key)?;
        let is_thread_view = key.starts_with("thread::");
        msgs[..=at].iter().rev()
            .filter(|m| self.row_shown(is_thread_view, m))
            .take_while(|m| !self.is_person_row(m))
            .filter(|m| self.is_agent_row(m))
            .last()
            .map(|m| m.event_id.as_str())
    }

    /// Whether `msg` is in a fold you opened yourself: that is asking to see
    /// the work, so its step logs are listed in full, not folded a second
    /// time to a count. (A fold that is open because the run is still going,
    /// or because the preference is off, keeps them short.)
    pub(crate) fn work_opened(&self, view_key: &str, msg: &MessageInfo) -> bool {
        if !self.work_open.values().any(|open| *open) {
            return false;
        }
        self.messages_by_room.get(view_key)
            .and_then(|msgs| msgs.iter().rposition(|m| m.event_id == msg.event_id))
            .and_then(|at| self.turn_head(view_key, at))
            .is_some_and(|head| self.work_open.get(head) == Some(&true))
    }

    /// The line a fold is opened and shut with.
    pub(crate) fn view_work_toggle<'a>(&self, view_key: &str, fold: &WorkFold) -> Element<'a, Message> {
        let colors = crate::theme::colors();
        let icon = if fold.open { crate::icons::SVG_CHEVRON_DOWN } else { crate::icons::SVG_CHEVRON_RIGHT };
        let label = format!("{} \u{00b7} {}", self.agent_name(view_key, &fold.agent), fold.label());
        let toggle = button(
            row![
                ui::icon(icon, 12.0, colors.accent),
                text(label).font(self.sidebar_font()).size(11).color(colors.accent)
                    .wrapping(iced::widget::text::Wrapping::None),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .on_press(Message::ToggleWork(fold.head.clone(), !fold.open))
        .padding([2, 8])
        .style(move |_, status| button::Style {
            background: Some(crate::theme::with_alpha(colors.accent, if matches!(status, button::Status::Hovered) { 0.16 } else { 0.08 }).into()),
            border: iced::Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        });
        ui::with_tooltip(toggle, if fold.open { "Hide the agent's work" } else { "Show the agent's work: tool calls, notes, heartbeats" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = "@bot:x";

    fn said(id: &str, sender: &str, secs: u64, body: &str) -> MessageInfo {
        MessageInfo { event_id: id.into(), sender: sender.into(), body: body.into(), timestamp: secs, ..Default::default() }
    }
    fn step(id: &str, secs: u64) -> MessageInfo {
        said(id, AGENT, secs, "\u{1f4bb} terminal: make\n\u{1f4d6} Reading notes.md")
    }
    fn fold(asked: u64, turn: &[MessageInfo], live: bool) -> Option<TurnFold> {
        let rows: Vec<&MessageInfo> = turn.iter().collect();
        fold_turn(asked * 1000, &rows, &|m| m.sender == AGENT, &|m| progress_steps(&m.body).map_or(0, |s| s.len()), live)
    }

    #[test]
    fn a_turns_work_is_everything_but_its_answer() {
        // Steps, a note along the way, a heartbeat, the answer (text, then a
        // picture), and the review line Hermes posts after it.
        let turn = [
            step("$s1", 10), said("$note", AGENT, 20, "Server's cold, firing it up."), step("$s2", 30),
            said("$beat", AGENT, 200, "\u{23f3} Working \u{2014} 3 min"),
            said("$text", AGENT, 232, "Here's me."), said("$image", AGENT, 233, "selfie.jpg"),
            said("$review", AGENT, 250, "\u{1f4be} Self-improvement review: skill patched"),
        ];
        let f = fold(0, &turn, false).expect("a fold");
        assert_eq!(f.work, vec![0, 1, 2, 3, 6], "the answer's two messages stay");
        assert_eq!((f.steps, f.notes, f.answered), (6, 1, true));
        assert_eq!(f.took_ms, Some(233_000), "to the answer, not to the review line after it");
        // Still going: all of it is work, and there's no answer yet.
        let f = fold(0, &turn[..3], true).expect("a fold");
        assert_eq!((f.work.clone(), f.answered, f.took_ms), (vec![0, 1, 2], false, None));
    }

    #[test]
    fn a_plain_reply_has_nothing_to_fold() {
        let chat = [said("$a", AGENT, 10, "Sure."), said("$b", AGENT, 11, "Anything else?")];
        assert_eq!(fold(0, &chat, false), None);
        assert_eq!(fold(0, &chat, true), None, "nor while it is typing the next line");
        assert_eq!(fold(0, &[], false), None);
        // A turn's rows from other people's bots, dividers and the like are
        // nobody's work.
        let other = [said("$x", "@other:x", 5, "\u{1f4bb} terminal: ls"), said("$a", AGENT, 10, "Done.")];
        assert_eq!(fold(0, &other, false), None);
    }

    #[test]
    fn what_comes_long_after_is_not_part_of_the_turn() {
        // The answer, then the next morning's scheduled report in the same room.
        let turn = [
            step("$s1", 10), said("$answer", AGENT, 60, "Deployed."),
            step("$cron", 60 + 8 * 3600), said("$report", AGENT, 70 + 8 * 3600, "Morning report: all green."),
        ];
        let f = fold(0, &turn, true).expect("a fold");
        assert_eq!((f.work, f.answered), (vec![0], true), "yesterday's answer is still the answer");
    }

    fn app() -> FluxChat {
        let mut app = crate::panes::flow_tests::app();
        app.user_id = "@me:x".into();
        app.prefs.agents = vec![AGENT.into()];
        app
    }
    fn session() -> Vec<MessageInfo> {
        vec![
            said("$ask", "@me:x", 100, "take a selfie"),
            step("$s1", 110), said("$note", AGENT, 120, "Server's cold, firing it up."), step("$s2", 130),
            said("$answer", AGENT, 200, "Here's me."),
            said("$ask2", "@me:x", 300, "again"),
            step("$s3", 310), said("$answer2", AGENT, 320, "There."),
        ]
    }
    fn shown(app: &FluxChat, key: &str) -> Vec<String> {
        let msgs = app.messages_by_room.get(key).expect("a view");
        app.visible_rows(key, msgs).iter().map(|m| m.event_id.clone()).collect()
    }

    #[tokio::test]
    async fn finished_turns_show_one_line_for_their_work_until_you_open_it() {
        let mut app = app();
        app.messages_by_room.insert("!r:x".into(), session());
        assert_eq!(shown(&app, "!r:x"), ["$ask", "$s1", "$answer", "$ask2", "$s3", "$answer2"]);
        let msgs = app.messages_by_room["!r:x"].clone();
        let head = app.work_fold("!r:x", &msgs[1]).expect("the first work row stands for the fold");
        assert_eq!((head.open, head.steps, head.notes, head.took_ms), (false, 4, 1, Some(100_000)));
        assert_eq!(head.label(), "Worked for 1m \u{00b7} 4 steps \u{00b7} 1 note");
        for other in [0, 2, 3, 4, 5, 7] {
            assert_eq!(app.work_fold("!r:x", &msgs[other]), None, "{}", msgs[other].event_id);
        }
        // Opened: every row is back, and the same row shuts it again.
        let _ = app.update(Message::ToggleWork("$s1".into(), true));
        assert_eq!(shown(&app, "!r:x"), ["$ask", "$s1", "$note", "$s2", "$answer", "$ask2", "$s3", "$answer2"]);
        assert!(app.work_fold("!r:x", &msgs[1]).is_some_and(|f| f.open));
        let _ = app.update(Message::ToggleWork("$s1".into(), false));
        assert_eq!(shown(&app, "!r:x").len(), 6);
        // Going to a message inside a fold opens it.
        app.unfold_work_for("!r:x", "$s2");
        assert!(shown(&app, "!r:x").contains(&"$s2".to_string()));
        app.unfold_work_for("!r:x", "$answer");
        assert_eq!(app.work_open.len(), 1, "a row that shows needs nothing opened");
        // Not everyone wants it.
        app.work_open.clear();
        app.prefs.fold_agent_work = false;
        assert_eq!(shown(&app, "!r:x").len(), 8);
        assert!(app.work_fold("!r:x", &msgs[1]).is_some_and(|f| f.open), "the line is still there to shut it with");
    }

    #[tokio::test]
    async fn a_run_still_going_shows_its_work_and_a_job_writing_alone_is_left_as_it_is() {
        let mut app = app();
        app.prefs.agent_harness.insert(AGENT.into(), "hermes".into());
        let now = crate::agents::now_ms() / 1000;
        let mut ask = said("$ask", "@me:x", now - 60, "build it");
        ask.reactions = vec![fluxchat_core::ReactionInfo { emoji: "\u{1f440}".into(), count: 1, users: vec![AGENT.into()] }];
        // (A direct chat: the agent answers in the room, not in a thread.)
        app.rooms = vec![fluxchat_core::RoomInfo { room_id: "!r:x".into(), name: "r".into(), is_direct: true, ..Default::default() }];
        let going = vec![ask, step("$s1", now - 50), said("$note", AGENT, now - 40, "Halfway."), step("$s2", now - 30)];
        app.messages_by_room.insert("!r:x".into(), going.clone());
        app.refresh_agent_state("!r:x");
        assert!(app.live_run("!r:x").is_some());
        assert_eq!(shown(&app, "!r:x").len(), 4, "nothing hidden while it works");
        let head = app.work_fold("!r:x", &going[1]).expect("a line to fold it with");
        assert_eq!((head.open, head.live, head.label().as_str()), (true, true, "Working \u{00b7} 4 steps \u{00b7} 1 note"));
        let _ = app.update(Message::ToggleWork("$s1".into(), false));
        assert_eq!(shown(&app, "!r:x"), ["$ask", "$s1"], "unless you fold it yourself");

        // A thread nobody asked anything in: a scheduled job's own output.
        let mut app = self::app();
        let tk = fluxchat_core::timeline::thread_key("!r:x", "$job");
        app.messages_by_room.insert(tk.clone(), vec![said("$job", AGENT, 10, "Nightly backup"), step("$s1", 20), said("$out", AGENT, 30, "Backed up 3 volumes.")]);
        assert_eq!(shown(&app, &tk).len(), 3);
    }

    #[tokio::test]
    async fn a_fold_lays_out_shut_and_open() {
        use crate::view::bench::Bench;
        let mut app = app();
        let mut session = session();
        // The second log has commands, as the gateway posts them.
        session[3].body = "\u{1f4bb} terminal\n```\nmake\n```\n```\nmake test\n```\n(\u{d7}2)\n\u{1f4d6} Reading notes.md".into();
        app.messages_by_room.insert("!r:x".into(), session);
        let msgs = app.messages_by_room["!r:x"].clone();
        // Where the row's content ends (the rule beside it is as tall as the window).
        let bottom = |b: &Bench| b.leaves().iter().filter(|l| l.height < 100.0).map(|l| l.y + l.height).fold(0.0, f32::max);
        let shut = Bench::new(app.view_message("!r:x", &msgs[1], false), (800.0, 600.0)).await.height();
        let _ = app.update(Message::ToggleWork("$s1".into(), true));
        let open = Bench::new(app.view_message("!r:x", &msgs[1], false), (800.0, 600.0)).await.height();
        assert!(shut > 0.0 && open > shut, "the line alone, then the line over the row: {shut} / {open}");
        // Opened by you, a step log in it lists every step; open only
        // because the preference is off, it stays a count and its latest.
        assert!(app.work_opened("!r:x", &msgs[3]) && !app.work_opened("!r:x", &msgs[6]), "this turn's fold only");
        let listed = bottom(&Bench::new(app.view_message("!r:x", &msgs[3], false), (800.0, 600.0)).await);
        app.work_open.clear();
        app.prefs.fold_agent_work = false;
        assert!(!app.work_opened("!r:x", &msgs[3]));
        let short = bottom(&Bench::new(app.view_message("!r:x", &msgs[3], false), (800.0, 600.0)).await);
        assert!(short > 0.0 && listed > short + 20.0, "three steps on three lines, against one: {listed} / {short}");
    }
}
